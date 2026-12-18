use super::*;

#[test]
fn introspection_visibility_is_opt_in_and_requires_introspection() {
    let schema = "type Query { value: Int }";
    let operation = "query Greeting { value }";
    let default = Options::builder()
        .runtime_dispatch(true)
        .build()
        .generate_text(schema, operation)
        .unwrap();
    assert!(!default.contains("visible_in_introspection"));
    assert!(!default.contains("with_introspection"));
    assert!(!default.contains("::Visibility"));

    let ordinary = Options::builder()
        .runtime_dispatch(false)
        .introspection_visibility(true)
        .build()
        .generate_text(schema, operation)
        .unwrap();
    assert!(!ordinary.contains("__gqlift_prepare_visibility"));
    // The shared execution context borrows a static mask. Storage owns no mask.
    assert!(ordinary.contains("ALL_VISIBLE"));
    assert!(!ordinary.contains("visibility: ::gqlift::wiring::introspection::Visibility"));

    let error = Options::builder()
        .introspection(false)
        .introspection_visibility(true)
        .build()
        .generate_text(schema, operation)
        .unwrap_err();
    assert_matches!(
        error,
        Error::Codegen { source: CodegenError::Unsupported { feature } }
            if feature == "introspection_visibility_requires_introspection"
    );
}

#[test]
fn introspection_disabled_rejects_registered_meta_fields_even_in_skipped_fragments() {
    for operation in [
        "query Q { __schema { queryType { name } } }",
        "query Q { ...F @skip(if: true) } fragment F on Query { alias: __type(name: \"Query\") { name } }",
    ] {
        let error = Options::builder()
            .runtime_dispatch(true)
            .introspection(false)
            .build()
            .generate_text("type Query { hello: String }", operation)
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
            let error = Options::builder()
                .runtime_dispatch(runtime_dispatch)
                .introspection(false)
                .build()
                .generate_text("type Query { again: Query! }", operation)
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
fn invalid_registered_arguments_fail_during_document_validation() {
    let schema = "
        scalar Json
        input Filter { n: Int }
        type Query { f(x: Int!, list: [Int!], filter: Filter, data: Json): Int }
    ";
    for operation in [
        "query Q { f(x: 1, filter: { n: 1, n: 2 }) }",
        "query Q($v: Int = null) { f(x: $v) }",
        "query Q($v: Int) { f(x: 1, list: [$v]) }",
        "query Q($v: [Int]) { f(x: 1, filter: { n: $v }) }",
        "query Q { f(x: 1, list: [1]) f(x: 1, list: [1, 2]) }",
        "query Q { f(x: 1, data: { nested: $undefined }) }",
    ] {
        assert_matches!(
            generate(schema, operation),
            Err(Error::Validation { .. }),
            "{operation}"
        );
    }
}

#[test]
fn scalar_subscription_uses_the_blanket_models_impl_for_its_event_schema() {
    let code = generate(
        "type Query { value: Int! } type Subscription { tick: Int! }",
        "subscription Ticks { tick }",
    )
    .unwrap();
    assert!(code.contains("pub trait Models {}"));
    assert!(code.contains("impl<T: ?Sized> Models for T {}"));
    assert!(code.contains("impl<A: Schema> Schema for __GqliftEventSchema<A>"));
    assert!(!code.contains("impl<A: Schema> Models for __GqliftEventSchema<A>"));
}

#[test]
fn subscriptions_validate_root_selection_before_emission() {
    let schema = "type Query { ping: String } type Subscription { first: Int second: Int }";
    generate(
        schema,
        "subscription S { first ... on Subscription { first } }",
    )
    .unwrap();
    for operation in [
        "subscription S { first second }",
        "subscription S { __typename }",
        "subscription S { ...Both } fragment Both on Subscription { first second }",
    ] {
        assert_matches!(generate(schema, operation), Err(Error::Validation { .. }));
    }
}

#[test]
fn rejects_unsupported_directives_without_silent_semantic_changes() {
    for (schema, query) in [
        (
            "directive @custom on VARIABLE_DEFINITION type Query { hello: String! }",
            "query Q($yes: Boolean! @custom) { hello @include(if: $yes) }",
        ),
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
        Options::builder()
            .operation_directives(true)
            .build()
            .generate_text(schema, operation)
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
fn operation_guard_preserves_directive_opt_in() {
    let options = Options::builder()
        .authorize_operation(true)
        .runtime_dispatch(true)
        .build();
    let schema = "directive @tag on QUERY | FIELD | VARIABLE_DEFINITION type Query { value: Int }";
    for query in [
        "query Read @tag { value }",
        "query Read { value @tag }",
        "query Read($show: Boolean! @tag) { value @include(if: $show) }",
    ] {
        assert!(options.generate_text(schema, query).is_err());
    }
    let source = options
        .generate_text(schema, "query Read { value }")
        .unwrap();
    assert!(source.contains("operation_directives: false"));
    assert!(source.contains("fn authorize_operation"));
    assert!(!source.contains("fn authorize_field"));
    assert!(source.contains("__gqlift_require_operation_directives"));
}

#[test]
fn operation_directives_are_opt_in_and_change_the_shared_schema_contract() {
    let schema = "directive @policy on QUERY type Query { value: Int }";
    let generate = |enabled, operations: &str| {
        Options::builder()
            .runtime_dispatch(true)
            .operation_directives(enabled)
            .build()
            .generate_text(schema, operations)
    };
    let disabled = generate(false, "query Read { value }").unwrap();
    assert!(!disabled.contains("Operation directives are bound separately for each execution."));
    assert!(!disabled.contains("__gqlift_require_operation_directives"));
    assert_eq!(
        disabled,
        Options::builder()
            .runtime_dispatch(true)
            .build()
            .generate_text(schema, "query Read { value }")
            .unwrap()
    );
    for symbol in [
        "OperationContext",
        "OperationData",
        "ContextualExecutable",
        "run_with_context",
        "stream_with_context",
        "__gqlift_decode_directive_policy",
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
    let shard = Options::builder()
        .operation_directives(true)
        .schema_module("crate::core_schema")
        .build()
        .generate_text(schema, "query Read { value }")
        .unwrap();
    assert!(shard.contains("::gqlift::__gqlift_require_operation_directives!();"));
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
            "schema { query: root_query } type root_query { schema: Schema resolvers: Resolvers myself: Self } type Self { id: ID! } type Schema { displayName: String! } type Resolvers { type: String! }",
            "query Q { schema { displayName } resolvers { type } myself { id } }",
        ).unwrap();
    assert_eq!(
        code.matches("pub trait Resolvers: super::super::Schema")
            .count(),
        4
    );
    assert!(code.contains("type Self_:"));
    assert!(code.contains("pub trait AllResolvers:"));
    assert!(code.contains("impl schema::objects::root_query::Resolvers for YourApi"));
    assert!(code.contains("fn resolve_display_name"));
    assert!(code.contains("type Schema:"));
    let file = syn::parse_file(&code).unwrap();
    let compact = quote::quote!(#file).to_string();
    assert!(compact.contains("objects :: schema :: Resolvers > :: resolve_display_name"));
    assert!(compact.contains("A : super :: AllResolvers"));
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
fn async_guard_directives_are_validated_and_only_generate_selected_checks() {
    let schema = "directive @check on FIELD_DEFINITION directive @object on OBJECT
                  type Query { public: Int protected: Int @check }";
    for invalid in ["missing", "object", "@check"] {
        let error = Options::builder()
            .async_guard_directives(&[invalid.to_owned()])
            .build()
            .generate_text(schema, "query Read { public }")
            .unwrap_err();
        assert_eq!(error.code(), "invalid_async_guard_directive");
    }
    let generated = |names: &[String], operation: &str| {
        Options::builder()
            .async_guard_directives(names)
            .build()
            .generate_text(schema, operation)
            .unwrap()
    };
    let default = generated(&[], "query Read { public protected }");
    assert!(!default.contains("authorize_field_async"));
    assert!(!default.contains("AuthorizationContext"));
    let names = ["check".to_owned()];
    let public = generated(&names, "query Read { public }");
    assert!(!public.contains(".authorize_field_async("));
    assert!(!public.contains("admit_selection("));
    let protected = generated(&names, "query Read { protected }");
    assert!(protected.contains(".authorize_field_async("));
}

#[test]
fn async_guards_require_explicit_interface_implementations() {
    let schema = r#"
        directive @check(action: String!) on FIELD_DEFINITION
        directive @other on FIELD_DEFINITION
        interface Node { id: ID! @check(action: "node") }
        interface Named implements Node { id: ID! @check(action: "named") }
        type Person implements Named & Node { id: ID! @check(action: "person") }
        type Query { viewer: Node }
    "#;
    let names = ["check".to_owned(), "other".to_owned()];
    let options = Options::builder().async_guard_directives(&names).build();
    let query = "query Read { viewer { id } }";
    options.generate_text(schema, query).unwrap();
    for (annotation, coordinate) in [
        (r#"@check(action: "person")"#, "Person.id"),
        (r#"@check(action: "named")"#, "Named.id"),
    ] {
        let missing = schema.replace(annotation, "@other");
        let error = options.generate_text(&missing, query).unwrap_err();
        assert_eq!(error.code(), "missing_async_guard_directive");
        assert_matches!(error, Error::Config {
            source: ConfigError::MissingAsyncGuardDirective { name, interface, implementation }
        } if name == "check" && interface == "Node.id" && implementation == coordinate);
        // Existing synchronous guards may read the interface metadata directly.
        Options::builder()
            .authorize_field(true)
            .build()
            .generate_text(&missing, query)
            .unwrap();
    }
}
