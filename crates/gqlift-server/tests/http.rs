//! HTTP negotiation, envelope validation, and variable-provider parity.

use std::{assert_matches, borrow::Cow};

use gqlift::wiring::input::{self, Expr, Input, Scalar, Type, Value, VariableValues};
use gqlift_server::{
    OperationRequest,
    http::{MediaType, Request, RequestOptions},
};
use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{ACCEPT, CONTENT_TYPE},
};

#[test]
fn response_body_str_borrows_json_and_checks_modified_bytes() {
    let mut response =
        MediaType::Graphql.error(StatusCode::BAD_REQUEST, "invalid", "Invalid query.");
    let body = response.body_str().unwrap();
    assert!(body.contains("Invalid query."));
    assert_eq!(body.as_ptr(), response.body.as_ptr());
    response.body = vec![0xff];
    assert_eq!(response.body_str().unwrap_err().valid_up_to(), 0);
}

#[cfg(gqlift_interpreter)]
static ERROR_SCHEMA: gqlift::dynamic::Metadata = gqlift::dynamic::Metadata {
    sdl: "type Query { greeting(name: String!, count: Int): Secret } type Secret { title: String }",
    introspection: false,
    operation_directives: false,
    objects: &["Query", "Secret"],
    query: 0,
    mutation: None,
    subscription: None,
    enums: &[],
    scalars: &[],
    input_objects: &[],
    fields: &[],
};

#[cfg(gqlift_interpreter)]
#[test]
fn disabled_introspection_matches_the_runtime_hook_response() {
    use gqlift::operation::ExecutionStatus;

    let schema = gqlift::interpreter::Interpreter::new(&ERROR_SCHEMA).unwrap();
    for document in [
        "{ __schema { queryType { name } } }",
        "{ __type(name: \"Query\") { name } }",
        "{ hidden: __schema @skip(if: true) { queryType { name } } }",
        "query Q { ...F } fragment F on Query { hidden: __type(name: \"Query\") { name } }",
    ] {
        let source = schema.parse(document, None).err().unwrap();
        assert!(matches!(
            &source,
            gqlift::interpreter::Error::IntrospectionDisabled
        ));
        assert_eq!(
            source.to_string(),
            gqlift::wiring::introspection_disabled_error().message()
        );
        let error = gqlift_server::Error::Preparation { source };
        for media in [MediaType::Graphql, MediaType::Json] {
            let response = media.resolution_error(&error);
            assert_eq!(response.status, StatusCode::FORBIDDEN, "{document}");
            assert_eq!(response.media, MediaType::Graphql);
            assert_eq!(response.execution_status, ExecutionStatus::RequestError);
            assert_eq!(response.cache_policy, gqlift::CachePolicy::NoStore);
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(
                body,
                serde_json::json!({"errors":[{
                    "message":"Schema introspection is disabled for this request.",
                    "extensions":{"code":"introspection_disabled"}
                }]})
            );

            // Generated allow_introspection hooks reject through this shared
            // failure and mark the encoded response as a request error.
            let mut hook_body = b"{\"errors\":[".to_vec();
            gqlift::wiring::introspection_disabled_error().encode_into(&mut hook_body);
            hook_body.extend_from_slice(b"]}");
            let hook_response = media.success(hook_body, ExecutionStatus::RequestError);
            assert_eq!(response.status, hook_response.status);
            assert_eq!(response.body, hook_response.body);
        }
    }
    assert!(schema.parse("{ __typename }", None).is_ok());

    let other = gqlift_server::Error::Preparation {
        source: gqlift::interpreter::Error::Unsupported {
            feature: "operation_directives_disabled".to_owned(),
        },
    };
    let response = MediaType::Graphql.resolution_error(&other);
    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["errors"][0]["extensions"]["code"], "invalid_operation");
}

#[cfg(gqlift_interpreter)]
#[test]
fn variable_errors_have_readable_messages_across_binding_paths() {
    use std::error::Error as _;

    use gqlift::{dynamic, operation::Kind};

    let definitions = [input::Variable {
        name: "n",
        ty: Type::Scalar(Scalar::String),
        default: Expr::Missing,
    }];
    let plan = dynamic::Plan::builder(&ERROR_SCHEMA, Kind::Query)
        .variables(vec![dynamic::Variable {
            name: "n".to_owned(),
            ty: dynamic::InputType::Scalar(Scalar::String),
            default: dynamic::Expr::Missing,
        }])
        .selections(vec![])
        .roots(vec![])
        .introspection(false)
        .build()
        .unwrap();
    for (variables, code, message, reason) in [
        (
            serde_json::json!({}),
            "input_required",
            "Variable $n of type String! was not provided.",
            None,
        ),
        (
            serde_json::json!({"n": 3}),
            "input_type",
            "Variable $n of type String! has an invalid value.",
            Some("Expected value of type String!, found an integer."),
        ),
        (
            serde_json::json!({"n": 3.5}),
            "input_type",
            "Variable $n of type String! has an invalid value.",
            Some("Expected value of type String!, found a float."),
        ),
        (
            serde_json::json!({"n": true}),
            "input_type",
            "Variable $n of type String! has an invalid value.",
            Some("Expected value of type String!, found a Boolean."),
        ),
        (
            serde_json::json!({"n": []}),
            "input_type",
            "Variable $n of type String! has an invalid value.",
            Some("Expected value of type String!, found a list."),
        ),
        (
            serde_json::json!({"n": {}}),
            "input_type",
            "Variable $n of type String! has an invalid value.",
            Some("Expected value of type String!, found an object."),
        ),
        (
            serde_json::json!({"n": null}),
            "input_non_null",
            "Variable $n of type String! must not be null.",
            None,
        ),
    ] {
        let native = variables.get("n").map_or(Input::Missing, |value| {
            Input::Value(input::from_json(value))
        });
        let body = format!(r#"{{"query":"{{a}}","variables":{variables}}}"#);
        let raw = Request::decode(body.as_bytes(), MediaType::Graphql).unwrap();
        let errors = [
            input::decode_variables(&definitions, &variables).unwrap_err(),
            input::decode_variables(&definitions, &raw.variables).unwrap_err(),
            input::decode_endpoint_variables_cached(&definitions, &variables, &mut input::NoCache)
                .unwrap_err(),
            input::bind_variables(&definitions, vec![native]).unwrap_err(),
            plan.decode_variables(&variables).unwrap_err(),
        ];
        for error in errors {
            assert_eq!(error.to_string(), message);
            let public_message = reason.map_or_else(
                || message.to_owned(),
                |reason| {
                    assert_eq!(error.source().unwrap().to_string(), reason);
                    format!("{message} {reason}")
                },
            );
            for media in [MediaType::Graphql, MediaType::Json] {
                let response = media.input_error(&error);
                assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
                let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
                assert_eq!(
                    body,
                    serde_json::json!({"errors":[{
                        "message": public_message,
                        "extensions": {"code": code, "inputPath": ["n"]}
                    }]})
                );
            }
        }
    }
}

#[test]
fn variable_errors_format_nested_paths_and_graphql_types() {
    static FILTER: input::Object = input::Object {
        name: "Filter",
        fields: &[input::ObjectField {
            name: "names",
            ty: Type::List(&Type::Scalar(Scalar::String)),
            default: Expr::Missing,
        }],
        one_of: false,
    };
    for (ty, variables, message, path) in [
        (
            Type::Nullable(&Type::Scalar(Scalar::String)),
            serde_json::json!({"n": false}),
            "Variable $n of type String has an invalid value. Expected value of type String, found a Boolean.",
            serde_json::json!(["n"]),
        ),
        (
            Type::Nullable(&Type::Object(|| &FILTER)),
            serde_json::json!({"n": 3}),
            "Variable $n of type Filter has an invalid value. Expected value of type Filter, found an integer.",
            serde_json::json!(["n"]),
        ),
        (
            Type::Nullable(&Type::List(&Type::Nullable(&Type::Scalar(Scalar::String)))),
            serde_json::json!({"n": [3]}),
            "Variable $n of type [String] has an invalid value at [0]. Expected value of type String, found an integer.",
            serde_json::json!(["n", 0]),
        ),
        (
            Type::Nullable(&Type::Object(|| &FILTER)),
            serde_json::json!({"n": {"names": ["Ada", 3]}}),
            "Variable $n of type Filter has an invalid value at names[1]. Expected value of type String!, found an integer.",
            serde_json::json!(["n", "names", 1]),
        ),
        (
            Type::List(&Type::Nullable(&Type::List(&Type::Scalar(Scalar::String)))),
            serde_json::json!({"n": [[null]]}),
            "Variable $n of type [[String!]]! must not be null at [0][0].",
            serde_json::json!(["n", 0, 0]),
        ),
        (
            Type::Object(|| &FILTER),
            serde_json::json!({"n": {"names": ["Ada", null]}}),
            "Variable $n of type Filter! must not be null at names[1].",
            serde_json::json!(["n", "names", 1]),
        ),
    ] {
        let definitions = [input::Variable {
            name: "n",
            ty,
            default: Expr::Missing,
        }];
        let error = input::decode_variables(&definitions, &variables).unwrap_err();
        let response = MediaType::Graphql.input_error(&error);
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body["errors"][0]["message"], message);
        assert_eq!(body["errors"][0]["extensions"]["inputPath"], path);
    }
}

#[cfg(gqlift_interpreter)]
#[test]
fn preparation_diagnostics_have_short_messages_and_query_locations() {
    static PUBLIC_SCHEMA: gqlift::dynamic::Metadata = gqlift::dynamic::Metadata {
        introspection: true,
        ..ERROR_SCHEMA
    };
    for metadata in [&ERROR_SCHEMA, &PUBLIC_SCHEMA] {
        let schema = gqlift::interpreter::Interpreter::new(metadata).unwrap();
        for document in ["query { greeting( }", "{\n  missing\n  otherMissing\n}"] {
            let source = schema.parse(document, None).err().unwrap();
            let error = gqlift_server::Error::Preparation { source };
            for media in [MediaType::Graphql, MediaType::Json] {
                let response = media.resolution_error(&error);
                let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
                assert!(body.get("data").is_none());
                let errors = body["errors"].as_array().unwrap();
                assert_ne!(errors.len(), 0);
                for error in errors {
                    let message = error["message"].as_str().unwrap();
                    assert!(!message.contains('\n'));
                    assert!(!message.contains("Error:"));
                    assert!(!message.contains("Help:"));
                    assert!(!message.contains("<schema>"));
                    assert!(
                        error["locations"]
                            .as_array()
                            .is_some_and(|locations| !locations.is_empty())
                    );
                    assert!(error.get("path").is_none());
                }
                if document.contains("missing") {
                    assert_eq!(errors.len(), 2);
                    assert_eq!(
                        errors[0]["locations"],
                        serde_json::json!([{"line":2,"column":3}])
                    );
                    assert_eq!(
                        errors[1]["locations"],
                        serde_json::json!([{"line":3,"column":3}])
                    );
                }
            }
        }
    }
}

#[cfg(gqlift_interpreter)]
#[test]
fn redacted_document_only_diagnostics_retain_their_explanations() {
    use gqlift::interpreter::ErrorDisclosure;

    let redacted = gqlift::interpreter::Interpreter::new(&ERROR_SCHEMA).unwrap();
    let detailed = gqlift::interpreter::Interpreter::builder(&ERROR_SCHEMA)
        .error_disclosure(ErrorDisclosure::Detailed)
        .build()
        .unwrap();
    for (document, expected) in [
        ("{ greeting(name: $n) { title } }", "$n"),
        (
            "query Q($n: String) { greeting(name: \"Ada\") { title } }",
            "unused variable",
        ),
        (
            "query Q($n: String!, $n: String!) { greeting(name: $n) { title } }",
            "declared multiple times",
        ),
        (
            "{ greeting(name: \"Ada\", name: \"Grace\") { title } }",
            "provided multiple times",
        ),
        (
            "query A { __typename } query A { __typename }",
            "operation `A` is defined multiple times",
        ),
        (
            "{ greeting(name: \"Ada\") { ...F } } fragment F on Secret { title } fragment F on Secret { title }",
            "fragment `F` is defined multiple times",
        ),
        ("{ ...F }", "cannot find fragment `F`"),
        (
            "{ __typename } fragment F on Secret { title }",
            "fragment `F` must be used",
        ),
        (
            "{ ...F } fragment F on Query { ...G } fragment G on Query { ...F }",
            "cannot reference itself",
        ),
        (
            "{ __typename } query A { __typename }",
            "anonymous operation cannot be selected",
        ),
    ] {
        for media in [MediaType::Graphql, MediaType::Json] {
            let encode = |schema: &gqlift::interpreter::Interpreter| {
                let source = schema.parse(document, None).err().unwrap();
                media.resolution_error(&gqlift_server::Error::Preparation { source })
            };
            let response = encode(&redacted);
            assert_eq!(
                response.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{document}"
            );
            assert_eq!(response.body, encode(&detailed).body, "{document}");
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert!(
                body["errors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|error| error["message"].as_str().unwrap().contains(expected)),
                "{document}: {body}"
            );
            assert!(body.get("data").is_none());
        }
    }
}

#[cfg(gqlift_interpreter)]
#[test]
fn redacted_mixed_diagnostics_hide_only_schema_dependent_details() {
    let schema = gqlift::interpreter::Interpreter::new(&ERROR_SCHEMA).unwrap();
    let document = "query Q($unused: String) { greeting(name: $missing) { title } misspelled }";
    let source = schema.parse(document, None).err().unwrap();
    let response =
        MediaType::Graphql.resolution_error(&gqlift_server::Error::Preparation { source });
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    let messages: Vec<_> = body["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|error| error["message"].as_str().unwrap())
        .collect();
    assert!(messages.contains(&"The document is not valid for this schema."));
    assert!(messages.iter().any(|message| message.contains("$unused")));
    assert!(messages.iter().any(|message| message.contains("$missing")));
    assert!(
        messages
            .iter()
            .all(|message| !message.contains("Query") && !message.contains("Secret"))
    );
}

#[cfg(gqlift_interpreter)]
#[test]
fn preparation_diagnostics_disclosure_is_independent_of_introspection() {
    use gqlift::interpreter::ErrorDisclosure;

    static HOOK_SCHEMA: gqlift::dynamic::Metadata = gqlift::dynamic::Metadata {
        introspection: true,
        ..ERROR_SCHEMA
    };
    for metadata in [&ERROR_SCHEMA, &HOOK_SCHEMA] {
        for disclosure in [ErrorDisclosure::Redacted, ErrorDisclosure::Detailed] {
            let schema = gqlift::interpreter::Interpreter::builder(metadata)
                .error_disclosure(disclosure)
                .build()
                .unwrap();
            for document in [
                "{ greetin }",
                "{ greeting { title } }",
                "{ greeting(name: 42) { title } }",
                "{ greeting(name: \"Ada\") }",
                "query($n: String) { greeting(name: $n) { title } }",
                "{ ... on Secret { unknown } }",
                "# Query Secret greeting count\n{ greetin }",
                "{ greeting(name: \"Query Secret count\") { unknown } }",
            ] {
                let source = schema.parse(document, None).err().unwrap();
                // Local diagnostics remain available for server-side reporting.
                if document == "{ greetin }" {
                    let gqlift::interpreter::Error::Validation { source } = &source else {
                        panic!("expected a validation error");
                    };
                    assert!(source.to_string().contains("greetin"));
                }
                let error = gqlift_server::Error::Preparation { source };
                for media in [MediaType::Graphql, MediaType::Json] {
                    let response = media.resolution_error(&error);
                    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
                    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
                    for error in body["errors"].as_array().unwrap() {
                        let message = error["message"].as_str().unwrap();
                        if disclosure == ErrorDisclosure::Redacted {
                            assert_eq!(message, "The document is not valid for this schema.");
                        } else {
                            assert_ne!(message, "The document is not valid for this schema.");
                            if document == "{ greetin }" {
                                assert!(message.contains("greetin"));
                                assert!(message.contains("Query"));
                            }
                        }
                        for report_text in ["\n", "Help:", "Did you mean", "<schema>"] {
                            assert!(!message.contains(report_text), "{message}");
                        }
                        assert_eq!(error["extensions"]["code"], "invalid_operation");
                        assert_ne!(error["locations"].as_array().unwrap().len(), 0);
                    }
                }
            }

            let source = schema.parse("{ greeting( }", None).err().unwrap();
            let response =
                MediaType::Graphql.resolution_error(&gqlift_server::Error::Preparation { source });
            assert_eq!(response.status, StatusCode::BAD_REQUEST);
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(body["errors"][0]["extensions"]["code"], "document_parse");
            assert!(
                body["errors"][0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("syntax error")
            );
        }
    }
}

#[test]
fn on_error_decodes_client_selection_and_rejects_unsupported_modes() {
    use gqlift::execution::ErrorBehavior;
    for (extra, expected) in [
        ("", ErrorBehavior::Propagate),
        (",\"onError\":\"PROPAGATE\"", ErrorBehavior::Propagate),
        (",\"onError\":\"NULL\"", ErrorBehavior::Null),
        (",\"onError\":\"\\u004eULL\"", ErrorBehavior::Null),
    ] {
        let body = format!("{{\"query\":\"{{ value }}\"{extra}}}");
        assert_eq!(
            Request::decode(body.as_bytes(), MediaType::Graphql)
                .unwrap()
                .on_error,
            expected
        );
    }
    for value in [
        "\"HALT\"",
        "\"null\"",
        "\"\"",
        "null",
        "false",
        "42",
        "[]",
        "{}",
        "{\"NULL\":null}",
        "{\"PROPAGATE\":null}",
    ] {
        let body = format!("{{\"query\":\"{{ value }}\",\"onError\":{value}}}");
        let response = Request::decode(body.as_bytes(), MediaType::Graphql).unwrap_err();
        assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert!(body.get("data").is_none());
    }
    let duplicate = br#"{"query":"{ value }","onError":"NULL","onError":"PROPAGATE"}"#;
    assert!(Request::decode(duplicate, MediaType::Graphql).is_err());
}

#[test]
fn on_error_get_parameters_follow_the_json_envelope_rules() {
    use gqlift_server::http::get_envelope;
    let body = get_envelope("query=%7Bvalue%7D&onError=NULL", MediaType::Graphql).unwrap();
    assert_eq!(
        Request::decode(&body, MediaType::Graphql).unwrap().on_error,
        gqlift::execution::ErrorBehavior::Null
    );
    assert!(
        get_envelope(
            "query=%7Bvalue%7D&onError=NULL&onError=PROPAGATE",
            MediaType::Graphql
        )
        .is_err()
    );
    for value in ["", "HALT", "null", "NULL%00"] {
        let body = get_envelope(
            &format!("query=%7Bvalue%7D&onError={value}"),
            MediaType::Graphql,
        )
        .unwrap();
        assert!(Request::decode(&body, MediaType::Graphql).is_err());
    }
}

#[cfg(gqlift_interpreter)]
#[test]
fn preparation_limits_are_request_errors_without_partial_data() {
    for resource in [
        "document_bytes",
        "tokens",
        "field_depth",
        "expanded_selections",
        "plan_selections",
    ] {
        let error = gqlift_server::Error::Preparation {
            source: gqlift::interpreter::Error::LimitExceeded { resource, limit: 7 },
        };
        for media in [MediaType::Graphql, MediaType::Json] {
            let response = media.resolution_error(&error);
            assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(response.media, MediaType::Graphql);
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert!(body.get("data").is_none());
            assert_eq!(body["errors"][0]["extensions"]["code"], "query_limit");
            assert_eq!(
                body["errors"][0]["message"],
                format!("{resource} exceeds 7")
            );
        }
    }
}

#[test]
fn custom_scalar_variable_errors_expose_bounds_and_retain_the_codec_cause() {
    use gqlift::wiring::input::Codec as _;
    let error = input::Custom::<std::num::NonZeroU32>::decode(Value::Int(0))
        .unwrap_err()
        .under(gqlift::PathSegment::Field("limit"));
    let response = MediaType::Graphql.input_error(&error);
    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(
        body["errors"][0]["message"],
        "Integer 0 is outside 1 through 4294967295."
    );
    assert_eq!(body["errors"][0]["extensions"]["code"], "scalar_range");
    assert_eq!(
        body["errors"][0]["extensions"]["inputPath"],
        serde_json::json!(["limit"])
    );
    let failure = error.resolver_error();
    assert!(
        std::error::Error::source(&failure)
            .unwrap()
            .is::<gqlift::scalar::Error>()
    );
}

#[test]
fn variable_error_paths_distinguish_variables_and_preserve_nested_locations() {
    use gqlift::{PathSegment, wiring::input::Codec as _};
    for media in [MediaType::Graphql, MediaType::Json] {
        for variable in ["limit", "otherLimit"] {
            let error = input::Custom::<std::num::NonZeroU32>::decode(Value::Int(0))
                .unwrap_err()
                .under(PathSegment::Index(1))
                .under(PathSegment::Field("limits"))
                .under(PathSegment::OwnedField(variable.to_owned()));
            let response = media.input_error(&error);
            assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(response.media, MediaType::Graphql);
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(
                body["errors"][0]["extensions"]["inputPath"],
                serde_json::json!([variable, "limits", 1])
            );
            assert_matches!(body["errors"][0].get("path"), None);
        }
        let error = input::InputError::new(input::InputErrorKind::VariablesObject);
        let response = media.input_error(&error);
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_matches!(body["errors"][0]["extensions"].get("inputPath"), None);
        let error = input::InputError::new(input::InputErrorKind::NonNull)
            .under(PathSegment::Field("required"));
        let response = media.input_error(&error);
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(
            body["errors"][0]["extensions"]["inputPath"],
            serde_json::json!(["required"])
        );
    }
}

#[test]
fn content_negotiation_honors_quality_specific_exclusions_and_parameters() {
    for (accept, expected) in [
        (
            "application/graphql-response+json",
            Some(MediaType::Graphql),
        ),
        ("application/json", Some(MediaType::Json)),
        ("application/*", Some(MediaType::Graphql)),
        ("*/*", Some(MediaType::Graphql)),
        (
            "application/json;q=0.9, application/graphql-response+json;q=0.5",
            Some(MediaType::Json),
        ),
        (
            "*/*;q=1, application/graphql-response+json;q=0",
            Some(MediaType::Json),
        ),
        (
            "application/graphql-response+json; charset=utf-8",
            Some(MediaType::Graphql),
        ),
        (
            "application/json;q=0, application/graphql-response+json;q=0",
            None,
        ),
        (
            "application/json;q=1, application/json;charset=utf-8;q=0",
            None,
        ),
        ("application/json;q=1.001", None),
        ("text/html", None),
        ("application/graphql-response+json;charset=latin1", None),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=UTF-8"),
        );
        headers.insert(ACCEPT, HeaderValue::from_str(accept).unwrap());
        match (MediaType::for_post(&headers), expected) {
            (Ok(actual), Some(expected)) => assert_eq!(actual, expected, "{accept}"),
            (Err(response), None) => {
                assert_eq!(response.status, StatusCode::NOT_ACCEPTABLE, "{accept}");
            }
            (actual, expected) => {
                panic!("unexpected negotiation for {accept}: {actual:?}, {expected:?}")
            }
        }
    }
}

#[test]
fn envelope_distinguishes_invalid_json_from_malformed_requests() {
    for media in [MediaType::Graphql, MediaType::Json] {
        for body in [
            "",
            "{",
            r#"{"query":"{a}","variables":{"x":[1,]}}"#,
            r#"{"query":42,"variables":[7,]}"#,
            r#"{"query":42,"unknown":[1,]}"#,
            r#"{"query":42,"unknown":"\ud800"}"#,
            r#"{"query":"{a}","extensions":{"unused":"\udc00"}}"#,
            r#"{"query":"{a}","variables":{"x":"\ud800","x":1}}"#,
            r#"{"query":"{a}","unknown":"\ud800"}"#,
            r#"{"query":"{a}","query":false,"unknown":[1,]}"#,
            r#"{"query":"{a}"} trailing"#,
            r#"{"query":"{a}","unknown":[1,]}"#,
        ] {
            let response = Request::decode(body.as_bytes(), media).unwrap_err();
            assert_eq!(response.status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(response.media, MediaType::Graphql);
        }
        let response = Request::decode(b"{\"query\":\"\xff\"}", media).unwrap_err();
        assert_eq!(response.status, StatusCode::BAD_REQUEST);
        assert_eq!(response.media, MediaType::Graphql);
        for body in [
            b"{\"query\":\"{a}\",\"unknown\":\"\xff\"}".as_slice(),
            b"{\"query\":\"{a}\",\"extensions\":{\"unknown\":\"\xff\"}}".as_slice(),
        ] {
            let response = Request::decode(body, media).unwrap_err();
            assert_eq!(response.status, StatusCode::BAD_REQUEST);
        }
        for body in [
            "{}",
            "[]",
            r#"["{a}",null,{},null]"#,
            "null",
            "7",
            r#""query""#,
            r#"{"query":42}"#,
            r#"{"operationName":false}"#,
            r#"{"query":"{a}","query":"{b}"}"#,
            r#"{"operationName":"People"}"#,
            r#"{"query":null,"operationName":"People"}"#,
            r#"{"query":null,"operationName":null}"#,
            r#"{"query":"{a}","variables":[7]}"#,
            r#"{"query":"{a}","variables":true}"#,
            r#"{"query":"{a}","extensions":[]}"#,
            r#"{"query":"{a}","extensions":42}"#,
        ] {
            let response = Request::decode(body.as_bytes(), media).unwrap_err();
            assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert_eq!(response.media, MediaType::Graphql);
            let error: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert!(error.get("data").is_none());
            assert_eq!(error["errors"][0]["extensions"]["code"], "invalid_request");
        }
    }
}

#[test]
fn envelope_accepts_optional_null_fields_and_borrows_variables() {
    for body in [
        r#"{"query":"{a}"}"#,
        r#"{"query":"{a}","variables":null}"#,
        r#"{"query":"{a}","extensions":null}"#,
        " \r\n\t{\"query\":\"{a}\",\"extensions\": { \"nested\": [null, {\"flag\":true}] }} \r\n",
        r#"{"query":"{a}","operationName":null,"extensions": { "trace":true }}"#,
    ] {
        let request = Request::decode(body.as_bytes(), MediaType::Graphql).unwrap();
        assert_matches!(request.variables.get("ids").unwrap(), Input::Missing);
    }
    let request = Request::decode(
        br#"{"query":"{a}","variables":{"text":"borrowed"}}"#,
        MediaType::Graphql,
    )
    .unwrap();
    assert_matches!(
        request.variables.get("text").unwrap(),
        Input::Value(Value::Text(Cow::Borrowed("borrowed")))
    );
}

#[test]
fn document_policy_and_selection() {
    use gqlift_server::{Document, DocumentPolicy};
    let options = RequestOptions::builder()
        .document_policy(DocumentPolicy::TrustedOnly)
        .build();
    for media in [MediaType::Graphql, MediaType::Json] {
        for body in [
            r#"{"operationName":"People"}"#,
            r#"{"query":null,"operationName":"People"}"#,
            r#"{"documentId":"a","query":"{a}"}"#,
            r#"{"documentId":"a","documentId":"b"}"#,
            r#"{"documentId":42}"#,
            r#"{"documentId":""}"#,
            r#"{"documentId":null}"#,
            r#"{"query":null,"documentId":null}"#,
            "{}",
        ] {
            assert!(Request::decode(body.as_bytes(), media).is_err(), "{body}");
            assert!(Request::decode_with_options(body.as_bytes(), media, options).is_err());
        }
        let body = br#"{"documentId":"x-app:abc","operationName":"People"}"#;
        for policy in [options, RequestOptions::default()] {
            let persisted = br#"{"query":null,"documentId":"x-app:abc"}"#;
            let request = Request::decode_with_options(persisted, media, policy).unwrap();
            assert_eq!(
                request.operation().unwrap().document,
                Document::Id("x-app:abc")
            );
            let conflict = br#"{"query":"{a}","documentId":"x-app:abc"}"#;
            let error = Request::decode_with_options(conflict, media, policy).unwrap_err();
            let response: serde_json::Value = serde_json::from_slice(&error.body).unwrap();
            assert_eq!(
                response["errors"][0]["message"],
                "Supply exactly one of query or nonempty documentId."
            );
            let request = Request::decode_with_options(body, media, policy).unwrap();
            assert_matches!(
                request.operation().unwrap(),
                OperationRequest {
                    document: Document::Id("x-app:abc"),
                    operation_name: Some("People")
                }
            );
        }
        let text = br#"{"query":"query People {a}","documentId":null,"operationName":"People"}"#;
        assert!(Request::decode_with_options(text, media, options).is_err());
        assert_matches!(
            Request::decode(text, media).unwrap().operation().unwrap(),
            OperationRequest {
                document: Document::Text("query People {a}"),
                operation_name: Some("People")
            }
        );
    }
}

#[test]
fn custom_scalar_variables_preserve_integer_tokens_in_both_providers() {
    use gqlift::scalars::{BoundedI64, BoundedU64, serde_json::Json};
    use input::{NoCache, parse_custom_cached};

    type Signed = BoundedI64<{ i64::MIN }, { i64::MAX }>;
    type Unsigned = BoundedU64<0, { u64::MAX }>;
    for token in [
        "-9223372036854775809",
        "18446744073709551616",
        "170141183460469231731687303715884105728",
    ] {
        let body = format!(r#"{{"x":{token},"nested":{{"items":[{token}]}}}}"#);
        let raw = gqlift_server::JsonVariables::parse(&body).unwrap();
        let json: Json = serde_json::from_str(&body).unwrap();
        for provider in [&raw as &dyn VariableValues, &json] {
            let Input::Value(value) = provider.get("x").unwrap() else {
                panic!()
            };
            for error in [
                parse_custom_cached::<Signed>(value.clone(), &NoCache).unwrap_err(),
                parse_custom_cached::<Unsigned>(value.clone(), &NoCache).unwrap_err(),
                parse_custom_cached::<Json>(value, &NoCache).unwrap_err(),
            ] {
                assert_eq!(error.code(), "scalar_range", "{token}");
            }
            let Input::Value(nested) = provider.get("nested").unwrap() else {
                panic!()
            };
            let error = parse_custom_cached::<Json>(nested, &NoCache).unwrap_err();
            assert_eq!(error.code(), "scalar_range");
            assert_eq!(
                error.path(),
                &[
                    gqlift::PathSegment::OwnedField("items".into()),
                    gqlift::PathSegment::Index(0)
                ]
            );
        }
    }

    let body = r#"{"min":-9223372036854775808,"max":18446744073709551615,"unsafe":9007199254740993.0,"safe":9007199254740991.0,"nested":[1.25,1e20,18446744073709551615]}"#;
    let raw = gqlift_server::JsonVariables::parse(body).unwrap();
    let json: Json = serde_json::from_str(body).unwrap();
    for provider in [&raw as &dyn VariableValues, &json] {
        let get = |name| match provider.get(name).unwrap() {
            Input::Value(value) => value,
            _ => panic!("missing {name}"),
        };
        assert_eq!(
            parse_custom_cached::<Signed>(get("min"), &NoCache)
                .unwrap()
                .get(),
            i64::MIN
        );
        assert_eq!(
            parse_custom_cached::<Unsigned>(get("max"), &NoCache)
                .unwrap()
                .get(),
            u64::MAX
        );
        assert!(parse_custom_cached::<Signed>(get("unsafe"), &NoCache).is_err());
        assert!(parse_custom_cached::<Unsigned>(get("unsafe"), &NoCache).is_err());
        assert_eq!(
            parse_custom_cached::<Signed>(get("safe"), &NoCache)
                .unwrap()
                .get(),
            9_007_199_254_740_991
        );
        let nested = parse_custom_cached::<Json>(get("nested"), &NoCache).unwrap();
        assert_eq!(nested[0].as_f64(), Some(1.25));
        assert_eq!(nested[1].as_f64(), Some(1e20));
        assert_eq!(nested[2].as_u64(), Some(u64::MAX));
    }
}

#[test]
fn id_variables_reject_ambiguous_floats_and_preserve_exact_digits() {
    let definitions = [input::Variable {
        name: "x",
        ty: Type::Scalar(Scalar::Id),
        default: Expr::Missing,
    }];
    for (token, expected) in [
        ("18446744073709551616", None),
        ("18446744073709551617", None),
        ("-9223372036854775809", None),
        ("9007199254740992.0", None),
        ("-9007199254740992.0", None),
        ("9007199254740991.0", Some("9007199254740991")),
        ("9007199254740993", Some("9007199254740993")),
        ("18446744073709551615", Some("18446744073709551615")),
        (r#""18446744073709551617""#, Some("18446744073709551617")),
    ] {
        let variables = format!(r#"{{"x":{token}}}"#);
        let raw = gqlift_server::JsonVariables::parse(&variables).unwrap();
        let json: serde_json::Value = serde_json::from_str(&variables).unwrap();
        for provider in [&raw as &dyn VariableValues, &json] {
            let result = input::decode_variables(&definitions, provider);
            if let Some(expected) = expected {
                assert_matches!(
                    &result.unwrap()[..],
                    [Input::Value(Value::Text(id))] if id == expected
                );
            } else {
                assert_eq!(result.unwrap_err().code(), "input_type", "{token}");
            }
        }
    }
}

#[test]
fn raw_and_basic_json_variables_apply_the_same_numeric_and_nested_rules() {
    for (scalar, text) in [
        (Scalar::Int, "2147483647"),
        (Scalar::Int, "2147483648"),
        (Scalar::Int, "1.0"),
        (Scalar::Int, "-2147483649"),
        (Scalar::Int, "18446744073709551615"),
        (Scalar::Float, "1.25"),
        (Scalar::Float, "-0.0"),
        (Scalar::Float, "1e20"),
        (Scalar::Id, "18446744073709551615"),
        (Scalar::Id, r#""escaped\nID""#),
        (Scalar::String, "null"),
        (Scalar::Boolean, "true"),
    ] {
        let body = format!(r#"{{"query":"{{a}}","variables":{{"x":{text}}}}}"#);
        let raw = Request::decode(body.as_bytes(), MediaType::Graphql).unwrap();
        let json: serde_json::Value = serde_json::from_str(&format!(r#"{{"x":{text}}}"#)).unwrap();
        let ty = match scalar {
            Scalar::Int => &Type::Scalar(Scalar::Int),
            Scalar::Float => &Type::Scalar(Scalar::Float),
            Scalar::Id => &Type::Scalar(Scalar::Id),
            Scalar::String => &Type::Scalar(Scalar::String),
            Scalar::Boolean => &Type::Scalar(Scalar::Boolean),
        };
        let definitions = [input::Variable {
            name: "x",
            ty: Type::Nullable(ty),
            default: Expr::Missing,
        }];
        assert_eq!(
            format!(
                "{:?}",
                input::decode_variables(&definitions, &raw.variables)
            ),
            format!("{:?}", input::decode_variables(&definitions, &json)),
            "{text}"
        );
    }
    let request = Request::decode(br#"{"query":"{a}","variables":{"x":{"a":"old","a":"new","escaped":"A\nB","nested":[null,true,42]}}}"#, MediaType::Graphql).unwrap();
    let Input::Value(Value::Object(fields)) = request.variables.get("x").unwrap() else {
        panic!("object")
    };
    assert_eq!(fields.len(), 3);
    assert_matches!(
        &fields[0],
        (
            Cow::Borrowed("a"),
            Input::Value(Value::Text(Cow::Borrowed("new")))
        )
    );
}

#[test]
fn errors_use_negotiated_status_rules_and_escape_messages() {
    let error = gqlift_server::Error::UnknownOperation {
        name: "bad\n\"name\"".to_owned(),
    };
    for media in [MediaType::Graphql, MediaType::Json] {
        let response = media.resolution_error(&error);
        assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response.media, MediaType::Graphql);
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert!(body.get("data").is_none());
        assert_eq!(body["errors"][0]["extensions"]["code"], "unknown_operation");
        assert_eq!(
            body["errors"][0]["message"],
            r#"Operation name "bad\n\"name\"" does not match the document."#
        );
    }
}

#[cfg(gqlift_interpreter)]
#[test]
fn unknown_operation_names_list_the_operations_in_the_document() {
    use gqlift::interpreter::{ErrorDisclosure, Interpreter};

    for disclosure in [ErrorDisclosure::Redacted, ErrorDisclosure::Detailed] {
        let schema = Interpreter::builder(&ERROR_SCHEMA)
            .error_disclosure(disclosure)
            .build()
            .unwrap();
        let source = schema
            .parse(
                "query Greet { greeting(name: \"Ada\") { title } }",
                Some("Greeting"),
            )
            .unwrap_err();
        let error = gqlift_server::Error::Preparation { source };
        for media in [MediaType::Graphql, MediaType::Json] {
            let response = media.resolution_error(&error);
            assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(
                body,
                serde_json::json!({"errors": [{
                    "message": "No operation named 'Greeting'. Did you mean `Greet`? Available operations: Greet.",
                    "extensions": {"code": "invalid_operation"}
                }]})
            );
        }
    }
}

#[cfg(gqlift_interpreter)]
#[test]
fn document_syntax_validation_and_operation_selection_have_distinct_statuses_and_codes() {
    use gqlift::dynamic;

    static SCHEMA: dynamic::Metadata = dynamic::Metadata {
        sdl: "type Query { a: String }",
        introspection: false,
        operation_directives: false,
        objects: &["Query"],
        query: 0,
        mutation: None,
        subscription: None,
        enums: &[],
        scalars: &[],
        input_objects: &[],
        fields: &[dynamic::Field {
            owner: 0,
            name: "a",
            arguments: &[],
            output: None,
            objects: &[],
        }],
    };

    let schema = gqlift::interpreter::Interpreter::new(&SCHEMA).unwrap();
    for (document, name, expected) in [
        ("{", None, StatusCode::BAD_REQUEST),
        ("query { a( }", None, StatusCode::BAD_REQUEST),
        ("{ missing }", None, StatusCode::UNPROCESSABLE_ENTITY),
        (
            "query A { a } query A { a }",
            Some("A"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "type Extra { value: String } query A { a }",
            Some("A"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "query A { a } query B { a }",
            None,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "query A { a }",
            Some("Missing"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let source = schema.parse(document, name).err().unwrap();
        match (&source, expected) {
            (gqlift::interpreter::Error::Parse { .. }, StatusCode::BAD_REQUEST)
            | (
                gqlift::interpreter::Error::Validation { .. }
                | gqlift::interpreter::Error::Operation { .. },
                StatusCode::UNPROCESSABLE_ENTITY,
            ) => {}
            _ => panic!("unexpected preparation error: {source:?}"),
        }
        let error = gqlift_server::Error::Preparation { source };
        for media in [MediaType::Graphql, MediaType::Json] {
            let response = media.resolution_error(&error);
            assert_eq!(response.status, expected, "{document}");
            assert_eq!(response.media, MediaType::Graphql);
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert!(body.get("data").is_none());
            assert_eq!(
                body["errors"][0]["extensions"]["code"],
                if expected == StatusCode::BAD_REQUEST {
                    "document_parse"
                } else {
                    "invalid_operation"
                },
                "{document}"
            );
        }
    }
}

#[test]
fn execution_status_uses_encoder_metadata_and_preserves_owned_bytes() {
    use gqlift::operation::ExecutionStatus;

    for media in [MediaType::Graphql, MediaType::Json] {
        for (body, status, expected) in [
            (
                r#"{"errors":[{"message":"denied"}]}"#,
                ExecutionStatus::RequestError,
                403,
            ),
            (r#"{"data":{"value":-0.0}}"#, ExecutionStatus::Success, 200),
            (r#"{"data":null}"#, ExecutionStatus::Success, 200),
            (
                r#"{"data":{"errors":["nested"]}}"#,
                ExecutionStatus::Success,
                200,
            ),
            (
                r#"{"data":{"value":null},"errors":[{"message":"failed"}]}"#,
                ExecutionStatus::FieldErrors,
                294,
            ),
            (
                r#"{"data":null,"errors":[{"message":"failed"}]}"#,
                ExecutionStatus::FieldErrors,
                294,
            ),
        ] {
            let bytes = body.as_bytes().to_vec();
            let pointer = bytes.as_ptr();
            let mut response = media.success(bytes, status);
            let expected = if media == MediaType::Json && status == ExecutionStatus::FieldErrors {
                200
            } else {
                expected
            };
            assert_eq!(response.status.as_u16(), expected, "{body}");
            assert_eq!(response.execution_status, status);
            assert_eq!(response.cache_control(), "no-store");
            if status != ExecutionStatus::Success {
                response.cache_policy =
                    gqlift::CachePolicy::public(std::time::Duration::from_secs(60));
                assert_eq!(response.cache_control(), "no-store");
            }
            assert_eq!(
                response.media,
                if status == ExecutionStatus::RequestError {
                    MediaType::Graphql
                } else {
                    media
                }
            );
            assert_eq!(response.body.as_ptr(), pointer);
            assert_eq!(response.body, body.as_bytes());
        }
    }
}

#[test]
fn non_success_responses_use_graphql_media_and_content_types_include_utf8() {
    assert_eq!(
        MediaType::Graphql.content_type(),
        "application/graphql-response+json; charset=utf-8"
    );
    assert_eq!(
        MediaType::Json.content_type(),
        "application/json; charset=utf-8"
    );
    for media in [MediaType::Graphql, MediaType::Json] {
        for status in [
            StatusCode::BAD_REQUEST,
            StatusCode::UNPROCESSABLE_ENTITY,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            StatusCode::NOT_ACCEPTABLE,
            StatusCode::INTERNAL_SERVER_ERROR,
        ] {
            let response = media.error(status, "test", "failure");
            assert_eq!(response.status, status);
            assert_eq!(response.media, MediaType::Graphql);
        }
    }
}

#[test]
fn response_cache_encoding_rounds_down_and_keeps_errors_uncacheable() {
    use std::time::Duration;

    use gqlift::{CachePolicy, operation::ExecutionStatus};
    let mut response = MediaType::Graphql.success(Vec::new(), ExecutionStatus::Success);
    assert_eq!(response.cache_control(), "no-store");
    for policy in [CachePolicy::Unspecified, CachePolicy::PrivateOnly] {
        response.cache_policy = policy;
        assert_eq!(response.cache_control(), "no-store");
    }
    response.cache_policy = CachePolicy::public(Duration::from_millis(1999));
    assert_eq!(response.cache_control(), "public, max-age=1");
    response.cache_policy = CachePolicy::private(Duration::ZERO);
    assert_eq!(response.cache_control(), "private, max-age=0");
    for status in [201, 202, 203, 206, 207, 208, 226, 299] {
        response.status = StatusCode::from_u16(status).unwrap();
        assert_eq!(response.cache_control(), "private, max-age=0");
    }
    for status in [294, 400, 403, 500] {
        response.status = StatusCode::from_u16(status).unwrap();
        assert_eq!(response.cache_control(), "no-store");
    }
    for media in [MediaType::Graphql, MediaType::Json] {
        for status in [StatusCode::OK, StatusCode::CREATED, StatusCode::ACCEPTED] {
            let mut response = media.error(status, "test_failure", "failure");
            response.cache_policy = CachePolicy::public(Duration::from_secs(60));
            assert_eq!(response.cache_control(), "no-store");
        }
    }
}

#[test]
fn get_parameters_reject_invalid_utf8_and_preserve_real_replacement_characters() {
    use gqlift_server::http::get_envelope;
    for parameters in [
        "que%FFry=x",
        "query=hello+%FF",
        "operationName=%C3",
        "variables=%7B%22id%22%3A%22%FF%22%7D",
    ] {
        let error = get_envelope(parameters, MediaType::Graphql).unwrap_err();
        assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(error.body_str().unwrap().contains("invalid_request"));
    }
    let body = get_envelope("query=%EF%BF%BD+%2B", MediaType::Graphql).unwrap();
    let request = Request::decode(&body, MediaType::Graphql).unwrap();
    assert_eq!(request.query.as_deref(), Some("� +"));
}

#[test]
fn get_parameters_preserve_strings_and_raw_json_and_empty_optional_values() {
    use gqlift_server::http::get_envelope;
    let body = get_envelope(
        "query=%7B+value+%7D&operationName=&variables=&extensions=&ignored=x",
        MediaType::Graphql,
    )
    .unwrap();
    let request = Request::decode(&body, MediaType::Graphql).unwrap();
    assert_eq!(request.query.as_deref(), Some("{ value }"));
    assert_eq!(request.operation_name, None);
    let body = get_envelope("query=query+null+%7B+value+%7D&operationName=null&variables=%7B%22value%22%3A%22a%2Bb%26%3D%C3%A6%22%7D", MediaType::Graphql).unwrap();
    let request = Request::decode(&body, MediaType::Graphql).unwrap();
    assert_eq!(request.operation_name.as_deref(), Some("null"));
    assert!(String::from_utf8(body).unwrap().contains("a+b&=æ"));
    assert_eq!(
        MediaType::for_get(&HeaderMap::new()).unwrap(),
        MediaType::Graphql
    );
}
