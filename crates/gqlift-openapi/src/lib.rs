//! Fixed-operation HTTP endpoint execution and registration-time `OpenAPI` 3.1/3.2 descriptions.
//!
//! Exposes precompiled `gqlift` operations as typed REST endpoints sharing the
//! same GraphQL resolvers, request context, loaders, and execution budgets.
//! HTTP routing and error mapping stay application-owned; this crate neither
//! mounts a router nor runs schema generation during request execution.
//!
//! # Core types
//!
//! - [`Endpoint`] and [`Binding`]: Validated route template, HTTP [`Method`],
//!   path/query/JSON-body variable bindings, optional root-field [`Projection`],
//!   declared [`Response`] outcomes, and conditional GET (`ETag` / `304`) policy.
//! - [`Document`], [`EndpointMetadata`], and [`OperationSchema`]: Compose
//!   self-contained `OpenAPI` 3.1/3.2 documents and JSON Schemas at startup or export
//!   time from the same [`Endpoint`] values used for execution.
//! - [`Variables`], [`Decoded`], [`EndpointOutput`], and [`ResponseOutput`]:
//!   Strict HTTP-to-variable binding, execution, and status/header selection.
//! - [`method_allows`]: Shared HTTP method-to-GraphQL operation kind policy.

mod binding;
mod conditional;
mod document;
mod execution;
mod location;
mod problem;
mod response;
mod schema;

use std::collections::BTreeMap;

pub use binding::{
    Binding, Decoded, Endpoint, INPUT_ERROR_CODES, InputDiagnostic, ObjectInput, ParameterPairs,
    Variables, argument_message, input_error_status,
};
pub use document::{Document, EndpointMetadata, SecurityRequirements};
pub use execution::{EndpointOutput, StreamError};
pub use gqlift::contract::{
    EncodedEndpoint, ExecutionError, Projection, ScalarContract, TextEncoding, TextRepresentation,
};
pub use gqlift_http_contract::{
    Branch, Error as ContractError, Method, OperationKind, Response, ResponseBody, StreamFormat,
};
pub use problem::{
    DEFAULT_ERROR_STATUSES, EndpointErrorDetails, EndpointErrorFormat, EndpointErrorPolicy,
    EndpointPolicyError, EndpointProblem, STREAM_ERROR_STATUSES, reason as status_reason,
};
pub use response::ResponseOutput;
pub use schema::OperationSchema;
use serde_json::Value;
use snafu::Snafu;

/// Convert a runtime GraphQL operation kind to the shared HTTP contract kind.
#[must_use]
pub const fn operation_kind(kind: gqlift::operation::Kind) -> OperationKind {
    match kind {
        gqlift::operation::Kind::Query => OperationKind::Query,
        gqlift::operation::Kind::Mutation => OperationKind::Mutation,
        gqlift::operation::Kind::Subscription => OperationKind::Subscription,
    }
}

/// Whether this HTTP method can execute the given GraphQL operation kind.
///
/// GET permits queries, POST permits queries and mutations, and PUT, PATCH,
/// and DELETE permit mutations. Subscriptions require a streaming transport.
/// Applications must implement the replacement, partial-update, deletion,
/// and idempotency semantics promised by their selected method.
#[must_use]
pub const fn method_allows(method: Method, kind: gqlift::operation::Kind) -> bool {
    method.allows(operation_kind(kind))
}

/// A contract cannot be represented using the supplied scalar descriptions.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum Error {
    /// A shared HTTP contract rule (method, status, body, header, or path template) was violated.
    #[snafu(transparent)]
    Contract {
        /// Shared HTTP contract diagnostic.
        source: ContractError,
    },
    /// Additional metadata attempts to replace a response owned by the endpoint.
    #[snafu(display("endpoint_response_override: {status}"))]
    ResponseOverride {
        /// Conflicting response key.
        status: String,
    },
    /// Several outcomes were declared and none was selected.
    #[snafu(display("endpoint_response_selection: select one of the declared statuses"))]
    ResponseSelection,
    /// The selected HTTP outcome was not declared.
    #[snafu(display("endpoint_response_undeclared: {status}"))]
    UndeclaredResponse {
        /// Selected HTTP status.
        status: u16,
    },
    /// A declared required response header was omitted.
    #[snafu(display("endpoint_response_header: {status} requires {name}"))]
    MissingResponseHeader {
        /// Selected HTTP status.
        status: u16,
        /// Missing header name.
        name: String,
    },
    /// An endpoint referenced an error code not registered in the error policy.
    #[snafu(display("endpoint_error_code: unknown resolver error code {code:?}"))]
    UnknownErrorCode {
        /// Unregistered resolver error code.
        code: String,
    },
    /// Branch responses require a non-null union or interface root projection.
    #[snafu(display(
        "endpoint_branch: branch responses require a non-null union or interface root projection"
    ))]
    BranchRequiresProjection,
    /// A branch mapping named a concrete type not selected by the projected field.
    #[snafu(display("endpoint_branch: unknown concrete type {type_name:?}"))]
    UnknownBranch {
        /// Unknown GraphQL concrete object type name.
        type_name: String,
    },
    /// A concrete member of the projected union or interface has no branch mapping.
    #[snafu(display("endpoint_branch: missing branch mapping for concrete type {type_name:?}"))]
    MissingBranch {
        /// Unmapped GraphQL concrete object type name.
        type_name: String,
    },
    /// Explicit status selection cannot override branch-driven response selection.
    #[snafu(display(
        "endpoint_branch_selection: branch responses select their HTTP status automatically"
    ))]
    BranchResponseSelection,
    /// Branch response selection expected a resolved concrete type name from execution.
    #[snafu(display(
        "endpoint_branch_selection: missing resolved concrete type name for branch response"
    ))]
    MissingBranchTypename,
    /// An `on_null` response requires a nullable root projection.
    #[snafu(display("endpoint_on_null: on_null requires a nullable root projection"))]
    OnNullRequiresNullableProjection,
    /// An `OpenAPI` schema, binding, or document diagnostic.
    #[snafu(display("{message}"))]
    Description {
        /// Retained diagnostic.
        message: String,
    },
}

impl Error {
    pub(crate) fn message(message: String) -> Self {
        Self::Description { message }
    }
}

/// Explicit non-null scalar wire descriptions, evaluated at registration time.
#[derive(Default)]
struct ScalarSchemas(BTreeMap<String, (Value, Value)>);

impl ScalarSchemas {
    // Validate and cache generated scalar descriptions. Reject duplicate names,
    // non-schemas, and references outside these self-contained fragments.
    fn insert(
        &mut self,
        name: impl Into<String>,
        mut input: Value,
        mut output: Value,
    ) -> Result<(), Error> {
        let name = name.into();
        if self.0.contains_key(&name) {
            return Err(Error::message(format!("Duplicate scalar schema: {name}")));
        }
        for schema in [&mut input, &mut output] {
            let mut valid = schema.is_object() || schema.is_boolean();
            schema::visit_schema(schema, &mut |object| {
                valid &= !object.contains_key("$ref") && !object.contains_key("$dynamicRef");
            });
            if !valid {
                return Err(Error::message(format!(
                    "Scalar {name} requires self-contained JSON Schemas"
                )));
            }
        }
        self.0.insert(name, (input, output));
        Ok(())
    }

    fn generated(descriptions: &[gqlift::contract::Scalar]) -> Result<Self, Error> {
        let mut schemas = Self::default();
        for scalar in descriptions {
            schemas.insert(scalar.name, (scalar.json_input)(), (scalar.json_output)())?;
        }
        Ok(schemas)
    }
}
