use std::{
    future::{Future, poll_fn},
    hash::Hash,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

use futures::{channel::oneshot, executor::LocalPool, task::LocalSpawnExt};
use futures_util::{FutureExt, StreamExt, future::join, stream::FuturesUnordered};

use super::*;

mod invalidation;
mod key_cloning;
mod lifecycle;
mod loader_sets;
mod locking;
mod outcomes;
mod projections;
mod rows;
mod string_keys;
mod wakers;

struct Backend {
    ready: AtomicBool,
    calls: AtomicUsize,
}

impl Source for Backend {
    type Context = usize;
    type Key = u8;
    type Value = usize;
    type Error = !;

    async fn fetch(&self, context: &usize, keys: &[u8]) -> SourceRows<u8, usize, !> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        poll_fn(|_| {
            if self.ready.load(Ordering::Relaxed) {
                Poll::Ready(Ok(keys.iter().map(|key| (*key, Ok(*context))).collect()))
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

fn loader(ready: bool) -> Loader<Backend> {
    Loader::new(Backend {
        ready: AtomicBool::new(ready),
        calls: AtomicUsize::new(0),
    })
}

#[derive(Default)]
struct ControlledBackend {
    released: AtomicUsize,
    batches: Mutex<Vec<Vec<u8>>>,
}

impl Source for ControlledBackend {
    type Context = usize;
    type Key = u8;
    type Value = usize;
    type Error = !;

    async fn fetch(&self, context: &usize, keys: &[u8]) -> SourceRows<u8, usize, !> {
        let batch = {
            let mut batches = self.batches.lock().unwrap();
            batches.push(keys.to_vec());
            batches.len()
        };
        poll_fn(|_| {
            if self.released.load(Ordering::Relaxed) >= batch {
                Poll::Ready(Ok(keys
                    .iter()
                    .map(|&key| (key, Ok(context + batch)))
                    .collect()))
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

struct StringBackend {
    ready: AtomicBool,
    calls: AtomicUsize,
}

impl Source for StringBackend {
    type Context = usize;
    type Key = String;
    type Value = usize;
    type Error = &'static str;

    async fn fetch(
        &self,
        context: &usize,
        keys: &[String],
    ) -> SourceRows<String, usize, Self::Error> {
        let batch = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        poll_fn(|_| {
            if self.ready.load(Ordering::Relaxed) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
        Ok(keys
            .iter()
            .filter(|key| key.as_str() != "missing")
            .map(|key| {
                let result = if key == "failed" {
                    Err("backend failure")
                } else {
                    Ok(context + batch)
                };
                (key.clone(), result)
            })
            .collect())
    }
}

fn string_loader(ready: bool) -> Loader<StringBackend> {
    Loader::new(StringBackend {
        ready: AtomicBool::new(ready),
        calls: AtomicUsize::new(0),
    })
}

#[derive(Debug)]
struct BackendFailure;

impl std::fmt::Display for BackendFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("backend unavailable")
    }
}

impl std::error::Error for BackendFailure {}

struct Failing {
    batch: bool,
    calls: AtomicUsize,
}

impl Source for Failing {
    type Context = ();
    type Key = u8;
    type Value = u8;
    type Error = BackendFailure;

    fn fetch(
        &self,
        (): &(),
        _: &[u8],
    ) -> impl Future<Output = SourceRows<u8, u8, Self::Error>> + Send {
        self.calls.fetch_add(1, Ordering::Relaxed);
        std::future::ready(if self.batch {
            Err(BackendFailure)
        } else {
            // Key 3 is intentionally absent; key 2 remains independently usable.
            Ok(vec![(2, Ok(42)), (1, Err(BackendFailure))])
        })
    }
}

struct UnorderedLoaders<'a>(&'a [Loader<Backend>]);

impl Serve<usize> for UnorderedLoaders<'_> {
    async fn serve(&self, context: &usize, progress: &Progress) {
        let mut serving: FuturesUnordered<_> = self
            .0
            .iter()
            .map(|loader| loader.serve(context, progress))
            .collect();
        assert!(serving.next().await.is_none(), "serving must not complete");
    }
}

// Shared-waker tests need stable identity across clones and crate boundaries;
// Waker::noop() fails the driver's will_wake check.
struct NoopWake;

#[allow(clippy::manual_noop_waker)]
impl Wake for NoopWake {
    fn wake(self: Arc<Self>) {}
}

#[derive(Default)]
struct WakeCount(AtomicUsize);

impl Wake for WakeCount {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

fn assert_cancelled<E: std::fmt::Debug>(result: LoadResult<Loaded<usize>, E>) {
    let Err(error) = result else {
        panic!("load should be cancelled");
    };
    std::assert_matches!(error, LoadError::Cancelled);
}

fn assert_misuse(result: LoadResult<Loaded<usize>, !>) {
    let Err(error) = result else {
        panic!("load should report misuse");
    };
    std::assert_matches!(error, LoadError::Misuse(_));
}
