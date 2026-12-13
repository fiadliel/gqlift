//! Runtime contracts for code emitted by `gqlift-build`.
//!
//! These contracts are experimental and evolve together with the generator.
//! Applications use the generated schema APIs instead of implementing them.

pub mod directives;
pub mod input;
pub mod introspection;
pub mod output;
pub mod selection;
pub mod subscription;

pub use bon;
pub use gqlift_loader::{Serve, drive, drive_with, rows, rows_unpin};
#[doc(hidden)]
pub use gqlift_macros::{error_at, member_ref, unknown_field};
use output::CompletionStatus;
pub use serde_json;

pub use crate::context::ExecutionContext;
use crate::{
    BorrowedResolverContext, FieldError, ResolverError, Response, ResponseOutcome,
    execution::ExecutionBudget,
};

/// Response columns produced by generated execution. Generic response helpers
/// can use this bound without depending on the generated column layout.
pub trait Completed<'a> {
    #[doc(hidden)]
    fn encode_data(&self, output: &mut output::Buffer<'_>) -> Result<(), output::Aborted>;
    /// Collect field errors and report whether null reaches the response root.
    #[doc(hidden)]
    fn take_errors(
        &mut self,
        errors: &mut Vec<FieldError>,
        on_error: crate::execution::ErrorBehavior,
    ) -> CompletionStatus;
}

/// Construct registered operation work on first poll and retain its encoding budget.
pub fn drive_operation<'a, C, L, D, F>(
    context: BorrowedResolverContext<'a, C, L>,
    build: impl FnOnce() -> F + Send + 'a,
) -> impl Future<Output = Response<'a, D>> + Send + 'a
where
    C: Sync + 'a,
    L: Serve<C> + 'a,
    D: 'a,
    F: Future<Output = Response<'a, D>> + Send + 'a,
{
    // Forward the closure directly. Wrapping it here repeats the full operation
    // future type in the driver's debug information for wide selections.
    let work = drive_with(build, context.loaders, context.request);
    retain_budget(context.options.budget, work)
}

/// Bind the budget outside the execution future so even early rejection and
/// cancellation responses retain the same encoding limit.
pub fn retain_budget<'a, D>(
    budget: Option<&'a ExecutionBudget>,
    work: impl Future<Output = Response<'a, D>>,
) -> impl Future<Output = Response<'a, D>> {
    // Map the completed value without another async frame around wide operations.
    output::map(work, move |mut response| {
        response.budget = response.budget.or(budget);
        response
    })
}

/// Build a response after completion was performed during serial execution.
pub fn completed<'b, D>(
    data: D,
    errors: Vec<FieldError>,
    status: CompletionStatus,
) -> Response<'b, D> {
    Response {
        budget: None,
        vary: crate::Vary::new(),
        cache_policy: crate::CachePolicy::Unspecified,
        outcome: ResponseOutcome::Completed {
            data,
            root_null: status.propagates_null(),
            errors,
        },
    }
}

/// Complete response columns with the error behavior selected for this execution.
pub fn complete<'b, 'a, D: Completed<'a>>(
    mut data: D,
    on_error: crate::execution::ErrorBehavior,
) -> Response<'b, D> {
    let mut errors = Vec::new();
    let status = data.take_errors(&mut errors, on_error);
    completed(data, errors, status)
}

/// The shared public failure when schema introspection is disabled.
#[must_use]
pub fn introspection_disabled_error() -> ResolverError {
    ResolverError::new(
        "Schema introspection is disabled for this request.",
        "introspection_disabled",
    )
}

/// Reject an operation before constructing resolver work or completed data.
#[must_use]
pub fn introspection_disabled<'b, D>() -> Response<'b, D> {
    Response {
        budget: None,
        vary: crate::Vary::new(),
        cache_policy: crate::CachePolicy::Unspecified,
        outcome: ResponseOutcome::Rejected(introspection_disabled_error()),
    }
}

/// Reject an operation during application context construction.
#[must_use]
#[cfg(feature = "operation-directives")]
pub fn context_rejected<'b, D>(error: ResolverError) -> Response<'b, D> {
    Response {
        budget: None,
        vary: crate::Vary::new(),
        cache_policy: crate::CachePolicy::NoStore,
        outcome: ResponseOutcome::Rejected(error),
    }
}

/// Reject a subscription passed to a single-response execution entry point.
#[must_use]
pub fn subscription_requires_stream<'b, D>() -> Response<'b, D> {
    Response {
        budget: None,
        vary: crate::Vary::new(),
        cache_policy: crate::CachePolicy::Unspecified,
        outcome: ResponseOutcome::Rejected(ResolverError::new(
            "Subscriptions require a streaming transport.",
            "subscription_requires_stream",
        )),
    }
}

/// Report an execution-wide abort without constructing completed query data.
#[must_use]
pub fn aborted<'b, D>(error: ResolverError) -> Response<'b, D> {
    Response {
        budget: None,
        vary: crate::Vary::new(),
        cache_policy: crate::CachePolicy::Unspecified,
        outcome: ResponseOutcome::Aborted(vec![crate::FieldError {
            error,
            path: Vec::new(),
            locations: Vec::new(),
        }]),
    }
}

/// Capture execution-owned constraints before returning borrowed response data.
#[must_use]
pub fn with_response_policy<'b, D>(
    mut response: Response<'b, D>,
    policy: &crate::ResponsePolicy,
    kind: crate::operation::Kind,
) -> Response<'b, D> {
    response.vary = policy.vary_fields();
    response.cache_policy = if kind == crate::operation::Kind::Query {
        policy.cache()
    } else {
        crate::CachePolicy::NoStore
    };
    response
}
