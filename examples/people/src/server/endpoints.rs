//! Fixed views of the same compiled operations, backend, and request resources.

use axum::Router;
use gqlift_axum::{EndpointHandler, EndpointRouter, RouteOptions};
use gqlift_openapi::{Document, EndpointMetadata};
use schema::operations::{
    create_person, get_person, patch_person, people_directory, rename_and_set_status, rename_person,
};

use super::{Application, schema};

pub(super) fn routes(
    options: &RouteOptions,
) -> Result<Router<Application>, Box<dyn std::error::Error>> {
    let handler = EndpointHandler::empty()
        .api(|app: &Application| app.api.as_ref())
        .context(|app, parts| Ok::<_, !>(app.context(parts)));
    let mut document = Document::new("People API", "1");
    document
        .description(
            "These JSON endpoints use the same compiled GraphQL operations and loaders as `/graphql`.",
        )
        .server("/")
        .tag(
            "People",
            "Browse and update people in the current tenant's directory.",
        );
    let mut routes = EndpointRouter::builder()
        .document(document)
        .default_error_codes(&["missing_record"])
        .options(options.clone())
        .build()?;
    routes
        .route_with(people_directory::endpoints::list()?, &handler)
        .error_codes(&["directory_page_size"])
        .id("ListPeople")
        .metadata(EndpointMetadata {
            summary: Some("Browse the current tenant's directory".into()),
            tags: vec!["People".into()],
            ..Default::default()
        })
        .call()?;
    routes
        .route_with(rename_person::endpoints::rename()?, &handler)
        .id("RenamePerson")
        .metadata(EndpointMetadata {
            summary: Some("Rename a person in the current tenant".into()),
            tags: vec!["People".into()],
            request_examples: serde_json::Map::from_iter([(
                "rename".into(),
                serde_json::json!({
                    "summary": "Update a person's display name",
                    "value": { "name": "Grace Hopper" }
                }),
            )]),
            ..Default::default()
        })
        .call()?;
    routes
        .route_with(get_person::endpoints::by_id()?, &handler)
        .metadata(EndpointMetadata {
            summary: Some("Get a person by ID".into()),
            tags: vec!["People".into()],
            ..Default::default()
        })
        .call()?;
    routes
        .route_with(create_person::endpoints::create()?, &handler)
        .error_codes(&[
            "person_exists",
            "person_id_required",
            "person_name_required",
        ])
        .metadata(EndpointMetadata {
            summary: Some("Create a person in the current tenant".into()),
            tags: vec!["People".into()],
            request_examples: serde_json::Map::from_iter([(
                "create".into(),
                serde_json::json!({
                    "summary": "Create a person",
                    "value": { "id": "grace", "name": "Grace Hopper" }
                }),
            )]),
            ..Default::default()
        })
        .call()?;
    routes
        .route_with(patch_person::endpoints::patch()?, &handler)
        .error_codes(&[
            "missing_record",
            "person_name_required",
            "person_status_required",
        ])
        .metadata(EndpointMetadata {
            summary: Some("Update a person's fields".into()),
            tags: vec!["People".into()],
            ..Default::default()
        })
        .call()?;
    routes
        .route(
            rename_and_set_status::endpoints::transactional()?,
            super::transactions::rename_and_set_status,
        )
        .error_codes(&["missing_record", "directory_changed"])
        .metadata(EndpointMetadata {
            summary: Some("Rename a person and set a status in one transaction".into()),
            tags: vec!["People".into()],
            ..EndpointMetadata::default()
        })
        .call()?;
    Ok(routes.into_router()?)
}

#[cfg(test)]
mod tests {
    use axum::{
        Extension,
        body::Body,
        http::{HeaderMap, Request as HttpRequest, StatusCode, header},
    };
    use gqlift::{CachePolicy, execution::ExecutionLimits, operation::Registered as _};
    use gqlift_axum::EndpointErrorPolicy;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::server::Tenant;

    async fn response(
        router: &Router,
        request: HttpRequest<Body>,
    ) -> (StatusCode, HeaderMap, Value) {
        let (parts, body) = router.clone().oneshot(request).await.unwrap().into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        let json = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        };
        (parts.status, parts.headers, json)
    }

    fn get(path: &str) -> HttpRequest<Body> {
        HttpRequest::get(path).body(Body::empty()).unwrap()
    }

    fn post(path: &str, body: &Value) -> HttpRequest<Body> {
        HttpRequest::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    fn patch(path: &str, body: &Value) -> HttpRequest<Body> {
        HttpRequest::patch(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[tokio::test]
    async fn generated_get_and_post_endpoints_work_on_plain_axum_routes() {
        use axum::{
            extract::State,
            routing::{get as read, post as write},
        };
        use gqlift_axum::{EndpointError, EndpointRequest, EndpointResponse};
        async fn get_person(
            State(app): State<Application>,
            request: EndpointRequest,
        ) -> Result<EndpointResponse, EndpointError> {
            let endpoint = get_person::endpoints::by_id().unwrap();
            request
                .execute(&endpoint, app.api.as_ref(), &app.context(request.parts()))
                .await
        }
        async fn create_person(
            State(app): State<Application>,
            request: EndpointRequest,
        ) -> Result<EndpointResponse, EndpointError> {
            let endpoint = create_person::endpoints::create().unwrap();
            request
                .execute(&endpoint, app.api.as_ref(), &app.context(request.parts()))
                .await
        }
        let app = Application::new().unwrap();
        let router = Router::new()
            .route("/people/{id}", read(get_person))
            .route("/people", write(create_person))
            .layer(Extension(app.options.clone()))
            .with_state(app);
        assert_eq!(response(&router, get("/people/1")).await.2["name"], "Ada");
        let (status, _, created) = response(
            &router,
            post("/people", &json!({"id":"4","name":"Katherine"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(response(&router, get("/people/4")).await.2, created);
    }

    #[tokio::test]
    async fn creation_location_escapes_returned_ids_and_is_absent_on_failure() {
        let router = Application::new().unwrap().router().unwrap();
        for (id, encoded) in [
            (json!("42"), "42"),
            (json!("a-b.c_d~e"), "a-b.c_d~e"),
            (json!("a/b"), "a%2Fb"),
            (json!("%2F"), "%252F"),
            (json!("."), "%2E"),
            (json!(".."), "%2E%2E"),
            (json!("é?#"), "%C3%A9%3F%23"),
            (json!("line\r\nbreak"), "line%0D%0Abreak"),
        ] {
            let body = json!({"id":id,"name":"Created"});
            let (status, headers, created) = response(&router, post("/people", &body)).await;
            assert_eq!(status, StatusCode::CREATED, "id={id:?}, body={created}");
            let location = format!("/people/{encoded}");
            assert_eq!(headers[header::LOCATION], location);
            assert_eq!(response(&router, get(&location)).await.2, created);
            let (status, headers, _) = response(&router, post("/people", &body)).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert!(!headers.contains_key(header::LOCATION));
        }
    }

    #[tokio::test]
    async fn generated_endpoints_create_patch_read_back_and_keep_domain_errors_documented() {
        let router = Application::new().unwrap().router().unwrap();
        let (status, headers, created) = response(
            &router,
            post("/people", &json!({"id":"4","name":"Katherine"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(headers[header::LOCATION], "/people/4");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            created,
            json!({"id":"4","name":"Katherine","status":"ACTIVE","note":null})
        );
        let (status, _, updated) = response(
            &router,
            patch("/people/4", &json!({"note":"Orbital mechanics"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(updated["note"], "Orbital mechanics");
        let (status, _, updated) = response(
            &router,
            patch("/people/4", &json!({"name":"Katherine Johnson"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(updated["note"], "Orbital mechanics");
        let (status, _, updated) =
            response(&router, patch("/people/4", &json!({"note":null}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(updated["name"], "Katherine Johnson");
        assert_eq!(updated["note"], Value::Null);
        assert_eq!(response(&router, get("/people/4")).await.2, updated);
        let (_, _, graphql) = response(
            &router,
            post(
                "/graphql",
                &json!({"documentId":schema::operations::get_person::OPERATION.document_id(),"variables":{"id":"4"}}),
            ),
        )
        .await;
        assert_eq!(graphql["data"]["person"], updated);

        let (_, _, document) = response(&router, get("/openapi.json")).await;
        assert!(
            document["paths"]["/people"]["post"]["responses"]
                .get("200")
                .is_none()
        );
        assert_eq!(
            document["paths"]["/people"]["post"]["responses"]["201"]["headers"]["Location"]["required"],
            true
        );
        assert_eq!(
            document["paths"]["/people/{id}"]["patch"]["operationId"],
            "PatchPerson"
        );
        for (request, path, method, expected, code) in [
            (
                post("/people", &json!({"id":"4","name":"Duplicate"})),
                "/people",
                "post",
                StatusCode::CONFLICT,
                "person_exists",
            ),
            (
                patch("/people/4", &json!({"name":null})),
                "/people/{id}",
                "patch",
                StatusCode::UNPROCESSABLE_ENTITY,
                "person_name_required",
            ),
            (
                patch("/people/4", &json!({"status":null})),
                "/people/{id}",
                "patch",
                StatusCode::UNPROCESSABLE_ENTITY,
                "person_status_required",
            ),
            (
                post("/people", &json!({"id":"5","name":" "})),
                "/people",
                "post",
                StatusCode::UNPROCESSABLE_ENTITY,
                "person_name_required",
            ),
            (
                get("/people/3"),
                "/people/{id}",
                "get",
                StatusCode::NOT_FOUND,
                "missing_record",
            ),
        ] {
            let (status, headers, problem) = response(&router, request).await;
            assert_eq!(status, expected);
            assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
            assert_eq!(problem["errors"][0]["code"], code);
            assert!(document["paths"][path][method]["responses"][expected.as_str()].is_object());
        }
        assert_eq!(response(&router, get("/people/4")).await.2, updated);
    }

    #[tokio::test]
    async fn externally_injected_identity_scopes_created_records_and_patch_context() {
        let router = Application::new().unwrap().router().unwrap();
        let mut create = post("/people", &json!({"id":"4","name":"Other tenant"}));
        create.extensions_mut().insert(Tenant("other"));
        assert_eq!(response(&router, create).await.0, StatusCode::CREATED);
        assert_eq!(
            response(&router, get("/people/4")).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            response(&router, patch("/people/4", &json!({"note":"Hidden"})))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let mut read = get("/people/4");
        read.extensions_mut().insert(Tenant("other"));
        assert_eq!(response(&router, read).await.2["name"], "Other tenant");
        let mut untrusted = get("/people/4");
        untrusted
            .headers_mut()
            .insert("x-tenant", "other".parse().unwrap());
        assert_eq!(response(&router, untrusted).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn graphql_and_fixed_endpoints_share_writes_and_refresh_request_loaders() {
        let router = Application::new().unwrap().router().unwrap();
        let (_, _, fixed) = response(&router, get("/people?first=1")).await;
        let (_, _, graphql) = response(
            &router,
            post(
                "/graphql",
                &json!({
                    "documentId":schema::operations::people_directory::OPERATION.document_id(), "variables":{"first":1},
                }),
            ),
        )
        .await;
        assert_eq!(fixed, graphql["data"]["directory"]);
        assert_eq!(fixed["nodes"][0]["name"], "Ada");

        let (status, headers, renamed) = response(
            &router,
            post("/people/1/rename", &json!({"name":"Augusta"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            renamed,
            json!({"id":"1","name":"Augusta","status":"ACTIVE"})
        );
        let (_, _, graphql) = response(
            &router,
            post(
                "/graphql",
                &json!({
                    "documentId":schema::operations::people_directory::OPERATION.document_id(), "variables":{"first":1},
                }),
            ),
        )
        .await;
        assert_eq!(graphql["data"]["directory"]["nodes"][0], renamed);

        let (status, _, graphql) = response(
            &router,
            post(
                "/graphql",
                &json!({
                    "documentId":schema::operations::rename_person::OPERATION.document_id(), "variables":{"id":"2","name":"Amazing Grace"},
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, _, fixed) = response(&router, get("/people?after=1")).await;
        assert_eq!(fixed["nodes"], json!([graphql["data"]["renamePerson"]]));
        assert_eq!(fixed["nodes"][0]["name"], "Amazing Grace");
        assert_eq!(fixed["hasNextPage"], false);
    }

    #[tokio::test]
    async fn fixed_router_binds_its_documented_options_despite_outer_overrides() {
        use gqlift_axum::EndpointErrorFormat;

        let application = Application::new().unwrap();
        let mut outer = application.options.clone();
        outer.endpoint_errors = EndpointErrorPolicy::builder()
            .format(EndpointErrorFormat::StatusOnly)
            .build()
            .unwrap();
        let router = routes(&application.options)
            .unwrap()
            .layer(Extension(outer))
            .with_state(application);
        let (status, headers, body) =
            response(&router, post("/people/3/rename", &json!({"name":"Hidden"}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
        let (_, _, document) = response(&router, get("/openapi.json")).await;
        assert_eq!(
            document["components"]["schemas"]["EndpointError404"]["properties"]["type"]["const"],
            body["type"]
        );
    }

    #[tokio::test]
    async fn both_transports_read_the_same_trusted_tenant_extension() {
        let router = Application::new().unwrap().router().unwrap();
        for request in [
            get("/people"),
            post(
                "/graphql",
                &json!({"documentId":schema::operations::people_directory::OPERATION.document_id()}),
            ),
        ] {
            let mut request = request;
            request.extensions_mut().insert(Tenant("other"));
            let (status, _, body) = response(&router, request).await;
            assert_eq!(status, StatusCode::OK);
            let page = body.get("data").map_or(&body, |data| &data["directory"]);
            assert_eq!(
                page["nodes"],
                json!([{"id":"3","name":"Linus","status":"ACTIVE"}])
            );
        }
        let mut request = post(
            "/graphql/stream",
            &json!({"documentId":schema::operations::people_directory::OPERATION.document_id()}),
        );
        request
            .headers_mut()
            .insert(header::ACCEPT, "text/event-stream".parse().unwrap());
        request.extensions_mut().insert(Tenant("other"));
        let streamed = router.clone().oneshot(request).await.unwrap();
        let body = streamed.into_body().collect().await.unwrap().to_bytes();
        let body = std::str::from_utf8(&body).unwrap();
        let data = body
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap();
        let data: Value = serde_json::from_str(data).unwrap();
        assert_eq!(data["data"]["directory"]["nodes"][0]["name"], "Linus");
        // The demo tenant cannot write the other tenant's row through either path.
        let (status, _, fixed) =
            response(&router, post("/people/3/rename", &json!({"name":"Hidden"}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            fixed["type"],
            "https://example.com/problems/person-not-found"
        );
        assert_eq!(fixed["title"], "Person not found");
        assert_eq!(fixed["errors"][0]["code"], "missing_record");
        let (status, _, graphql) = response(
            &router,
            post(
                "/graphql",
                &json!({
                    "documentId":schema::operations::rename_person::OPERATION.document_id(), "variables":{"id":"3","name":"Hidden"},
                }),
            ),
        )
        .await;
        assert_eq!(status.as_u16(), 294);
        assert_eq!(graphql["errors"][0]["extensions"]["code"], "missing_record");
        let mut request = get("/people");
        request.extensions_mut().insert(Tenant("other"));
        let (_, _, body) = response(&router, request).await;
        assert_eq!(body["nodes"][0]["name"], "Linus");
    }

    #[tokio::test]
    async fn one_configuration_controls_cache_and_fresh_budgets_for_both_transports() {
        let mut application = Application::new().unwrap();
        application.options.cache_policy = CachePolicy::private(std::time::Duration::from_secs(30));
        application.options.limits =
            Some(ExecutionLimits::builder().max_resolver_calls(10).build());
        let router = application.router().unwrap();
        for _ in 0..2 {
            for request in [
                get("/people"),
                post(
                    "/graphql",
                    &json!({"documentId":schema::operations::people_directory::OPERATION.document_id()}),
                ),
            ] {
                let (status, headers, _) = response(&router, request).await;
                assert_eq!(status, StatusCode::OK);
                assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=30");
            }
        }
        let mut application = Application::new().unwrap();
        application.options.limits = Some(ExecutionLimits::builder().max_resolver_calls(0).build());
        let router = application.router().unwrap();
        for (request, expected) in [
            (get("/people"), 500),
            (
                post(
                    "/graphql",
                    &json!({"documentId":schema::operations::people_directory::OPERATION.document_id()}),
                ),
                294,
            ),
        ] {
            let (status, headers, _) = response(&router, request).await;
            assert_eq!(status.as_u16(), expected);
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        }
    }

    #[tokio::test]
    async fn document_and_live_routes_agree_on_projection_inputs_and_errors() {
        let router = Application::new().unwrap().router().unwrap();
        let (status, headers, document) = response(&router, get("/openapi.json")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert_eq!(
            document["paths"]["/people"]["get"]["operationId"],
            "ListPeople"
        );
        assert_eq!(
            document["paths"]["/people/{id}/rename"]["post"]["operationId"],
            "RenamePerson"
        );
        assert!(document["paths"].get("/graphql").is_none());
        for (path, method, missing, conflict) in [
            ("/people", "get", false, false),
            ("/people", "post", false, true),
            ("/people/{id}", "get", true, false),
            ("/people/{id}", "patch", true, false),
            ("/people/{id}/rename", "post", true, false),
            ("/people/{id}/rename-and-set-status", "post", true, true),
        ] {
            let responses = &document["paths"][path][method]["responses"];
            assert_eq!(responses.get("404").is_some(), missing, "{method} {path}");
            assert_eq!(responses.get("409").is_some(), conflict, "{method} {path}");
            assert!(responses.get("422").is_some(), "{method} {path}");
        }
        let schema_ref =
            document["paths"]["/people"]["get"]["responses"]["200"]["content"]["application/json"]
                ["schema"]["$ref"]
                .as_str()
                .unwrap();
        let schema = document
            .pointer(schema_ref.strip_prefix('#').unwrap())
            .unwrap();
        assert!(schema["properties"].get("nodes").is_some());
        assert!(schema["properties"].get("data").is_none());

        for (request, path, method, expected) in [
            (
                get("/people/1/rename"),
                "/people/{id}/rename",
                "post",
                StatusCode::METHOD_NOT_ALLOWED,
            ),
            (
                post("/people/1/rename", &json!({"name":1})),
                "/people/{id}/rename",
                "post",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                get("/people?status=UNKNOWN"),
                "/people",
                "get",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                post("/people/3/rename", &json!({"name":"Hidden"})),
                "/people/{id}/rename",
                "post",
                StatusCode::NOT_FOUND,
            ),
            (
                get("/people?first=0"),
                "/people",
                "get",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                HttpRequest::post("/people/1/rename")
                    .body(Body::from("{} "))
                    .unwrap(),
                "/people/{id}/rename",
                "post",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                post("/people/1/rename", &json!({"name":"x".repeat(64 * 1024)})),
                "/people/{id}/rename",
                "post",
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
        ] {
            let (status, headers, body) = response(&router, request).await;
            assert_eq!(status, expected);
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            if status == StatusCode::METHOD_NOT_ALLOWED {
                assert_eq!(headers[header::ALLOW], "POST");
            }
            assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
            assert_eq!(body["status"], status.as_u16());
            assert!(body["type"].is_string());
            assert!(body["title"].is_string());
            let responses = &document["paths"][path][method]["responses"];
            assert_eq!(
                responses.get(status.as_str()).is_some(),
                status != StatusCode::METHOD_NOT_ALLOWED
            );
        }
    }

    #[tokio::test]
    async fn head_and_paginated_queries_preserve_the_response_contract() {
        let router = Application::new().unwrap().router().unwrap();
        let (status, headers, _) = response(
            &router,
            HttpRequest::head("/people").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        let (_, _, page) = response(&router, get("/people?first=1")).await;
        assert_eq!(page["nodes"][0]["name"], "Ada");
    }

    #[tokio::test]
    async fn one_problem_matches_multiple_generated_graphql_field_errors() {
        use gqlift_axum::{EndpointErrorDetails, EndpointProblem};

        let mut application = Application::new().unwrap();
        for person in application.api.directory.0.lock().unwrap().iter_mut() {
            if person.tenant == "demo" {
                person.status = "BROKEN".into();
            }
        }
        let unavailable = EndpointProblem::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .type_uri("https://example.com/problems/directory-unavailable")
            .title("Directory unavailable")
            .errors(EndpointErrorDetails::Public)
            .build()
            .unwrap();
        application.options.endpoint_errors = EndpointErrorPolicy::builder()
            .match_errors(unavailable, |errors| {
                errors.len() == 2
                    && errors
                        .iter()
                        .all(|error| error.error.code() == Some("enum_value"))
            })
            .build()
            .unwrap();
        // This policy only defines a batch rule. Register the list operation
        // without the demo router's resolver-code filters.
        let handler = EndpointHandler::empty()
            .api(|app: &Application| app.api.as_ref())
            .context(|app, parts| Ok::<_, !>(app.context(parts)));
        let mut endpoints = EndpointRouter::builder()
            .document(Document::new("Batch errors", "1"))
            .options(application.options.clone())
            .build()
            .unwrap();
        endpoints
            .route_with(people_directory::endpoints::list().unwrap(), &handler)
            .call()
            .unwrap();
        let router = endpoints
            .into_router()
            .unwrap()
            .route("/graphql", axum::routing::post(crate::server::graphql))
            .layer(Extension(application.options.clone()))
            .with_state(application);
        let (status, headers, fixed) = response(&router, get("/people")).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
        assert_eq!(
            fixed["type"],
            "https://example.com/problems/directory-unavailable"
        );
        assert_eq!(fixed["errors"].as_array().unwrap().len(), 2);
        assert_eq!(
            fixed["errors"][0]["path"],
            json!(["directory", "nodes", 0, "status"])
        );
        assert_eq!(
            fixed["errors"][1]["path"],
            json!(["directory", "nodes", 1, "status"])
        );
        let (status, _, graphql) = response(
            &router,
            post("/graphql", &json!({"documentId":schema::operations::people_directory::OPERATION.document_id()})),
        )
        .await;
        assert_eq!(status.as_u16(), 294);
        assert_eq!(graphql["errors"].as_array().unwrap().len(), 2);
        for index in 0..2 {
            let rest_error = &fixed["errors"][index];
            let graphql_error = &graphql["errors"][index];
            assert_eq!(rest_error["code"], "enum_value");
            assert_eq!(graphql_error["extensions"]["code"], rest_error["code"]);
            assert_eq!(graphql_error["path"], rest_error["path"]);
            assert_eq!(rest_error["detail"], "Invalid value for enum PersonStatus.");
            assert_eq!(graphql_error["message"], rest_error["detail"]);
        }
        assert!(!fixed.to_string().contains("BROKEN"));
        assert!(!graphql.to_string().contains("BROKEN"));
        let (_, _, document) = response(&router, get("/openapi.json")).await;
        assert_eq!(
            document["components"]["schemas"]["EndpointError503"]["properties"]["type"]["const"],
            fixed["type"]
        );
    }
}
