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

mod quickstart_build {
    include!(concat!(env!("OUT_DIR"), "/people-rest-build.rs"));

    #[test]
    fn generates_the_quickstart_schema() {
        main();
        super::generated::assert_same_schema(
            "people-rest",
            include_str!(concat!(env!("OUT_DIR"), "/people-rest-schema.rs")),
        );
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "The quickstart uses an in-memory resolver."
)]
mod quickstart {
    include!(concat!(env!("OUT_DIR"), "/people-rest-main.rs"));

    use super::{StatusCode, get, json, json_response, to_bytes};
    use tower::ServiceExt;

    #[tokio::test]
    async fn serves_only_the_lookup_and_its_contract() {
        let app = router().unwrap();
        assert_eq!(
            json_response(app.clone(), get("/people/1"), StatusCode::OK).await,
            json!({"id": "1", "name": "Ada"}),
        );
        let missing = app.clone().oneshot(get("/people/2")).await.unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert!(to_bytes(missing.into_body(), 1).await.unwrap().is_empty());
        let document = json_response(app.clone(), get("/openapi.json"), StatusCode::OK).await;
        assert_eq!(document["openapi"], "3.1.0");
        let lookup = &document["paths"]["/people/{id}"]["get"];
        assert_eq!(lookup["parameters"][0]["name"], "id");
        assert_eq!(lookup["parameters"][0]["required"], true);
        assert!(lookup["responses"]["200"].is_object());
        assert!(lookup["responses"]["404"].is_object());
        let graphql = app.oneshot(get("/graphql")).await.unwrap();
        assert_eq!(graphql.status(), StatusCode::NOT_FOUND);
    }
}

mod published_build {
    include!(concat!(env!("OUT_DIR"), "/rest-build.rs"));

    #[test]
    fn generates_the_schema_used_by_the_server() {
        main();
        super::generated::assert_same_schema(
            "rest",
            include_str!(concat!(env!("OUT_DIR"), "/rest-schema.rs")),
        );
    }
}

mod security {
    mod schema {
        gqlift::include_schema!("security.rs");
    }

    include!(concat!(env!("OUT_DIR"), "/security-guide.rs"));
    include!(concat!(env!("OUT_DIR"), "/inspect-metadata.rs"));

    #[test]
    fn inspect_schema_and_operation_metadata() {
        check_permission().unwrap();
        let mut fields = permission_fields().unwrap();
        fields.sort_unstable();
        assert_eq!(
            fields,
            ["Node.id", "Person.email", "Person.id", "Query.people"]
        );
        assert_eq!(
            conditional_fields(&schema::operations::list_people::CONTRACT),
            ["Person.email"]
        );
    }

    struct Person {
        id: String,
        email: Option<String>,
    }

    impl schema::objects::person::Resolvers for Api {
        schema::objects::person::fields!(id, email);
    }

    impl schema::objects::query::Resolvers for Api {
        fn resolve_people(
            &self,
            _: schema::objects::query::context::People<'_, Self>,
        ) -> impl Future<Output = gqlift::Result<Vec<schema::interfaces::Node<Self>>>> + Send
        {
            std::future::ready(Ok(vec![schema::interfaces::Node::Person(Person {
                id: "1".into(),
                email: Some("ada@example.com".into()),
            })]))
        }
    }

    async fn list_people(scopes: HashSet<String>, details: bool) -> serde_json::Value {
        use schema::operations::list_people;

        let mut storage = list_people::Storage::default();
        let context = gqlift::ResolverContext::new(scopes, ());
        let variables = json!({"details": details});
        let inputs = list_people::decode(&variables).unwrap();
        let response = list_people::execute(&Api, &context, &inputs, &mut storage).await;
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn interface_permissions_are_combined_only_by_the_application() {
        let metadata = directives::metadata().unwrap();
        assert_eq!(metadata.interface_fields("Person.id"), &["Node.id"]);
        assert_eq!(metadata.interface_fields("Person.email"), [] as [&str; 0]);
        assert_eq!(
            metadata
                .get("Person.id")
                .unwrap()
                .permission
                .unwrap()
                .resource,
            "people"
        );
        let required = scopes_for("Person.id").unwrap();
        assert_eq!(required, ["people:read", "ids:read"]);
        assert!(std::ptr::eq(required, scopes_for("Person.id").unwrap()));
    }

    #[tokio::test]
    async fn documented_scopes_cover_interface_and_optional_fields() {
        let doc = document().unwrap().into_json().unwrap();
        let security = &doc["paths"]["/people"]["get"]["security"];
        assert_eq!(
            security,
            &json!([{"oauth": ["email:read", "ids:read", "people:read"]}])
        );
        let mut scopes: HashSet<String> =
            serde_json::from_value(security[0]["oauth"].clone()).unwrap();
        let allowed = list_people(scopes.clone(), true).await;
        assert_eq!(
            allowed,
            json!({"data": {"results": [{"kind":"Person","id":"1","contact":"ada@example.com"}]}})
        );

        scopes.remove("email:read");
        let omitted = list_people(scopes.clone(), false).await;
        assert_eq!(
            omitted,
            json!({"data": {"results": [{"kind":"Person","id":"1"}]}})
        );
        let denied = list_people(scopes.clone(), true).await;
        assert_eq!(
            denied["errors"][0]["path"],
            json!(["results", 0, "contact"])
        );
        assert_eq!(denied["errors"][0]["extensions"]["code"], "forbidden");

        scopes.remove("ids:read");
        let denied = list_people(scopes, false).await;
        assert_eq!(denied["errors"][0]["path"], json!(["results", 0, "id"]));
        assert_eq!(denied["errors"][0]["extensions"]["code"], "forbidden");
    }

    #[test]
    fn scope_collection_visits_all_roots_and_nested_objects() {
        use gqlift::contract::{Field, Type, Variant};

        const FIELDS: &[Field] = &[
            Field::new(
                "first",
                "Query.people",
                Type::Nullable(&Type::List(&Type::Object(&Variant {
                    name: "Person",
                    fragment: None,
                    fields: &[
                        Field::new("kind", "Person.__typename", Type::Scalar("String")),
                        Field::new("id", "Person.id", Type::Scalar("ID")),
                    ],
                }))),
            ),
            Field::new(
                "second",
                "Query.people",
                Type::List(&Type::Object(&Variant {
                    name: "Person",
                    fragment: None,
                    fields: &[Field::new(
                        "contact",
                        "Person.email",
                        Type::Scalar("String"),
                    )],
                })),
            ),
        ];
        let mut contract = Operation {
            name: "People",
            description: None,
            kind: gqlift::operation::Kind::Query,
            request_policy: true,
            variables: &[],
            documentation: gqlift::contract::Documentation::EMPTY,
            scalars: &[],
            fields: FIELDS,
        };
        let security = metadata(&contract).unwrap().security.unwrap();
        assert_eq!(
            security[0]["oauth"],
            ["email:read", "ids:read", "people:read"]
        );

        contract.fields = const { &[Field::new("alias", "Query.missing", Type::Scalar("String"))] };
        let error = metadata(&contract).unwrap_err();
        assert_eq!(error.to_string(), "Missing @permission on Query.missing");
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
            .execute(
                &endpoint,
                &Api::default(),
                &gqlift::ResolverContext::empty(),
            )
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
