//! Execute the REST guide's published build configuration, routes, and resolvers.

#![allow(
    dead_code,
    reason = "The listener is compiled but tests call the router directly."
)]

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use futures::StreamExt;
use serde_json::{Value, json};
use tower::ServiceExt;

include!(concat!(env!("OUT_DIR"), "/rest-server.rs"));

#[path = "support/generated.rs"]
mod generated;

mod published_build {
    include!(concat!(env!("OUT_DIR"), "/rest-build.rs"));

    #[test]
    fn generates_the_schema_used_by_the_server() {
        main();
        let generated =
            std::fs::read_to_string(concat!(env!("OUT_DIR"), "/rest-checked-schema.rs")).unwrap();
        assert_eq!(
            generated.replace("rest-checked-schema.rs.parts", "rest-schema.rs.parts"),
            include_str!(concat!(env!("OUT_DIR"), "/rest-schema.rs")),
            "The test schema must use the published build configuration.",
        );
        super::generated::assert_same_parts("rest");
    }
}

mod security {
    mod schema {
        gqlift::include_schema!("security.rs");
    }

    include!(concat!(env!("OUT_DIR"), "/security-guide.rs"));

    #[test]
    fn aliased_field_permission_sets_the_route_scope() {
        let doc = document().unwrap().into_json().unwrap();
        assert_eq!(
            doc["paths"]["/people"]["get"]["security"],
            json!([{"oauth": ["people:read"]}])
        );
    }
}

mod reference {
    include!(concat!(env!("OUT_DIR"), "/openapi-registration.rs"));
}

#[test]
fn startup_reports_display_messages_instead_of_debug_variants() {
    use snafu::ResultExt;

    #[snafu::report]
    fn fail(error: Box<dyn std::error::Error>) -> Result<(), snafu::WhateverLocal> {
        Err(error).whatever_context("Could not start the API")
    }

    for (error, message, variant) in [
        (
            Box::new(gqlift_server::Error::DynamicDisabled) as Box<dyn std::error::Error>,
            "Runtime documents require the `interpreter` Cargo feature",
            "DynamicDisabled",
        ),
        (
            Box::new(gqlift_axum::EndpointRegistrationError::ResponseHandler)
                as Box<dyn std::error::Error>,
            "EndpointHandler requires an automatic response",
            "ResponseHandler",
        ),
    ] {
        let report = format!("{:?}", fail(error));
        assert!(report.contains(message), "{report}");
        assert!(!report.contains(variant), "{report}");
    }
}

async fn json_response(router: Router, request: Request<Body>, status: StatusCode) -> Value {
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), status);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn get(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).unwrap()
}

fn patch(body: &str) -> Request<Body> {
    Request::patch("/people/1")
        .header("content-type", "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

#[tokio::test]
async fn reads_updates_and_projects_the_person() {
    let router = rest_routes(Arc::new(Api::default())).unwrap();
    assert_eq!(
        json_response(router.clone(), get("/people/1"), StatusCode::OK).await,
        json!({"id": "1", "name": "Ada"}),
    );
    let updated = json!({"id": "1", "name": "Grace"});
    assert_eq!(
        json_response(router.clone(), patch(r#"{"name":"Grace"}"#), StatusCode::OK).await,
        updated,
    );
    assert_eq!(
        json_response(router.clone(), get("/people/1"), StatusCode::OK).await,
        updated,
    );
    assert_eq!(
        json_response(router, get("/people/missing"), StatusCode::OK).await,
        Value::Null,
    );
}

#[tokio::test]
async fn serves_the_document_with_the_mounted_methods_and_bindings() {
    let router = rest_routes(Arc::new(Api::default())).unwrap();
    let document = json_response(router.clone(), get("/openapi.json"), StatusCode::OK).await;
    assert_eq!(document["openapi"], "3.2.0");
    assert_eq!(
        document["paths"]["/people/{id}"]["get"]["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["200", "400", "422", "500", "504"]
    );
    assert_eq!(
        document["paths"]["/people/{id}"]["patch"]["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["200", "400", "413", "415", "422", "500", "504"]
    );
    assert_eq!(document["info"]["title"], "People API");
    let path = &document["paths"]["/people/{id}"];
    assert_eq!(path["get"]["operationId"], "GetPerson");
    assert_eq!(path["patch"]["operationId"], "PatchPerson");
    for method in ["get", "patch"] {
        assert!(
            path[method]["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .any(|parameter| {
                    parameter["name"] == "id"
                        && parameter["in"] == "path"
                        && parameter["required"] == true
                })
        );
    }
    assert!(path["get"].get("requestBody").is_none());
    assert!(path["patch"]["requestBody"]["content"]["application/json"].is_object());
    assert!(
        document["paths"]["/people/{id}/events"]["get"]["responses"]["200"]["content"]
            ["text/event-stream"]["itemSchema"]
            .is_object()
    );

    let response = router
        .oneshot(Request::post("/people/1").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    let allow = response.headers()["allow"].to_str().unwrap();
    for method in ["GET", "HEAD", "PATCH"] {
        assert!(allow.split(',').any(|allowed| allowed.trim() == method));
    }
}

#[tokio::test]
async fn rejects_invalid_patch_bodies_with_problem_details() {
    let router = rest_routes(Arc::new(Api::default())).unwrap();
    for (body, expected) in [
        ("{}", StatusCode::UNPROCESSABLE_ENTITY),
        (
            r#"{"name":"Grace","extra":true}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let response = router.clone().oneshot(patch(body)).await.unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(
            response.headers()["content-type"],
            "application/problem+json"
        );
        let problem: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(problem["status"], expected.as_u16());
    }
    assert_eq!(
        json_response(router, get("/people/1"), StatusCode::OK).await,
        json!({"id": "1", "name": "Ada"}),
    );
}

#[tokio::test]
async fn streams_the_projected_update_from_the_patch_route() {
    let router = rest_routes(Arc::new(Api::default())).unwrap();
    let response = router
        .clone()
        .oneshot(
            Request::get("/people/1/events")
                .header("accept", "text/event-stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");

    json_response(router, patch(r#"{"name":"Grace"}"#), StatusCode::OK).await;
    let mut body = response.into_body().into_data_stream();
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\n\n") {
            bytes.extend_from_slice(&body.next().await.unwrap().unwrap());
        }
        String::from_utf8(bytes).unwrap()
    })
    .await
    .unwrap();
    assert_eq!(
        event,
        "event: next\ndata: {\"id\":\"1\",\"name\":\"Grace\"}\n\n"
    );
}

#[tokio::test]
async fn reference_registration_serves_the_endpoint_and_document() {
    async fn person(
        Extension(endpoint): Extension<Arc<Endpoint<schema::operations::get_person::Op>>>,
        request: EndpointRequest,
    ) -> impl IntoResponse {
        request
            .execute(&endpoint, &Api::default(), &ResolverContext::new((), ()))
            .await
    }

    let router = reference::register(
        schema::operations::get_person::endpoints::by_id().unwrap(),
        person,
        RouteOptions::default(),
    )
    .unwrap();
    assert_eq!(
        json_response(router.clone(), get("/people/1"), StatusCode::OK).await,
        json!({"id": "1", "name": "Ada"}),
    );
    let document = json_response(router, get("/openapi.json"), StatusCode::OK).await;
    assert_eq!(document["openapi"], "3.1.0");
    assert_eq!(
        document["paths"]["/people/{id}"]["get"]["operationId"],
        "ListPeople"
    );
}
