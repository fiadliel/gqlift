use std::assert_matches;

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
        generate_options()
            .schema("type Query { item(id: ID!): String count: Int! }")
            .schema_path("schema")
            .operations("query Read($id: ID!) { item(id: $id) } query Count { count }")
            .operations_path("operations")
            .endpoints(endpoints)
            .call()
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
            generate_options()
                .schema(&schema)
                .schema_path("schema")
                .operations(operations)
                .operations_path("operations")
                .scalars(&bindings)
                .operation_contracts(contracts)
                .call()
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
        generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations(operations)
            .operations_path("operations")
            .scalars(&bindings)
            .contract_operations(names)
            .call()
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
                generate_options()
                    .schema(schema)
                    .schema_path("schema")
                    .operations(operations)
                    .operations_path("operations")
                    .scalars(&bindings)
                    .runtime_dispatch(dynamic)
                    .operation_contracts(enabled)
                    .call()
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

#[test]
fn lookahead_is_selected_per_field_and_keeps_shared_helpers() {
    let schema = "type Query { row: Row! other: Row! } type Row { name: String! }";
    let operations = "query A { row { name } } query B { alias: row { n: name } }";
    let generate = |fields: &[String], operations: &str, dynamic| {
        generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations(operations)
            .operations_path("operations")
            .runtime_dispatch(dynamic)
            .lookahead_fields(fields)
            .call()
            .unwrap()
    };
    for dynamic in [false, true] {
        let disabled = generate(&[], operations, dynamic);
        assert!(!disabled.contains("lookahead"));
        let enabled = generate(&["Query.row".into()], operations, dynamic);
        assert!(enabled.contains("__GQLIFT_LOOKAHEAD"));
        assert_eq!(
            compiled_resolver_helpers(&enabled),
            compiled_resolver_helpers(&disabled)
        );
        let contexts = enabled
            .split("pub struct ")
            .filter(|part| part.starts_with("Row<'a") || part.starts_with("Other<'a"))
            .collect::<Vec<_>>();
        assert!(
            contexts
                .iter()
                .find(|part| part.starts_with("Row<'a"))
                .unwrap()
                .split('}')
                .next()
                .unwrap()
                .contains("lookahead")
        );
        assert!(
            !contexts
                .iter()
                .find(|part| part.starts_with("Other<'a"))
                .unwrap()
                .split('}')
                .next()
                .unwrap()
                .contains("lookahead")
        );
        let runtime_only = generate(&["Query.row".into()], "", dynamic);
        assert!(!runtime_only.contains("__GQLIFT_LOOKAHEAD"));
    }
}

#[test]
fn lookahead_rejects_unknown_abstract_and_subscription_source_coordinates() {
    let schema = "interface Named { name: String } type Person implements Named { name: String } type Query { person: Person } type Subscription { events: Person }";
    for coordinate in [
        "Query.absent",
        "Named.name",
        "Subscription.events",
        "Query.__typename",
        "absent",
    ] {
        let fields = [coordinate.to_owned()];
        let result = generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations("query Q { person { name } }")
            .operations_path("operations")
            .lookahead_fields(&fields)
            .call();
        assert_matches!(
            result,
            Err(Error::Config {
                source: ConfigError::Lookahead { .. }
            }),
            "{coordinate}: {result:?}"
        );
    }
}

#[test]
fn lookahead_requires_composite_output_through_list_and_null_wrappers() {
    let schema = "scalar Token enum Role { USER } interface Named { name: String! } type Person implements Named { name: String! } union Node = Person type Query { person: Person people: [Person!]! named: Named! names: [Named] node: Node nodes: [Node!]! text: String! tokens: [Token!]! role: Role roles: [Role] }";
    for coordinate in [
        "Query.person",
        "Query.people",
        "Query.named",
        "Query.names",
        "Query.node",
        "Query.nodes",
        "Query.text",
        "Query.tokens",
        "Query.role",
        "Query.roles",
    ] {
        let fields = [coordinate.to_owned()];
        let result = generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations("query Q { person { name } }")
            .operations_path("operations")
            .runtime_dispatch(true)
            .scalars(&[("Token".into(), "crate::TokenCodec".into())])
            .lookahead_fields(&fields)
            .call();
        if matches!(
            coordinate,
            "Query.text" | "Query.tokens" | "Query.role" | "Query.roles"
        ) {
            let error = result.unwrap_err();
            assert_matches!(
                error,
                Error::Config {
                    source: ConfigError::Lookahead {
                        reason: CoordinateReason::LeafOutput,
                        ..
                    }
                }
            );
            assert_eq!(
                error.to_string(),
                format!(
                    "Invalid lookahead coordinate {coordinate:?}: field output is not an object, interface, or union."
                )
            );
        } else {
            assert!(result.is_ok(), "{coordinate}: {result:?}");
        }
    }
}

fn compiled_resolver_helpers(code: &str) -> std::collections::BTreeSet<(String, String)> {
    let file = syn::parse_file(code).unwrap();
    let objects = file
        .items
        .into_iter()
        .find_map(|item| match item {
            syn::Item::Mod(m) if m.ident == "objects" => Some(m.content.unwrap().1),
            _ => None,
        })
        .unwrap();
    objects
        .into_iter()
        .flat_map(|item| match item {
            syn::Item::Mod(m) => m
                .content
                .unwrap()
                .1
                .into_iter()
                .filter_map(move |item| {
                    if let syn::Item::Fn(f) = item {
                        let name = f.sig.ident.to_string();
                        if name.starts_with("__gqlift_resolve_")
                            || name.starts_with("__gqlift_task_resolve_")
                        {
                            return Some((m.ident.to_string(), name));
                        }
                    }
                    None
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn compiled_helpers_follow_actual_registered_invocations() {
    let schema = r"
            interface Named { value: Int }
            type Person implements Named { value: Int unused(text: String!): Int }
            type Query { node: Named other: Person }
            type Mutation { update: Person }
            type Subscription { events: Person }
        ";
    let wide = (0..33)
        .map(|i| format!("v{i}: value"))
        .collect::<Vec<_>>()
        .join(" ");
    let operations = format!(
        r"
            query Nested {{ node {{ value __typename }} }}
            query Wide {{ node {{ {wide} }} }}
            mutation Change {{ update {{ value }} }}
            subscription Watch {{ events {{ value __typename }} }}
        "
    );
    for runtime_dispatch in [false, true] {
        for guarded in [false, true] {
            let generate = |operations: &str| {
                generate_options()
                    .schema(schema)
                    .schema_path("schema")
                    .operations(operations)
                    .operations_path("operations")
                    .runtime_dispatch(runtime_dispatch)
                    .authorize_field(guarded)
                    .call()
                    .unwrap()
            };
            let runtime_only = generate("");
            assert!(compiled_resolver_helpers(&runtime_only).is_empty());
            assert!(runtime_only.contains("fn resolve_unused"));
            assert!(runtime_only.contains("pub struct Unused"));
            let code = generate(&operations);
            let mut expected = [
                ("query", "__gqlift_resolve_node"),
                ("person", "__gqlift_resolve_value"),
                ("mutation", "__gqlift_resolve_update"),
            ]
            .map(|(owner, name)| (owner.to_owned(), name.to_owned()))
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
            if guarded {
                expected.extend([
                    ("query".to_owned(), "__gqlift_task_resolve_node".to_owned()),
                    (
                        "person".to_owned(),
                        "__gqlift_task_resolve_value".to_owned(),
                    ),
                ]);
            }
            assert_eq!(compiled_resolver_helpers(&code), expected);
            let wide_only = generate(&format!("query Wide {{ node {{ {wide} }} }}"));
            let prefix = if guarded {
                "__gqlift_task_resolve_"
            } else {
                "__gqlift_resolve_"
            };
            assert_eq!(
                compiled_resolver_helpers(&wide_only),
                [
                    ("query".to_owned(), format!("{prefix}node")),
                    ("person".to_owned(), format!("{prefix}value")),
                ]
                .into_iter()
                .collect()
            );
            if runtime_dispatch {
                let file = syn::parse_file(&code).unwrap();
                let dynamic = file
                    .items
                    .into_iter()
                    .find_map(|item| match item {
                        syn::Item::Mod(m) if m.ident == "dynamic" => Some(m),
                        _ => None,
                    })
                    .unwrap();
                assert!(
                    quote::quote!(#dynamic)
                        .to_string()
                        .contains("resolve_unused")
                );
            }
        }
    }
}

#[test]
fn guards_are_explicit_and_disabled_output_has_no_interception() {
    let schema = "type Query { value: Int! }";
    let operations = "query Read { value __typename }";
    for runtime_dispatch in [false, true] {
        let generate = |enabled| {
            generate_options()
                .schema(schema)
                .schema_path("schema")
                .operations(operations)
                .operations_path("operations")
                .runtime_dispatch(runtime_dispatch)
                .authorize_field(enabled)
                .call()
                .unwrap()
        };
        let disabled = generate(false);
        assert!(!disabled.contains("authorize_field"));
        assert!(!disabled.contains("FieldInfo"));
        assert!(!disabled.contains("__GQLIFT_FIELD_"));
        let enabled = generate(true);
        assert!(enabled.contains("fn authorize_field("));
        assert!(enabled.contains("pub struct FieldInfo"));
        let compact = enabled.split_whitespace().collect::<String>();
        assert!(compact.contains("api.authorize_field("));
        assert_eq!(
            compact.contains("adapter.resolver.authorize_field"),
            runtime_dispatch
        );
    }
}

#[test]
fn compiled_only_guards_intern_selected_concrete_fields() {
    let schema = r"
            interface Named { value: Int }
            type Person implements Named { value: Int unused: Int }
            type Query { node: Named other: Person unused: Int }
            type Mutation { update: Person }
            type Subscription { events: Person }
        ";
    let operations = r"
            query One($show: Boolean!) { alias: node { ...Fields } }
            fragment Fields on Named { __typename ... on Person { value @include(if: $show) } }
            query Two { node { ... on Person { value } } }
            mutation Change { update { value } }
            subscription Watch { events { value __typename } }
        ";
    for runtime_dispatch in [false, true] {
        let code = generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations(operations)
            .operations_path("operations")
            .authorize_field(true)
            .runtime_dispatch(runtime_dispatch)
            .introspection(false)
            .call()
            .unwrap();
        assert_eq!(
            code.matches("static __GQLIFT_FIELD_").count(),
            if runtime_dispatch { 11 } else { 5 }
        );
        for coordinate in [
            "Query.node",
            "Person.value",
            "Person.__typename",
            "Mutation.update",
            "Subscription.events",
        ] {
            assert!(
                code.contains(&format!("coordinate: \"{coordinate}\"")),
                "{coordinate}"
            );
        }
        for coordinate in [
            "Query.other",
            "Query.unused",
            "Person.unused",
            "Query.__typename",
        ] {
            assert_eq!(
                code.contains(&format!("coordinate: \"{coordinate}\"")),
                runtime_dispatch,
                "{coordinate}"
            );
        }
    }
    let empty = generate_options()
        .schema(schema)
        .schema_path("schema")
        .operations("")
        .operations_path("operations")
        .authorize_field(true)
        .introspection(false)
        .call()
        .unwrap();
    assert!(empty.contains("pub struct FieldInfo"));
    assert!(!empty.contains("static __GQLIFT_FIELD_"));
    assert!(!empty.contains("event layout marker is not an execution API"));
}

#[test]
fn guards_reuse_the_existing_annotation_table_unchanged() {
    let schema = r#"
            directive @scope(name: String!) on OBJECT | INTERFACE | FIELD_DEFINITION
            type Query @scope(name: "root") { person: Named! }
            interface Named @scope(name: "interface") { secret: String @scope(name: "interfaceField") }
            type Person implements Named @scope(name: "person") {
                secret: String @scope(name: "secret") unused: Int
            }
            type Unused @scope(name: "unreachable") { value: Int @scope(name: "value") }
        "#;
    let operations = "query Read { person { secret } __schema { queryType { name } } }";
    for runtime_dispatch in [false, true] {
        let annotation_module = |enabled| {
            let file = generate_file_options()
                .schema(vec![(Path::new("schema"), schema.to_owned())])
                .operations(vec![(Path::new("operations"), operations.to_owned())])
                .runtime_dispatch(runtime_dispatch)
                .authorize_field(enabled)
                .call()
                .unwrap();
            let module = file
                .items
                .into_iter()
                .find(|item| {
                    matches!(item,
                        syn::Item::Mod(module) if module.ident == "directives"
                    )
                })
                .unwrap();
            quote::quote!(#module).to_string()
        };
        // Covers entries, typed value initializers, and the first-use cache,
        // including unselected/unreachable annotations and built-in fields.
        assert_eq!(annotation_module(false), annotation_module(true));
    }
}

#[test]
fn repeated_operations_share_decoders_and_static_response_groups() {
    let schema = "type Query { person(id: ID!): Person! unused(arg: Int!): Int } type Person { id: ID! name(prefix: String = \"\"): String! }";
    let operations = r#"
                query First($id: ID!) { person(id: $id) { id name } }
                query Second { person(id: "two") { id name } }
                query Aliased { person(id: "three") { other: id name } }
            "#;
    for runtime_dispatch in [false, true] {
        let code = generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations(operations)
            .operations_path("operations")
            .runtime_dispatch(runtime_dispatch)
            .introspection(false)
            .call()
            .unwrap();
        // One decoder per field, regardless of aliases, operation count, or the
        // additional interpreted execution path.
        assert_eq!(
            code.matches("pub(in super::super) fn decode(").count(),
            if runtime_dispatch { 3 } else { 2 }
        );
        assert_eq!(
            code.matches("const ARGUMENTS:").count(),
            if runtime_dispatch { 3 } else { 2 }
        );
        assert_eq!(code.matches("pub(in super::super) fn bind(").count(), 2);
        let file = syn::parse_file(&code).unwrap();
        let operations = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "operations" => {
                    Some(&module.content.as_ref().unwrap().1)
                }
                _ => None,
            })
            .unwrap();
        // All three operations pass their own response keys to the same pair.
        assert_eq!(
            operations
                .iter()
                .filter(|item| matches!(item, syn::Item::Fn(_)))
                .count(),
            2
        );
        for operation in operations.iter().filter_map(|item| match item {
            syn::Item::Mod(module) => Some(module),
            _ => None,
        }) {
            let data = operation
                .content
                .as_ref()
                .unwrap()
                .1
                .iter()
                .find_map(|item| match item {
                    syn::Item::Struct(data) if data.ident == "Data" => Some(data),
                    _ => None,
                })
                .unwrap();
            assert_eq!(data.generics.type_params().count(), 0);
        }
    }
}

#[test]
fn nested_response_groups_ignore_column_offsets_but_preserve_response_shape() {
    let code = generate(
            "type Query { version: Int! person: Person! } type Person { id: ID! name: String! friend: Person friends: [Person!]! }",
            "query First { person { id name friend { id name } } }
             query Shifted { version person { id name friend { id name } } }
             query Aliased { person { other: id name friend { id name } } }
             query Ordered { person { name id friend { id name } } }
             query List { person { id name friends { id name } } }",
        ).unwrap();
    let file = syn::parse_file(&code).unwrap();
    let operations = file
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "operations" => {
                Some(&module.content.as_ref().unwrap().1)
            }
            _ => None,
        })
        .unwrap();
    let helper = |operation: &str, alias: &str| {
        let items = operations
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == operation => {
                    Some(&module.content.as_ref().unwrap().1)
                }
                _ => None,
            })
            .unwrap();
        items
            .iter()
            .find_map(|item| match item {
                syn::Item::Use(import) => match &import.tree {
                    syn::UseTree::Path(path) => match &*path.tree {
                        syn::UseTree::Rename(rename) if rename.rename == alias => {
                            Some(rename.ident.to_string())
                        }
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            })
            .unwrap()
    };
    for mode in ["complete", "encode"] {
        let root = format!("__gqlift_{mode}_0");
        let first = helper("first", &root);
        assert_eq!(first, helper("shifted", &format!("__gqlift_{mode}_1")));
        // Both scalar columns use the same representation. Their keys and
        // order come from the operation, while list traversal needs its own pair.
        assert_eq!(first, helper("aliased", &root));
        assert_eq!(first, helper("ordered", &root));
        assert_ne!(first, helper("list", &root));
    }
    // Each traversal needs a root pair and a child pair. The single friend
    // uses ScalarCell children, while the list uses ScalarColumn children.
    assert_eq!(
        operations
            .iter()
            .filter(|item| matches!(item, syn::Item::Fn(_)))
            .count(),
        8
    );
}

#[test]
fn conditional_response_groups_share_only_matching_selection_indices() {
    let schema = "type Query { version: Int! person: Person! } type Person { id: ID! name: String! friend: Person }";
    let queries = "
            query First($show: Boolean!) { person { id name @include(if: $show) friend { id } } }
            query Repeated($other: Boolean!) { person { id name @include(if: $other) friend { id } } }
            query Shifted($show: Boolean!) { version person { id name @include(if: $show) friend { id } } }
            query Aliased($show: Boolean!) { person { other: id name @include(if: $show) friend { id } } }
            query Ordered($show: Boolean!) { person { name @include(if: $show) id friend { id } } }";
    for runtime_dispatch in [false, true] {
        let code = generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations(queries)
            .operations_path("operations")
            .runtime_dispatch(runtime_dispatch)
            .call()
            .unwrap();
        let file = syn::parse_file(&code).unwrap();
        let operations = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "operations" => {
                    Some(&module.content.as_ref().unwrap().1)
                }
                _ => None,
            })
            .unwrap();
        let helper = |operation: &str, alias: &str| {
            let items = operations
                .iter()
                .find_map(|item| match item {
                    syn::Item::Mod(module) if module.ident == operation => {
                        Some(&module.content.as_ref().unwrap().1)
                    }
                    _ => None,
                })
                .unwrap();
            items
                .iter()
                .find_map(|item| match item {
                    syn::Item::Use(import) => match &import.tree {
                        syn::UseTree::Path(path) => match &*path.tree {
                            syn::UseTree::Rename(rename) if rename.rename == alias => {
                                Some(rename.ident.to_string())
                            }
                            _ => None,
                        },
                        _ => None,
                    },
                    _ => None,
                })
                .unwrap()
        };
        for mode in ["complete", "encode"] {
            let alias = format!("__gqlift_{mode}_0");
            let first = helper("first", &alias);
            assert_eq!(first, helper("repeated", &alias));
            // Renaming columns is safe; renumbering the selection group or
            // its fields would read another operation's inclusion slots.
            assert_ne!(first, helper("shifted", &format!("__gqlift_{mode}_1")));
            assert_eq!(first, helper("aliased", &alias));
            assert_eq!(first, helper("ordered", &alias));
        }
    }
}

#[test]
fn flat_leaf_tasks_share_typed_arguments_across_operation_inputs() {
    let schema = "type Query { person: Person! } type Person { value(text: String!): String! }";
    let mut operations = String::new();
    for (name, conditional) in [("First", true), ("Repeated", true), ("Always", false)] {
        use std::fmt::Write;
        write!(operations, "query {name}").unwrap();
        if conditional {
            operations.push_str("($active: Boolean!)");
        }
        operations.push_str(" { person {");
        for index in 0..40 {
            write!(operations, " field{index}: value(text: \"{index}\")").unwrap();
            if conditional {
                operations.push_str(" @include(if: $active)");
            }
        }
        operations.push_str(" } }\n");
    }
    let code = generate(schema, &operations).unwrap();
    // Conditional tasks share a selection-bound helper specialized by index.
    // Matching slots reuse its task type despite distinct Inputs structs.
    // Unconditional execution keeps its unwrapped column output.
    assert_eq!(
        code.matches("pub(in super::super) fn __gqlift_leaf_")
            .count(),
        2
    );
    assert_eq!(code.matches("fn __gqlift_field_").count(), 3);
}

#[test]
fn empty_registration_lists_accept_graphql_ignored_tokens_only() {
    let schema = "type Query { _: Int! }";
    for runtime_dispatch in [false, true] {
        let generate = |operations: &str| {
            generate_options()
                .schema(schema)
                .schema_path("schema")
                .operations(operations)
                .operations_path("operations")
                .runtime_dispatch(runtime_dispatch)
                .call()
        };
        let empty = generate("").unwrap();
        for operations in [
            " \t\r\n",
            "# runtime-only queries\n",
            "\u{feff}, # comment\r,\t# another comment\n",
        ] {
            assert_eq!(generate(operations).unwrap(), empty);
        }
        for operations in ["query", "{", "\u{000b}", "# comment\rquery"] {
            assert_matches!(generate(operations), Err(Error::Validation { .. }));
        }
    }
}

#[test]
fn compiler_can_omit_the_operations_file() {
    let directory = tempfile::tempdir().unwrap();
    let schema = directory.path().join("schema.graphql");
    let output = directory.path().join("schema.rs");
    fs::write(&schema, "type Query { _: Int! }").unwrap();
    Compiler::builder()
        .schema(schema)
        .output(&output)
        .runtime_dispatch(true)
        .build()
        .compile()
        .unwrap();
    let entry = fs::read_to_string(&output).unwrap();
    let objects = fs::read_to_string(directory.path().join("schema.rs.parts/objects.rs")).unwrap();
    let operations = directory.path().join("operations.graphql");
    fs::write(&operations, "").unwrap();
    Compiler::builder()
        .schema(directory.path().join("schema.graphql"))
        .operations(operations)
        .output(&output)
        .runtime_dispatch(true)
        .build()
        .compile()
        .unwrap();
    assert_eq!(entry, fs::read_to_string(output).unwrap());
    assert_eq!(
        objects,
        fs::read_to_string(directory.path().join("schema.rs.parts/objects.rs")).unwrap()
    );
}

#[test]
fn escaped_names_still_reject_normalization_and_builder_collisions() {
    for schema in [
        "type Query { _1Field: Int _1_field: Int }",
        "type Query { a: _1Object b: _1_Object } type _1Object { _: Int } type _1_Object { _: Int }",
        "enum _1Enum { _1Value _1_value } type Query { _: _1Enum }",
        "input _1Choice @oneOf { _1Value: Int _1_value: Int } type Query { _(choice: _1Choice): Int }",
        "input _1Input { _1: Int field_1: Int } type Query { _(input: _1Input): Int }",
        "input _1Input { _: Int field: Int } type Query { _(input: _1Input): Int }",
    ] {
        assert_matches!(
            generate(schema, ""),
            Err(Error::Codegen {
                source: CodegenError::NameCollision { .. }
            })
        );
    }
    assert_matches!(
        generate("type Query { _: Int }", "query _ { _ } query __ { _ }"),
        Err(Error::Codegen {
            source: CodegenError::NameCollision { namespace, rust_name, first, second }
        })
            if namespace == "operations" && rust_name == "__"
                && first == "operation _" && second == "operation __"
    );
}

#[test]
fn telemetry_coordinates_select_only_application_resolvers() {
    let schema = "type Query { people: [Person!]! } type Person { name: String! score(multiplier: Int!): Int! }";
    let operations = "query Q { people { name score(multiplier: 2) } }";
    let plain = generate(schema, operations).unwrap();
    assert!(!plain.contains("__gqlift_resolver!"));
    let code = generate_options()
        .schema(schema)
        .schema_path("schema")
        .operations(operations)
        .operations_path("operations")
        .runtime_dispatch(true)
        .instrumented_resolvers(&["Person.score".to_owned(), "Person.score".to_owned()])
        .call()
        .unwrap();
    assert_eq!(
        code.matches("__gqlift_resolver!").count(),
        2,
        "one registered helper and one dynamic call"
    );
    let compact = code.split_whitespace().collect::<String>();
    assert!(!compact.contains("__gqlift_resolver!(\"Person\",\"name\""));
    assert_eq!(
        compact
            .matches("__gqlift_resolver!(\"Person\",\"score\",\"Person.score\",")
            .count(),
        2,
        "both tracing calls instrument score; schema metadata also contains uninstrumented coordinates"
    );
    for coordinate in [
        "Typo.score",
        "Person.typo",
        "Person",
        "Person.score.extra",
        "Query.__typename",
    ] {
        let error = generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations(operations)
            .operations_path("operations")
            .instrumented_resolvers(&[coordinate.to_owned()])
            .call()
            .unwrap_err();
        assert_matches!(
            error,
            Error::Config {
                source: ConfigError::Instrumentation {
                    coordinate: rejected,
                    ..
                }
            } if rejected == coordinate
        );
    }
    let error = generate_options()
            .schema("interface Node { id: ID! } type Person implements Node { id: ID! } type Query { node: Node }")
            .schema_path("schema")
            .operations("query Q { node { id } }")
            .operations_path("operations")
            .instrumented_resolvers(&["Node.id".to_owned()])
            .call().unwrap_err();
    assert_eq!(
        error.to_string(),
        "Invalid instrumentation coordinate \"Node.id\": owner is not a concrete object type."
    );
}

#[test]
fn compiler_resolves_default_and_named_outputs_inside_out_dir() {
    let directory = tempfile::tempdir().unwrap();
    let out_dir = Some(directory.path().as_os_str().to_owned());
    let compiler = Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .build();
    assert_eq!(
        output_path(&compiler.output, out_dir.clone()).unwrap(),
        directory.path().join("schema.rs")
    );
    for name in ["people.rs", "users_posts.rs"] {
        let compiler = Compiler::builder()
            .schema("schema.graphql")
            .operations("operations.graphql")
            .output(name)
            .build();
        assert_eq!(
            output_path(&compiler.output, out_dir.clone()).unwrap(),
            directory.path().join(name)
        );
    }
    assert_matches!(
        output_path(Path::new("schema.rs"), None),
        Err(Error::Config {
            source: ConfigError::MissingOutDir
        })
    );
    let absolute = directory.path().join("explicit.rs");
    assert_eq!(output_path(&absolute, None).unwrap(), absolute);
}

#[test]
fn schema_definition_connects_generated_runtime_dispatch() {
    for enabled in [false, true] {
        let code = generate_options()
            .schema("type Query { a: String }")
            .schema_path("schema")
            .operations("query Saved { a }")
            .operations_path("operations")
            .runtime_dispatch(enabled)
            .call()
            .unwrap();
        assert!(code.contains("pub struct Definition;"));
        assert!(code.contains("impl ::gqlift::schema::Definition for Definition"));
        assert_eq!(code.contains("&dynamic::METADATA"), enabled);
        assert_eq!(code.contains("async fn run_dynamic_into("), enabled);
        assert!(code.contains("pub mod dynamic {"));
        assert_eq!(code.contains("pub static METADATA:"), enabled);
        assert_eq!(
            code.contains("Runtime dispatch was not generated"),
            !enabled
        );
        if !enabled {
            assert!(code.contains(".runtime_dispatch(true)"));
            assert!(code.contains("build.rs"));
        }
    }
}

fn assert_bounded_resolver_selectors(dynamic: &[syn::Item]) -> usize {
    let mut chunk_helpers = 0;
    for function in dynamic.iter().filter_map(|item| match item {
        syn::Item::Fn(function)
            if function
                .sig
                .ident
                .to_string()
                .starts_with("resolve_field_shape_")
                || function
                    .sig
                    .ident
                    .to_string()
                    .starts_with("ready_field_shape_") =>
        {
            Some(function)
        }
        _ => None,
    }) {
        let Some(syn::Stmt::Expr(syn::Expr::Match(select), _)) = function.block.stmts.last() else {
            panic!("resolver selector match")
        };
        // Keep wide closure inference bodies bounded while sharing the
        // original routing enums, publication, and row-execution helpers.
        assert!(select.arms.len() <= 65); // 64 fields plus the chunk fallback.
        chunk_helpers += usize::from(function.sig.ident.to_string().contains("_chunk_"));
    }
    chunk_helpers
}

fn parse_field_routes(dynamic: &[syn::Item]) -> Vec<(usize, usize, bool)> {
    let routes = dynamic
        .iter()
        .find_map(|item| match item {
            syn::Item::Fn(item) if item.sig.ident == "field_route" => Some(&item.block),
            _ => None,
        })
        .unwrap();
    let Some(syn::Stmt::Expr(syn::Expr::Match(routes), _)) = routes.stmts.last() else {
        panic!("field route match")
    };
    let mut routes = routes
        .arms
        .iter()
        .filter_map(|arm| {
            let syn::Pat::Lit(syn::ExprLit {
                lit: syn::Lit::Int(value),
                ..
            }) = &arm.pat
            else {
                return None; // The schema-boundary wildcard rejects unknown IDs.
            };
            let index = value.base10_parse::<usize>().unwrap();
            let syn::Expr::Call(route) = &*arm.body else {
                panic!("typed field route")
            };
            let syn::Expr::Path(path) = &*route.func else {
                panic!("route variant")
            };
            let variant = path.path.segments.last().unwrap().ident.to_string();
            let (kind, shape) = variant.rsplit_once('_').unwrap();
            let syn::Expr::Path(selector) = &route.args[0] else {
                panic!("typed selector")
            };
            let mut segments = selector.path.segments.iter().rev();
            assert_eq!(segments.next().unwrap().ident, format!("Field_{index}"));
            assert_eq!(
                segments.next().unwrap().ident,
                format!("{kind}Fields_{shape}")
            );
            Some((index, shape.parse::<usize>().unwrap(), kind == "Ready"))
        })
        .collect::<Vec<_>>();
    routes.sort_unstable_by_key(|&(index, _, _)| index);
    routes
}

#[test]
fn dynamic_dispatch_shares_shapes_across_fields_and_owners() {
    let mut schema = String::from(
        "type Query { row: Wide! text: String! id: ID! optional: String many: [String!]! other: Other! } type Other { value: Int! } type Wide {",
    );
    for index in 0..180 {
        use std::fmt::Write as _;
        write!(schema, " field{index}: String!").unwrap();
    }
    schema.push('}');
    let code = generate_options()
        .schema(&schema)
        .schema_path("schema")
        .operations("query Saved { row { field0 } }")
        .operations_path("operations")
        .runtime_dispatch(true)
        .introspection(false)
        .call()
        .unwrap();
    let file = syn::parse_file(&code).unwrap();
    let dynamic = file
        .items
        .into_iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "dynamic" => Some(module.content.unwrap().1),
            _ => None,
        })
        .unwrap();
    let columns = dynamic
        .iter()
        .find_map(|item| match item {
            syn::Item::Enum(item) if item.ident == "Column" => Some(item),
            _ => None,
        })
        .unwrap();
    // All scalar shapes share `Scalar`, and both concrete object destinations
    // share one `Object_0` response topology (plus `Marker`).
    assert_eq!(columns.variants.len(), 2 + 1);
    assert_eq!(code.matches("::gqlift::dynamic::RowBatch {").count(), 1);
    assert_eq!(code.matches("fn expect_none(").count(), 1);
    for prefix in ["publish_shape_", "resolve_field_shape_"] {
        assert_eq!(
            dynamic
                .iter()
                .filter(|item| matches!(item,
                    syn::Item::Fn(function) if function.sig.ident.to_string().starts_with(prefix)
                        && !function.sig.ident.to_string().contains("_chunk_")
                ))
                .count(),
            6
        );
    }
    assert_eq!(assert_bounded_resolver_selectors(&dynamic), 3); // 182 async Text fields.
    let routes = parse_field_routes(&dynamic);
    let shapes: Vec<_> = routes.iter().map(|&(_, shape, _)| shape).collect();
    // Types are ordered Other, Query, Wide; each ends with __typename.
    // Query's String, ID, and __typename and all Wide fields share Text.
    assert_eq!(shapes.len(), 2 + 7 + 181);
    let text = shapes[3];
    assert_eq!(shapes[4], text);
    assert_eq!(shapes[8], text);
    assert!(shapes[9..].iter().all(|&shape| shape == text));
    assert_ne!(shapes[5], text); // Nullable Text.
    assert_ne!(shapes[6], text); // List Text.
    assert_ne!(shapes[2], shapes[7]); // Distinct object destinations.
    // Only __typename is ready in this fixture. The same Text shape also
    // contains asynchronous resolvers, represented by a different selector.
    for &(index, _, ready) in &routes {
        assert_eq!(ready, matches!(index, 1 | 8 | 189));
    }
}

#[test]
fn dynamic_dispatch_shares_introspection_parent_checks() {
    let code = generate_options()
        .schema("type Query { greeting: String! }")
        .schema_path("schema")
        .operations("")
        .operations_path("operations")
        .runtime_dispatch(true)
        .authorize_field(true)
        .call()
        .unwrap();
    // Multiple ready shapes share admission with application fields. Each
    // introspection object retains its own checked parent projection.
    assert_eq!(code.matches("::gqlift::dynamic::RowBatch {").count(), 1);
    assert!(code.matches(".resolve_ready(").count() > 1);
    let helpers = code.matches("fn introspection_parent_").count();
    assert!(helpers > 1);
    assert!(code.matches("introspection_parent_").count() > 2 * helpers);
}

#[test]
fn dynamic_dispatch_bounds_ready_and_async_selectors() {
    use std::fmt::Write as _;

    // Reach enough objects to split the shared __typename selector as well
    // as their Int resolvers, including a partial final chunk in each.
    let mut schema = String::from("type Query {");
    for index in 0..70 {
        write!(schema, " node{index}: Node{index}!").unwrap();
    }
    schema.push('}');
    for index in 0..70 {
        write!(schema, " type Node{index} {{ value: Int! }}").unwrap();
    }
    let code = generate_options()
        .schema(&schema)
        .schema_path("schema")
        .operations("query Saved { node0 { __typename value } }")
        .operations_path("operations")
        .runtime_dispatch(true)
        .introspection(false)
        .authorize_field(true)
        .call()
        .unwrap();
    let dynamic = syn::parse_file(&code)
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "dynamic" => Some(module.content.unwrap().1),
            _ => None,
        })
        .unwrap();
    assert_eq!(assert_bounded_resolver_selectors(&dynamic), 4);
    assert_eq!(
            dynamic.iter().filter(|item| matches!(item,
                syn::Item::Fn(function) if function.sig.ident.to_string().starts_with("ready_field_shape_")
                    && function.sig.ident.to_string().contains("_chunk_")
            )).count(),
            2
        );
}

#[test]
fn dynamic_dispatch_omits_async_helpers_for_ready_only_shapes() {
    let code = generate_options()
        .schema("type Query { answer: Int! }")
        .schema_path("schema")
        .operations("")
        .operations_path("operations")
        .runtime_dispatch(true)
        .introspection(false)
        .call()
        .unwrap();
    let dynamic = syn::parse_file(&code)
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "dynamic" => Some(module.content.unwrap().1),
            _ => None,
        })
        .unwrap();
    let functions = dynamic
        .iter()
        .filter_map(|item| match item {
            syn::Item::Fn(function) => Some(function.sig.ident.to_string()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    let ready = functions
        .iter()
        .filter_map(|name| name.strip_prefix("ready_field_shape_"))
        .collect::<Vec<_>>();
    assert_eq!(ready.len(), 1); // Text is used only by __typename.
    let shape = ready[0];
    assert_eq!(code.matches(".resolve_ready(").count(), 1);
    assert_eq!(code.matches("::gqlift::dynamic::RowBatch {").count(), 1);
    assert!(functions.contains(&format!("publish_shape_{shape}")));
    assert!(!functions.contains(&format!("resolve_field_shape_{shape}")));
    let route = dynamic
        .iter()
        .find_map(|item| match item {
            syn::Item::Enum(item) if item.ident == "FieldRoute" => Some(item),
            _ => None,
        })
        .unwrap();
    assert!(
        route
            .variants
            .iter()
            .any(|variant| variant.ident == format!("Ready_{shape}"))
    );
    assert!(
        !route
            .variants
            .iter()
            .any(|variant| variant.ident == format!("Async_{shape}"))
    );
}

#[test]
fn introspection_disabled_rejects_registered_meta_fields_even_in_skipped_fragments() {
    for operation in [
        "query Q { __schema { queryType { name } } }",
        "query Q { ...F @skip(if: true) } fragment F on Query { alias: __type(name: \"Query\") { name } }",
    ] {
        let error = generate_options()
            .schema("type Query { hello: String }")
            .schema_path("schema")
            .operations(operation)
            .operations_path("operations")
            .runtime_dispatch(true)
            .introspection(false)
            .call()
            .unwrap_err();
        assert_matches!(
            error,
            Error::Codegen {
                source: CodegenError::Unsupported { feature }
            } if feature == "introspection_disabled"
        );
    }
}

#[test]
fn introspection_disabled_rejects_nested_query_root_meta_fields() {
    for runtime_dispatch in [false, true] {
        for operation in [
            "query Q { again { __schema { queryType { name } } } }",
            "query Q { again { ...F @skip(if: true) } } fragment F on Query { alias: __type(name: \"Query\") { name } }",
        ] {
            let error = generate_options()
                .schema("type Query { again: Query! }")
                .schema_path("schema")
                .operations(operation)
                .operations_path("operations")
                .runtime_dispatch(runtime_dispatch)
                .introspection(false)
                .call()
                .unwrap_err();
            assert_matches!(
                error,
                Error::Codegen {
                    source: CodegenError::Unsupported { feature }
                } if feature == "introspection_disabled"
            );
        }
    }
}

#[test]
fn mutation_and_subscription_roots_remain_unsupported_as_outputs() {
    for schema in [
        "type Query { nested: Mutation } type Mutation { value: Int }",
        "type Query { nested: Subscription } type Subscription { value: Int }",
        "type Query { nested: Output } union Output = Mutation type Mutation { value: Int }",
        "type Query { nested: Output } interface Output { value: Int } type Subscription implements Output { value: Int }",
    ] {
        let error = generate(schema, "").unwrap_err();
        assert_matches!(
            error,
            Error::Codegen {
                source: CodegenError::Unsupported { feature }
            } if feature == "non_query_root_output"
        );
    }
}

#[test]
fn aliases_and_operations_share_the_schema_field_argument_future() {
    let code = generate(
        "type Query { value(text: String!): String! }",
        r#"query One { a: value(text: "a") b: value(text: "b") }
               query Two { c: value(text: "c") }"#,
    )
    .unwrap();
    let file = syn::parse_file(&code).unwrap();
    let module = |items: Vec<syn::Item>, name: &str| {
        items
            .into_iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == name => Some(module.content.unwrap().1),
                _ => None,
            })
            .unwrap()
    };
    let query = module(module(file.items, "objects"), "query");
    assert_eq!(
        query
            .iter()
            .filter(|item| matches!(item,
            syn::Item::Fn(function) if function.sig.ident == "__gqlift_resolve_value"
                && matches!(function.sig.output, syn::ReturnType::Type(_, _))))
            .count(),
        1
    );
    let compact = quote::quote!(#(#query)*).to_string();
    assert!(compact.contains("match arguments"));
    let tokens = syn::parse_file(&code).unwrap();
    let compact = quote::quote!(#tokens).to_string();
    assert_eq!(
        compact
            .matches("objects :: query :: __gqlift_resolve_value")
            .count(),
        3
    );
}

#[test]
#[ignore = "expensive depth-boundary generation; run explicitly with --ignored"]
fn registered_generation_preserves_apollos_depth_boundary() {
    let schema = "type Query { root: Node! } type Node { value: Int! next: Node! }";
    let query = |depth| {
        let mut source = "query Q { root { ".to_owned();
        for index in 0..depth {
            source.push_str("value ");
            if index + 1 < depth {
                source.push_str("next { ");
            }
        }
        for _ in 0..=depth {
            source.push_str("} ");
        }
        source
    };
    assert!(generate(schema, &query(128)).is_ok());
    assert_matches!(generate(schema, &query(129)), Err(Error::Validation { .. }));
}

#[test]
fn validation_reports_field_errors_before_follow_on_unused_variables() {
    let error = generate(
        "type Query { greeting(name: String!): String! }",
        "query Greet($name: String!) { greting(name: $name) }",
    )
    .unwrap_err();
    let cause = std::error::Error::source(&error).unwrap().to_string();
    assert!(cause.lines().next().unwrap().contains("greting"), "{cause}");
    assert!(cause.contains("Did you mean `greeting`?"), "{cause}");
    // Keep independently useful validation failures after the primary error.
    assert!(
        cause.contains("unused") || cause.contains("never used"),
        "{cause}"
    );
}

#[test]
fn correction_hints_use_the_parent_type_and_omit_unrelated_names() {
    let schema = "type Query { person: Person greeting: String } type Person { greeter: String }";
    let error = generate(schema, "query Q { person { greter } }").unwrap_err();
    let cause = std::error::Error::source(&error).unwrap().to_string();
    assert!(cause.contains("Did you mean `greeter`?"), "{cause}");
    assert!(!cause.contains("`greeting`"), "{cause}");
    let error = generate(schema, "query Q { completelyUnrelated }").unwrap_err();
    let cause = std::error::Error::source(&error).unwrap().to_string();
    assert!(!cause.contains("Did you mean"), "{cause}");
}

#[test]
fn validates_before_emission() {
    let error = generate("type Query { hello: String! }", "query Q { missing }").unwrap_err();
    assert_matches!(error, Error::Validation { .. });
    assert_eq!(error.code(), "document_validation");
    assert_eq!(error.to_string(), "Invalid GraphQL document.");
    let cause = std::error::Error::source(&error).unwrap();
    assert!(cause.to_string().contains("missing"));
}

#[test]
fn subscriptions_validate_root_selection_before_emission() {
    let schema = "type Query { ping: String } type Subscription { first: Int second: Int }";
    for operation in [
        "subscription S { first second }",
        "subscription S { __typename }",
        "subscription S { ...Both } fragment Both on Subscription { first second }",
    ] {
        assert_matches!(generate(schema, operation), Err(Error::Validation { .. }));
    }
}

#[test]
fn rejects_features_without_silent_semantic_changes() {
    for (schema, query) in [
        (
            "directive @custom(if: Boolean!) on FIELD type Query { hello: String! }",
            "query Q($yes: Boolean!) { hello @custom(if: $yes) }",
        ),
        (
            "directive @custom on FRAGMENT_SPREAD type Query { hello: String! }",
            "query Q { ...F @custom } fragment F on Query { hello }",
        ),
    ] {
        assert_matches!(
            generate(schema, query),
            Err(Error::Codegen {
                source: CodegenError::Unsupported { .. }
            })
        );
    }
}

#[test]
fn operation_directives_preserve_validation_before_emission() {
    let schema = "directive @policy(level: Int! = 1) on QUERY | MUTATION | SUBSCRIPTION type Query { hello: String! } type Mutation { hello: String! } type Subscription { hello: String! }";
    let generate = |schema: &str, operation: &str| {
        generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations(operation)
            .operations_path("operations")
            .operation_directives(true)
            .call()
    };
    for operation in [
        "query Q($level: Int! = 2) @policy(level: $level) { hello }",
        "mutation M @policy { hello }",
        "subscription S @policy { hello }",
    ] {
        assert!(generate(schema, operation).is_ok());
    }
    for operation in [
        "query Q @missing { hello }",
        "query Q @policy @policy { hello }",
        "query Q @policy(level: null) { hello }",
        "query Q @policy(level: \"bad\") { hello }",
        "query Q { hello @policy }",
    ] {
        assert_matches!(generate(schema, operation), Err(Error::Validation { .. }));
    }
}

#[test]
fn operation_directives_are_opt_in_and_change_the_shared_schema_contract() {
    let schema = "directive @policy on QUERY type Query { value: Int }";
    let generate = |enabled, operations: &str| {
        generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations(operations)
            .operations_path("operations")
            .runtime_dispatch(true)
            .operation_directives(enabled)
            .call()
    };
    let disabled = generate(false, "query Read { value }").unwrap();
    assert!(!disabled.contains("Operation directives are bound separately for each execution."));
    assert!(!disabled.contains("__gqlift_require_operation_directives"));
    assert_eq!(
        disabled,
        generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations("query Read { value }")
            .operations_path("operations")
            .runtime_dispatch(true)
            .call()
            .unwrap()
    );
    for symbol in [
        "OperationContext",
        "OperationData",
        "ContextualExecutable",
        "run_with_context",
        "stream_with_context",
        "decode_policy",
    ] {
        assert!(
            !disabled.contains(symbol),
            "disabled schema emitted {symbol}"
        );
    }
    assert_matches!(generate(false, "query Read @policy { value }"), Err(Error::Codegen { source: CodegenError::Unsupported { feature } }) if feature == "operation_directives_disabled");
    let enabled = generate(true, "query Read { value }").unwrap();
    assert!(enabled.contains("Operation directives are bound separately for each execution."));
    assert!(enabled.contains("::gqlift::__gqlift_require_operation_directives!();"));
    let enabled_file = syn::parse_file(&enabled).unwrap();
    assert!(enabled_file.items.iter().any(|item| matches!(
        item,
        syn::Item::Macro(item)
            if item.attrs.is_empty()
                && item.mac.path.segments.last().is_some_and(|segment|
                    segment.ident == "__gqlift_require_operation_directives")
    )));
    assert!(enabled.contains("pub operation:"));
    assert!(enabled.contains("run_with_context"));
    let fingerprint = |code: &str| {
        let file = syn::parse_file(code).unwrap();
        file.items
            .into_iter()
            .find_map(|item| match item {
                syn::Item::Const(item) if item.ident == "__GQLIFT_SCHEMA_FINGERPRINT" => {
                    Some(quote::quote!(#item).to_string())
                }
                _ => None,
            })
            .unwrap()
    };
    assert_ne!(fingerprint(&disabled), fingerprint(&enabled));
    let shard = generate_options()
        .schema(schema)
        .schema_path("schema")
        .operations("query Read { value }")
        .operations_path("operations")
        .operation_directives(true)
        .schema_module("crate::core_schema")
        .call()
        .unwrap();
    assert!(shard.contains("::gqlift::__gqlift_require_operation_directives!();"));
}

#[test]
fn aliases_preserve_response_keys_and_resolver_identity() {
    let code = generate(
        "type Query { type: String! }",
        "query match { result: type }",
    )
    .unwrap();
    assert!(code.contains("pub mod r#match"));
    let tokens = syn::parse_file(&code).unwrap();
    let compact = quote::quote!(#tokens).to_string();
    assert!(compact.contains("objects :: Query > :: resolve_type (api , super :: super :: objects :: query :: Type :: < A >"));
    assert!(compact.contains("field (\"result\""));
}

#[test]
fn adding_an_object_field_preserves_existing_scalar_operation_api() {
    fn existing_api(code: &str) -> (String, String) {
        let file = syn::parse_file(code).unwrap();
        let (_, objects) = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "objects" => module.content.as_ref(),
                _ => None,
            })
            .unwrap();
        let methods = objects.iter().flat_map(|item| match item {
            syn::Item::Trait(contract) => contract.items.as_slice(),
            _ => &[],
        });
        let resolver = methods
            .filter_map(|item| match item {
                syn::TraitItem::Fn(method) => Some(method),
                _ => None,
            })
            .find(|method| method.sig.ident == "resolve_value")
            .unwrap();
        let operations = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "operations" => module.content.as_ref(),
                _ => None,
            })
            .unwrap();
        let operation = operations
            .1
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "q" => Some(module),
                _ => None,
            })
            .unwrap();
        (
            quote::quote!(#resolver).to_string(),
            quote::quote!(#operation).to_string(),
        )
    }
    let before = generate("type Query { value: String! }", "query Q { value }").unwrap();
    let after = generate(
        "type Query { value: String! viewer: Person } type Person { name: String! }",
        "query Q { value }",
    )
    .unwrap();
    assert_eq!(existing_api(&before), existing_api(&after));
}

#[test]
fn rejects_ambiguous_generated_names_before_rust_emission() {
    for (schema, expected) in [
        (
            "type Query { fooBar: String foo_bar: String }",
            "resolve_foo_bar",
        ),
        ("type Query { _id: ID id: ID }", "resolve_id"),
        ("type Query { IPv4: String i_pv4: String }", "resolve_i_pv4"),
        (
            "type Query { a: PersonName b: person_name } type PersonName { id: ID } type person_name { id: ID }",
            "PersonName",
        ),
        ("type Query { foo1: String foo_1: String }", "Foo1"),
        (
            "type Query { a: HitRecord b: hit_record } union HitRecord = Person union hit_record = Person type Person { id: ID }",
            "HitRecord",
        ),
        (
            "type Query { a: NodeRecord b: node_record } interface NodeRecord { id: ID } interface node_record { id: ID } type Person implements NodeRecord & node_record { id: ID }",
            "NodeRecord",
        ),
    ] {
        let error = generate(schema, "query Q { __typename }").unwrap_err();
        let Error::Codegen {
            source:
                CodegenError::NameCollision {
                    rust_name,
                    first,
                    second,
                    ..
                },
        } = error
        else {
            panic!("expected name collision: {error}")
        };
        assert_eq!(rust_name, expected);
        assert_ne!(first, second);
    }
    assert_matches!(
        generate(
            "type Query { value: Self } type Self { id: ID }",
            "query Q { __typename }"
        ),
        Err(Error::Codegen {
            source: CodegenError::InvalidRustName { .. }
        })
    );
}

#[test]
fn shared_contexts_only_cover_plain_fields_on_the_same_object() {
    let code = generate_options()
        .schema(
            "directive @marked on FIELD_DEFINITION
             type Query { first: Int second: String marked: Int @marked
                          search(id: Int): Int child: Child }
             type Child { first: Int second: Int }",
        )
        .schema_path("schema")
        .operations("query Read { first second marked search child { first second } }")
        .operations_path("operations")
        .lookahead_fields(&["Query.child".into()])
        .call()
        .unwrap();
    assert_eq!(code.matches("pub struct __GqliftContext").count(), 2);
    for name in ["First", "Second"] {
        assert_eq!(code.matches(&format!("pub type {name}<'a, A>")).count(), 2);
        assert_eq!(code.matches(&format!("__gqlift_tags::{name}")).count(), 2);
    }
    for name in ["Marked", "Search", "Child"] {
        assert!(code.contains(&format!("pub struct {name}<'a, A:")));
    }
}

#[test]
fn argument_contexts_share_across_shapes_but_keep_field_specific_inputs() {
    let code = generate_options()
        .schema(
            "directive @marked on FIELD_DEFINITION
             type Query {
                 first: Int second: Int
                 byId(id: ID!): Child byName(name: String): Child
                 marked(id: ID!): Child @marked
                 planned(id: ID!): Child
             }
             type Child { only(id: ID!): Int }",
        )
        .schema_path("schema")
        .operations("query Read { byName { only(id: 1) } }")
        .operations_path("operations")
        .lookahead_fields(&["Query.planned".into()])
        .call()
        .unwrap();
    let compact = code.replace(char::is_whitespace, "");
    assert_eq!(compact.matches("pubstruct__GqliftArgsContext<").count(), 1);
    assert_eq!(compact.matches("pubstruct__GqliftContext<").count(), 1);
    for name in ["ById", "ByName"] {
        assert!(compact.contains(&format!(
            "pubtype{name}<'a,A>=__GqliftArgsContext<'a,A,args::{name}<'a>>;"
        )));
    }
    for name in ["Marked", "Planned", "Only"] {
        assert!(code.contains(&format!("pub struct {name}<'a, A:")));
        assert!(code.contains(&format!("pub args: args::{name}<'a>")));
    }
}

#[test]
fn field_contexts_keep_signatures_stable_when_arguments_are_added() {
    fn resolver(code: &str) -> String {
        let file = syn::parse_file(code).unwrap();
        let objects = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "objects" => module.content.as_ref(),
                _ => None,
            })
            .unwrap();
        let contract = objects
            .1
            .iter()
            .find_map(|item| match item {
                syn::Item::Trait(contract) if contract.ident == "Query" => Some(contract),
                _ => None,
            })
            .unwrap();
        quote::quote!(#contract).to_string()
    }
    let before = generate("type Query { name: String! }", "query Q { name }").unwrap();
    let after = generate(
        "type Query { name(prefix: String): String! }",
        "query Q { name }",
    )
    .unwrap();
    assert_eq!(resolver(&before), resolver(&after));
    assert!(after.contains("pub struct Name<'a, A:"));
    assert!(after.contains("pub args: args::Name<'a>"));
    assert!(!after.contains("Args_Query_name"));
    assert!(!after.contains("execute_Q"));
    assert!(!after.contains("Variables_Q"));
    assert!(!after.contains("Storage_Q"));
}

#[test]
fn argument_buffers_group_only_identical_definitions_within_an_owner() {
    let code = generate_options()
        .schema(
            "directive @marked on ARGUMENT_DEFINITION
             type Query {
                 first(n: Int = 1, s: String): Int
                 changed(n: Int = 2, s: String): Int
                 second(n: Int = 1, s: String): String
                 reversed(s: String, n: Int = 1): Int
                 marked(n: Int = 1 @marked, s: String): Int
                 other: Other
             }
             type Other { third(n: Int = 1, s: String): Int }",
        )
        .schema_path("schema")
        .operations("query Read { second }")
        .operations_path("operations")
        .runtime_dispatch(true)
        .introspection(false)
        .call()
        .unwrap();
    let compact = code.replace(char::is_whitespace, "").replace(",>", ">");
    assert_eq!(compact.matches("pubstructArguments<'a,Tag>").count(), 1);
    for field in ["First", "Second"] {
        assert!(compact.contains(&format!(
            "pubtype{field}<'a>=__layout_First::Arguments<'a,__layout_First::fields::{field}>;"
        )));
    }
    for field in ["Changed", "Reversed", "Marked", "Third"] {
        assert!(compact.contains(&format!("pubstruct{field}<'a>{{")));
    }
    assert_eq!(compact.matches("fnview<'a,Tag>").count(), 1);
    assert!(compact.contains("typeValues_Second<'a>=Values_First<'a>"));
    for field in ["First", "Changed", "Reversed", "Marked", "Third"] {
        assert!(compact.contains(&format!("structValues_{field}<'a>")));
    }
    assert_eq!(
        compact
            .matches("objects::query::Values_First::decode")
            .count(),
        1
    );
    assert!(!compact.contains("objects::query::Values_Second::decode"));
}

#[test]
fn registered_shards_bind_arguments_when_only_an_alias_is_selected() {
    let code = generate_options()
        .schema("type Query { first(n: Int!): Int second(n: Int!): Int }")
        .schema_path("schema")
        .operations("query Read { second(n: 2) }")
        .operations_path("operations")
        .schema_module("crate::core_schema")
        .call()
        .unwrap();
    assert!(code.contains("struct Values_First"));
    assert!(code.contains("type Values_Second"));
    assert_eq!(code.matches("fn bind(").count(), 1);
}

#[test]
fn argument_views_are_scoped_by_object_and_separate_from_context_names() {
    let code = generate(
            "type Query { a: A b: A_B } type A { B_c(value: Int): String B_cArgs: String } type A_B { c(value: Int): String }",
            "query Q { a { B_c(value: 1) B_cArgs } b { c(value: 2) } }",
        ).unwrap();
    assert!(code.contains("pub mod a_b"));
    assert!(code.contains("pub struct BCArgs<'a, A:"));
    assert!(code.contains("pub args: args::BC<'a>"));
    assert!(code.contains("pub args: args::C<'a>"));
}

#[test]
fn operation_modules_support_keywords_and_reject_ambiguous_names() {
    let schema = "type Query { type: String! }";
    let code = generate(schema, "query match { type }").unwrap();
    assert!(code.contains("pub mod r#match"));
    assert!(code.contains("pub async fn run_into<'a"));
    let error = generate(schema, "query People { type } query people { type }").unwrap_err();
    let Error::Codegen {
        source:
            CodegenError::NameCollision {
                namespace,
                rust_name,
                first,
                second,
            },
    } = error
    else {
        panic!("expected operation name collision: {error}");
    };
    assert_eq!(namespace, "operations");
    assert_eq!(rust_name, "people");
    assert_ne!(first, second);
    assert_matches!(
        generate(schema, "query self { type }"),
        Err(Error::Codegen {
            source: CodegenError::InvalidRustName { .. }
        })
    );
}

#[test]
fn object_traits_normalize_names_and_share_a_separate_schema_contract() {
    let code = generate(
            "schema { query: root_query } type root_query { schema: Schema resolvers: Resolvers } type Schema { displayName: String! } type Resolvers { type: String! }",
            "query Q { schema { displayName } resolvers { type } }",
        ).unwrap();
    assert!(code.contains("pub trait RootQuery: super::Schema"));
    assert!(code.contains("pub trait Schema: super::Schema"));
    assert!(code.contains("pub trait Resolvers: super::Schema"));
    assert!(code.contains("fn resolve_display_name"));
    assert!(code.contains("type ModelSchema:"));
    let file = syn::parse_file(&code).unwrap();
    let compact = quote::quote!(#file).to_string();
    assert!(compact.contains("objects :: Schema > :: resolve_display_name"));
    assert!(compact.contains("A : super :: Resolvers"));
}

#[test]
fn object_queries_reject_unsupported_nested_directives() {
    let schema = "directive @custom on FIELD | FRAGMENT_SPREAD type Query { people: [Person] } type Person { name: String! }";
    for query in [
        "query Q { people { ...F @custom } } fragment F on Person { name }",
        "query Q { people { name @custom } }",
    ] {
        assert_matches!(
            generate(schema, query),
            Err(Error::Codegen {
                source: CodegenError::Unsupported { .. }
            })
        );
    }
}

#[test]
fn enum_literals_require_symbols_and_normalized_names_must_be_unique() {
    let schema = "enum Status { ACTIVE archived } type Query { echo(value: Status!): Status! }";
    assert!(generate(schema, "query Q { echo(value: ACTIVE) }").is_ok());
    assert_matches!(
        generate(schema, "query Q { echo(value: \"ACTIVE\") }"),
        Err(Error::Validation { .. })
    );
    for schema in [
        "enum Status { IN_PROGRESS inProgress } type Query { value: Status }",
        "enum Status { A } enum status { B } type Query { value: Status }",
    ] {
        assert_matches!(
            generate(schema, "query Q { value }"),
            Err(Error::Codegen {
                source: CodegenError::NameCollision { .. }
            })
        );
    }
}

#[test]
fn unbound_scalars_are_rejected_even_when_unselected() {
    for schema in [
        "scalar Date type Query { value: String filtered(date: Date): String }",
        "scalar _ input Filter { date: _ } type Query { value: String }",
    ] {
        let error = generate(schema, "query Q { value }").unwrap_err();
        assert_matches!(
            error,
            Error::Config {
                source: ConfigError::ScalarBinding {
                    reason: ScalarBindingReason::Missing,
                    ..
                }
            }
        );
    }
}

#[test]
fn interfaces_require_scalar_bindings_without_reachable_implementations() {
    for interface in [
        "interface Timeline { at: Date }",
        "interface Timeline { at(since: Date): String }",
    ] {
        let schema = format!("scalar Date {interface} type Query {{ value: String }}");
        assert_matches!(
            generate(&schema, "query Q { value }"),
            Err(Error::Config {
                source: ConfigError::ScalarBinding {
                    scalar,
                    reason: ScalarBindingReason::Missing,
                }
            }) if scalar == "Date"
        );
        generate_options()
            .schema(&schema)
            .schema_path("schema")
            .operations("query Q { value }")
            .operations_path("query")
            .scalars(&[("Date".into(), "crate::scalars::Date".into())])
            .call()
            .unwrap();
    }
}

#[test]
fn input_object_conversion_contracts_do_not_depend_on_custom_descendants() {
    for field in ["value: String", "value: String date: Date"] {
        let schema = format!(
            "scalar Date input Leaf {{ {field} }} input Parent {{ leaf: Leaf }} type Query {{ value(input: Parent): String }}"
        );
        let source = generate_options()
            .schema(&schema)
            .schema_path("schema")
            .operations("query Q { value }")
            .operations_path("query")
            .scalars(&[("Date".into(), "crate::scalars::Date".into())])
            .call()
            .unwrap();
        for name in ["Leaf", "Parent"] {
            assert!(source.contains(&format!("pub struct Codec_{name};")));
        }
        assert!(!source.contains("input::IntoInput"));
        assert!(!source.contains("input::Decode"));
    }
}

#[test]
fn scalar_registration_diagnostics_are_structured() {
    let generate = |bindings: Vec<(String, String)>| {
        generate_options()
            .schema("scalar Positive type Query { value: Positive }")
            .schema_path("schema")
            .operations("query Q { value }")
            .operations_path("query")
            .scalars(&bindings)
            .call()
    };
    assert_matches!(
        generate(vec![]),
        Err(Error::Config {
            source: ConfigError::ScalarBinding {
                reason: ScalarBindingReason::Missing,
                ..
            }
        })
    );
    assert_matches!(
        generate(vec![("Int".into(), "i32".into())]),
        Err(Error::Config {
            source: ConfigError::ScalarBinding {
                reason: ScalarBindingReason::InvalidTarget,
                ..
            }
        })
    );
    assert_matches!(
        generate(vec![("Unknown".into(), "i32".into())]),
        Err(Error::Config {
            source: ConfigError::ScalarBinding {
                reason: ScalarBindingReason::InvalidTarget,
                ..
            }
        })
    );
    assert_matches!(
        generate(vec![("Positive".into(), "&".into())]),
        Err(Error::Config {
            source: ConfigError::ScalarBinding {
                reason: ScalarBindingReason::InvalidCodec { .. },
                ..
            }
        })
    );
    assert_matches!(
        generate(vec![
            ("Positive".into(), "i32".into()),
            ("Positive".into(), "u32".into())
        ]),
        Err(Error::Config {
            source: ConfigError::ScalarBinding {
                reason: ScalarBindingReason::Duplicate,
                ..
            }
        })
    );
    let source = generate(vec![(
        "Positive".into(),
        "::gqlift::scalars::NonZeroU32".into(),
    )])
    .unwrap();
    assert!(source.contains("pub type Positive = ::gqlift::scalars::NonZeroU32;"));
    let error = generate(vec![("Positive".into(), "&".into())]).unwrap_err();
    assert_eq!(error.code(), "scalar_binding");
    assert_eq!(
        error.to_string(),
        "Invalid Rust codec binding for scalar \"Positive\"."
    );
    let reason = std::error::Error::source(&error).unwrap();
    assert_eq!(reason.to_string(), "Invalid Rust scalar codec path \"&\".");
    assert!(reason.source().unwrap().is::<syn::Error>());
}

#[test]
fn input_object_defaults_cannot_expand_cyclically() {
    for input in [
        "input Recursive { next: Recursive = {} }",
        "input Recursive { children: [Recursive!] = [{}] }",
        "input A { next: B = {} } input B { next: A = {} }",
    ] {
        let schema = format!("{input} type Query {{ value: String }}");
        let Error::Codegen {
            source: CodegenError::Unsupported { feature },
        } = generate(&schema, "query Q { value }").unwrap_err()
        else {
            panic!("expected cyclic default diagnostic")
        };
        assert!(feature.starts_with("cyclic_input_default:"));
    }
    for input in [
        "input Recursive { next: Recursive = {next: null} }",
        "input Recursive { children: [Recursive!] = [] }",
    ] {
        generate(
            &format!("{input} type Query {{ value: String }}"),
            "query Q { value }",
        )
        .unwrap();
    }
}

#[test]
fn one_of_schema_literals_defaults_and_variable_usages_are_validated() {
    let schema =
        "input Choice @oneOf { id: ID count: Int } type Query { value(choice: Choice): String }";
    for operation in [
        "query Q { value(choice: {id: \"1\"}) }",
        "query Q($choice: Choice = {count: 1}) { value(choice: $choice) }",
        "query Q($id: ID!) { value(choice: {id: $id}) }",
        "query Q($id: ID = \"1\") { value(choice: {id: $id}) }",
    ] {
        generate(schema, operation).unwrap();
    }
    for operation in [
        "query Q { value(choice: {}) }",
        "query Q { value(choice: {id: null}) }",
        "query Q { value(choice: {id: \"1\", count: 2}) }",
        "query Q($choice: Choice = {}) { value(choice: $choice) }",
        "query Q($id: ID) { value(choice: {id: $id}) }",
    ] {
        assert!(generate(schema, operation).is_err(), "{operation}");
    }
    for input in [
        "input Choice @oneOf { id: ID! }",
        "input Choice @oneOf { id: ID = \"1\" }",
    ] {
        assert!(
            generate(
                &format!("{input} type Query {{ value: String }}"),
                "{ value }"
            )
            .is_err()
        );
    }
    for input in [
        "input Choice @oneOf { userId: ID user_id: ID }",
        "input Choice @oneOf { self: ID }",
    ] {
        assert_matches!(
            generate(
                &format!("{input} type Query {{ value: String }}"),
                "{ value }"
            ),
            Err(Error::Codegen {
                source: CodegenError::NameCollision { .. } | CodegenError::InvalidRustName { .. }
            })
        );
    }
    generate(
        "input Choice @oneOf { _: ID } type Query { value(choice: Choice): String }",
        "query Q { value(choice: {_: \"1\"}) }",
    )
    .unwrap();
}

#[test]
fn input_object_schema_annotations_do_not_change_coercion() {
    generate(
            "directive @inaccessible on INPUT_OBJECT directive @tag(name: String) on INPUT_OBJECT | INPUT_FIELD_DEFINITION input Filter @inaccessible @tag(name: \"filter\") { text: String @tag(name: \"text\") } type Query { value(filter: Filter): String }",
            "query Q { value(filter: {text: \"ok\"}) }",
        ).unwrap();
}

#[test]
fn input_object_names_are_checked_in_their_own_namespaces() {
    for schema in [
        "input UserInput { id: ID } input user_input { id: ID } type Query { value: String }",
        "input Filter { displayName: String display_name: String } type Query { value: String }",
        "input Filter { self: String self_: String } type Query { value: String }",
    ] {
        assert_matches!(
            generate(schema, "query Q { value }"),
            Err(Error::Codegen {
                source: CodegenError::NameCollision { .. }
            })
        );
    }
    generate(
        "input Filter { _: String } type Query { value: String }",
        "query Q { value }",
    )
    .unwrap();
}

#[test]
fn unprefixed_argument_and_variable_names_reject_normalization_collisions() {
    for (schema, operation) in [
        (
            "type Query { value(fooBar: String, foo_bar: String): String }",
            "query Q { value }",
        ),
        (
            "type Query { value(self: String, self_: String): String }",
            "query Q { value }",
        ),
        (
            "type Query { value(a: String, b: String): String }",
            "query Q($fooBar: String, $foo_bar: String) { value(a: $fooBar, b: $foo_bar) }",
        ),
    ] {
        assert_matches!(
            generate(schema, operation),
            Err(Error::Codegen {
                source: CodegenError::NameCollision { .. }
            })
        );
    }
}

#[test]
fn optional_builder_setter_collisions_are_reported_before_emission() {
    for (schema, operation, expected) in [
        (
            "input Edit { foo: String maybeFoo: String } type Query { value: String }",
            "query Q { value }",
            "maybe_foo",
        ),
        (
            "input Edit { maybeFoo: String! foo: String } type Query { value: String }",
            "query Q { value }",
            "maybe_foo",
        ),
        (
            "input Edit { foo: String! = \"default\" maybeFoo: String } type Query { value: String }",
            "query Q { value }",
            "maybe_foo",
        ),
        (
            "type Query { value(a: String, b: String): String }",
            "query Q($foo: String, $maybeFoo: String) { value(a: $foo, b: $maybeFoo) }",
            "maybe_foo",
        ),
        (
            "type Query { value(a: String, b: String): String }",
            "query Q($foo: String! = \"default\", $maybeFoo: String) { value(a: $foo, b: $maybeFoo) }",
            "maybe_foo",
        ),
        (
            "type Query { value(a: String, b: String): String }",
            "query Q($type: String, $maybeType: String) { value(a: $type, b: $maybeType) }",
            "maybe_type",
        ),
    ] {
        let Error::Codegen {
            source:
                CodegenError::NameCollision {
                    rust_name,
                    first,
                    second,
                    ..
                },
        } = generate(schema, operation).unwrap_err()
        else {
            panic!("expected builder setter collision")
        };
        assert_eq!(rust_name, expected);
        assert_ne!(first, second);
    }
    // Required members have no maybe_ alias, and the build_ escape also
    // changes the optional alias to maybe_build_.
    for input in [
        "input Edit { foo: String! maybeFoo: String }",
        "input Edit { build: String maybeBuild: String }",
    ] {
        generate(
            &format!("{input} type Query {{ value: String }}"),
            "query Q { value }",
        )
        .unwrap();
    }
}

#[test]
fn runtime_subscription_parents_exclude_unrelated_and_descendant_models() {
    let code = generate_options()
            .schema("type Query { unrelated: Unrelated } type Unrelated { name: String } type Child { name: String } type Event { child: Child } type Other { name: String } union Notice = Event | Other type Subscription { events: [Notice!]! }")
            .schema_path("schema.graphql")
            .operations("query Q { unrelated { name } }")
            .operations_path("operations.graphql")
            .runtime_dispatch(true)
            .introspection(false)
            .call().unwrap();
    let file = syn::parse_file(&code).unwrap();
    let dynamic = file
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "dynamic" => module.content.as_ref(),
            _ => None,
        })
        .unwrap();
    let parents = dynamic
        .1
        .iter()
        .find_map(|item| match item {
            syn::Item::Enum(item) if item.ident == "Parents" => Some(item),
            _ => None,
        })
        .unwrap();
    let shared = parents
        .variants
        .iter()
        .filter(|variant| variant.ident.to_string().starts_with("Shared_"))
        .collect::<Vec<_>>();
    assert_eq!(
        shared.len(),
        3,
        "only Notice, Event, and Other need shared parents"
    );
    let shared = quote::quote!(#(#shared)*).to_string();
    assert!(shared.contains("ModelEvent"));
    assert!(shared.contains("ModelOther"));
    assert!(!shared.contains("ModelChild"));
    assert!(!shared.contains("ModelUnrelated"));
}

#[test]
fn input_names_support_rust_keywords_and_integer_literals_keep_precision() {
    let code = generate(
            "type Query { type(self: ID!, match: Float): ID! }",
            "query Q($type: Float) { type(self: 12345678901234567890123456789012345678901234567890, match: $type) }",
        ).unwrap();
    assert!(code.contains("pub r#type"));
    assert!(code.contains("pub self_"));
    assert!(code.contains("12345678901234567890123456789012345678901234567890"));
    assert!(!code.contains("OperationPlan"));
    assert!(!code.contains("apollo_compiler"));
}

#[test]
fn compile_preserves_paths_and_unchanged_output() {
    use std::time::{Duration, SystemTime};

    let directory = tempfile::tempdir().unwrap();
    let inputs = directory.path().join("nested inputs");
    fs::create_dir(&inputs).unwrap();
    let schema = inputs.join("api.graphqls");
    let operations = inputs.join("registered.gql");
    let output = directory.path().join("bindings.rs");
    let compiler = Compiler::builder()
        .schema(&schema)
        .operations(&operations)
        .output(&output)
        .split_files(false) // Inspect the operation module in the entry file below.
        .build();
    fs::write(&schema, "type Query { hello: Missing }").unwrap();
    fs::write(&operations, "query Q { hello }").unwrap();
    fs::write(&output, "previous output").unwrap();

    let error = compiler.compile().unwrap_err();
    let cause = std::error::Error::source(&error).unwrap().to_string();
    assert!(cause.contains(schema.to_str().unwrap()), "{cause}");
    assert_eq!(error.code(), "document_validation");
    assert_eq!(error.to_string(), "Invalid GraphQL document.");
    assert_eq!(fs::read_to_string(&output).unwrap(), "previous output");

    fs::write(&schema, "type Query { hello: String! }").unwrap();
    fs::write(&operations, "query Q { missing }").unwrap();
    let error = compiler.compile().unwrap_err();
    let cause = std::error::Error::source(&error).unwrap().to_string();
    assert!(cause.contains(operations.to_str().unwrap()), "{cause}");
    assert_eq!(fs::read_to_string(&output).unwrap(), "previous output");

    fs::write(&operations, "query Q { hello }").unwrap();
    compiler.compile().unwrap();
    let content = fs::read(&output).unwrap();
    // A fixed old timestamp detects writes without relying on sleeps or the
    // filesystem's timestamp resolution.
    let old_time = SystemTime::UNIX_EPOCH + Duration::from_secs(60);
    fs::File::options()
        .write(true)
        .open(&output)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(old_time))
        .unwrap();
    let modified = fs::metadata(&output).unwrap().modified().unwrap();
    compiler.compile().unwrap();
    assert_eq!(fs::metadata(&output).unwrap().modified().unwrap(), modified);
    assert_eq!(fs::read(&output).unwrap(), content);

    fs::write(&operations, "query Renamed { greeting: hello }").unwrap();
    compiler.compile().unwrap();
    assert_ne!(fs::read(&output).unwrap(), content);
    assert!(
        fs::read_to_string(&output)
            .unwrap()
            .contains("pub mod renamed")
    );
}

#[test]
fn schema_module_validates_configuration_and_emits_shard_reexports() {
    let schema = r"
        scalar Score
        enum Role { ADMIN MEMBER }
        input Filter { min: Score, role: Role = MEMBER }
        interface Node { id: ID! }
        type Item implements Node { id: ID! title: String! }
        type Query { items(filter: Filter): [Item!]! node: Node }
    ";
    let operations = "query ListItems($f: Filter) { items(filter: $f) { id title } node { id } }";

    assert_matches!(
        generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations(operations)
            .operations_path("operations")
            .schema_module("not a valid path::")
            .call(),
        Err(Error::Config {
            source: ConfigError::InvalidSchemaModule { .. }
        })
    );

    for operations in ["", "# comment only\n"] {
        let local_helpers = generate_options()
            .schema(schema)
            .schema_path("schema")
            .operations(operations)
            .operations_path("operations")
            .schema_module("::api_core::schema")
            .call()
            .unwrap();
        assert!(local_helpers.contains("pub use ::api_core::schema::{"));
        assert!(local_helpers.contains("macro_rules! __gqlift_fields"));
        assert!(!local_helpers.contains("pub trait Schema"));
        assert!(!local_helpers.contains("pub static METADATA:"));
    }

    let dynamic_shard = generate_options()
        .schema(schema)
        .schema_path("schema")
        .operations("")
        .operations_path("operations")
        .runtime_dispatch(true)
        .schema_module("::api_core::schema")
        .call()
        .unwrap();
    assert!(dynamic_shard.contains("::api_core::schema::__GQLIFT_SCHEMA_FINGERPRINT"));
    assert!(dynamic_shard.contains("pub mod dynamic"));
    assert!(!dynamic_shard.contains("pub trait Schema"));

    let shard = generate_options()
        .schema(schema)
        .schema_path("schema")
        .operations(operations)
        .operations_path("operations")
        .authorize_field(true)
        .lookahead_fields(&["Query.items".to_owned()])
        .schema_module("::api_core::schema")
        .call()
        .unwrap();

    assert!(shard.contains("::api_core::schema::__GQLIFT_SCHEMA_FINGERPRINT"));
    assert!(shard.contains("pub use ::api_core::schema::{"));
    assert!(shard.contains("FieldInfo"));
    assert!(shard.contains("Columns_Node"));
    assert!(shard.contains("Layout_Node"));
    assert!(shard.contains("pub mod list_items"));
    assert!(shard.contains("pub mod registered"));
    assert!(!shard.contains("pub trait Schema"));
    assert!(!shard.contains("pub mod enums"));
    assert!(!shard.contains("pub mod inputs"));
    assert!(!shard.contains("pub mod directives"));

    let directory = tempfile::tempdir().unwrap();
    let schema_path = directory.path().join("schema.graphql");
    let ops_path = directory.path().join("ops.graphql");
    let output_path = directory.path().join("shard.rs");
    fs::write(&schema_path, schema).unwrap();
    fs::write(&ops_path, operations).unwrap();
    Compiler::builder()
        .schema(&schema_path)
        .operations(&ops_path)
        .output(&output_path)
        .schema_module("::api_core::schema")
        .split_files(true)
        .build()
        .compile()
        .unwrap();
    assert!(output_path.exists());
    assert!(directory.path().join("shard.rs.parts").is_dir());
}

#[test]
fn schema_groups_validate_names_and_fingerprint_assignments() {
    let generate = |group: &str| {
        generate_file_options()
            .schema(vec![
                (Path::new("base.graphql"), "type Query".into()),
                (
                    Path::new("domain.graphql"),
                    "extend type Query { count: Int! }".into(),
                ),
            ])
            .schema_groups(&[(group.to_owned(), "domain.graphql".into())])
            .operations(vec![])
            .call()
            .map(|file| prettyplease::unparse(&file))
    };
    for name in ["", "Self", "people", "Bad::Path", "1Domain"] {
        assert_matches!(
            generate(name),
            Err(Error::Config {
                source: ConfigError::InvalidSchemaGroup { .. }
            })
        );
    }
    let people = generate("People").unwrap();
    assert!(people.contains("impl schema::objects::query::groups::People for YourApi"));
    assert!(!people.contains("pub trait Query:"));
    let fingerprint = |code: &str| {
        code.split("__GQLIFT_SCHEMA_FINGERPRINT:")
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    };
    assert_ne!(
        fingerprint(&people),
        fingerprint(&generate("Projects").unwrap())
    );
}

#[test]
fn fields_path_is_crate_relative_and_parser_and_method_are_shared() {
    for invalid in [
        "",
        "bindings",
        "::other::schema",
        "super::schema",
        "crate::super",
        "crate::gen",
        "crate::schema<T>",
    ] {
        assert_matches!(
            helpers_path(invalid).map(|_| ()),
            Err(Error::Config {
                source: ConfigError::InvalidFieldsPath { .. }
            })
        );
    }
    let file = generate_file_options()
        .schema(vec![(
            Path::new("schema.graphql"),
            "type Query { a: A b: B } type A { n: Int } type B { s: String }".into(),
        )])
        .operations(vec![])
        .fields_path("crate::app::bindings")
        .call()
        .unwrap();
    let code = prettyplease::unparse(&file);
    assert_eq!(
        code.matches("macro_rules! __gqlift_parse_fields").count(),
        1
    );
    assert_eq!(code.matches("macro_rules! __gqlift_fields").count(), 2);
    // Each field dispatches once to the same resolver template, regardless of
    // whether the caller supplies a member, an expression or a misspelling.
    let compact = code.replace(char::is_whitespace, "");
    // Declare the diagnostic trait once inside the direct-member macro arm.
    assert_eq!(compact.matches("trait__GqliftMember").count(), 1);
    assert!(!compact.contains("pub(crate)trait__GqliftMember"));
    assert_eq!(compact.matches("fn$method<'a>").count(), 1);
    assert_eq!(compact.matches("__gqlift_parse_fields!(@method").count(), 2);
    assert!(compact.contains("crate::app::bindings::objects::a::fields!"));
}

#[test]
fn enum_mapping_validates_targets_overrides_and_imported_schemas() {
    use EnumMappingReason as Reason;

    let invalid = |entries: &[(&str, EnumMapping)], imported: bool| {
        let mappings = entries
            .iter()
            .map(|(name, mapping)| ((*name).into(), mapping.clone()))
            .collect::<Vec<_>>();
        let error = generate_options()
            .schema("enum Status { ACTIVE archived } type Query { value: Status }")
            .schema_path("schema")
            .operations("query Read { value }")
            .operations_path("operations")
            .enum_mappings(&mappings)
            .maybe_schema_module(imported.then_some("::other::schema"))
            .call()
            .unwrap_err();
        let Error::Config {
            source: ConfigError::EnumMapping { reason, .. },
        } = error
        else {
            panic!("expected enum configuration failure, got {error:?}");
        };
        reason
    };
    let mapping = || EnumMapping::new("crate::Status");
    let status = |mapping| invalid(&[("Status", mapping)], false);
    for name in ["Unknown", "Query", "String"] {
        assert_matches!(invalid(&[(name, mapping())], false), Reason::InvalidTarget);
    }
    assert_matches!(
        invalid(&[("Status", mapping()), ("Status", mapping())], false),
        Reason::Duplicate
    );
    assert_matches!(
        invalid(&[("Status", mapping())], true),
        Reason::ImportedSchema
    );
    assert_matches!(
        status(EnumMapping::new("crate::Bad<T>")),
        Reason::InvalidPath { .. }
    );
    assert_matches!(
        status(mapping().variant("ARCHIVED", "Retired")),
        Reason::UnknownValue { .. }
    );
    assert_matches!(
        status(
            mapping()
                .variant("ACTIVE", "Live")
                .variant("ACTIVE", "Other")
        ),
        Reason::DuplicateValue { .. }
    );
    assert_matches!(
        status(mapping().variant("ACTIVE", "bad::name")),
        Reason::InvalidVariant { .. }
    );
    for name in ["Active", "r#Active"] {
        assert_matches!(
            status(mapping().variant("archived", name)),
            Reason::DuplicateVariant { .. }
        );
    }
}
