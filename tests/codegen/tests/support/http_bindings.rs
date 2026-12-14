//! HTTP extraction and documentation share the validated endpoint bindings.

use gqlift::input::InputError;
use gqlift_openapi::{Binding, Document, Endpoint, Method};
use serde_json::{Value, json};

use super::{Api, AtomicUsize, ResolverContext, block_on, openapi, schema};

fn endpoint() -> Endpoint<schema::operations::transport::Op> {
    schema::operations::transport::endpoints::people().unwrap()
}

#[test]
fn complete_generated_endpoint_preserves_method_bindings_and_projection() {
    let endpoint = schema::operations::transport::endpoints::projected().unwrap();
    assert_eq!(endpoint.method(), Some(Method::Post));
    assert_eq!(endpoint.responses()[0].status, 200);
    assert_eq!(endpoint.path(), "/people/{person}");
    let body = json!({"strength":7});
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let response = block_on(
        endpoint
            .run(&Api, context)
            .path(&[("person", "007")])
            .body(&body)
            .call(),
    )
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&response.body).unwrap(),
        json!(["007"])
    );
    let document = openapi::document(
        "Complete",
        endpoint.method().unwrap(),
        "Projected",
        &endpoint,
    );
    let schema_ref = document["paths"][endpoint.path()]["post"]["responses"]["200"]["content"]["application/json"]["schema"]["$ref"].as_str().unwrap();
    let schema = document
        .pointer(schema_ref.strip_prefix('#').unwrap())
        .unwrap();
    assert_eq!(schema["type"], "array");
    assert!(schema.get("properties").is_none());

    let mutation = schema::operations::update::endpoints::patch().unwrap();
    assert_eq!(mutation.method(), Some(Method::Patch));
    assert_eq!(mutation.responses()[0].status, 202);
    let response = block_on(mutation.run(&Api, context).call()).unwrap();
    let response = mutation.respond(response).call().unwrap();
    assert_eq!(response.status().as_u16(), 202);
    assert_eq!(
        serde_json::from_slice::<Value>(response.body()).unwrap(),
        json!({"id":"1","name":"Ada"})
    );
}

fn diagnostic(error: &InputError, code: &str, path: &Value) {
    assert_eq!(error.code(), code);
    assert_eq!(&serde_json::to_value(error.path()).unwrap(), path);
}

#[test]
fn indexed_bindings_keep_namespaces_separate_and_check_body_names_once() {
    use gqlift::input::{Input, VariableValues};
    use std::sync::atomic::Ordering;

    struct Body(AtomicUsize);
    impl VariableValues for Body {
        fn validate(&self) -> Result<(), InputError> {
            Ok(())
        }
        fn visit_names(
            &self,
            visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
        ) -> Result<(), InputError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            visit("key")
        }
        fn get(&self, name: &str) -> Result<Input<gqlift::input::Value<'_>>, InputError> {
            Ok(match name {
                "key" => Input::Value(gqlift::input::Value::Int(7)),
                _ => Input::Missing,
            })
        }
    }

    let endpoint = Endpoint::<schema::operations::transport::Op>::new(
        "/people/{key}",
        &[
            Binding::Path {
                variable: "id",
                name: "key",
            },
            Binding::Query {
                variable: "limit",
                name: "key",
            },
            Binding::Body {
                variable: "score",
                name: "key",
            },
        ],
    )
    .unwrap();
    let body = Body(AtomicUsize::new(0));
    let variables = endpoint
        .bind(&[("key", "person")], &[("key", "3")], Some(&body))
        .unwrap();
    variables.decode().unwrap();
    assert_eq!(body.0.load(Ordering::Relaxed), 1);
}

#[test]
fn http_bindings_decode_and_execute_with_borrowed_inputs() {
    use schema::operations::transport as op;
    let endpoint = endpoint();
    let body = json!({"strength":7,"matrix":[[1,2],null]});
    let path = [("person", "007")];
    let query = [
        ("pageSize", "3"),
        ("tag", "1"),
        ("details", "false"),
        ("tag", "2"),
        ("where", r#"{"ids":["7"]}"#),
    ];
    let variables = endpoint.bind(&path, &query, Some(&body)).unwrap();
    let inputs = variables.decode().unwrap();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut storage = op::Storage::default();
    let response = block_on(endpoint.execute(&Api, context, &inputs, &mut storage));
    let mut output = Vec::new();
    endpoint.encode(&response, &mut output).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap(),
        json!({"chosen":["007"],"people":[{"id":"1"}],"ids":["1","2"]})
    );
    // Omission preserves defaults, while JSON query values can explicitly be null.
    for query in [&[][..], &[("where", "null")][..]] {
        let variables = endpoint.bind(&path, query, Some(&body)).unwrap();
        variables.decode().unwrap();
    }
}

#[test]
fn http_bindings_reject_duplicates_unknown_names_and_invalid_values() {
    let endpoint = endpoint();
    let body = json!({"strength":7});
    let path = [("person", "1")];
    for (query, code, error_path) in [
        (
            vec![("pageSize", "2"), ("pageSize", "3")],
            "input_duplicate_parameter",
            json!(["limit"]),
        ),
        (
            vec![("where", "{}"), ("where", "null")],
            "input_duplicate_parameter",
            json!(["filter"]),
        ),
        (
            vec![("zzz", "1"), ("aaa", "2")],
            "input_unknown_parameter",
            json!(["query", "aaa"]),
        ),
    ] {
        diagnostic(
            &endpoint.bind(&path, &query, Some(&body)).err().unwrap(),
            code,
            &error_path,
        );
    }
    diagnostic(
        &endpoint.bind(&[], &[], Some(&body)).err().unwrap(),
        "input_required",
        &json!(["id"]),
    );
    diagnostic(
        &endpoint
            .bind(&[("person", "")], &[], Some(&body))
            .err()
            .unwrap(),
        "input_type",
        &json!(["id"]),
    );
    diagnostic(
        &endpoint
            .bind(&[("person", "1"), ("person", "2")], &[], Some(&body))
            .err()
            .unwrap(),
        "input_duplicate_parameter",
        &json!(["id"]),
    );
    diagnostic(
        &endpoint
            .bind(&path, &[], Some(&json!({"score":7})))
            .err()
            .unwrap(),
        "input_unknown_parameter",
        &json!(["body", "score"]),
    );
    diagnostic(
        &endpoint.bind(&path, &[], Some(&json!(null))).err().unwrap(),
        "variables_object",
        &json!(["body"]),
    );
    for (query, code, error_path) in [
        (vec![("pageSize", "abc")], "input_type", json!(["limit"])),
        (
            vec![("pageSize", "2147483648")],
            "input_type",
            json!(["limit"]),
        ),
        (vec![("details", "1")], "input_type", json!(["flag"])),
        (vec![("where", "{")], "invalid_json", json!(["filter"])),
        (
            vec![("where", r#"{"ids":7}"#)],
            "input_type",
            json!(["filter", "ids"]),
        ),
    ] {
        let variables = endpoint.bind(&path, &query, Some(&body)).unwrap();
        diagnostic(&variables.decode().unwrap_err(), code, &error_path);
    }
    let variables = endpoint.bind(&path, &[], None).unwrap();
    diagnostic(
        &variables.decode().unwrap_err(),
        "input_required",
        &json!(["score"]),
    );
}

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

#[test]
fn http_json_query_supports_nested_lists_and_codec_validation() {
    use schema::operations::transport as op;
    let endpoint = Endpoint::<op::Op>::new(
        "/people/{id}",
        &[
            Binding::Path {
                variable: "id",
                name: "id",
            },
            Binding::QueryJson {
                variable: "score",
                name: "score",
            },
            Binding::QueryJson {
                variable: "matrix",
                name: "matrix",
            },
        ],
    )
    .unwrap();
    let path = [("id", "1")];
    for matrix in ["[]", "[[1,2],null]", "null"] {
        let query = [("score", "7"), ("matrix", matrix)];
        let variables = endpoint.bind(&path, &query, None).unwrap();
        variables.decode().unwrap();
    }
    let query = [("score", "11")];
    let variables = endpoint.bind(&path, &query, None).unwrap();
    assert!(variables.decode().is_err());
    let query = [("score", "7"), ("matrix", "[1]")];
    let variables = endpoint.bind(&path, &query, None).unwrap();
    diagnostic(
        &variables.decode().unwrap_err(),
        "input_type",
        &json!(["matrix", 0]),
    );
}

#[test]
fn typed_endpoint_owns_projection_for_execution_and_documentation() {
    use schema::operations::transport as op;
    let endpoint = endpoint().project("chosen").unwrap();
    let body = json!({"strength":7});
    let path = [("person", "007")];
    let request = endpoint.bind(&path, &[], Some(&body)).unwrap();
    let inputs = request.decode().unwrap();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut storage = op::Storage::default();
    let response = block_on(endpoint.execute(&Api, context, &inputs, &mut storage));
    let mut output = Vec::new();
    endpoint.encode(&response, &mut output).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap(),
        json!(["007"])
    );
    let mut document = Document::new("Typed", "1");
    document
        .route(
            Method::Post,
            "Typed",
            &endpoint,
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    assert_eq!(
        document.into_json().unwrap()["components"]["schemas"]["Typed.ResponseBody"]["type"],
        "array"
    );
}

#[test]
fn endpoint_runner_owns_generic_execution_and_projection() {
    use gqlift::{CachePolicy, contract::Execute};
    use gqlift_openapi::EndpointOutput;
    // Generic application code no longer handles operation-specific GAT lifetimes.
    async fn run<O: Execute<Api, Request = AtomicUsize, Loaders = ()>>(
        endpoint: &Endpoint<O>,
        context: &ResolverContext<AtomicUsize>,
        body: &Value,
    ) -> EndpointOutput {
        endpoint.run(&Api, context).body(body).call().await.unwrap()
    }
    let response = {
        let endpoint = Endpoint::<schema::operations::endpoint_lists::Op>::new("/ids", &[])
            .unwrap()
            .project("ids")
            .unwrap();
        let context = ResolverContext::new(AtomicUsize::new(0), ());
        let body = json!({"ids": ["007", "2"]});
        block_on(run(&endpoint, &context, &body))
    };
    assert_eq!(response.body, br#"["007","2"]"#);
    assert_eq!(
        response.vary.iter().collect::<Vec<_>>(),
        ["accept-language"]
    );
    assert_eq!(
        response.cache_policy,
        CachePolicy::public(std::time::Duration::from_secs(30))
    );

    let endpoint = endpoint();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let path = [("person", "007")];
    let query = [("tag", "1"), ("tag", "2"), ("details", "false")];
    let mut output = b"prefix:".to_vec();
    let cache = block_on(
        endpoint
            .run_into(&Api, &context, &mut output)
            .path(&path)
            .query(&query)
            .body(&json!({"strength": 7}))
            .call(),
    )
    .unwrap();
    assert_eq!(cache.vary.iter().collect::<Vec<_>>(), ["accept-language"]);
    assert_eq!(
        cache.cache_policy,
        CachePolicy::public(std::time::Duration::from_secs(30))
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output[7..]).unwrap(),
        json!({"chosen":["007"],"people":[{"id":"1"}],"ids":["1","2"]})
    );
}

#[test]
fn endpoint_runner_rejects_inputs_and_keeps_owned_execution_errors() {
    use gqlift_openapi::ExecutionError;
    use schema::operations::{endpoint_lists, failed, null, update};
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let endpoint = Endpoint::<endpoint_lists::Op>::new("/ids", &[]).unwrap();
    let mut output = b"prefix:".to_vec();
    for body in [json!({"ids": 1}), json!({"ids": ["1"], "unknown": 2})] {
        let error = block_on(
            endpoint
                .run_into(&Api, context, &mut output)
                .body(&body)
                .call(),
        )
        .unwrap_err();
        std::assert_matches!(error, ExecutionError::Input { .. });
        assert_eq!(state.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert_eq!(output, b"prefix:");
    }
    // A nullable projected result is success; an unrelated field error rejects output.
    let endpoint = Endpoint::<null::Op>::new("/null", &[])
        .unwrap()
        .project("missing")
        .unwrap();
    assert_eq!(
        block_on(endpoint.run(&Api, context).call()).unwrap().body,
        b"null"
    );
    let error = {
        let endpoint = Endpoint::<failed::Op>::new("/failed", &[])
            .unwrap()
            .project("count")
            .unwrap();
        block_on(endpoint.run_into(&Api, context, &mut output).call()).unwrap_err()
    };
    let ExecutionError::Fields { errors } = error else {
        panic!("{error:?}")
    };
    assert_eq!(errors[0].error.code(), Some("test_failure"));
    assert!(std::error::Error::source(&errors[0].error).is_some());
    assert_eq!(
        serde_json::to_value(&errors[0].path).unwrap(),
        json!(["fail"])
    );
    assert_eq!(output, b"prefix:");

    // Projecting one mutation root does not suppress later side effects.
    let endpoint = Endpoint::<update::Op>::new("/update", &[])
        .unwrap()
        .project("result")
        .unwrap();
    let response = block_on(endpoint.run(&Api, context).call()).unwrap();
    assert_eq!(state.load(std::sync::atomic::Ordering::Relaxed), 2);
    assert_eq!(response.cache_policy, gqlift::CachePolicy::NoStore);
}

#[test]
fn endpoint_runner_applies_operation_budgets_before_projecting() {
    use gqlift::{
        contract::ExecutionError,
        execution::{ExecutionBudget, ExecutionLimits},
    };
    use schema::operations::update;
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let endpoint = Endpoint::<update::Op>::new("/update", &[])
        .unwrap()
        .project("result")
        .unwrap();
    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(0).build());
    let error = block_on(endpoint.run(&Api, context.with_budget(&budget)).call()).unwrap_err();
    let ExecutionError::Fields { errors } = error else {
        panic!("{error:?}")
    };
    assert_eq!(errors[0].error.code(), Some("execution_limit"));
    assert_eq!(state.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[test]
fn endpoint_encoding_retains_request_rejections() {
    use gqlift_openapi::ExecutionError;
    let error = {
        let response: gqlift::Response<schema::operations::failed::Data<'_>> =
            gqlift::wiring::introspection_disabled();
        response
            .encode_endpoint_into(
                gqlift::contract::EndpointEncoding::builder(&mut Vec::new()).build(),
            )
            .unwrap_err()
    };
    let ExecutionError::Request { source } = error else {
        panic!("{error:?}")
    };
    assert_eq!(source.code(), Some("introspection_disabled"));
}

mod broken_encoding {
    use gqlift::{
        contract::{Execute, OperationType, ResponseFields},
        execution::{Completed, CompletionStatus},
    };

    use super::{Api, AtomicUsize, InputError, schema};

    pub(super) struct Broken;
    pub(super) struct Data;
    impl OperationType for Broken {
        const CONTRACT: &'static gqlift::contract::Operation = &schema::operations::null::CONTRACT;
        type Inputs<'a> = ();
        fn decode(_: &(impl gqlift::contract::EndpointInput + ?Sized)) -> Result<(), InputError> {
            Ok(())
        }
    }
    impl Completed<'_> for Data {
        fn encode_data(
            &self,
            output: &mut gqlift::wiring::output::Buffer<'_>,
        ) -> Result<(), gqlift::wiring::output::Aborted> {
            output.extend_from_slice(b"{partial")?;
            Err(output.fail(serde_json::Error::io(std::io::Error::other(
                "serialization failed",
            ))))
        }
        fn take_errors(
            &mut self,
            _: &mut Vec<gqlift::FieldError>,
            _on_error: gqlift::execution::ErrorBehavior,
        ) -> CompletionStatus {
            CompletionStatus::Complete
        }
    }
    impl ResponseFields for Data {
        type Op = Broken;
        const CONTRACT: &'static gqlift::contract::Operation = Broken::CONTRACT;
        fn encode_field(
            &self,
            _: &str,
            output: &mut gqlift::wiring::output::Buffer<'_>,
        ) -> Option<Result<(), gqlift::wiring::output::Aborted>> {
            Some(self.encode_data(output))
        }
    }
    impl Execute<Api> for Broken {
        type Request = AtomicUsize;
        type Loaders = ();
        type Storage = ();
        type Data<'a> = Data;
        fn execute<'a>(
            _: &'a Api,
            _: gqlift::BorrowedResolverContext<'a, AtomicUsize, ()>,
            (): &'a (),
            (): &'a mut (),
        ) -> impl Future<Output = gqlift::Response<'a, Data>> + Send + 'a
        where
            Api: 'a,
            Self::Request: 'a,
            Self::Loaders: 'a,
            Self::Storage: 'a,
        {
            std::future::ready(gqlift::wiring::completed(
                Data,
                Vec::new(),
                CompletionStatus::Complete,
            ))
        }
        fn run_into<'a>(
            _: &'a Api,
            _: gqlift::BorrowedResolverContext<'a, AtomicUsize, ()>,
            _: &'a (impl gqlift::contract::EndpointInput + ?Sized),
            encoding: gqlift::contract::EndpointEncoding<'a>,
        ) -> impl Future<
            Output = Result<gqlift::contract::EncodedEndpoint, gqlift_openapi::ExecutionError>,
        > + Send
        + 'a
        where
            Api: 'a,
            Self::Request: 'a,
            Self::Loaders: 'a,
        {
            std::future::ready(
                gqlift::wiring::completed(Data, Vec::new(), CompletionStatus::Complete)
                    .encode_endpoint_into(encoding),
            )
        }
    }
}

#[test]
fn endpoint_runner_discards_partial_serialization() {
    for projected in [false, true] {
        let endpoint = Endpoint::<broken_encoding::Broken>::new("/broken", &[]).unwrap();
        let endpoint = if projected {
            endpoint.project("missing").unwrap()
        } else {
            endpoint
        };
        let context = ResolverContext::new(AtomicUsize::new(0), ());
        let mut output = b"prefix:".to_vec();
        let error = block_on(endpoint.run_into(&Api, &context, &mut output).call()).unwrap_err();
        std::assert_matches!(error, gqlift_openapi::ExecutionError::Encoding { .. });
        assert_eq!(output, b"prefix:");
    }
}

#[test]
#[ignore = "Run alone because allocation counts are process-wide"]
fn repeated_scalar_allocations() {
    let endpoint = endpoint();
    let path = [("person", "1")];
    let mut duplicate = None;
    for count in [1, 2, 4096] {
        let query = vec![("pageSize", "3"); count];
        let region = stats_alloc::Region::new(super::ALLOCATOR);
        let result = endpoint.bind(&path, &query, None);
        let stats = region.change();
        println!("{count} scalar pairs: {stats:?}");
        if count == 1 {
            assert!(result.is_ok());
        } else {
            assert_eq!(result.err().unwrap().code(), "input_duplicate_parameter");
            assert_eq!(stats, *duplicate.get_or_insert(stats));
        }
    }
}

#[test]
fn duplicate_errors_keep_binding_precedence() {
    let endpoint = endpoint();
    let path = [("person", "a"), ("person", "b"), ("person", "")];
    let query = [("pageSize", "3"), ("pageSize", "4")];
    let error = |path: &[(&str, &str)], query: &[(&str, &str)], body: &Value| {
        endpoint.bind(path, query, Some(body)).err().unwrap()
    };
    diagnostic(
        &error(&path, &query, &json!({})),
        "input_type",
        &json!(["id"]),
    );
    diagnostic(
        &error(&path[..2], &query, &json!({})),
        "input_duplicate_parameter",
        &json!(["id"]),
    );
    diagnostic(
        &error(&path, &query, &json!({"extra": 1})),
        "input_unknown_parameter",
        &json!(["body", "extra"]),
    );
    diagnostic(
        &error(
            &path,
            &[("where", "{}"), ("where", "{}"), ("zzz", ""), ("aaa", "")],
            &json!({}),
        ),
        "input_unknown_parameter",
        &json!(["query", "aaa"]),
    );
}

#[test]
fn parameter_index_is_only_a_hint() {
    use gqlift::{contract::OperationType, input::Input};

    struct Reordered;
    impl OperationType for Reordered {
        const CONTRACT: &'static gqlift::contract::Operation =
            &schema::operations::transport::CONTRACT;
        type Inputs<'a> = ();
        fn decode(
            values: &(impl gqlift::contract::EndpointInput + ?Sized),
        ) -> Result<(), InputError> {
            values.validate_for(Self::CONTRACT.variables)?;
            assert_eq!(
                values.validate_for(&[]).unwrap_err().code(),
                "schema_mismatch"
            );
            for index in [1, usize::MAX] {
                assert!(
                    matches!(values.get_at(index, "id")?, Input::Value(gqlift::input::Value::Text(v)) if v == "007")
                );
            }
            assert!(matches!(values.get_at(0, "unknown")?, Input::Missing));
            Ok(())
        }
    }

    let endpoint = Endpoint::<Reordered>::new("/people/{id}", &[]).unwrap();
    endpoint
        .bind(&[("id", "007")], &[], None)
        .unwrap()
        .decode()
        .unwrap();
}

#[test]
fn body_root_uses_input_object_schema_and_combines_path_and_query() {
    let endpoint = schema::operations::filter_people::endpoints::search().unwrap();
    let path = [("id", "007")];
    let body = gqlift_server::IndexedJson::parse(
        br#"{"ids":["1"],"next":{"ids":["2"]}}"#.as_slice().into(),
    )
    .unwrap();
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    let response = block_on(
        endpoint
            .run(&Api, &context)
            .path(&path)
            .query(&[("limit", "3")])
            .body(&body)
            .call(),
    )
    .unwrap();
    assert_eq!(response.body, br#"["007"]"#);
    let doc = openapi::document("People", Method::Post, "Search", &endpoint);
    let route = &doc["paths"][endpoint.path()]["post"];
    assert_eq!(route["parameters"].as_array().unwrap().len(), 2);
    assert_eq!(route["requestBody"]["required"], true);
    assert_eq!(
        doc["components"]["schemas"]["Search.RequestBody"],
        json!({
            "$ref":"#/components/schemas/Filter", "description":"Search criteria."
        })
    );
    assert!(
        endpoint
            .bind(&path, &[], Some(&json!({})))
            .unwrap()
            .decode()
            .is_ok()
    );
    let missing = endpoint
        .bind(&path, &[], None)
        .unwrap()
        .decode()
        .unwrap_err();
    let diagnostic = endpoint.input_diagnostic(&missing);
    assert_eq!(diagnostic.detail, "Request body is required.");
    assert_eq!(json!(diagnostic.path), json!(["body"]));
    for (body, code, location) in [
        (
            json!({"input":{}}),
            "input_unknown_field",
            json!(["body", "input"]),
        ),
        (
            json!({"next":{"ids":[1]}}),
            "input_type",
            json!(["body", "next", "ids", 0]),
        ),
        (json!({"ids":"1"}), "input_type", json!(["body", "ids"])),
    ] {
        let error = endpoint
            .bind(&path, &[], Some(&body))
            .unwrap()
            .decode()
            .unwrap_err();
        let diagnostic = endpoint.input_diagnostic(&error);
        assert_eq!(diagnostic.code, code);
        assert_eq!(json!(diagnostic.path), location);
        if location == json!(["body", "next", "ids", 0]) {
            assert_eq!(
                diagnostic.detail,
                r#"Body field "next.ids[0]" must be a string."#
            );
        }
    }
}

#[test]
fn body_root_runtime_registration_handles_omission_and_defaults() {
    use schema::operations::{endpoint_field_defaults, people};
    let root = Binding::BodyRoot { variable: "filter" };
    assert!(Endpoint::<people::Op>::new("/", &[root]).is_err());
    assert!(Endpoint::<people::Op>::new("/", &[Binding::BodyRoot { variable: "limit" }]).is_err());
    let endpoint = Endpoint::<people::Op>::new(
        "/",
        &[
            root,
            Binding::Query {
                variable: "limit",
                name: "limit",
            },
            Binding::QueryJson {
                variable: "score",
                name: "score",
            },
            Binding::Query {
                variable: "details",
                name: "details",
            },
        ],
    )
    .unwrap();
    endpoint.bind(&[], &[], None).unwrap().decode().unwrap();
    for invalid in [json!(null), json!([]), json!("text")] {
        let Err(error) = endpoint.bind(&[], &[], Some(&invalid)) else {
            panic!("expected object error")
        };
        assert_eq!(endpoint.input_diagnostic(&error).code, "body_object");
    }
    let doc = openapi::document("People", Method::Post, "Search", &endpoint);
    assert_eq!(doc["paths"]["/"]["post"]["requestBody"]["required"], false);
    assert_eq!(
        doc["components"]["schemas"]["Search.RequestBody"],
        json!({"$ref":"#/components/schemas/Filter"})
    );
    assert!(endpoint.with_method(Method::Get).is_err());

    let defaulted = Endpoint::<endpoint_field_defaults::Op>::new("/", &[root]).unwrap();
    defaulted.bind(&[], &[], None).unwrap().decode().unwrap();
    let doc = openapi::document("People", Method::Post, "Defaulted", &defaulted);
    assert_eq!(doc["paths"]["/"]["post"]["requestBody"]["required"], false);
    assert!(doc["components"]["schemas"]["Defaulted.RequestBody"]["default"].is_object());
}

#[tokio::test]
async fn header_binding_drives_axum_openapi_and_vary() {
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::Request,
        routing::get,
    };
    use gqlift_axum::EndpointRequest;
    use tower::ServiceExt;

    let endpoint = schema::operations::skip_parent::endpoints::by_header().unwrap();
    let doc = openapi::document("Headers", Method::Get, "ByHeader", &endpoint);
    let route = &doc["paths"]["/by-header"]["get"];
    let parameter = route["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "X-Skip")
        .unwrap();
    assert_eq!(parameter["in"], "header");
    assert_eq!(parameter["style"], "simple");
    assert_eq!(parameter["explode"], false);
    assert_eq!(parameter["required"], true);
    assert_eq!(parameter["schema"]["type"], "boolean");
    assert!(route.get("requestBody").is_none());

    let router = Router::new().route(
        "/by-header",
        get(|request: EndpointRequest| async move {
            let endpoint = schema::operations::skip_parent::endpoints::by_header().unwrap();
            request
                .execute(
                    &endpoint,
                    &Api,
                    &ResolverContext::new(AtomicUsize::new(0), ()),
                )
                .await
        }),
    );
    for (values, expected) in [
        (vec!["true"], Some(json!({}))),
        (vec!["false"], Some(json!({"people":[{"name":"Ada"}]}))),
        (vec![], None),
        (vec!["no"], None),
        (vec!["false", "true"], None),
    ] {
        let mut request = Request::get("/by-header").header("X-Other", "ignored");
        for &value in &values {
            request = request.header("x-sKip", value);
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        if let Some(expected) = expected {
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["vary"], "x-skip");
            let revalidate = Request::get("/by-header")
                .header("X-Skip", values[0])
                .header("If-None-Match", &response.headers()["etag"])
                .body(Body::empty())
                .unwrap();
            let hit = router.clone().oneshot(revalidate).await.unwrap();
            assert_eq!(hit.status(), 304);
            assert_eq!(hit.headers()["vary"], "x-skip");
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
        } else {
            assert_eq!(response.status(), 422);
        }
    }
}

#[test]
fn header_binding_defaults_diagnostics_and_conflicts() {
    use axum::http::{HeaderMap, HeaderValue};
    type Skip = Endpoint<schema::operations::skip_parent::Op>;
    let header = |name| Binding::Header {
        variable: "skip",
        name,
    };
    for name in [
        "bad name",
        "*",
        "Accept",
        "Cookie",
        "AUTHORIZATION",
        "Content-Type",
        "Content-Length",
    ] {
        assert!(Skip::new("/", &[header(name)]).is_err());
    }
    assert!(
        Skip::new("/", &[header("If-None-Match")])
            .unwrap()
            .with_method(Method::Get)
            .unwrap()
            .with_conditional_get()
            .validate_http()
            .is_err()
    );
    assert!(
        Skip::new("/", &[header("X-Skip")])
            .unwrap()
            .with_request_headers(serde_json::Map::from_iter([(
                "x-skip".into(),
                json!({"schema":{"type":"boolean"}})
            )]))
            .is_err()
    );
    let limit = Binding::Header {
        variable: "limit",
        name: "X-Limit",
    };
    type People = Endpoint<schema::operations::people::Op>;
    assert!(
        People::new(
            "/",
            &[
                limit,
                Binding::Header {
                    variable: "details",
                    name: "x-limit"
                }
            ]
        )
        .is_err()
    );
    let endpoint = People::new("/", &[limit]).unwrap();
    endpoint.bind(&[], &[], None).unwrap().decode().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("X-Limit", HeaderValue::from_bytes(&[0xff]).unwrap());
    let error = endpoint
        .bind_with_headers(&[], &[], Some(&headers), None)
        .err()
        .unwrap();
    let diagnostic = endpoint.input_diagnostic(&error);
    assert_eq!(diagnostic.code, "input_type");
    assert_eq!(json!(diagnostic.path), json!(["header", "X-Limit"]));
}

#[test]
fn header_binding_preserves_path_inference_and_direct_vary() {
    use axum::http::HeaderMap;
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    for name in ["id", "ID"] {
        let endpoint = Endpoint::<schema::operations::transport::Op>::new(
            "/people/{id}",
            &[
                Binding::Header {
                    variable: "score",
                    name,
                },
                Binding::Query {
                    variable: "limit",
                    name: "limit",
                },
            ],
        )
        .unwrap()
        .project("chosen")
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("id", "7".parse().unwrap());
        let mut bytes = Vec::new();
        let output = block_on(
            endpoint
                .run_into(&Api, &context, &mut bytes)
                .path(&[("id", "007")])
                .query(&[("limit", "3")])
                .headers(&headers)
                .body(&json!({"flag":false}))
                .call(),
        )
        .unwrap();
        assert_eq!(bytes, br#"["007"]"#);
        assert_eq!(
            output.vary.iter().collect::<Vec<_>>(),
            ["accept-language", "id"]
        );
        headers.insert("id", "11".parse().unwrap());
        assert!(
            endpoint
                .bind_with_headers(&[("id", "007")], &[], Some(&headers), None)
                .unwrap()
                .decode()
                .is_err()
        );
    }
}

#[test]
fn header_binding_conditional_get_merges_execution_and_response_dependencies() {
    use axum::http::HeaderMap;
    let endpoint = Endpoint::<schema::operations::find::Op>::new(
        "/find",
        &[Binding::Header {
            variable: "state",
            name: "X-State",
        }],
    )
    .unwrap()
    .with_method(Method::Get)
    .unwrap()
    .with_vary(&["X-STATE", "X-Tenant"])
    .unwrap()
    .with_conditional_get();
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    let mut headers = HeaderMap::new();
    for state in [None, Some("ACTIVE")] {
        if let Some(value) = state {
            headers.insert("x-state", value.parse().unwrap());
        }
        let output = block_on(endpoint.run(&Api, &context).headers(&headers).call()).unwrap();
        assert_eq!(
            output.vary.iter().collect::<Vec<_>>(),
            ["x-missing", "x-state"]
        );
        assert_eq!(
            endpoint
                .representation_vary(&output.vary)
                .iter()
                .collect::<Vec<_>>(),
            ["x-missing", "x-state", "x-tenant"]
        );
        let first = endpoint.respond(output.clone()).call().unwrap();
        assert_eq!(first.headers()["vary"], "x-missing, x-state, x-tenant");
        headers.insert("if-none-match", first.headers()["etag"].clone());
        let hit = endpoint
            .respond(output)
            .request_headers(&headers)
            .call()
            .unwrap();
        assert_eq!(hit.status(), 304);
        assert_eq!(hit.headers()["vary"], first.headers()["vary"]);
    }
    headers.insert("x-state", "UNKNOWN".parse().unwrap());
    assert!(
        endpoint
            .bind_with_headers(&[], &[], Some(&headers), None)
            .unwrap()
            .decode()
            .is_err()
    );
}

#[test]
fn header_binding_invalid_text_respects_unknown_fields_and_declaration_order() {
    use axum::http::{HeaderMap, HeaderValue};
    let endpoint = Endpoint::<schema::operations::transport::Op>::new(
        "/people/{id}",
        &[
            Binding::Header {
                variable: "score",
                name: "X-Score",
            },
            Binding::Query {
                variable: "limit",
                name: "limit",
            },
        ],
    )
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-score",
        HeaderValue::from_bytes("café".as_bytes()).unwrap(),
    );
    let error = |query: &[(&str, &str)], body: &Value| {
        endpoint
            .bind_with_headers(&[("id", "7")], query, Some(&headers), Some(body))
            .err()
            .unwrap()
    };
    let duplicate = [("limit", "1"), ("limit", "2")];
    diagnostic(
        &error(&duplicate, &json!({"extra":1})),
        "input_unknown_parameter",
        &json!(["body", "extra"]),
    );
    diagnostic(
        &error(&duplicate, &json!({})),
        "input_duplicate_parameter",
        &json!(["limit"]),
    );
    diagnostic(&error(&[], &json!({})), "input_type", &json!(["score"]));
}
