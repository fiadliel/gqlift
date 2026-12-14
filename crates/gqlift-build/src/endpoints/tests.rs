use std::assert_matches;

use super::*;

fn endpoint(path: &str, bindings: Vec<Binding>) -> Endpoint {
    Endpoint::builder()
        .operation("Read")
        .name("read")
        .path(path)
        .method(Method::Post)
        .bindings(bindings)
        .build()
}

fn binding(variable: &str, name: &str, source: Source) -> Binding {
    Binding::builder()
        .variable(variable)
        .name(name)
        .source(source)
        .build()
}

#[test]
fn binding_constructors_use_http_names_and_allow_variable_renames() {
    for (binding, source) in [
        (Binding::path("id"), Source::Path),
        (Binding::header("id"), Source::Header),
        (Binding::query("id"), Source::Query),
        (Binding::query_json("id"), Source::QueryJson),
        (Binding::body("id"), Source::Body),
    ] {
        assert_eq!(binding.name, "id");
        assert_eq!(binding.variable, "id");
        assert_eq!(binding.source, source);
        let renamed = binding.variable("bookId");
        assert_eq!(renamed.name, "id");
        assert_eq!(renamed.variable, "bookId");
        assert_eq!(renamed.source, source);
    }
}

#[test]
fn inferred_path_bindings_respect_explicit_bindings_and_method_policy() {
    let schema = Schema::parse_and_validate(
        "type Query { item(id: ID!, other: ID!, first: Int): String }",
        "schema",
    )
    .unwrap();
    let document = ExecutableDocument::parse_and_validate(&schema,
        "query Read($id: ID!, $bookId: ID!, $first: Int) { item(id: $id, other: $bookId, first: $first) }",
        "operations",
    ).unwrap();
    let check = |path, bindings, method| {
        let mut endpoint = endpoint(path, bindings);
        endpoint.method = method;
        validate(&schema, &document, &[endpoint])
    };
    assert!(check("/{id}/{bookId}", vec![Binding::query("first")], Method::Get).is_ok());
    assert!(
        check(
            "/{id}",
            vec![
                Binding::path("id").variable("bookId"),
                Binding::query("id"),
                Binding::query("first")
            ],
            Method::Get
        )
        .is_ok()
    );
    // An explicit rename occupies {id}; $id stays in the body.
    assert!(
        check(
            "/{id}",
            vec![Binding::path("id").variable("bookId")],
            Method::Post
        )
        .is_ok()
    );
    let error = check(
        "/{id}",
        vec![Binding::path("id").variable("bookId")],
        Method::Get,
    )
    .unwrap_err();
    assert!(
        snafu::Report::from_error(error)
            .to_string()
            .contains("GET requires path, query or header bindings")
    );
    // A header for another variable never claims the URL placeholder.
    for name in ["id", "ID"] {
        check(
            "/{id}",
            vec![
                Binding::header(name).variable("bookId"),
                Binding::query("first"),
            ],
            Method::Get,
        )
        .unwrap();
    }
    // An explicit variable binding or a same-named query suppresses inference.
    for bindings in [
        vec![Binding::query("id")],
        vec![Binding::query("id").variable("first")],
    ] {
        let error = check("/{id}", bindings, Method::Post).unwrap_err();
        assert!(
            snafu::Report::from_error(error)
                .to_string()
                .contains("path placeholders without bindings: [\"id\"]")
        );
    }
    let error = check(
        "/{isbn}",
        vec![Binding::path("slug").variable("id")],
        Method::Post,
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Invalid HTTP endpoint Read.read: invalid HTTP endpoint."
    );
    let report = snafu::Report::from_error(error).to_string();
    assert!(report.contains("path placeholders without bindings: [\"isbn\"]; path bindings without placeholders: [\"slug\"]"));
    assert_eq!(
        report
            .matches("path placeholders without bindings:")
            .count(),
        1
    );
}

#[test]
fn inferred_path_bindings_validate_variable_types() {
    for (ty, valid) in [("ID!", true), ("ID", false), ("[ID!]!", false)] {
        let schema = Schema::parse_and_validate(
            format!("type Query {{ item(id: {ty}): String }}"),
            "schema",
        )
        .unwrap();
        let document = ExecutableDocument::parse_and_validate(
            &schema,
            format!("query Read($id: {ty}) {{ item(id: $id) }}"),
            "operations",
        )
        .unwrap();
        let result = validate(&schema, &document, &[endpoint("/{id}", vec![])]);
        assert_eq!(result.is_ok(), valid, "{ty}");
        if !valid {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("path parameters must be non-null scalars or enums")
            );
        }
    }
}

#[test]
fn location_templates_validate_projected_fields_before_generation() {
    let schema = Schema::parse_and_validate(
        "type Query { book: Book! } type Book { id: ID! title: String note: String! rating: Float! isbn: ID! }",
        "schema",
    )
    .unwrap();
    let document = ExecutableDocument::parse_and_validate(&schema, "query Read($show: Boolean! = true) { book { key: id title rating note @include(if: $show) } }", "operations").unwrap();
    for (field, expected) in [
        ("key", None),
        ("id", Some("not selected by Read's projection")),
        ("isbn", Some("not selected by Read's projection")),
        (
            "title",
            Some("must be an unconditional, non-null ID, String, Int, Boolean, or enum"),
        ),
        (
            "note",
            Some("must be an unconditional, non-null ID, String, Int, Boolean, or enum"),
        ),
        (
            "rating",
            Some("must be an unconditional, non-null ID, String, Int, Boolean, or enum"),
        ),
        ("missing", Some("not selected by Read's projection")),
    ] {
        let mut endpoint = endpoint("/books", vec![]);
        endpoint.projection = Some("book".into());
        endpoint.responses = vec![Response::json(201).location(format!("/books/{{{field}}}"))];
        let result = validate(&schema, &document, &[endpoint]);
        match expected {
            None => result.unwrap(),
            Some(expected) => {
                let error = snafu::Report::from_error(result.unwrap_err()).to_string();
                assert!(error.contains(expected), "{field}: {error}");
            }
        }
    }
}

#[test]
fn location_templates_honor_semantic_non_null_fields() {
    let schema = Schema::parse_and_validate("directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION type Query { book: Book @semanticNonNull } type Book { id: ID @semanticNonNull }", "schema").unwrap();
    let document =
        ExecutableDocument::parse_and_validate(&schema, "query Read { book { id } }", "operations")
            .unwrap();
    let mut endpoint = endpoint("/books", vec![]);
    endpoint.projection = Some("book".into());
    endpoint.responses = vec![Response::json(201).location("/books/{id}")];
    validate(&schema, &document, &[endpoint]).unwrap();
}

#[test]
fn on_null_validates_projection_and_response_before_generation() {
    let schema = Schema::parse_and_validate(
        "directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION
         type Query { book: Book strict: Int! semantic: Int @semanticNonNull books: [Book!] }
         type Book { id: ID! }",
        "schema",
    )
    .unwrap();
    let document = ExecutableDocument::parse_and_validate(
        &schema,
        "query Read { result: book { id } strict semantic books { id } }",
        "operations",
    )
    .unwrap();
    let check = |key: Option<&str>, response: Response| {
        let mut route = endpoint("/books", vec![]);
        route.projection = key.map(str::to_owned);
        route.on_null = Some(response);
        validate(&schema, &document, &[route])
    };
    for key in [None, Some("strict"), Some("semantic")] {
        assert_matches!(
            check(key, Response::empty(404)),
            Err(Error::Endpoint {
                source: EndpointError {
                    kind: EndpointErrorKind::OnNullRequiresNullableProjection,
                    ..
                }
            })
        );
    }
    check(Some("books"), Response::empty(204)).unwrap();
    let mut conditional = endpoint("/books", vec![]);
    conditional.method = Method::Get;
    conditional.conditional_get = true;
    conditional.projection = Some("result".into());
    for required in [false, true] {
        conditional.on_null = Some(Response::empty(404).header(
            "eTaG",
            serde_json::json!({"required":required, "schema":{"type":"string"}}),
        ));
        let result = validate(&schema, &document, std::slice::from_ref(&conditional));
        assert_eq!(result.is_err(), required);
    }
    for response in [
        Response::json(404),
        Response::empty(200),
        Response::empty(500),
    ] {
        assert_matches!(
            check(Some("result"), response),
            Err(Error::Endpoint {
                source: EndpointError {
                    kind: EndpointErrorKind::Contract { .. },
                    ..
                }
            })
        );
    }
    let mut route = endpoint("/books", vec![]);
    route.projection = Some("result".into());
    route.responses = vec![Response::json(201).location("/books/{id}")];
    assert!(validate(&schema, &document, std::slice::from_ref(&route)).is_err());
    route.on_null = Some(Response::empty(404));
    validate(&schema, &document, &[route]).unwrap();
}

#[test]
fn endpoint_success_statuses_reject_bodyless_reserved_and_non_success_codes() {
    let schema = Schema::parse_and_validate("type Query { item: String }", "schema").unwrap();
    let document =
        ExecutableDocument::parse_and_validate(&schema, "query Read { item }", "operations")
            .unwrap();
    for &status in response_cases::INVALID_JSON_SUCCESS_STATUSES {
        let mut endpoint = endpoint("/items", vec![]);
        endpoint.responses = vec![Response::json(status)];
        assert_matches!(validate(&schema, &document, &[endpoint]),
            Err(Error::Endpoint {
                source: EndpointError {
                    kind: EndpointErrorKind::Contract {
                        source: ContractError::ResponseStatus { status: rejected },
                    },
                    ..
                }
            }) if rejected == status);
    }
    for &status in response_cases::VALID_JSON_SUCCESS_STATUSES {
        let mut endpoint = endpoint("/items", vec![]);
        endpoint.responses = vec![Response::json(status)];
        validate(&schema, &document, &[endpoint]).unwrap();
    }
}

#[test]
fn response_contracts_and_conditional_get_fail_before_generation() {
    let schema = Schema::parse_and_validate("type Query { item: String }", "schema").unwrap();
    let document =
        ExecutableDocument::parse_and_validate(&schema, "query Read { item }", "operations")
            .unwrap();
    for (case, responses) in response_cases::invalid_response_contracts() {
        let mut endpoint = endpoint("/items", vec![]);
        endpoint.responses = responses;
        assert!(validate(&schema, &document, &[endpoint]).is_err(), "{case}");
    }
    for &status in response_cases::VALID_EMPTY_GET_STATUSES {
        let mut endpoint = endpoint("/items", vec![]);
        endpoint.method = Method::Get;
        endpoint.responses = vec![Response::empty(status)];
        validate(&schema, &document, &[endpoint]).unwrap();
    }
    for responses in response_cases::not_modified_without_ok() {
        let mut endpoint = endpoint("/items", vec![]);
        endpoint.method = Method::Get;
        endpoint.responses = responses;
        assert!(validate(&schema, &document, &[endpoint]).is_err());
    }
    let mut manual = endpoint("/items", vec![]);
    manual.method = Method::Get;
    manual.responses = vec![Response::json(200), Response::empty(304)];
    validate(&schema, &document, &[manual]).unwrap();

    let mut endpoint = endpoint("/items", vec![]);
    endpoint.conditional_get = true;
    assert!(validate(&schema, &document, &[endpoint.clone()]).is_err());
    endpoint.method = Method::Get;
    validate(&schema, &document, &[endpoint.clone()]).unwrap();
    endpoint.vary = vec!["bad name".into()];
    assert!(validate(&schema, &document, &[endpoint]).is_err());
}

#[test]
fn endpoint_methods_reject_incompatible_operations_and_get_bodies() {
    let schema = Schema::parse_and_validate(
        "type Query { item(id: ID): String } type Mutation { update: String } type Subscription { changed: String }", "schema").unwrap();
    let document = ExecutableDocument::parse_and_validate(&schema,
        "query Read($id: ID) { item(id: $id) } mutation Write { update } subscription Events { changed }", "operations").unwrap();
    for method in [Method::Get, Method::Post] {
        let endpoint = Endpoint::builder()
            .operation("Events")
            .name("stream")
            .path("/events")
            .method(method)
            .responses(vec![Response::stream(StreamFormat::ServerSentEvents)])
            .build();
        validate(&schema, &document, std::slice::from_ref(&endpoint)).unwrap();
        let mut stream = endpoint;
        stream.projection = Some("changed".into());
        stream.on_null = Some(Response::empty(404));
        assert_matches!(
            validate(&schema, &document, &[stream]),
            Err(Error::Endpoint {
                source: EndpointError {
                    kind: EndpointErrorKind::Contract {
                        source: ContractError::StreamingPolicy
                    },
                    ..
                }
            })
        );
    }
    for method in [
        Method::Get,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
    ] {
        for (operation, allowed) in [
            ("Read", matches!(method, Method::Get | Method::Post)),
            ("Write", !matches!(method, Method::Get)),
            ("Events", false),
        ] {
            let endpoint = Endpoint::builder()
                .operation(operation)
                .name("route")
                .path("/items")
                .method(method)
                .bindings(if operation == "Read" {
                    vec![binding("id", "id", Source::Query)]
                } else {
                    vec![]
                })
                .build();
            let result = validate(&schema, &document, &[endpoint]);
            if allowed {
                result.unwrap();
            } else {
                assert_matches!(
                    result,
                    Err(Error::Endpoint {
                        source: EndpointError {
                            kind: EndpointErrorKind::Contract {
                                source: ContractError::MethodOperation { .. }
                                    | ContractError::StreamingPolicy,
                            },
                            ..
                        }
                    })
                );
            }
        }
    }
    let endpoint = Endpoint::builder()
        .operation("Read")
        .name("route")
        .path("/items")
        .method(Method::Get)
        .build();
    assert_matches!(
        validate(&schema, &document, &[endpoint]),
        Err(Error::Endpoint {
            source: EndpointError {
                kind: EndpointErrorKind::Contract {
                    source: ContractError::GetBody,
                },
                ..
            }
        })
    );
}

#[test]
fn endpoint_projection_uses_unconditional_collected_response_keys() {
    let schema = Schema::parse_and_validate("type Query { item: String }", "schema").unwrap();
    for (selection, key, valid) in [
        ("alias: item", "alias", true),
        ("alias: item", "item", false),
        ("item @include(if: $show)", "item", false),
        ("item @include(if: true)", "item", true),
        ("item @skip(if: true)", "item", false),
        (
            "item @include(if: $show) item @skip(if: $show)",
            "item",
            false,
        ),
        ("item @include(if: $show) ...Root", "item", true),
        ("...Root @include(if: $show)", "item", false),
    ] {
        // Keep $show used even when the tested root has no variable guard.
        let document = ExecutableDocument::parse_and_validate(&schema, format!(
            "query Read($show: Boolean!) {{ {selection} keep: item @include(if: $show) ...Root @skip(if: true) }} fragment Root on Query {{ item }}"
        ), "operations").unwrap();
        let mut endpoint = endpoint("/items", vec![]);
        endpoint.projection = Some(key.into());
        let result = validate(&schema, &document, &[endpoint]);
        if valid {
            result.unwrap();
        } else {
            assert_matches!(
                result,
                Err(Error::Endpoint {
                    source: EndpointError {
                        kind: EndpointErrorKind::Projection { .. },
                        ..
                    }
                }),
                "{selection}"
            );
        }
    }
}

fn validate_type_binding(ty: &str, source: Source) -> Result<(), Error> {
    let schema = Schema::parse_and_validate(
        format!("scalar Token enum Choice {{ A B }} input Filter {{ text: String }} type Query {{ item(value: {ty}): String }}"), "schema").unwrap();
    let document = ExecutableDocument::parse_and_validate(
        &schema,
        format!("query Read($value: {ty}) {{ item(value: $value) }}"),
        "operations",
    )
    .unwrap();
    let path = if matches!(source, Source::Path) {
        "/items/{value}"
    } else {
        "/items"
    };
    validate(
        &schema,
        &document,
        &[endpoint(path, vec![binding("value", "value", source)])],
    )
}

#[test]
fn body_root_requires_one_input_object_and_no_other_body_fields() {
    for ty in ["Filter", "Filter!"] {
        validate_type_binding(ty, Source::BodyRoot).unwrap();
    }
    for ty in ["ID!", "String", "Choice", "Token", "[Filter!]!"] {
        assert!(validate_type_binding(ty, Source::BodyRoot).is_err(), "{ty}");
    }
    let schema = Schema::parse_and_validate(
        "input Filter { text: String } type Query { read(a: Filter, b: Filter): Int }",
        "schema",
    )
    .unwrap();
    let document = ExecutableDocument::parse_and_validate(
        &schema,
        "query Read($a: Filter, $b: Filter) { read(a: $a, b: $b) }",
        "operations",
    )
    .unwrap();
    for other in [
        None,
        Some(Binding::body("b")),
        Some(Binding::body_root("b")),
    ] {
        let mut bindings = vec![Binding::body_root("a")];
        bindings.extend(other);
        assert_matches!(
            validate(&schema, &document, &[endpoint("/", bindings)]),
            Err(Error::Endpoint {
                source: EndpointError {
                    kind: EndpointErrorKind::Contract {
                        source: ContractError::BodyRootConflict
                    },
                    ..
                }
            })
        );
    }
    let mut get = endpoint("/", vec![Binding::body_root("a"), Binding::query_json("b")]);
    get.method = Method::Get;
    assert_matches!(
        validate(&schema, &document, &[get]),
        Err(Error::Endpoint {
            source: EndpointError {
                kind: EndpointErrorKind::Contract {
                    source: ContractError::GetBody
                },
                ..
            }
        })
    );
}

#[test]
fn header_bindings_accept_only_text_leaves() {
    for ty in ["String", "Int!", "Choice", "Token!"] {
        validate_type_binding(ty, Source::Header).unwrap();
    }
    for ty in ["Filter", "[ID!]!", "[String]"] {
        assert!(validate_type_binding(ty, Source::Header).is_err());
    }
}

#[test]
fn endpoint_types_reject_non_text_shapes_before_codegen() {
    for ty in [
        "ID!", "Int!", "Float!", "Boolean!", "String!", "Choice!", "Token!",
    ] {
        assert!(validate_type_binding(ty, Source::Path).is_ok(), "{ty}");
    }
    for ty in ["ID", "Choice", "Token", "[ID!]!", "Filter!"] {
        assert!(validate_type_binding(ty, Source::Path).is_err(), "{ty}");
    }
    for ty in ["ID", "Choice!", "Token", "[ID!]", "[Choice!]!", "[Token!]"] {
        assert!(validate_type_binding(ty, Source::Query).is_ok(), "{ty}");
    }
    for ty in [
        "Filter",
        "Filter!",
        "[Filter!]",
        "[ID]",
        "[Choice]!",
        "[Token]",
        "[[ID!]!]!",
    ] {
        assert!(validate_type_binding(ty, Source::Query).is_err(), "{ty}");
    }
    for ty in ["Filter", "[Filter!]!", "[ID]", "[[Token]]"] {
        for source in [Source::Body, Source::QueryJson] {
            assert!(validate_type_binding(ty, source).is_ok(), "{ty} {source:?}");
        }
    }
}

#[test]
fn endpoint_paths_and_external_names_fail_before_codegen() {
    let schema =
        Schema::parse_and_validate("type Query { item(a: ID!, b: ID!): String }", "schema")
            .unwrap();
    let document = ExecutableDocument::parse_and_validate(
        &schema,
        "query Read($a: ID!, $b: ID!) { item(a: $a, b: $b) }",
        "operations",
    )
    .unwrap();
    let check = |path: &str, bindings| validate(&schema, &document, &[endpoint(path, bindings)]);
    for path in [
        "relative",
        "/items?x=1",
        "/items#fragment",
        "/{id",
        "/id}",
        "/x{id}",
        "/{}",
        "/{bad-name}",
        "/{id}/{id}",
        "/{other}",
        "/",
    ] {
        assert!(
            check(path, vec![binding("a", "id", Source::Path)]).is_err(),
            "{path}"
        );
    }
    assert!(check("/{id}", vec![]).is_err());
    assert!(check("/{id}", vec![binding("a", "id", Source::Path)]).is_ok());
    assert!(check("/", vec![binding("a", "", Source::Query)]).is_err());
    // Query and QueryJson occupy the same namespace.
    assert!(
        check(
            "/",
            vec![
                binding("a", "value", Source::Query),
                binding("b", "value", Source::QueryJson)
            ]
        )
        .is_err()
    );
    assert!(
        check(
            "/{id}",
            vec![
                binding("a", "id", Source::Path),
                binding("b", "id", Source::Path)
            ]
        )
        .is_err()
    );
    // Explicit body aliases collide with implicit body properties too.
    assert!(check("/", vec![binding("a", "b", Source::Body)]).is_err());
    assert!(
        check(
            "/",
            vec![
                binding("a", "value", Source::Body),
                binding("b", "value", Source::Body)
            ]
        )
        .is_err()
    );
    // Names may repeat in separate locations, and remapping frees old body names.
    assert!(
        check(
            "/{value}",
            vec![
                binding("a", "value", Source::Path),
                binding("b", "value", Source::Query)
            ]
        )
        .is_ok()
    );
    assert!(
        check(
            "/",
            vec![
                binding("a", "b", Source::Body),
                binding("b", "a", Source::Body)
            ]
        )
        .is_ok()
    );
}

#[path = "../../../../tests/support/http_binding_cases.rs"]
mod binding_cases;

#[test]
fn http_input_shapes() {
    for &(ty, expected) in binding_cases::CASES {
        let schema = Schema::parse_and_validate(
            format!(
                "enum State {{ ACTIVE }} scalar Date input Filter {{ key: ID }}
                     type Query {{ find(value: {ty}): ID }}"
            ),
            "schema",
        )
        .unwrap();
        let query = schema.types["Query"].as_object().unwrap();
        let argument = &query.fields["find"].arguments[0];
        assert_eq!(input_shape(&schema, &argument.ty), expected, "{ty}");
    }
}
