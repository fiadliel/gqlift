//! Register one endpoint when a test only needs its exported document.

use gqlift::contract::OperationType;
use gqlift_openapi::{Document, Endpoint, EndpointMetadata, Method};

pub fn document<O: OperationType>(
    title: &str,
    method: Method,
    id: &str,
    endpoint: &Endpoint<O>,
) -> serde_json::Value {
    let mut document = Document::new(title, "1");
    document
        .route(method, id, endpoint, EndpointMetadata::default())
        .unwrap();
    document.into_json().unwrap()
}
