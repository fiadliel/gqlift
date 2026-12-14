//! Custom parameter capabilities are explicit and reuse the scalar parser.
use std::{
    borrow::Cow,
    sync::atomic::{AtomicUsize, Ordering},
};

use gqlift::{
    contract::{ScalarContract, TextEncoding, TextRepresentation},
    scalar::{Error, Scalar, Value},
};
use gqlift_openapi::{Binding, Document, Endpoint, Method};
use serde_json::json;

use super::openapi;

static PARSES: AtomicUsize = AtomicUsize::new(0);
static EXECUTION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Nonempty text codec with a transport-neutral text representation.
pub struct Codec;
impl Scalar for Codec {
    type Value<'a> = Cow<'a, str>;
    fn parse(value: Value<'_>) -> Result<Self::Value<'_>, Error> {
        PARSES.fetch_add(1, Ordering::Relaxed);
        match value {
            Value::String(value) if !value.is_empty() => Ok(value),
            _ => Err(Error::Null),
        }
    }
    fn serialize(value: Self::Value<'_>) -> Result<Value<'_>, Error> {
        if value == "cannot_encode" {
            Err(Error::Null)
        } else {
            Ok(Value::String(value))
        }
    }
    fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a> {
        Cow::Borrowed(value.as_ref())
    }
}
impl ScalarContract for Codec {
    fn json_input() -> serde_json::Value {
        json!({"type":"string", "minLength":1})
    }
    fn json_output() -> serde_json::Value {
        Self::json_input()
    }
    fn text() -> Option<TextRepresentation> {
        Some(TextRepresentation {
            schema: Self::json_input(),
            encoding: TextEncoding::String,
        })
    }
}
mod schema {
    gqlift::include_schema!("scalar-contract.rs");
}

#[test]
fn custom_parameter_capabilities_reuse_validation_once() {
    use schema::operations::{token, tokens};
    let _lock = EXECUTION_LOCK.lock().unwrap();
    let endpoint = Endpoint::<token::Op>::new(
        "/token",
        &[Binding::Query {
            variable: "value",
            name: "token",
        }],
    )
    .unwrap();
    let query = [("token", "007")];
    let variables = endpoint.bind(&[], &query, None).unwrap();
    PARSES.store(0, Ordering::Relaxed);
    variables.decode().unwrap();
    assert_eq!(PARSES.load(Ordering::Relaxed), 1);
    let query = [("token", "")];
    let variables = endpoint.bind(&[], &query, None).unwrap();
    assert!(variables.decode().is_err());
    // Ordinary JSON/GraphQL input retains its original accepted wire kind.
    token::decode(&json!({"value":"007"})).unwrap();
    assert!(token::decode(&json!({"value":7})).is_err());
    let document = openapi::document("Scalar", Method::Get, "Token", &endpoint);
    assert_eq!(
        document["paths"]["/token"]["get"]["parameters"][0]["schema"],
        json!({"$ref":"#/components/schemas/Token"})
    );
    assert_eq!(
        document["components"]["schemas"]["Token"],
        Codec::json_input()
    );

    let endpoint = Endpoint::<token::Op>::new(
        "/{token}",
        &[Binding::Path {
            variable: "value",
            name: "token",
        }],
    )
    .unwrap();
    let mut document = Document::new("Scalar", "1");
    document
        .route(
            Method::Get,
            "Token",
            &endpoint,
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    // The referenced scalar already requires nonempty text; no sibling is needed.
    assert_eq!(
        document.into_json().unwrap()["paths"]["/{token}"]["get"]["parameters"][0]["schema"],
        json!({"$ref":"#/components/schemas/Token"})
    );

    let endpoint = Endpoint::<tokens::Op>::new(
        "/tokens",
        &[Binding::Query {
            variable: "values",
            name: "token",
        }],
    )
    .unwrap();
    let query = [("token", "a"), ("token", "b")];
    let variables = endpoint.bind(&[], &query, None).unwrap();
    PARSES.store(0, Ordering::Relaxed);
    variables.decode().unwrap();
    assert_eq!(PARSES.load(Ordering::Relaxed), 2);
}

#[test]
fn numeric_parameter_capability_uses_existing_bounds() {
    use super::{
        openapi,
        schema::operations::{endpoint_lists, transport as op},
    };
    for binding in [
        Binding::Path {
            variable: "score",
            name: "score",
        },
        Binding::Query {
            variable: "score",
            name: "score",
        },
    ] {
        let path_binding = matches!(binding, Binding::Path { .. });
        let endpoint =
            Endpoint::<op::Op>::new(if path_binding { "/{score}" } else { "/score" }, &[binding])
                .unwrap();
        let body = json!({"id":"1"});
        for (text, accepted) in [
            ("1", true),
            ("10", true),
            ("0", false),
            ("11", false),
            ("1.5", false),
        ] {
            let pairs = [("score", text)];
            let (path, query) = if path_binding {
                (&pairs[..], &[][..])
            } else {
                (&[][..], &pairs[..])
            };
            let variables = endpoint.bind(path, query, Some(&body)).unwrap();
            assert_eq!(variables.decode().is_ok(), accepted, "{text}");
        }
        let document = openapi::document("Numeric", Method::Post, "Numeric", &endpoint);
        let route = if path_binding { "/{score}" } else { "/score" };
        assert_eq!(
            document["paths"][route]["post"]["parameters"][0]["schema"],
            json!({"$ref":"#/components/schemas/Score"})
        );
        assert_eq!(
            document["components"]["schemas"]["Score"],
            json!({"type":"integer","minimum":1,"maximum":10})
        );
    }
    assert!(
        Endpoint::<endpoint_lists::Op>::new(
            "/json",
            &[Binding::Query {
                variable: "json",
                name: "json"
            }]
        )
        .is_err()
    );
}

#[test]
fn endpoint_scalar_failure_retains_diagnostics_and_restores_output() {
    struct Api;
    impl schema::Schema for Api {
        type Request = ();
        type Loaders = ();
    }
    impl schema::objects::query::Resolvers for Api {
        async fn resolve_count(
            &self,
            _: schema::objects::query::context::Count<'_, Self>,
        ) -> gqlift::Result<i32> {
            Ok(1)
        }
        async fn resolve_token<'a>(
            &'a self,
            cx: schema::objects::query::context::Token<'a, Self>,
        ) -> gqlift::Result<Cow<'a, str>> {
            Ok(Cow::Borrowed(cx.args.value.as_ref()))
        }
        async fn resolve_tokens<'a>(
            &'a self,
            cx: schema::objects::query::context::Tokens<'a, Self>,
        ) -> gqlift::Result<Vec<Cow<'a, str>>> {
            Ok(cx
                .args
                .values
                .iter()
                .map(|value| Cow::Borrowed(value.as_ref()))
                .collect())
        }
    }
    let _lock = EXECUTION_LOCK.lock().unwrap();
    let endpoint = Endpoint::<schema::operations::token::Op>::new("/token", &[]).unwrap();
    let context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    let mut output = b"prefix:".to_vec();
    let error = futures::executor::block_on(
        endpoint
            .run_into(&Api, &context, &mut output)
            .body(&json!({"value": "cannot_encode"}))
            .call(),
    )
    .unwrap_err();
    std::assert_matches!(
        &error,
        gqlift_openapi::ExecutionError::Fields { errors }
            if errors[0].error.code() == Some("scalar_null"),
        "{error:?}"
    );
    assert_eq!(output, b"prefix:");
    futures::executor::block_on(
        endpoint
            .run_into(&Api, &context, &mut output)
            .body(&json!({"value": "works"}))
            .call(),
    )
    .unwrap();
    assert_eq!(output, br#"prefix:{"token":"works"}"#);
}
