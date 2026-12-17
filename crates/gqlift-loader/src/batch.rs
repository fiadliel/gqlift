//! Driver binding, backend batches, and publication to cache generations.

use std::{
    collections::HashMap,
    future::{Future, poll_fn},
    mem::DropGuard,
    pin::pin,
    sync::{Arc, PoisonError},
    task::{Poll, Waker},
};

use crate::{
    LoadError, Loaded, Loader, Progress, Serve, Source,
    cache::{Driver, State, fast_map_with_capacity},
    driver::DriverId,
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FlushResult {
    Published,
    Empty,
    Failed,
}

impl<S: Source> Loader<S> {
    pub(crate) fn bind(
        &self,
        progress: &Progress,
        serving_waker: &Waker,
        first_poll: bool,
    ) -> bool {
        // Driver polls are serialized, so this lock is uncontended. Failure to
        // acquire it also signals invalid serving rather than ordinary contention.
        let current = progress.active_waker();
        let waker = current.as_ref().and_then(|current| current.as_ref());
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.failure.is_some() {
            return false;
        }
        // A serving future refreshes its waker on every poll. Only a new
        // future competing with an existing binding is a duplicate.
        let misuse = match &state.driver {
            _ if waker.is_none() => Some("a loader was served outside an active driver poll"),
            Some(driver) if driver.id != progress.id => {
                Some("a loader was shared by multiple drivers")
            }
            Some(_) if first_poll => Some("a loader was served more than once by the same driver"),
            _ => None,
        };
        if let Some(message) = misuse {
            let waiters = state.fail(message);
            drop(state);
            drop(current);
            for waker in waiters {
                waker.wake();
            }
            return false;
        }
        let Some(waker) = waker else { return false };
        let previous = match &mut state.driver {
            Some(driver) if driver.waker.will_wake(waker) => None,
            Some(driver) => Some(std::mem::replace(&mut driver.waker, waker.clone())),
            None => {
                state.driver = Some(Driver {
                    id: progress.id,
                    waker: waker.clone(),
                    serving_waker: None,
                });
                None
            }
        };
        let driver = state.driver.as_mut().expect("serving is bound to a driver");
        let previous_serving = if serving_waker.will_wake(waker) {
            driver.serving_waker.take()
        } else if driver
            .serving_waker
            .as_ref()
            .is_some_and(|old| old.will_wake(serving_waker))
        {
            None
        } else {
            driver.serving_waker.replace(serving_waker.clone())
        };
        state.ever_bound = true;
        drop(state);
        drop(current);
        drop(previous);
        drop(previous_serving);
        true
    }

    pub(crate) fn unbind(&self, id: DriverId) {
        let (driver, waiters, discarded) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.driver.as_ref().is_none_or(|driver| driver.id != id) {
                return;
            }
            let driver = state.driver.take();
            // Wake load futures with other wakers so they can return cancellation.
            // Their request binding prevents joining a later driver.
            let waiters = state.take_waiters();
            let discarded = state.cancel_pending();
            (driver, waiters, discarded)
        };
        drop((driver, discarded));
        for waker in waiters {
            waker.wake();
        }
    }

    pub(crate) async fn flush(&self, context: &S::Context, driver_id: DriverId) -> FlushResult {
        let ((keys, queued), cutoff) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.failure.is_some() {
                return FlushResult::Failed;
            }
            if state.flushing_through.is_some() {
                let waiters = state.fail("a loader was served more than once by the same driver");
                drop(state);
                for waker in waiters {
                    waker.wake();
                }
                return FlushResult::Failed;
            }
            // Invalidation can empty the queue after serving observed work.
            if state.pending.is_empty() {
                return FlushResult::Empty;
            }
            state.flushing_through = Some(state.last_generation);
            (state.pending.take(), state.last_generation)
        };
        let keys = DropGuard::new(keys, |keys| {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.requeue_unpublished(&keys);
            state.flushing_through = None;
        });
        // Deduplication keys can have application destructors. Install the
        // cancellation guard before dropping them outside the state lock.
        drop(queued);
        let result = self.source.fetch(context, &keys).await;
        let (values, mut results) = match result {
            Ok(rows) => collect_batch_rows(&keys, rows),
            Err(error) => {
                let error = LoadError::Backend(Arc::new(error));
                (Vec::new(), vec![Some(Err(error)); keys.len()])
            }
        };
        let batch: Arc<[S::Value]> = values.into();
        for (row, result) in results
            .iter_mut()
            .filter(|result| result.is_none())
            .enumerate()
        {
            *result = Some(Ok(Loaded {
                batch: Arc::clone(&batch),
                row,
            }));
        }
        let mut waiters = Vec::new();
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            for (key, result) in keys.iter().zip(&mut results) {
                let State {
                    entries, retired, ..
                } = &mut *state;
                let mut eligible = entries
                    .get_mut(key)
                    .into_iter()
                    .chain(
                        retired
                            .get_mut(key)
                            .into_iter()
                            .flat_map(HashMap::values_mut),
                    )
                    .filter(|entry| entry.generation.get() <= cutoff && entry.result.is_none());
                if let Some(first) = eligible.next() {
                    let result = result.take().expect("one outcome per batch key");
                    for entry in eligible {
                        entry.publish(driver_id, result.clone(), &mut waiters);
                    }
                    // Move the result into one entry, avoiding a clone when only
                    // the current generation needs publication.
                    first.publish(driver_id, result, &mut waiters);
                }
            }
            state.flushing_through = None;
        }
        let _keys = DropGuard::dismiss(keys);
        // Outcomes with no remaining entry are also destroyed after unlocking.
        drop(results);
        // Wake-filtering queues and other tasks must be notified after unlock.
        for waker in waiters {
            waker.wake();
        }
        FlushResult::Published
    }
}

pub(crate) type PendingOutcome<V, E> = Option<crate::LoadResult<Loaded<V>, E>>;

pub(crate) fn collect_batch_rows<K: Eq + std::hash::Hash, V, E>(
    keys: &[K],
    rows: Vec<(K, Result<V, E>)>,
) -> (Vec<V>, Vec<PendingOutcome<V, E>>) {
    let mut values = Vec::with_capacity(rows.len().min(keys.len()));
    if rows.len() == keys.len()
        && rows
            .iter()
            .zip(keys)
            .all(|((key, _), expected)| key == expected)
    {
        let results = rows
            .into_iter()
            .map(|(_, outcome)| match outcome {
                Ok(value) => {
                    values.push(value);
                    None
                }
                Err(error) => Some(Err(LoadError::Backend(Arc::new(error)))),
            })
            .collect();
        return (values, results);
    }
    // Bound the table by requested keys. Extra rows and superseded
    // outcomes drop here before building the retained batch.
    let mut returned = fast_map_with_capacity(keys.len());
    returned.extend(keys.iter().map(|key| (key, None)));
    for (key, value) in rows {
        if let Some(slot) = returned.get_mut(&key) {
            *slot = Some(value);
        }
    }
    let results = keys
        .iter()
        .map(|key| match returned.remove(key).flatten() {
            Some(Ok(value)) => {
                values.push(value);
                // Fill successful slots once their shared batch exists.
                None
            }
            Some(Err(error)) => Some(Err(LoadError::Backend(Arc::new(error)))),
            None => Some(Err(LoadError::MissingRecord)),
        })
        .collect();
    (values, results)
}

impl<S: Source> Serve<S::Context> for Loader<S> {
    async fn serve(&self, context: &S::Context, progress: &Progress) {
        let mut binding = None;
        {
            let mut serving = pin!(async {
                loop {
                    poll_fn(|_| {
                        if self.has_pending() {
                            Poll::Ready(())
                        } else {
                            Poll::Pending
                        }
                    })
                    .await;
                    match self.flush(context, progress.id).await {
                        FlushResult::Published => progress.published(),
                        FlushResult::Empty => {}
                        FlushResult::Failed => break,
                    }
                }
            });
            poll_fn(|cx| {
                if !self.bind(progress, cx.waker(), binding.is_none()) {
                    return Poll::Ready(());
                }
                if binding.is_none() {
                    binding = Some(DropGuard::new(progress.id, |id| self.unbind(id)));
                    // Let the entire set bind before fetching even keys left
                    // queued by a cancelled driver. Wake nested combinators
                    // that only poll children with a pending notification.
                    if self.has_pending() {
                        progress.request_repoll();
                        if !progress
                            .with_waker(|driver| driver.will_wake(cx.waker()))
                            .unwrap_or(false)
                        {
                            cx.waker().wake_by_ref();
                        }
                    }
                    return Poll::Pending;
                }
                serving.as_mut().poll(cx)
            })
            .await;
        }
        // Serving must remain pending, including on misuse. Publish once so the
        // operation observes misuse, and drop any in-flight batch first.
        progress.published();
        std::future::pending::<()>().await;
    }
}
