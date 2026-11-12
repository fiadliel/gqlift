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
use output::CompletionStatus;
pub use serde_json;

pub use crate::context::{
    BorrowedResolverContext as ResolverContext, ExecutionContext, IntoResolverContext,
};
use crate::{FieldError, ResolverError, Response, ResponseOutcome};

pub trait Completed<'a> {
    fn encode_data(&self, output: &mut output::Buffer<'_>) -> Result<(), output::Aborted>;
    /// Collect field errors and report whether null reaches the response root.
    fn take_errors(
        &mut self,
        errors: &mut Vec<FieldError>,
        on_error: crate::execution::ErrorBehavior,
    ) -> CompletionStatus;
}

/// Build a response after completion was performed during serial execution.
pub fn completed<D>(data: D, errors: Vec<FieldError>, status: CompletionStatus) -> Response<D> {
    Response {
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
pub fn complete<'a, D: Completed<'a>>(
    mut data: D,
    on_error: crate::execution::ErrorBehavior,
) -> Response<D> {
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
pub fn introspection_disabled<D>() -> Response<D> {
    Response {
        vary: crate::Vary::new(),
        cache_policy: crate::CachePolicy::Unspecified,
        outcome: ResponseOutcome::Rejected(introspection_disabled_error()),
    }
}

/// Reject an operation during application context construction.
#[must_use]
#[cfg(feature = "operation-directives")]
pub fn context_rejected<D>(error: ResolverError) -> Response<D> {
    Response {
        vary: crate::Vary::new(),
        cache_policy: crate::CachePolicy::NoStore,
        outcome: ResponseOutcome::Rejected(error),
    }
}

/// Reject a subscription passed to a single-response execution entry point.
#[must_use]
pub fn subscription_requires_stream<D>() -> Response<D> {
    Response {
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
pub fn aborted<D>(error: ResolverError) -> Response<D> {
    Response {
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
pub fn with_response_policy<D>(
    mut response: Response<D>,
    policy: &crate::ResponsePolicy,
    kind: crate::operation::Kind,
) -> Response<D> {
    response.vary = policy.vary_fields();
    response.cache_policy = if kind == crate::operation::Kind::Query {
        policy.cache()
    } else {
        crate::CachePolicy::NoStore
    };
    response
}
