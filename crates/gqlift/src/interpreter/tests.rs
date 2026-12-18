use super::{Error, Interpreter, Limits};
use crate::dynamic;

static METADATA: dynamic::Metadata = dynamic::Metadata {
    sdl: "type Query { a: String node: Node result: Result } type Node { a: String child: Node } union Result = Left | Right type Left { value: String } type Right { value: String }",
    introspection: false,
    operation_directives: false,
    objects: &["Query", "Node", "Left", "Right", "Result"],
    query: 0,
    mutation: None,
    subscription: None,
    enums: &[],
    scalars: &[],
    input_objects: &[],
    fields: &[
        dynamic::Field {
            owner: 0,
            name: "a",
            arguments: &[],
            output: None,
            objects: &[],
        },
        dynamic::Field {
            owner: 0,
            name: "node",
            arguments: &[],
            output: Some(1),
            objects: &[1],
        },
        dynamic::Field {
            owner: 0,
            name: "result",
            arguments: &[],
            output: Some(4),
            objects: &[2, 3],
        },
        dynamic::Field {
            owner: 1,
            name: "a",
            arguments: &[],
            output: None,
            objects: &[],
        },
        dynamic::Field {
            owner: 1,
            name: "child",
            arguments: &[],
            output: Some(1),
            objects: &[1],
        },
        dynamic::Field {
            owner: 2,
            name: "value",
            arguments: &[],
            output: None,
            objects: &[],
        },
        dynamic::Field {
            owner: 3,
            name: "value",
            arguments: &[],
            output: None,
            objects: &[],
        },
    ],
};

fn interpreter(limits: Limits) -> Interpreter {
    Interpreter::builder(&METADATA)
        .limits(limits)
        .build()
        .unwrap()
}

#[test]
fn construction_checks_even_unselected_metadata() {
    static INVALID: dynamic::Metadata = dynamic::Metadata {
        fields: &[dynamic::Field {
            owner: 0,
            name: "result",
            arguments: &[],
            output: Some(4),
            objects: &[2, 99],
        }],
        ..METADATA
    };
    let Error::Plan { source } = Interpreter::new(&INVALID).unwrap_err() else {
        panic!("expected invalid metadata");
    };
    assert_eq!(source.code, "schema_type");
}

#[test]
fn input_conversion_counts_containers_and_list_types() {
    use apollo_compiler::{
        Node,
        ast::{Type, Value},
    };

    let index = super::MetadataIndex::new(&METADATA);
    let ty = Type::List(Box::new(Type::Named(apollo_compiler::name!("String"))));
    assert!(super::input_type(&index, &ty, 1).is_ok());
    assert!(matches!(
        super::input_type(&index, &ty, 0),
        Err(Error::Plan { source }) if source.code == "variable_type_depth"
    ));
    let value = Value::List(vec![Node::new(Value::Object(vec![]))]);
    assert!(super::nested_expression(&value, &[], 2).is_ok());
    assert!(matches!(
        super::nested_expression(&value, &[], 1),
        Err(Error::Plan { source }) if source.code == "expression_depth"
    ));
}

#[test]
fn configured_limits_cannot_bypass_plan_depth() {
    let schema = interpreter(Limits::builder().max_depth(256).build());
    let document = format!(
        "{{ node {{ {} ...Deep {} }} }} fragment Deep on Node {{ {} a {} }}",
        "child { ".repeat(63),
        "} ".repeat(63),
        "child { ".repeat(64),
        "} ".repeat(64),
    );
    let error = schema.prepare(&document, None).unwrap_err();
    let Error::Plan { source } = error else {
        panic!("expected plan depth error, got {error:?}");
    };
    assert_eq!(source.code, "field_depth");
}

#[test]
fn validation_reports_field_errors_before_follow_on_unused_variables() {
    use super::ErrorDisclosure;

    for disclosure in [ErrorDisclosure::Redacted, ErrorDisclosure::Detailed] {
        let interpreter = Interpreter::builder(&METADATA)
            .error_disclosure(disclosure)
            .build()
            .unwrap();
        let Error::Validation { source } = interpreter
            .prepare("query Greet($name: String!) { greting(name: $name) }", None)
            .unwrap_err()
        else {
            panic!("expected document validation failure");
        };
        let report = source.to_string();
        assert!(
            report.lines().next().unwrap().contains("greting"),
            "{report}"
        );
        let diagnostics: Vec<_> = source.errors().collect();
        assert_eq!(diagnostics.len(), 2);
        if disclosure == ErrorDisclosure::Detailed {
            assert!(diagnostics[0].message.contains("greting"));
        } else {
            assert_eq!(
                diagnostics[0].message,
                "The document is not valid for this schema."
            );
        }
        assert!(diagnostics[1].message.contains("name"));

        let Error::Validation { source } = interpreter
            .prepare("query Greet($name: String!) { a }", None)
            .unwrap_err()
        else {
            panic!("expected unused variable failure");
        };
        let diagnostics: Vec<_> = source.errors().collect();
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].message.contains("name"));
    }
}

#[test]
fn validation_keeps_schema_labels_in_reports_and_query_locations_in_responses() {
    let Error::Validation { source } = interpreter(Limits::default())
        .prepare("{ missing }", None)
        .unwrap_err()
    else {
        panic!("expected an unknown field to fail validation");
    };
    let report = source.to_string();
    assert!(report.contains("<schema>:"), "{report}");
    assert!(report.contains("<query>:"), "{report}");
    let diagnostic = source.errors().next().unwrap();
    assert_eq!(
        diagnostic.locations,
        [crate::Location { line: 1, column: 3 }]
    );
}

#[test]
fn unicode_line_separator_in_comments_does_not_change_graphql_line_numbers() {
    let schema = interpreter(Limits::default());
    let prefix = "# a\u{2028}b\r\n{ ";
    let expected = [crate::Location { line: 2, column: 3 }];
    let plan = schema.prepare(&format!("{prefix}a }}"), None).unwrap();
    assert_eq!(&*plan.selections()[0].locations, &expected);

    let Error::Validation { source } = schema
        .prepare(&format!("{prefix}missing }}"), None)
        .unwrap_err()
    else {
        panic!("expected an unknown field")
    };
    assert_eq!(source.errors().next().unwrap().locations, expected);
}

#[test]
fn variable_usage_locations_point_to_the_variable_token() {
    static WITH_ARGUMENT: dynamic::Metadata = dynamic::Metadata {
        sdl: "type Query { a(x: Int!): String }",
        ..METADATA
    };
    let schema = Interpreter::new(&WITH_ARGUMENT).unwrap();
    let Error::Validation { source } = schema
        .prepare("query Q($v: Int) {\n  a(x: $v)\n}", None)
        .unwrap_err()
    else {
        panic!("expected invalid variable usage");
    };
    let diagnostic = source.errors().next().unwrap();
    assert_eq!(
        diagnostic.locations,
        [crate::Location { line: 2, column: 8 }]
    );
}

#[test]
fn preparation_errors_describe_the_stage_and_retain_diagnostics() {
    let schema = interpreter(Limits::default());
    for (document, operation, code, message) in [
        ("{", None, "document_parse", "Invalid GraphQL syntax."),
        (
            "{ missing }",
            None,
            "document_validation",
            "Invalid GraphQL document.",
        ),
        (
            "query A { a } query B { a }",
            None,
            "operation_selection",
            "Cannot select the GraphQL operation.",
        ),
    ] {
        let error = schema.prepare(document, operation).err().unwrap();
        assert_eq!(error.code(), code);
        assert_eq!(error.to_string(), message);
        assert!(std::error::Error::source(&error).is_some());
    }
}

#[test]
fn operation_selection_errors_list_available_document_names() {
    for disclosure in [
        super::ErrorDisclosure::Redacted,
        super::ErrorDisclosure::Detailed,
    ] {
        let schema = Interpreter::builder(&METADATA)
            .error_disclosure(disclosure)
            .build()
            .unwrap();
        for (document, name, expected) in [
            (
                "query Greet { a }",
                Some("Greeting"),
                "No operation named 'Greeting'. Did you mean `Greet`? Available operations: Greet.",
            ),
            (
                "query Z { a } query A { a }",
                Some("Missing"),
                "No operation named 'Missing'. Available operations: A, Z.",
            ),
            (
                "query Z { a } query A { a }",
                None,
                "Available operations: A, Z.",
            ),
        ] {
            let Error::Operation { source } = schema.parse(document, name).unwrap_err() else {
                panic!("expected operation-selection error");
            };
            assert!(source.to_string().ends_with(expected), "{source}");
        }
        assert!(schema.parse("query Greet { a }", Some("Greet")).is_ok());
    }
}

#[test]
fn operation_name_suggestions_require_a_unique_close_match_and_lists_are_bounded() {
    use std::fmt::Write as _;

    let schema = interpreter(Limits::default());
    for name in ["Gree", "CompletelyUnrelated"] {
        let Error::Operation { source } = schema
            .parse("query Greet { a } query Greed { a }", Some(name))
            .unwrap_err()
        else {
            panic!("expected operation-selection error");
        };
        assert!(!source.to_string().contains("Did you mean"), "{source}");
    }
    let mut document = String::new();
    for index in 0..50 {
        write!(document, "query Operation{index:02} {{ a }} ").unwrap();
    }
    let Error::Operation { source } = schema.parse(&document, Some("Operation49x")).unwrap_err()
    else {
        panic!("expected operation-selection error");
    };
    let message = source.to_string();
    assert!(message.contains("Did you mean `Operation49`?"), "{message}");
    assert!(
        message.contains("Available operations: Operation00, Operation01"),
        "{message}"
    );
    assert!(message.ends_with("Operation09, …and 40 more."), "{message}");
    assert!(!message.contains("Operation10"), "{message}");
}

#[test]
fn operation_directives_require_both_runtime_and_schema_opt_in() {
    static ENABLED: dynamic::Metadata = dynamic::Metadata {
        sdl: "directive @tag on QUERY | FIELD | VARIABLE_DEFINITION | FRAGMENT_SPREAD type Query { a: String }",
        operation_directives: true,
        ..METADATA
    };
    static DISABLED: dynamic::Metadata = dynamic::Metadata {
        operation_directives: false,
        ..ENABLED
    };
    for metadata in [&ENABLED, &DISABLED] {
        let compiler = Interpreter::new(metadata).unwrap();
        assert!(compiler.prepare("query Read { a }", None).is_ok());
        let enabled = cfg!(feature = "operation-directives") && metadata.operation_directives;
        for text in [
            "query Read { a @tag }",
            "query Read($show: Boolean! @tag) { a @include(if: $show) }",
        ] {
            assert_eq!(compiler.prepare(text, None).is_ok(), enabled);
        }
        assert!(matches!(
            compiler.prepare("query Read { ...F @tag } fragment F on Query { a }", None),
            Err(Error::Unsupported { .. })
        ));
        let result = compiler.prepare("query Read @tag { a }", None);
        if cfg!(feature = "operation-directives") && metadata.operation_directives {
            assert!(result.is_ok());
        } else {
            std::assert_matches!(result, Err(Error::Unsupported { feature }) if feature == "operation_directives_disabled");
        }
    }
}

fn limit(error: &Error, resource: &str, maximum: usize) {
    std::assert_matches!(*error, Error::LimitExceeded { resource: actual, limit } if actual == resource && limit == maximum);
}

#[test]
#[cfg(target_pointer_width = "64")]
fn document_bytes_cannot_exceed_field_offset_range() {
    let limits = Limits::builder().max_document_bytes(usize::MAX).build();
    let maximum = u32::MAX as usize;
    limits.check_document_bytes(maximum).unwrap();
    limit(
        &limits.check_document_bytes(maximum + 1).unwrap_err(),
        "document_bytes",
        maximum,
    );
}

#[test]
fn document_bytes_are_utf8_bytes_and_checked_before_parsing() {
    let text = "# é\n{ a }";
    assert!(
        interpreter(Limits::builder().max_document_bytes(text.len()).build())
            .prepare(text, None)
            .is_ok()
    );
    limit(
        &interpreter(Limits::builder().max_document_bytes(text.len() - 1).build())
            .prepare(text, None)
            .err()
            .unwrap(),
        "document_bytes",
        text.len() - 1,
    );
    limit(
        &interpreter(Limits::builder().max_document_bytes(0).build())
            .prepare("{ invalid syntax", None)
            .err()
            .unwrap(),
        "document_bytes",
        0,
    );
}

#[test]
fn parser_tokens_are_bounded_including_values_and_variables() {
    let text = "query Q($n: String = \"value\") { a @skip(if: false) }";
    let mut parser = apollo_compiler::ast::Document::parser();
    parser.parse_ast(text, "<test>").unwrap();
    let count = parser.tokens_reached();
    // This document is semantically invalid (unused variable), but syntax and
    // token budgets are checked before whole-document validation.
    std::assert_matches!(
        interpreter(Limits::builder().max_tokens(count).build()).parse(text, None),
        Err(Error::Validation { .. })
    );
    limit(
        &interpreter(Limits::builder().max_tokens(count - 1).build())
            .parse(text, None)
            .err()
            .unwrap(),
        "tokens",
        count - 1,
    );
    limit(
        &interpreter(Limits::builder().max_tokens(0).build())
            .prepare("{ a }", None)
            .err()
            .unwrap(),
        "tokens",
        0,
    );
}

#[test]
fn field_depth_includes_fragments_but_not_fragment_wrappers() {
    let schema = interpreter(Limits::builder().max_depth(2).build());
    for text in [
        "{ node { a } }",
        "{ node { ... on Node { a } } }",
        "{ ...Root } fragment Root on Query { node { ...Leaf } } fragment Leaf on Node { a }",
    ] {
        assert!(schema.prepare(text, None).is_ok(), "{text}");
    }
    for text in [
        "{ node { child { a } } }",
        "{ node { ...Deep } } fragment Deep on Node { child { a } }",
        "{ node { child { a @skip(if: true) } } }",
    ] {
        limit(&schema.prepare(text, None).err().unwrap(), "field_depth", 2);
    }
    std::assert_matches!(
        schema.parse(
            "query Q { a } fragment Unused on Node { child { a } }",
            Some("Q")
        ),
        Err(Error::Validation { .. })
    );
    limit(
        &schema
            .parse(
                "query Q { a } fragment Unused on Node { child { child { a } } }",
                Some("Q"),
            )
            .err()
            .unwrap(),
        "field_depth",
        2,
    );
}

#[test]
fn default_max_depth_is_64() {
    assert_eq!(Limits::default().max_depth, 64);
    let schema = interpreter(Limits::default());
    let nested = |depth: usize| {
        let mut query = String::from("{ node ");
        for _ in 1..depth - 1 {
            query.push_str("{ child ");
        }
        query.push_str("{ a ");
        for _ in 0..depth {
            query.push_str("} ");
        }
        query
    };
    assert!(schema.prepare(&nested(64), None).is_ok());
    limit(
        &schema.prepare(&nested(65), None).err().unwrap(),
        "field_depth",
        64,
    );
}

#[test]
fn aliases_duplicates_and_skipped_fields_use_the_same_selection_budget() {
    let schema = interpreter(Limits::builder().max_selections(2).build());
    assert!(schema.prepare("{ x:a y:a }", None).is_ok());
    for text in ["{ x:a y:a z:a }", "{ a a a }", "{ a a a @skip(if: true) }"] {
        limit(
            &schema.prepare(text, None).err().unwrap(),
            "expanded_selections",
            2,
        );
    }
    // A spread and its field each count; the same fragment counts on each use.
    assert!(
        schema
            .prepare("{ ...F } fragment F on Query { a }", None)
            .is_ok()
    );
    limit(
        &schema
            .prepare("{ ...F ...F } fragment F on Query { a }", None)
            .err()
            .unwrap(),
        "expanded_selections",
        2,
    );
}

#[test]
fn budgets_cover_unselected_operations_and_unused_fragments_before_validation() {
    let schema = interpreter(Limits::builder().max_selections(2).build());
    for text in [
        "query Q { a } query Other { x:a y:a }",
        "query Q { a } fragment Unused on Query { x:missing y:missing }",
    ] {
        limit(
            &schema.parse(text, Some("Q")).err().unwrap(),
            "expanded_selections",
            2,
        );
    }
}

#[test]
fn fragment_expansion_is_bounded_without_materializing_the_expanded_tree() {
    use std::fmt::Write;
    let mut text = String::from("{ ...F0 }");
    for n in 0..30 {
        write!(
            text,
            " fragment F{n} on Query {{ ...F{} ...F{} }}",
            n + 1,
            n + 1
        )
        .unwrap();
    }
    text.push_str(" fragment F30 on Query { a }");
    limit(
        &interpreter(Limits::builder().max_root_fields(usize::MAX).build())
            .prepare(&text, None)
            .err()
            .unwrap(),
        "expanded_selections",
        10_000,
    );
}

#[test]
fn cycles_missing_fragments_and_duplicate_definitions_retain_validation_errors() {
    let schema = interpreter(Limits::default());
    for text in [
        "{ ...F } fragment F on Query { ...F }",
        "{ ...F } fragment F on Query { ...G } fragment G on Query { ...F }",
        "{ ...Missing }",
        "{ ...F } fragment F on Query { a } fragment F on Query { a }",
    ] {
        std::assert_matches!(
            schema.prepare(text, None),
            Err(Error::Validation { .. }),
            "{text}"
        );
    }
}

#[test]
fn duplicate_fragment_names_do_not_hide_oversized_definitions() {
    let schema = interpreter(Limits::builder().max_selections(3).build());
    for text in [
        "{ ...F } fragment F on Query { x:a y:a z:a } fragment F on Query { a }",
        "{ ...F } fragment F on Query { a } fragment F on Query { x:a y:a z:a }",
    ] {
        limit(
            &schema.prepare(text, None).err().unwrap(),
            "expanded_selections",
            3,
        );
    }
}

#[test]
fn concrete_plan_budget_bounds_abstract_branch_expansion() {
    let text = "{ result { ... on Left { value } ... on Right { value } } }";
    let plan = interpreter(Limits::builder().max_plan_selections(3).build())
        .prepare(text, None)
        .unwrap();
    assert_eq!(plan.selections().len(), 3);
    limit(
        &interpreter(Limits::builder().max_plan_selections(2).build())
            .prepare(text, None)
            .err()
            .unwrap(),
        "plan_selections",
        2,
    );
    limit(
        &interpreter(Limits::builder().max_plan_selections(0).build())
            .prepare("{ a }", None)
            .err()
            .unwrap(),
        "plan_selections",
        0,
    );
}

#[test]
fn alias_limit_covers_operations_fragment_expansions_and_unused_fragments() {
    let schema = interpreter(Limits::builder().max_aliases(2).build());
    assert!(schema.prepare("{ x: a y: a }", None).is_ok());
    assert!(schema.prepare("{ a node { a } }", None).is_ok());
    limit(
        &schema.prepare("{ x: a y: a z: a }", None).err().unwrap(),
        "aliases",
        2,
    );
    // Fragment aliases count again on each spread.
    limit(
        &schema
            .prepare("{ ...F ...F ...F } fragment F on Query { x: a }", None)
            .err()
            .unwrap(),
        "aliases",
        2,
    );
    // Unused fragments are checked before validation.
    limit(
        &schema
            .parse(
                "query Q { x: a } fragment Unused on Query { y: a z: a }",
                Some("Q"),
            )
            .err()
            .unwrap(),
        "aliases",
        2,
    );
    // Zero permits no aliases while still allowing unaliased fields.
    let no_aliases = interpreter(Limits::builder().max_aliases(0).build());
    assert!(no_aliases.prepare("{ a }", None).is_ok());
    limit(
        &no_aliases.prepare("{ x: a }", None).err().unwrap(),
        "aliases",
        0,
    );
}

#[test]
fn root_field_limit_counts_expanded_roots_per_operation() {
    let schema = interpreter(Limits::builder().max_root_fields(2).build());
    // Nested fields do not count as root fields.
    assert!(schema.prepare("{ a node { a child { a } } }", None).is_ok());
    // Separate operations each get their own root-field budget.
    assert!(
        schema
            .prepare(
                "query A { a node { a } } query B { a node { a } }",
                Some("A")
            )
            .is_ok()
    );
    // Unused fragments do not count as root fields.
    std::assert_matches!(
        schema.parse(
            "query Q { a node { a } } fragment Unused on Query { a node { a } }",
            Some("Q"),
        ),
        Err(Error::Validation { .. })
    );
    // Root fragments expand into root fields.
    limit(
        &schema
            .prepare("{ a ...R } fragment R on Query { b: a c: a }", None)
            .err()
            .unwrap(),
        "root_fields",
        2,
    );
    limit(
        &interpreter(Limits::builder().max_root_fields(0).build())
            .prepare("{ a }", None)
            .err()
            .unwrap(),
        "root_fields",
        0,
    );
}

#[test]
fn directive_limit_covers_definitions_and_expanded_selections() {
    let schema = interpreter(Limits::builder().max_directives(2).build());
    assert!(
        schema
            .prepare("{ a @skip(if: false) node @include(if: true) { a } }", None)
            .is_ok()
    );
    // Selection directives expand with fragment spreads.
    limit(
        &schema
            .prepare(
                "{ ...F ...F ...F } fragment F on Query { a @skip(if: false) }",
                None,
            )
            .err()
            .unwrap(),
        "directives",
        2,
    );
    // Directives on inline fragments and fragment spreads count too.
    assert!(
        schema
            .prepare(
                "{ ... on Query @include(if: true) { ...F @skip(if: false) } } fragment F on Query { a }",
                None,
            )
            .is_ok()
    );
    for text in [
        "{ ... on Query @include(if: true) @skip(if: false) { a @include(if: true) } }",
        "{ ...F @include(if: true) ...F @skip(if: false) ...F @include(if: true) } fragment F on Query { a }",
    ] {
        limit(&schema.prepare(text, None).err().unwrap(), "directives", 2);
    }
    // Operation, variable, and fragment definition directives are counted before validation.
    for text in [
        "query Q @d1 @d2 @d3 { a }",
        "query Q($v: String @d1 @d2 @d3) { a }",
        "query Q { ...F } fragment F on Query @d1 @d2 @d3 { a }",
    ] {
        limit(
            &schema.parse(text, Some("Q")).err().unwrap(),
            "directives",
            2,
        );
    }
    let no_directives = interpreter(Limits::builder().max_directives(0).build());
    assert!(no_directives.prepare("{ a }", None).is_ok());
    limit(
        &no_directives
            .prepare("{ a @skip(if: false) }", None)
            .err()
            .unwrap(),
        "directives",
        0,
    );
}
