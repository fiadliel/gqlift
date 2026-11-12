//! Bounded concurrent joining that shares the driver's polling task.

use std::{
    future::{Future, poll_fn},
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::future::{Either, MaybeDone, join_all};

/// Join movable futures by scanning them with the caller's waker.
///
/// Preserves input order and waits for every future to complete. This avoids
/// `join_all`'s queue machinery when futures are already movable, including
/// pinned boxes. Neither the outputs nor futures inside those boxes need to
/// implement [`Unpin`]. Use [`rows`] for unboxed futures that are not `Unpin`.
///
/// # Panics
/// The returned future may panic if polled again after completion.
pub fn rows_unpin<F: Future + Unpin>(
    futures: impl IntoIterator<Item = F>,
) -> impl Future<Output = Vec<F::Output>> {
    // Keep the polling implementation independent of the input iterator type.
    Scan {
        futures: futures.into_iter().map(MaybeDone::Future).collect(),
    }
}

struct Scan<F: Future> {
    futures: Vec<MaybeDone<F>>,
}

impl<F: Future + Unpin> Future for Scan<F> {
    type Output = Vec<F::Output>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut pending = false;
        for future in &mut this.futures {
            pending |= Pin::new(future).poll(cx).is_pending();
        }
        if pending {
            return Poll::Pending;
        }
        Poll::Ready(
            std::mem::take(&mut this.futures)
                .into_iter()
                .map(|mut future| Pin::new(&mut future).take_output().unwrap())
                .collect(),
        )
    }
}

/// Join rows in bounded scanning groups, preserving input order.
///
/// Groups of 16 stay below `futures-util`'s current `join_all` scanning cutoff
/// of 30 futures, so children share the driver's waker without per-key waiters.
/// This is a performance choice: foreign-waker fallback preserves correctness
/// if the underlying join changes its polling strategy.
///
/// # Panics
/// The returned future may panic if polled again after completion.
pub fn rows<F: Future>(
    futures: impl IntoIterator<Item = F>,
) -> impl Future<Output = Vec<F::Output>> {
    const GROUP: usize = 16;
    let mut futures = futures.into_iter();
    if futures.size_hint().1.is_some_and(|len| len <= GROUP) {
        return Either::Left(join_all(futures));
    }
    let mut groups = Vec::new();
    while let Some(first) = futures.next() {
        // Materialize the bounded group so join_all sees an exact size even
        // when the caller's iterator has no upper bound.
        let group = std::iter::once(first)
            .chain(futures.by_ref().take(GROUP - 1))
            .collect::<Vec<_>>();
        groups.push((Some(join_all(group)), None));
    }
    Either::Right(poll_fn(move |cx| {
        let mut pending = false;
        for (future, output) in &mut groups {
            if let Some(running) = future {
                match Pin::new(running).poll(cx) {
                    Poll::Ready(values) => {
                        *output = Some(values);
                        *future = None;
                    }
                    Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            Poll::Pending
        } else {
            let total = groups
                .iter()
                .map(|(_, output)| output.as_ref().map_or(0, Vec::len))
                .sum();
            let mut results = Vec::with_capacity(total);
            for (_, output) in &mut groups {
                results.extend(output.take().unwrap());
            }
            Poll::Ready(results)
        }
    }))
}

/// Join fallible rows, returning their values in input order.
///
/// Uses [`rows`] to poll every future concurrently and waits for all of them to
/// complete, even if one fails. Returns the first error in input order, or an
/// empty vector when given no futures. Use [`rows`] to retain individual outcomes.
///
/// # Errors
/// Returns the first error in input order after all futures complete.
pub async fn try_rows<T, E>(
    futures: impl IntoIterator<Item = impl Future<Output = Result<T, E>>>,
) -> Result<Vec<T>, E> {
    rows(futures).await.into_iter().collect()
}
