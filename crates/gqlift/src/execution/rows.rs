//! Poll admitted row futures in place and collect their results in parent order.

use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use super::{ExecutionBudget, check_result, stopped};

pin_project_lite::pin_project! {
    #[project = FieldSlotProj]
    pub(crate) enum FieldSlot<F, T> {
        Running { #[pin] future: F },
        Done { result: Option<crate::Result<T>> },
    }
}

// The slice is finalized before the first poll. Keep pin projection private to
// this owner so callers can only replace pinned elements through Pin::set.
struct PinnedRows<T>(Pin<Box<[T]>>);

impl<T> PinnedRows<T> {
    fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = Pin<&mut T>> {
        #[expect(
            unsafe_code,
            reason = "project a pinned slice onto its disjoint elements"
        )]
        // SAFETY: the boxed slice never reallocates or exposes unpinned access.
        // Each element stays in place until dropped (including on cancellation).
        // The iterator borrows the owner exclusively and yields each slot once.
        unsafe {
            self.0
                .as_mut()
                .get_unchecked_mut()
                .iter_mut()
                .map(|slot| Pin::new_unchecked(slot))
        }
    }
}

struct Fields<'a, F, T> {
    slots: PinnedRows<FieldSlot<F, T>>,
    budget: Option<&'a ExecutionBudget>,
    check: fn(&T, &ExecutionBudget) -> bool,
}

impl<F: Future<Output = crate::Result<T>>, T> Future for Fields<'_, F, T> {
    type Output = Vec<crate::Result<T>>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut pending = false;
        for mut slot in this.slots.iter_mut() {
            if stopped(this.budget) {
                return Poll::Pending;
            }
            if let FieldSlotProj::Running { future } = slot.as_mut().project() {
                match future.poll(cx) {
                    Poll::Pending => pending = true,
                    Poll::Ready(result) => {
                        if let Ok(value) = &result
                            && !check_result(this.budget, value, this.check)
                        {
                            return Poll::Pending;
                        }
                        slot.set(FieldSlot::Done {
                            result: Some(result),
                        });
                    }
                }
            }
        }
        if pending {
            Poll::Pending
        } else {
            let slots = this.slots.iter_mut();
            let mut results = Vec::with_capacity(slots.len());
            for slot in slots {
                let FieldSlotProj::Done { result } = slot.project() else {
                    unreachable!("all rows completed");
                };
                results.push(result.take().expect("row result taken once"));
            }
            Poll::Ready(results)
        }
    }
}

/// Join admitted resolver futures in one pinned allocation, preserving parent order.
pub(crate) fn join_fields<'a, T: Send + 'a, F: Future<Output = crate::Result<T>> + Send + 'a>(
    slots: Vec<FieldSlot<F, T>>,
    budget: Option<&'a ExecutionBudget>,
    check: fn(&T, &ExecutionBudget) -> bool,
) -> impl Future<Output = Vec<crate::Result<T>>> + Send + 'a {
    Fields {
        slots: PinnedRows(Box::into_pin(slots.into_boxed_slice())),
        budget,
        check,
    }
}
