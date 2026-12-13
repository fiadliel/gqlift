use super::*;

fn endpoint_kind(error: Error) -> EndpointErrorKind {
    match error {
        Error::Endpoint { source } => source.kind,
        other => panic!("expected endpoint error, got {other:?}"),
    }
}

#[test]
fn endpoint_declarations_validate_operation_and_variable_names() {
    use endpoints::{Binding, Endpoint, Source};
    let endpoint = Endpoint {
        operation: "Read".into(),
        name: "read".into(),
        path: "/items/{id}".into(),
        method: endpoints::Method::Get,
        responses: vec![endpoints::Response::json(200)],
        request_headers: serde_json::Map::new(),
        conditional_get: false,
        on_null: None,
        vary: Vec::new(),
        projection: Some("item".into()),
        bindings: vec![Binding {
            variable: "id".into(),
            name: "id".into(),
            source: Source::Path,
        }],
    };
    let generate = |endpoints: &[Endpoint]| {
        Options::builder()
            .endpoints(endpoints)
            .build()
            .generate_text(
                "type Query { item(id: ID!): String count: Int! }",
                "query Read($id: ID!) { item(id: $id) } query Count { count }",
            )
    };
    let generated = generate(std::slice::from_ref(&endpoint)).unwrap();
    assert!(generated.contains("pub mod endpoints"));
    assert!(generated.contains("pub fn read()"));
    assert_eq!(
        generated
            .matches("impl ::gqlift::contract::OperationType")
            .count(),
        1
    );
    for source in [Source::Path, Source::Query, Source::QueryJson, Source::Body] {
        let mut typo = endpoint.clone();
        typo.bindings[0].source = source;
        typo.bindings[0].variable = "idz".into();
        let error = generate(&[typo]).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Read.read: unknown variable $idz")
        );
        assert_matches!(
            endpoint_kind(error),
            EndpointErrorKind::UnknownVariable { .. }
        );
    }
    let mut unknown = endpoint.clone();
    unknown.operation = "Typo".into();
    assert_matches!(
        generate(&[unknown]),
        Err(Error::Config {
            source: ConfigError::MissingOperation { .. }
        })
    );
    let mut duplicate = endpoint.clone();
    duplicate.bindings.push(duplicate.bindings[0].clone());
    assert_matches!(
        endpoint_kind(generate(&[duplicate]).unwrap_err()),
        EndpointErrorKind::DuplicateVariableBinding { .. }
    );
    assert_matches!(
        endpoint_kind(generate(&[endpoint.clone(), endpoint.clone()]).unwrap_err()),
        EndpointErrorKind::DuplicateConstructorName
    );
    for name in ["not-a-function", "gen"] {
        let mut invalid = endpoint.clone();
        invalid.name = name.into();
        assert_matches!(
            endpoint_kind(generate(&[invalid]).unwrap_err()),
            EndpointErrorKind::InvalidConstructorName
        );
    }
    let mut escaped = endpoint;
    escaped.name = "r#gen".into();
    assert!(generate(&[escaped]).unwrap().contains("pub fn r#gen()"));
}

#[test]
fn contract_fragment_names_reject_shared_schema_types_early() {
    for (declaration, kind) in [
        ("enum Clash { A }", "enum"),
        ("input Clash { value: Int }", "input object"),
        ("scalar Clash", "scalar"),
    ] {
        let schema = format!(
            "{declaration} type Person {{ id: ID! name: String }} type Query {{ person: Person }}"
        );
        let bindings = if kind == "scalar" {
            vec![("Clash".into(), "crate::Codec".into())]
        } else {
            vec![]
        };
        let generate = |operations, contracts| {
            Options::builder()
                .scalars(&bindings)
                .operation_contracts(contracts)
                .build()
                .generate_text(&schema, operations)
        };
        let operations = "query Read { person { ...Clash } } fragment Clash on Person { id }";
        let error = generate(operations, true).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "Operation Read uses fragment Clash, which conflicts with schema {kind} Clash."
            )
        );
        generate(operations, false).unwrap();
        // An ineligible fragment stays inline, so it cannot claim a component name.
        generate(
            "query Read { person { ...Clash name } } fragment Clash on Person { id }",
            true,
        )
        .unwrap();
        // Output objects do not automatically create shared schema components.
        generate(
            "query Read { person { ...Person } } fragment Person on Person { id }",
            true,
        )
        .unwrap();
    }
}

#[test]
fn selected_contracts_validate_names_and_follow_input_objects() {
    let schema = "scalar Token input Filter { value: Token next: Filter } type Query { echo(filter: Filter): String count: Int! }";
    let operations = "query Read($filter: Filter) { echo(filter: $filter) } query Count { count }";
    let bindings = [("Token".into(), "crate::Codec".into())];
    let generate = |names: &[String]| {
        Options::builder()
            .scalars(&bindings)
            .contract_operations(names)
            .build()
            .generate_text(schema, operations)
    };
    let count = generate(&["Count".into()]).unwrap();
    assert!(!count.contains("as ::gqlift::contract::ScalarContract"));
    let read = generate(&["Read".into()]).unwrap();
    assert!(read.contains("as ::gqlift::contract::ScalarContract"));
    assert_matches!(
        generate(&["Typo".into()]),
        Err(Error::Config {
            source: ConfigError::MissingOperation { .. }
        })
    );
}

#[test]
fn operation_contracts_leave_execution_and_encoding_identical() {
    fn strip(items: &mut Vec<syn::Item>) {
        items.retain(|item| match item {
            syn::Item::Static(item) => {
                item.ident != "CONTRACT" && item.ident != "__GQLIFT_SCALAR_SCHEMAS"
            }
            syn::Item::Fn(item) => item.sig.ident != "decode_endpoint",
            syn::Item::Struct(item) => item.ident != "Op",
            syn::Item::Impl(item) => !item.trait_.as_ref().is_some_and(|(_, path, _)| {
                [
                    "ResponseFields",
                    "OperationType",
                    "Execute",
                    "ContextualExecute",
                    "Subscribe",
                ]
                .iter()
                .any(|name| path.segments.last().unwrap().ident == *name)
            }),
            _ => true,
        });
        for item in items {
            if let syn::Item::Mod(module) = item
                && let Some((_, items)) = &mut module.content
            {
                strip(items);
            }
        }
    }
    let cases = [
        (
            "query",
            "type Query { row: Row count: Int! } type Row { value: String! }",
            "query Q($show: Boolean!) { result: row { value @include(if: $show) } count }",
        ),
        (
            "mutation",
            "type Query { count: Int! } type Mutation { update: Row! audit: Int! } type Row { value: String! }",
            "mutation M($show: Boolean!) { update { value @include(if: $show) } audit }",
        ),
        (
            "abstract",
            "interface Node { id: ID! } type Person implements Node { id: ID! name: String! } type Team implements Node { id: ID! size: Int! } union Result = Person | Team type Query { node: Node! results: [Result!]! }",
            "query A { node { __typename id ... on Person { name } } results { __typename ... on Person { id } ... on Team { size } } }",
        ),
        (
            "scalar",
            "scalar Token type Query { echo(value: Token!): Token! count: Int! }",
            "query S($value: Token!) { echo(value: $value) count }",
        ),
        (
            "subscription",
            "type Query { count: Int! } type Subscription { changed(id: ID!): Row! } type Row { value: String! }",
            "subscription Events($id: ID!) { changed(id: $id) { value } }",
        ),
    ];
    for (name, schema, operations) in cases {
        for dynamic in [false, true] {
            let bindings = if name == "scalar" {
                vec![("Token".into(), "crate::TokenCodec".into())]
            } else {
                vec![]
            };
            let generate = |enabled| {
                Options::builder()
                    .scalars(&bindings)
                    .runtime_dispatch(dynamic)
                    .operation_contracts(enabled)
                    .build()
                    .generate_text(schema, operations)
                    .unwrap()
            };
            let baseline = generate(false);
            let enabled = generate(true);
            let mut parsed = syn::parse_file(&enabled).unwrap();
            strip(&mut parsed.items);
            assert_eq!(
                prettyplease::unparse(&parsed),
                baseline,
                "{name}, runtime dispatch: {dynamic}"
            );
        }
    }
}
