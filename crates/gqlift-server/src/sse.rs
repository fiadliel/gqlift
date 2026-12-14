//! GraphQL-over-SSE distinct-connections POST policy.
//!
//! Framework adapters own framing, keep-alives, body limits, and cancellation.
//! Execution results and GraphQL request errors use `next`, followed by `complete`.
//! No replay, event IDs, GET, or single-connection reservation protocol is provided.

use http::{HeaderMap, StatusCode};

use crate::http::{MediaType, Response, accepted};

/// Validate SSE response negotiation and JSON POST content type before buffering.
///
/// # Errors
/// Returns HTTP 400 for duplicate Host headers, or 406 or 415 for unsupported media types.
pub fn for_post(headers: &HeaderMap) -> Result<(), Response> {
    crate::http::validate_host(headers)?;
    accept(headers)?;
    MediaType::Graphql.validate_post_content_type(headers)
}

/// Check whether Accept permits an SSE representation, including quality values.
/// # Errors
/// Returns HTTP 406 when event streams are excluded.
pub fn accept(headers: &HeaderMap) -> Result<(), Response> {
    if accepted(headers, ["text/event-stream"])?[0] == 0 {
        return Err(MediaType::Graphql.error(
            StatusCode::NOT_ACCEPTABLE,
            "not_acceptable",
            "Accept must allow text/event-stream.",
        ));
    }
    Ok(())
}

pub use crate::streaming::subscription_error;
