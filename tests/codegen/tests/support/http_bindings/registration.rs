//! Registration and OpenAPI descriptions for HTTP bindings.

use super::*;

#[test]
fn http_bindings_document_parameters_body_and_recursive_refs() {
    let endpoint = endpoint();
    let document = openapi::document("HTTP", Method::Post, "Transport", &endpoint);
    let route = &document["paths"]["/people/{person}"]["post"];
    let params = route["parameters"].as_array().unwrap();
    let param = |name| params.iter().find(|p| p["name"] == name).unwrap();
    assert_eq!(param("person")["in"], "path");
    assert_eq!(param("person")["required"], true);
    assert_eq!(param("person")["schema"]["type"], "string");
    assert_eq!(param("pageSize")["schema"]["type"], "integer");
    assert_eq!(param("pageSize")["schema"]["default"], 2);
    assert_eq!(param("pageSize")["required"], false);
    assert_eq!(param("tag")["style"], "form");
    assert_eq!(param("tag")["explode"], true);
    assert_eq!(param("tag")["schema"]["minItems"], 1);
    assert!(param("tag")["schema"].get("default").is_none());
    assert_eq!(param("tag")["schema"]["items"]["type"], "string");
    assert_eq!(
        param("where")["content"]["application/json"]["schema"]["anyOf"][0]["$ref"],
        "#/components/schemas/Filter"
    );
    assert_eq!(route["requestBody"]["required"], true);
    let body = &document["components"]["schemas"]["Transport.RequestBody"];
    assert_eq!(body["required"], json!(["strength"]));
    assert_eq!(body["additionalProperties"], false);
    assert_eq!(body["properties"].as_object().unwrap().len(), 2);
    assert_eq!(
        body["properties"]["strength"]["$ref"],
        "#/components/schemas/Score"
    );
}

#[test]
fn http_bindings_validate_registration() {
    use schema::operations::transport;
    for (path, bindings) in [
        ("/people/{unknown}", vec![]),
        (
            "/people",
            vec![Binding::Path {
                variable: "id",
                name: "id",
            }],
        ),
        (
            "/people/{id}/suffix-{x}",
            vec![Binding::Path {
                variable: "id",
                name: "id",
            }],
        ),
        (
            "/people/{id}/{id}",
            vec![Binding::Path {
                variable: "id",
                name: "id",
            }],
        ),
        (
            "/people",
            vec![Binding::Query {
                variable: "unknown",
                name: "q",
            }],
        ),
        (
            "/people",
            vec![Binding::Query {
                variable: "matrix",
                name: "q",
            }],
        ),
        (
            "/people",
            vec![Binding::Path {
                variable: "filter",
                name: "q",
            }],
        ),
        (
            "/people",
            vec![
                Binding::Query {
                    variable: "id",
                    name: "q",
                },
                Binding::QueryJson {
                    variable: "filter",
                    name: "q",
                },
            ],
        ),
        (
            "/people",
            vec![
                Binding::Query {
                    variable: "id",
                    name: "q",
                },
                Binding::Body {
                    variable: "id",
                    name: "other",
                },
            ],
        ),
        (
            "/people",
            vec![Binding::Body {
                variable: "id",
                name: "score",
            }],
        ),
    ] {
        assert!(
            Endpoint::<transport::Op>::new(path, &bindings).is_err(),
            "{path}"
        );
    }
}

#[test]
fn inferred_path_bindings_decode_and_describe_the_same_parameter() {
    use schema::operations::transport;
    let endpoint = Endpoint::<transport::Op>::new("/people/{id}", &[]).unwrap();
    let body = json!({"score":7});
    let variables = endpoint.bind(&[("id", "007")], &[], Some(&body)).unwrap();
    variables.decode().unwrap();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let response = block_on(
        endpoint
            .run(&Api, context)
            .path(&[("id", "007")])
            .body(&body)
            .call(),
    )
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&response.body).unwrap()["chosen"],
        json!(["007"])
    );
    let document = openapi::document("Inferred", Method::Post, "Inferred", &endpoint);
    let parameters = document["paths"]["/people/{id}"]["post"]["parameters"]
        .as_array()
        .unwrap();
    assert_eq!(parameters.len(), 1);
    assert_eq!(parameters[0]["name"], "id");
    assert_eq!(parameters[0]["in"], "path");
    assert_eq!(parameters[0]["required"], true);
    assert_eq!(parameters[0]["schema"]["type"], "string");
    let reference = document["paths"]["/people/{id}"]["post"]["requestBody"]["content"]["application/json"]["schema"]["$ref"].as_str().unwrap();
    let properties = &document
        .pointer(reference.strip_prefix('#').unwrap())
        .unwrap()["properties"];
    assert!(properties.get("id").is_none());

    let renamed = Endpoint::<transport::Op>::new(
        "/people/{limit}",
        &[Binding::Path {
            variable: "id",
            name: "limit",
        }],
    )
    .unwrap();
    let variables = renamed.bind(&[("limit", "007")], &[], Some(&body)).unwrap();
    variables.decode().unwrap();

    // Explicit bindings suppress inference by variable and by external name.
    for binding in [
        Binding::Query {
            variable: "id",
            name: "id",
        },
        Binding::Query {
            variable: "limit",
            name: "id",
        },
    ] {
        let error = Endpoint::<transport::Op>::new("/people/{id}", &[binding])
            .err()
            .unwrap();
        assert!(
            error
                .to_string()
                .contains("path placeholders without bindings: [\"id\"]")
        );
    }
    for path in ["/people/{filter}", "/people/{ids}"] {
        assert!(Endpoint::<transport::Op>::new(path, &[]).is_err(), "{path}");
    }
    let error = Endpoint::<transport::Op>::new(
        "/people/{isbn}",
        &[Binding::Path {
            variable: "id",
            name: "slug",
        }],
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("path placeholders without bindings: [\"isbn\"]; path bindings without placeholders: [\"slug\"]"));
}

#[test]
fn http_bindings_allow_bodyless_get() {
    use schema::operations::endpoint_field_defaults;
    let endpoint = Endpoint::<endpoint_field_defaults::Op>::new(
        "/search",
        &[Binding::QueryJson {
            variable: "filter",
            name: "where",
        }],
    )
    .unwrap();
    let variables = endpoint.bind(&[], &[], None).unwrap();
    variables.decode().unwrap();
    let mut document = Document::new("HTTP", "1");
    document
        .route(
            Method::Get,
            "Search",
            &endpoint,
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    document
        .route(
            Method::Post,
            "SearchPost",
            &endpoint,
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    let document = document.into_json().unwrap();
    for name in ["Search.RequestBody", "SearchPost.RequestBody"] {
        assert!(document["components"]["schemas"].get(name).is_none());
    }
    // Definitions used by JSON query parameters must still be published.
    assert!(document["components"]["schemas"].get("Filter").is_some());
    assert!(
        document["paths"]["/search"]["get"]
            .get("requestBody")
            .is_none()
    );
    assert!(
        document["paths"]["/search"]["post"]
            .get("requestBody")
            .is_none()
    );
}

#[test]
fn http_route_failures_are_atomic() {
    use schema::operations::transport;
    let endpoint = endpoint();
    let renamed = Endpoint::<transport::Op>::new(
        "/people/{id}",
        &[Binding::Path {
            variable: "id",
            name: "id",
        }],
    )
    .unwrap();
    let mut document = Document::new("HTTP", "1");
    assert!(
        document
            .route(
                Method::Get,
                "Get",
                &endpoint,
                gqlift_openapi::EndpointMetadata::default(),
            )
            .is_err()
    );
    document
        .route(
            Method::Post,
            "Transport",
            &endpoint,
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    assert!(
        document
            .route(
                Method::Post,
                "Other",
                &renamed,
                gqlift_openapi::EndpointMetadata::default(),
            )
            .is_err()
    );
    assert!(
        document
            .route(
                Method::Post,
                "Duplicate",
                &endpoint,
                gqlift_openapi::EndpointMetadata::default(),
            )
            .is_err()
    );
    let document = document.into_json().unwrap();
    assert_eq!(document["paths"].as_object().unwrap().len(), 1);
    assert!(
        !document["components"]["schemas"]
            .as_object()
            .unwrap()
            .contains_key("Other.ResponseBody")
    );
}
