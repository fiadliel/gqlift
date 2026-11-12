//! Stable parent references shared with descendant tasks.

use std::future::Future;

/// Inline publication of a parent's stable model references to descendant tasks.
///
/// All waiting fields belong to the same operation driver. Registration before
/// the second readiness check also handles publication after a waiter is polled.
pub struct ParentValue<T> {
    value: std::sync::OnceLock<T>,
    ready: futures_util::task::AtomicWaker,
}

impl<T: Copy> ParentValue<T> {
    /// Construct an unpublished value without allocating.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            value: std::sync::OnceLock::new(),
            ready: futures_util::task::AtomicWaker::new(),
        }
    }

    /// Publish exactly once and wake the operation if descendants are waiting.
    ///
    /// # Panics
    /// Panics if this value was already published.
    pub fn publish(&self, value: T) {
        assert!(self.value.set(value).is_ok(), "parent published once");
        self.ready.wake();
    }

    /// Wait for the parent without owning models or allocating a channel.
    pub fn wait(&self) -> impl Future<Output = T> + '_ {
        std::future::poll_fn(|cx| {
            if let Some(value) = self.value.get() {
                return std::task::Poll::Ready(*value);
            }
            self.ready.register(cx.waker());
            self.value
                .get()
                .copied()
                .map_or(std::task::Poll::Pending, std::task::Poll::Ready)
        })
    }
}

impl<T: Copy> Default for ParentValue<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Publication of the stable model slice for a plural parent path.
pub type ParentRows<'a, M> = ParentValue<&'a [M]>;
