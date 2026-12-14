//! Shared HTTP endpoint declarations and validation for `gqlift-build` and `gqlift-openapi`.
//!
//! Centralizes the HTTP contract grammar and validation rules so build-time
//! endpoint declarations and runtime `OpenAPI`/HTTP registration enforce the
//! exact same constraints without duplicating logic:
//!
//! - [`Method`]: Supported fixed-endpoint HTTP methods (`GET`, `POST`, `PUT`,
//!   `PATCH`, `DELETE`), their `OpenAPI` keys, and query/mutation allowance.
//! - [`binding::resolve`] infers and validates [`Source`] bindings for path, query, header and body inputs.
//! - [`placeholders`]: Absolute route path-template grammar and `{name}`
//!   extraction.
//! - [`Response`] and [`ResponseBody`]: Declared HTTP status/body outcomes,
//!   headers, and examples, validated by [`validate_responses`] and
//!   [`validate_response_policy`].
//! - [`validate_headers`] and [`vary_fields`]: `OpenAPI` header-object and
//!   `Vary` field-name validation.

pub mod binding;

mod branch;
mod error;
mod headers;
mod method;
mod request;
mod response;

pub use branch::{Branch, validate_branches};
pub use error::{Error, ErrorDetail};
pub use headers::{HeaderLocation, validate_bound_headers, validate_headers, vary_fields};
pub use method::{
    Method, OperationKind, check_declared_method, validate_method, validate_subscription_method,
};
pub use request::{Source, placeholders, validate_body_bindings, validate_path_bindings};
pub use response::{
    Response, ResponseBody, StreamFormat, validate_response_policy, validate_responses,
    validate_streaming,
};

#[cfg(test)]
mod tests;
