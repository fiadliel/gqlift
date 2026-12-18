//! Cancel an entire query or the active root of a serial mutation.

use std::{
    future::Future,
    pin::Pin,
    sync::PoisonError,
    task::{Context, Poll},
};

use super::{CompletionStatus, ErrorBehavior, ExecutionBudget, stopped};
use crate::ResolverError;

/// Owns the budget's waker for one query or the active serial mutation root.
struct BudgetRegistration<'a> {
    budget: &'a ExecutionBudget,
}
impl BudgetRegistration<'_> {
    fn poll_work<F: Future>(
        &self,
        future: Pin<&mut F>,
        cx: &mut Context<'_>,
    ) -> Result<Poll<F::Output>, ResolverError> {
        self.budget.register(cx.waker());
        if let Some(error) = self.budget.error() {
            return Err(error);
        }
        let result = future.poll(cx);
        // Exhaustion wins even when this poll finishes a mutation root: that
        // root is reported as interrupted rather than retaining its result.
        if let Some(error) = self.budget.error() {
            return Err(error);
        }
        Ok(result)
    }
}
impl Drop for BudgetRegistration<'_> {
    fn drop(&mut self) {
        let waker = self
            .budget
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .waker
            .take();
        drop(waker);
    }
}

pin_project_lite::pin_project! {
    /// Serial execution keeps only the active root future inline.
    #[doc(hidden)]
    pub struct RootBoundary<'a, F, H> {
        // Release the budget's waker before dropping the pending work.
        registration: Option<BudgetRegistration<'a>>,
        #[pin]
        future: F,
        abort: Option<H>,
    }
}
impl<F: Future, H: FnOnce(ResolverError) -> F::Output + Unpin> Future for RootBoundary<'_, F, H> {
    type Output = F::Output;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let Some(registration) = this.registration else {
            return this.future.poll(cx);
        };
        registration
            .poll_work(this.future, cx)
            .unwrap_or_else(|error| Poll::Ready(this.abort.take().expect("active boundary")(error)))
    }
}

/// Query cancellation produces an operation error without retaining partial data.
#[doc(hidden)]
pub struct QueryBoundary<'a, F> {
    registration: BudgetRegistration<'a>,
    future: Pin<Box<F>>,
}
impl<'b, F: Future<Output = crate::Response<'b, D>>, D> Future for QueryBoundary<'_, F> {
    type Output = crate::Response<'b, D>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        this.registration
            .poll_work(this.future.as_mut(), cx)
            .unwrap_or_else(|error| Poll::Ready(crate::wiring::aborted(error)))
    }
}
/// Cancel a whole query while retaining ordinary mutation-root cancellation separately.
#[doc(hidden)]
pub fn query<F>(budget: &ExecutionBudget, future: F) -> QueryBoundary<'_, F> {
    QueryBoundary {
        registration: BudgetRegistration { budget },
        future: Box::pin(future),
    }
}

pin_project_lite::pin_project! {
    /// Optional query cancellation boundary without boxing unbudgeted queries.
    #[project = OptionalQueryBoundaryProj]
    #[doc(hidden)]
    pub enum OptionalQueryBoundary<'a, F> {
        Unrestricted { #[pin] future: F },
        Budgeted { boundary: QueryBoundary<'a, F> },
    }
}
impl<'b, F: Future<Output = crate::Response<'b, D>>, D> Future for OptionalQueryBoundary<'_, F> {
    type Output = crate::Response<'b, D>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.project() {
            OptionalQueryBoundaryProj::Unrestricted { future } => future.poll(cx),
            OptionalQueryBoundaryProj::Budgeted { boundary } => Pin::new(boundary).poll(cx),
        }
    }
}
/// Wrap a query in a cancellation boundary only when an explicit budget is active.
#[doc(hidden)]
#[inline]
pub fn optional_query<F>(
    budget: Option<&ExecutionBudget>,
    future: F,
) -> OptionalQueryBoundary<'_, F> {
    match budget {
        Some(budget) => OptionalQueryBoundary::Budgeted {
            boundary: query(budget, future),
        },
        None => OptionalQueryBoundary::Unrestricted { future },
    }
}

/// Admission state shared by registered and interpreted serial mutations.
#[doc(hidden)]
#[derive(Default)]
pub struct MutationRoots {
    started: bool,
}

impl MutationRoots {
    /// Call once per selected root. The first root always enters the cancellation
    /// boundary so even a previously exhausted budget reports a single field error.
    /// Later roots only contribute their nullability after cancellation.
    #[inline]
    pub fn skipped_status(
        &mut self,
        budget: Option<&ExecutionBudget>,
        on_error: ErrorBehavior,
        required: bool,
    ) -> Option<CompletionStatus> {
        if !self.started {
            self.started = true;
            return None;
        }
        stopped(budget).then_some(if required && on_error == ErrorBehavior::Propagate {
            CompletionStatus::PropagateNull
        } else {
            CompletionStatus::Complete
        })
    }
}

/// Enclose a serial mutation root in a cancellation boundary when a budget is active.
#[doc(hidden)]
#[inline]
pub fn root<
    'a,
    F: Future + Send + 'a,
    H: FnOnce(ResolverError) -> F::Output + Send + Unpin + 'a,
>(
    budget: Option<&'a ExecutionBudget>,
    future: F,
    abort: H,
) -> RootBoundary<'a, F, H> {
    RootBoundary {
        registration: budget.map(|budget| BudgetRegistration { budget }),
        future,
        abort: budget.map(|_| abort),
    }
}
