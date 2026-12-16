use super::*;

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
fn self_names_escape_in_field_enum_and_directive_types() {
    let source = generate(
        "directive @self on FIELD_DEFINITION enum Kind { SELF } type Query { self: Kind @self }",
        "query Read { self }",
    )
    .unwrap();
    assert!(source.contains("Self_"));
    assert!(source.contains("Self::Self_"));
}

#[test]
fn operation_directive_codecs_are_required_in_the_schema_crate() {
    let schema = "scalar Date directive @at(day: Date!) on QUERY type Query { value: Int }";
    assert_matches!(
        Options::builder().operation_directives(true).build().generate_text(schema, ""),
        Err(Error::Config { source: ConfigError::ScalarBinding {
            scalar, reason: ScalarBindingReason::Missing,
        } }) if scalar == "Date"
    );
    let decoder = "__gqlift_decode_directive_at";
    let core = Options::builder()
        .operation_directives(true)
        .scalars(&[("Date".into(), "crate::Date".into())])
        .build()
        .generate_text(schema, "")
        .unwrap();
    let shard = Options::builder()
        .operation_directives(true)
        .schema_module("crate::core_schema")
        .build()
        .generate_text(schema, r#"query Read @at(day: "today") { value }"#)
        .unwrap();
    assert!(core.contains(decoder));
    assert!(shard.contains(decoder));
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
        Options::builder()
            .scalars(&[("Date".into(), "crate::scalars::Date".into())])
            .build()
            .generate_text(&schema, "query Q { value }")
            .unwrap();
    }
}

#[test]
fn input_object_conversion_contracts_do_not_depend_on_custom_descendants() {
    for field in ["value: String", "value: String date: Date"] {
        let schema = format!(
            "scalar Date input Leaf {{ {field} }} input Parent {{ leaf: Leaf }} type Query {{ value(input: Parent): String }}"
        );
        let source = Options::builder()
            .scalars(&[("Date".into(), "crate::scalars::Date".into())])
            .build()
            .generate_text(&schema, "query Q { value }")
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
        Options::builder().scalars(&bindings).build().generate_text(
            "scalar Positive type Query { value: Positive }",
            "query Q { value }",
        )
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
    assert_matches!(
        reason.downcast_ref::<ScalarBindingReason>(),
        Some(ScalarBindingReason::InvalidCodec { codec, .. }) if codec == "&"
    );
    let parser = reason.source().unwrap();
    assert!(parser.is::<syn::Error>());
    let messages = [error.to_string(), reason.to_string(), parser.to_string()];
    let report = snafu::Report::from_error(error).to_string();
    for message in messages {
        assert_eq!(report.matches(&message).count(), 1, "{report}");
    }
}

#[test]
fn input_object_defaults_cannot_expand_cyclically() {
    for input in [
        "input Recursive { next: Recursive = {} }",
        "input Recursive { children: [Recursive!] = [{}] }",
        "input Recursive { children: [Recursive!] = {} }",
        "input A { next: B = {} } input B { next: A = {} }",
    ] {
        let schema = format!("{input} type Query {{ value: String }}");
        let Error::Validation { source } = generate(&schema, "query Q { value }").unwrap_err()
        else {
            panic!("expected cyclic default diagnostic")
        };
        assert!(
            source
                .to_string()
                .contains("default values that form a cycle"),
            "{source}"
        );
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
fn schema_defaults_reject_duplicate_input_fields() {
    assert_matches!(
        generate(
            "input Filter { n: Int } type Query { value(f: Filter = { n: 1, n: 2 }): Int }",
            "query Q { value }"
        ),
        Err(Error::Validation { .. })
    );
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
    assert_matches!(
        generate(
            "input Choice @oneOf { userId: ID user_id: ID } type Query { value: String }",
            "query Q { value }"
        ),
        Err(Error::Codegen {
            source: CodegenError::NameCollision { .. }
        })
    );
    let escaped = generate(
        "input Choice @oneOf { self: ID } type Query { value(choice: Choice): String }",
        "query Q { value(choice: {self: \"1\"}) }",
    )
    .unwrap();
    assert!(escaped.contains("Self_("));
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
