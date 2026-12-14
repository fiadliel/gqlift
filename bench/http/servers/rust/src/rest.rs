//! A fixed REST operation and an idiomatic Axum handler over the same backend.

use std::{borrow::Cow, collections::HashMap, convert::Infallible, sync::Arc};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State, rejection::JsonRejection},
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
    routing::get,
};
use gqlift::{ResolverContext, ResolverError};
use gqlift_axum::{
    EndpointErrorPolicy, EndpointHandler, EndpointProblem, EndpointRouter, RouteOptions,
};
use gqlift_openapi::Document;
use serde::{Deserialize, Serialize};

mod schema {
    gqlift::include_schema!("rest_schema.rs");
}
use schema::objects::{person, query};

struct Person {
    id: String,
    name: String,
    active: bool,
    note: Option<String>,
}

#[derive(Clone)]
struct Api {
    people: Arc<HashMap<String, Arc<Person>>>,
}
impl Api {
    fn new() -> Self {
        let people = [
            (
                "1",
                "Ada",
                true,
                Some("Quotes: \"hello\"; newline:\n; Unicode: λ"),
            ),
            ("2", "Grace", false, None),
        ]
        .into_iter()
        .map(|(id, name, active, note)| {
            (
                id.to_owned(),
                Arc::new(Person {
                    id: id.into(),
                    name: name.into(),
                    active,
                    note: note.map(str::to_owned),
                }),
            )
        })
        .collect();
        Self {
            people: Arc::new(people),
        }
    }

    // Both HTTP implementations call this exact lookup, including Arc cloning.
    fn person(&self, id: &str) -> gqlift::Result<Arc<Person>> {
        self.people
            .get(id)
            .cloned()
            .ok_or_else(|| ResolverError::new("Person not found", "person_not_found"))
    }
}

fn greeting(prefix: &str, person: &Person) -> String {
    format!("{prefix}, {}!", person.name)
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
    type ModelPerson = Arc<Person>;
}
impl query::Resolvers for Api {
    async fn resolve_person<'a>(
        &'a self,
        cx: query::context::Person<'a, Self>,
    ) -> gqlift::Result<Arc<Person>> {
        self.person(cx.args.id)
    }
}
impl person::Resolvers for Api {
    async fn resolve_id<'a>(
        &'a self,
        cx: person::context::Id<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Borrowed(&cx.parent.id))
    }
    async fn resolve_name<'a>(
        &'a self,
        cx: person::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Borrowed(&cx.parent.name))
    }
    async fn resolve_active<'a>(
        &'a self,
        cx: person::context::Active<'a, Self>,
    ) -> gqlift::Result<bool> {
        Ok(cx.parent.active)
    }
    async fn resolve_greeting<'a>(
        &'a self,
        cx: person::context::Greeting<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Owned(greeting(cx.args.prefix, cx.parent)))
    }
    async fn resolve_note<'a>(
        &'a self,
        cx: person::context::Note<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        Ok(cx.parent.note.as_deref().map(Cow::Borrowed))
    }
}

fn default_prefix() -> String {
    "Hello".into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Parameters {
    #[serde(default = "default_prefix")]
    prefix: String,
}

#[derive(Serialize)]
struct PersonOutput<'a> {
    id: &'a str,
    name: &'a str,
    active: bool,
    greeting: String,
    note: Option<&'a str>,
}

fn direct_response(api: &Api, id: &str, prefix: &str) -> Response {
    match api.person(id) {
        Ok(person) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(PersonOutput {
                id: &person.id,
                name: &person.name,
                active: person.active,
                greeting: greeting(prefix, &person),
                note: person.note.as_deref(),
            }),
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn direct_get(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(parameters): Query<Parameters>,
) -> Response {
    direct_response(&api, &id, &parameters.prefix)
}

async fn direct_post(
    State(api): State<Api>,
    Path(id): Path<String>,
    body: Result<Json<Parameters>, JsonRejection>,
) -> Response {
    match body {
        Ok(Json(parameters)) => direct_response(&api, &id, &parameters.prefix),
        Err(error) => {
            let status = match error.status() {
                StatusCode::UNSUPPORTED_MEDIA_TYPE => StatusCode::UNSUPPORTED_MEDIA_TYPE,
                StatusCode::PAYLOAD_TOO_LARGE => StatusCode::PAYLOAD_TOO_LARGE,
                _ => StatusCode::BAD_REQUEST,
            };
            status.into_response()
        }
    }
}

fn router(mode: &str) -> Result<Router, Box<dyn std::error::Error>> {
    let api = Api::new();
    let router = match mode {
        "axum" => Router::new()
            .route("/people/{id}", get(direct_get).post(direct_post))
            .with_state(api),
        "gqlift" => {
            let not_found = EndpointProblem::builder()
                .status(StatusCode::NOT_FOUND)
                .type_uri("https://example.invalid/problems/person-not-found")
                .title("Person not found")
                .build()?;
            let errors = EndpointErrorPolicy::builder()
                .resolver_error("person_not_found", not_found)
                .build()?;
            let handler = EndpointHandler::new(
                |api: &Api| api,
                |_: &Api, _: &Parts| Ok::<_, Infallible>(ResolverContext::<(), ()>::default()),
            );
            let mut endpoints = EndpointRouter::builder()
                .document(Document::new("REST benchmark", "1"))
                .options(RouteOptions::builder().endpoint_errors(errors).build())
                .build()?;
            endpoints
                .route_with(schema::operations::get_person::endpoints::get()?, &handler)
                .id("GetPerson")
                .call()?;
            endpoints
                .route_with(schema::operations::get_person::endpoints::post()?, &handler)
                .id("PostPerson")
                .call()?;
            endpoints.into_router()?.with_state(api)
        }
        _ => return Err("GQLIFT_REST_MODE must be gqlift or axum".into()),
    };
    Ok(router.layer(DefaultBodyLimit::max(2 * 1024 * 1024)))
}

/// Serve one REST implementation on the same HTTP/1 and Tokio runtime settings.
///
/// # Errors
/// Returns an error if configuration, listener binding, or HTTP serving fails.
pub async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let mode = std::env::var("GQLIFT_REST_MODE").unwrap_or_else(|_| "gqlift".into());
    let address = std::env::var("GQLIFT_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    println!("REST {mode}: http://{}/people/1", listener.local_addr()?);
    axum::serve(listener, router(&mode)?)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;

    async fn call(
        mode: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path);
        let body = if let Some(body) = body {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        } else {
            Body::empty()
        };
        let response = router(mode)
            .unwrap()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn rest_successes_match_for_inputs_defaults_and_nullable_values() {
        for mode in ["gqlift", "axum"] {
            for method in ["GET", "POST"] {
                let (path, body) = if method == "GET" {
                    ("/people/1?prefix=Hi%20there", None)
                } else {
                    ("/people/1", Some(json!({"prefix":"Hi there"})))
                };
                let (status, response) = call(mode, method, path, body).await;
                assert_eq!(status, StatusCode::OK, "{mode} {method}: {response}");
                assert_eq!(
                    response,
                    json!({"id":"1","name":"Ada","active":true,
                    "greeting":"Hi there, Ada!","note":"Quotes: \"hello\"; newline:\n; Unicode: λ"})
                );
                let body = (method == "POST").then(|| json!({}));
                let (status, response) = call(mode, method, "/people/2", body).await;
                assert_eq!(status, StatusCode::OK);
                assert_eq!(
                    response,
                    json!({"id":"2","name":"Grace","active":false,
                    "greeting":"Hello, Grace!","note":null})
                );
                assert_eq!(
                    call(
                        mode,
                        method,
                        "/people/missing",
                        (method == "POST").then(|| json!({}))
                    )
                    .await
                    .0,
                    StatusCode::NOT_FOUND
                );
            }
        }
    }

    #[tokio::test]
    async fn rest_rejects_unknown_and_duplicate_inputs_and_publishes_the_contract() {
        for (mode, expected_status) in [
            ("gqlift", StatusCode::UNPROCESSABLE_ENTITY),
            ("axum", StatusCode::BAD_REQUEST),
        ] {
            for path in ["/people/1?unknown=x", "/people/1?prefix=a&prefix=b"] {
                assert_eq!(call(mode, "GET", path, None).await.0, expected_status);
            }
            for body in [json!({"unknown":"x"}), json!({"prefix":null})] {
                assert_eq!(
                    call(mode, "POST", "/people/1", Some(body)).await.0,
                    expected_status
                );
            }
        }
        let (status, document) = call("gqlift", "GET", "/openapi.json", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            document["paths"]["/people/{id}"]["get"]["operationId"],
            "GetPerson"
        );
        assert_eq!(
            document["paths"]["/people/{id}"]["post"]["operationId"],
            "PostPerson"
        );
    }
}
