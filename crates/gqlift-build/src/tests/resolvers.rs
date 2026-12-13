use super::*;

#[test]
fn lookahead_is_selected_per_field_and_keeps_shared_helpers() {
    let schema = "type Query { row: Row! other: Row! } type Row { name: String! }";
    let operations = "query A { row { name } } query B { alias: row { n: name } }";
    let generate = |fields: &[String], operations: &str, dynamic| {
        Options::builder()
            .runtime_dispatch(dynamic)
            .lookahead_fields(fields)
            .build()
            .generate_text(schema, operations)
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
        let result = Options::builder()
            .lookahead_fields(&fields)
            .build()
            .generate_text(schema, "query Q { person { name } }");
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
        let result = Options::builder()
            .runtime_dispatch(true)
            .scalars(&[("Token".into(), "crate::TokenCodec".into())])
            .lookahead_fields(&fields)
            .build()
            .generate_text(schema, "query Q { person { name } }");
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
                Options::builder()
                    .runtime_dispatch(runtime_dispatch)
                    .authorize_field(guarded)
                    .build()
                    .generate_text(schema, operations)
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
            Options::builder()
                .runtime_dispatch(runtime_dispatch)
                .authorize_field(enabled)
                .build()
                .generate_text(schema, operations)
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
        let code = Options::builder()
            .authorize_field(true)
            .runtime_dispatch(runtime_dispatch)
            .introspection(false)
            .build()
            .generate_text(schema, operations)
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
    let empty = Options::builder()
        .authorize_field(true)
        .introspection(false)
        .build()
        .generate_text(schema, "")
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
            let file = Options::builder()
                .runtime_dispatch(runtime_dispatch)
                .authorize_field(enabled)
                .build()
                .generate(
                    vec![(Path::new("schema"), schema.to_owned())],
                    vec![(Path::new("operations"), operations.to_owned())],
                    None,
                )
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
fn telemetry_coordinates_select_only_application_resolvers() {
    let schema = "type Query { people: [Person!]! } type Person { name: String! score(multiplier: Int!): Int! }";
    let operations = "query Q { people { name score(multiplier: 2) } }";
    let plain = generate(schema, operations).unwrap();
    assert!(!plain.contains("__gqlift_resolver!"));
    let code = Options::builder()
        .runtime_dispatch(true)
        .instrumented_resolvers(&["Person.score".to_owned(), "Person.score".to_owned()])
        .build()
        .generate_text(schema, operations)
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
        let error = Options::builder()
            .instrumented_resolvers(&[coordinate.to_owned()])
            .build()
            .generate_text(schema, operations)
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
    let error = Options::builder()
        .instrumented_resolvers(&["Node.id".to_owned()])
        .build()
        .generate_text(
            "interface Node { id: ID! }
                 type Person implements Node { id: ID! }
                 type Query { node: Node }",
            "query Q { node { id } }",
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Invalid instrumentation coordinate \"Node.id\": owner is not a concrete object type."
    );
}
