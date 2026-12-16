//! Operation-owned driving and publication progress.

use std::{
    cell::Cell,
    future::{Future, poll_fn},
    mem::DropGuard,
    pin::pin,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    task::{Poll, Waker},
};

use futures_util::lock::{Mutex as WakerSlot, MutexGuard};

use crate::{Serve, waiters::WakerKey};

/// Opaque identity of one active [`drive`] or [`drive_with`] operation driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DriverId(u64);

#[cfg(target_has_atomic = "64")]
fn next_driver() -> DriverId {
    use std::sync::atomic::AtomicU64;

    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .expect("driver identifiers exhausted");
    DriverId(id)
}

#[cfg(not(target_has_atomic = "64"))]
fn next_driver() -> DriverId {
    static NEXT: std::sync::Mutex<u64> = std::sync::Mutex::new(1);
    let mut next = NEXT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let id = *next;
    *next = id.checked_add(1).expect("driver identifiers exhausted");
    DriverId(id)
}

thread_local! {
    // A cached driver waker can be stale when a serving child is idle.
    // Only loads polled by this operation with its current waker share its wakeup.
    static ACTIVE_OPERATION: Cell<Option<(DriverId, WakerKey)>> = const { Cell::new(None) };
}

impl DriverId {
    fn poll_operation<F: Future>(
        self,
        operation: std::pin::Pin<&mut F>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<F::Output> {
        let previous = ACTIVE_OPERATION.replace(Some((self, WakerKey::new(cx.waker()))));
        // Restore the outer operation on nested drives, including unwinding.
        let _restore = DropGuard::new(previous, |previous| ACTIVE_OPERATION.set(previous));
        operation.poll(cx)
    }

    pub(crate) fn shares_poll(self, waker: &Waker) -> bool {
        ACTIVE_OPERATION.get() == Some((self, WakerKey::new(waker)))
    }
}

/// The driver's identity, task waker, and publication revision. Ordinary loads
/// share this task's polling; load futures with other wakers register notifications.
pub struct Progress {
    pub(crate) id: DriverId,
    revision: AtomicUsize,
    // Keep the cached clone between polls, but expose it only during a poll.
    polling: AtomicBool,
    // Access is confined to serialized driver polls. try_lock avoids the
    // per-instance OS mutex allocation on platforms with boxed mutexes.
    pub(crate) waker: WakerSlot<Option<Waker>>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            id: next_driver(),
            revision: AtomicUsize::new(0),
            polling: AtomicBool::new(false),
            waker: WakerSlot::new(None),
        }
    }
}

impl Progress {
    /// Identity of the active driver owning this progress handle.
    #[must_use]
    pub const fn driver_id(&self) -> DriverId {
        self.id
    }

    /// Borrow the active driver's current task waker during a driver poll.
    ///
    /// Returns `None` if called outside an active driver poll. Matching wakers
    /// alone do not guarantee that the driver will repoll a separate consumer.
    pub fn with_waker<R>(&self, f: impl FnOnce(&Waker) -> R) -> Option<R> {
        let current = self.active_waker()?;
        current.as_ref().map(f)
    }

    pub(crate) fn active_waker(&self) -> Option<MutexGuard<'_, Option<Waker>>> {
        if !self.polling.load(Ordering::Relaxed) {
            return None;
        }
        self.waker.try_lock()
    }

    fn revision(&self) -> usize {
        self.revision.load(Ordering::Relaxed)
    }
    /// Notify the driver after serving work; application-owned Serve adapters
    /// use the same signal when implementing their own loader lifecycle.
    /// This updates the revision observed during a driver poll; it does not wake
    /// the driver. Implementations must arrange to be woken for new work.
    pub fn published(&self) {
        self.request_repoll();
    }

    pub(crate) fn request_repoll(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    #[must_use = "keep the guard alive for the duration of the driver poll"]
    pub(crate) fn enter_poll<'a>(&'a self, waker: &Waker) -> impl Drop + use<'a> {
        let mut current = self.waker.try_lock().expect("driver polls are exclusive");
        if !current.as_ref().is_some_and(|old| old.will_wake(waker)) {
            let previous = current.replace(waker.clone());
            drop(current);
            drop(previous);
        }
        self.polling.store(true, Ordering::Relaxed);
        DropGuard::new(&self.polling, |polling| {
            polling.store(false, Ordering::Relaxed);
        })
    }
}

/// Re-poll the operation after source progress. Directly composed loads don't
/// retain wakers; consumers with different task/queue wakers use a cold fallback.
/// Backend I/O and unrelated asynchronous work still wake the task normally.
/// The bounded loop yields during long chains of immediately ready batches.
///
/// The returned future is the operation's driver: it polls the operation and
/// serves its queued loads. The driver ends when the operation returns or the
/// driver future is dropped.
///
/// # Panics
/// Panics if the loader set or a child in a pair or named set stops serving.
pub fn drive<C: Sync, L: Serve<C>, F: Future>(
    operation: F,
    loaders: &L,
    context: &C,
) -> impl Future<Output = F::Output> {
    drive_with(|| operation, loaders, context)
}

/// Lazily construct operation state inside the driver, avoiding an inline copy
/// of a large unpolled future in the driver's initial state.
///
/// # Panics
/// Panics if the loader set's serving future completes normally.
pub async fn drive_with<C: Sync, L: Serve<C>, F: Future>(
    operation: impl FnOnce() -> F,
    loaders: &L,
    context: &C,
) -> F::Output {
    let progress = Progress::default();
    let mut operation = pin!(operation());
    let mut sources = pin!(loaders.serve(context, &progress));
    let mut started = false;
    poll_fn(|cx| {
        let _poll = progress.enter_poll(cx.waker());
        let mut poll_sources = |cx: &mut std::task::Context<'_>| {
            assert!(
                sources.as_mut().poll(cx).is_pending(),
                "sources serve until the operation ends"
            );
        };
        if !started {
            // Bind every participating loader before any consumer is polled.
            poll_sources(cx);
            // Resume cancelled batches after all bindings are checked, before
            // new consumers can queue another generation of the same key.
            if progress.revision() != 0 {
                poll_sources(cx);
            }
            started = true;
        }
        for _ in 0..32 {
            if let Poll::Ready(output) = progress.id.poll_operation(operation.as_mut(), cx) {
                return Poll::Ready(output);
            }
            let before = progress.revision();
            poll_sources(cx);
            if before == progress.revision() {
                return Poll::Pending;
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}
