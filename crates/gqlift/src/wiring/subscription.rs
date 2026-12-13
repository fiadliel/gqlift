//! Shared subscription lifecycle; generated adapters keep model types concrete.

use std::{
    future::{Future, poll_fn},
    mem::DropGuard,
    pin::pin,
    task::Poll,
};

use futures_util::StreamExt;
use snafu::ResultExt;

use crate::{
    BorrowedResolverContext,
    subscription::{Deadline, EncodedResponse, Error, Source, SourceEvent, Timeout},
};

/// Race `work` against an optional deadline, dropping `work` if the deadline fires first.
///
/// # Errors
/// Returns [`Error::Timeout`] if `deadline` resolves before `work`.
pub async fn with_deadline<F: Future>(
    deadline: &mut Option<Deadline>,
    work: F,
) -> Result<F::Output, Error> {
    let Some(deadline) = deadline.as_mut() else {
        return Ok(work.await);
    };
    let mut work = pin!(work);
    poll_fn(|cx| {
        // Poll the deadline before `work` so a future that repeatedly exhausts
        // cooperative scheduling budget (e.g. Tokio's coop budget) cannot starve
        // an expired timer across polls, and so a shared setup deadline that
        // already expired skips starting the next step.
        if deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(Error::Timeout));
        }
        if let Poll::Ready(output) = work.as_mut().poll(cx) {
            return Poll::Ready(Ok(output));
        }
        Poll::Pending
    })
    .await
}

/// Generated event execution with operation-specific, reusable model storage.
pub trait Executor<T>: Send {
    type Request: Send + Sync;
    type Loaders: Send + Sync;
    /// Retained source data, independent of an execution attempt's resources.
    type Event: Send + Sync;

    fn prepare(event: T) -> Self::Event;

    fn execute(
        &mut self,
        context: BorrowedResolverContext<'_, Self::Request, Self::Loaders>,
        event: &crate::Result<Self::Event>,
        budget: Option<&crate::execution::ExecutionBudget>,
    ) -> impl Future<Output = Result<EncodedResponse, Error>> + Send;

    /// Release retained models after encoding, failure, or cancellation.
    fn reset(&mut self);
}

/// Own source polling and event resources independently of the generated layout.
pub struct Runner<'a, T, P, E, F> {
    source: Option<Source<'a, T>>,
    pending: Option<crate::Result<P>>,
    executor: E,
    event_context: F,
    limits: Option<crate::execution::ExecutionLimits>,
    timeout: Option<Timeout>,
    on_error: crate::execution::ErrorBehavior,
}

impl<'a, T, E: Executor<T>, F> Runner<'a, T, E::Event, E, F> {
    pub fn new(source: Source<'a, T>, executor: E, event_context: F) -> Self {
        Self {
            source: Some(source),
            pending: None,
            executor,
            event_context,
            limits: None,
            timeout: None,
            on_error: crate::execution::ErrorBehavior::default(),
        }
    }
    /// Select error behavior for every event and retry.
    #[must_use]
    pub fn with_on_error(mut self, on_error: crate::execution::ErrorBehavior) -> Self {
        self.on_error = on_error;
        self
    }
    /// Set fresh per-event limits, including each retry after cancellation.
    #[must_use]
    pub fn with_limits(mut self, limits: crate::execution::ExecutionLimits) -> Self {
        self.limits = Some(limits);
        self
    }
    /// Set a fresh per-event execution timeout (not applied while awaiting the next source event).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Timeout) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

impl<T, P, E, F, Fut> Runner<'_, T, P, E, F>
where
    T: Send,
    E: Executor<T, Event = P>,
    P: Send + Sync,
    F: FnMut() -> Fut + Send,
    Fut: Future<Output = crate::Result<(E::Request, E::Loaders)>> + Send,
{
    #[allow(
        clippy::manual_async_fn,
        clippy::should_implement_trait,
        reason = "Expose Send explicitly for dispatch of lifetime-dependent scalar events."
    )]
    pub fn next(&mut self) -> impl Future<Output = Result<Option<EncodedResponse>, Error>> + Send {
        async move {
            if self.pending.is_none() {
                let Some(source) = self.source.as_mut() else {
                    return Ok(None);
                };
                match source.next().await {
                    Some(SourceEvent::Event(event)) => self.pending = Some(event.map(E::prepare)),
                    Some(SourceEvent::Failed(source)) => {
                        self.source = None;
                        self.executor.reset();
                        return Err(Error::Stream { source });
                    }
                    None => {
                        self.source = None;
                        self.executor.reset();
                        return Ok(None);
                    }
                }
            }
            let mut deadline = self.timeout.as_ref().map(Timeout::start);
            let mut executed = false;
            let response = with_deadline(&mut deadline, async {
                let (request, loaders) = (self.event_context)()
                    .await
                    .context(crate::subscription::ContextSnafu)?;
                // Created after event resources so cancellation clears models before
                // dropping the request and loaders they were resolved with.
                executed = true;
                let mut executor = DropGuard::new(&mut self.executor, <E as Executor<T>>::reset);
                let budget = self.limits.map(crate::execution::ExecutionBudget::new);
                executor
                    .execute(
                        crate::ResolverContext::borrowed(&request, &loaders)
                            .with_on_error(self.on_error),
                        self.pending.as_ref().expect("received event"),
                        budget.as_ref(),
                    )
                    .await
            })
            .await
            .and_then(|result| result);
            self.pending = None;
            match response {
                Ok(response) => Ok(Some(response)),
                Err(error) => {
                    self.source = None;
                    if !executed {
                        self.executor.reset();
                    }
                    Err(error)
                }
            }
        }
    }
}
