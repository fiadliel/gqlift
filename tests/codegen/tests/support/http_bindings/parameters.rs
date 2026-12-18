//! Parameter decoding, duplicate handling, and diagnostics.

use super::*;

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
#[ignore = "Run alone because allocation counts are process-wide"]
fn repeated_scalar_allocations() {
    let endpoint = endpoint();
    let path = [("person", "1")];
    let mut duplicate = None;
    for count in [1, 2, 4096] {
        let query = vec![("pageSize", "3"); count];
        let region = stats_alloc::Region::new(crate::ALLOCATOR);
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
