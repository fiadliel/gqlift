//! HTTP extraction and documentation share the validated endpoint bindings.

use gqlift::input::InputError;
use gqlift_openapi::{Binding, Document, Endpoint, Method};
use serde_json::{Value, json};

use super::{Api, AtomicUsize, ResolverContext, block_on, openapi, schema};

fn endpoint() -> Endpoint<schema::operations::transport::Op> {
    schema::operations::transport::endpoints::people().unwrap()
}

fn diagnostic(error: &InputError, code: &str, path: &Value) {
    assert_eq!(error.code(), code);
    assert_eq!(&serde_json::to_value(error.path()).unwrap(), path);
}

#[path = "http_bindings/body.rs"]
mod body;
#[path = "http_bindings/execution.rs"]
mod execution;
#[path = "http_bindings/headers.rs"]
mod headers;
#[path = "http_bindings/parameters.rs"]
mod parameters;
#[path = "http_bindings/registration.rs"]
mod registration;
