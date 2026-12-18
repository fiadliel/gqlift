use std::sync::Arc;

use super::*;
use crate::{
    operation::Kind,
    wiring::input::{self, Input},
};
static SCHEMA: Metadata = Metadata {
    sdl: "",
    introspection: false,
    operation_directives: false,
    objects: &["Query", "Person"],
    query: 0,
    mutation: None,
    subscription: None,
    enums: &[],
    scalars: &[],
    input_objects: &[],
    fields: &[
        Field {
            owner: 0,
            name: "user",
            arguments: &[],
            output: Some(1),
            objects: &[1],
        },
        Field {
            owner: 1,
            name: "name",
            arguments: &[],
            output: None,
            objects: &[],
        },
        Field {
            owner: 0,
            name: "count",
            arguments: &[],
            output: None,
            objects: &[],
        },
        Field {
            owner: 0,
            name: "arg",
            arguments: &[input::Argument {
                name: "n",
                ty: input::Type::Scalar(input::Scalar::Int),
                value: input::Expr::Missing,
                default: input::Expr::Missing,
            }],
            output: None,
            objects: &[],
        },
    ],
};
fn selection(field: usize, children: Vec<usize>) -> Selection {
    Selection {
        field,
        key: Arc::from(format!("field{field}")),
        locations: Arc::from([]),
        occurrences: Vec::new(),
        arguments: Vec::new(),
        children,
    }
}
#[test]
fn checked_plans_bound_adapter_depth_before_execution() {
    static RECURSIVE: Metadata = Metadata {
        fields: &[Field {
            owner: 0,
            name: "child",
            arguments: &[],
            output: Some(0),
            objects: &[0],
        }],
        ..SCHEMA
    };
    for depth in [128, 129] {
        let fields = (0..depth)
            .map(|index| selection(0, ((index + 1)..depth).take(1).collect()))
            .collect();
        let result = Plan::builder(&RECURSIVE, Kind::Query)
            .selections(fields)
            .roots(vec![0])
            .introspection(false)
            .build();
        if depth == 128 {
            let plan = result.unwrap();
            assert_eq!(plan.select(&[]).execution_fields().len(), depth);
        } else {
            assert_eq!(result.unwrap_err().code, "field_depth");
        }
    }
    let mut field = selection(3, vec![]);
    field
        .arguments
        .push((0..129).fold(Expr::Null, |v, _| Expr::List(vec![v])));
    let result = Plan::builder(&SCHEMA, Kind::Query)
        .selections(vec![field])
        .roots(vec![0])
        .introspection(false)
        .build();
    assert_eq!(result.unwrap_err().code, "expression_depth");
}

#[test]
fn checked_plans_validate_mutation_root_presence_and_ownership() {
    static MUTATION_SCHEMA: Metadata = Metadata {
        sdl: "",
        introspection: false,
        operation_directives: false,
        objects: SCHEMA.objects,
        query: 0,
        mutation: Some(1),
        subscription: None,
        enums: SCHEMA.enums,
        scalars: SCHEMA.scalars,
        input_objects: SCHEMA.input_objects,
        fields: SCHEMA.fields,
    };
    assert_eq!(
        Plan::builder(&SCHEMA, Kind::Mutation)
            .selections(Vec::new())
            .roots(Vec::new())
            .introspection(false)
            .build()
            .err()
            .unwrap()
            .code,
        "missing_mutation_root"
    );
    assert!(
        Plan::builder(&MUTATION_SCHEMA, Kind::Mutation)
            .selections(vec![selection(1, vec![])])
            .roots(vec![0])
            .introspection(false)
            .build()
            .is_ok()
    );
    assert_eq!(
        Plan::builder(&MUTATION_SCHEMA, Kind::Mutation)
            .selections(vec![selection(2, vec![])])
            .roots(vec![0])
            .introspection(false)
            .build()
            .err()
            .unwrap()
            .code,
        "field_owner"
    );
}

#[test]
fn checked_plan_validates_conditions_and_preserves_synthetic_root_order() {
    let conditioned = || Selection {
        occurrences: vec![crate::wiring::selection::Occurrence {
            tests: vec![crate::wiring::selection::Test {
                variable: 0,
                expected: true,
            }],
            position: 0,
            location: None,
        }],
        ..selection(2, vec![])
    };
    for ty in [None, Some(InputType::Scalar(input::Scalar::Int))] {
        let variables = ty
            .into_iter()
            .map(|ty| Variable {
                name: "flag".into(),
                ty,
                default: Expr::Missing,
            })
            .collect();
        assert_eq!(
            Plan::builder(&SCHEMA, Kind::Query)
                .variables(variables)
                .selections(vec![conditioned()])
                .roots(vec![0])
                .introspection(false)
                .build()
                .err()
                .unwrap()
                .code,
            "condition_variable"
        );
    }
    let plan = Plan::builder(&SCHEMA, Kind::Query)
        .variables(vec![Variable {
            name: "flag".into(),
            ty: InputType::Scalar(input::Scalar::Boolean),
            default: Expr::Missing,
        }])
        .selections(vec![conditioned()])
        .roots(vec![0])
        .introspection(false)
        .build()
        .unwrap();
    assert_eq!(
        plan.select(&[Input::Value(input::Value::Boolean(false))])
            .order
            .fields(0),
        &[] as &[usize]
    );
    assert_eq!(
        plan.select(&[Input::Value(input::Value::Boolean(true))])
            .order
            .fields(0),
        &[0]
    );
    let mut second = selection(2, vec![]);
    second.key = "other".into();
    let plan = Plan::builder(&SCHEMA, Kind::Query)
        .selections(vec![selection(2, vec![]), second])
        .roots(vec![1, 0])
        .introspection(false)
        .build()
        .unwrap();
    assert_eq!(plan.select(&[]).order.fields(0), &[1, 0]);
}

#[test]
fn checked_plan_requires_non_null_directive_variables_from_any_adapter() {
    let plan = Plan::builder(&SCHEMA, Kind::Query)
        .variables(vec![Variable {
            name: "flag".into(),
            ty: InputType::Nullable(Box::new(InputType::Scalar(input::Scalar::Boolean))),
            default: Expr::Boolean(true),
        }])
        .selections(vec![Selection {
            occurrences: vec![crate::wiring::selection::Occurrence {
                tests: vec![crate::wiring::selection::Test {
                    variable: 0,
                    expected: true,
                }],
                position: 0,
                location: None,
            }],
            ..selection(2, vec![])
        }])
        .roots(vec![0])
        .introspection(false)
        .build()
        .unwrap();
    let json = crate::wiring::serde_json::json!({"flag": null});
    let error = plan.decode_variables(&json).unwrap_err();
    assert_eq!(error.code(), "input_non_null");
    assert_eq!(error.path(), ["flag"]);
    let json = crate::wiring::serde_json::json!({});
    let variables = plan.decode_variables(&json).unwrap();
    assert_eq!(plan.select(&variables).order.fields(0), &[0]);
}

#[test]
fn checked_plan_rejects_malformed_parser_output_before_dispatch() {
    let cases = [
        (vec![selection(0, vec![])], vec![2], "selection_id"),
        (vec![selection(9, vec![])], vec![0], "field_id"),
        (vec![selection(1, vec![])], vec![0], "field_owner"),
        (
            vec![selection(0, vec![1]), selection(2, vec![])],
            vec![0],
            "field_owner",
        ),
        (
            vec![selection(2, vec![1]), selection(1, vec![])],
            vec![0],
            "scalar_children",
        ),
        (vec![selection(0, vec![0])], vec![0], "repeated_selection"),
        (vec![selection(2, vec![])], vec![0, 0], "repeated_selection"),
        (
            vec![selection(2, vec![]), selection(1, vec![])],
            vec![0],
            "unreachable_selection",
        ),
        (vec![selection(3, vec![])], vec![0], "argument_slots"),
        (
            vec![Selection {
                arguments: vec![Expr::Variable(0)],
                ..selection(3, vec![])
            }],
            vec![0],
            "variable_id",
        ),
        (
            vec![Selection {
                arguments: vec![Expr::Object(vec![(
                    "nested".into(),
                    Expr::List(vec![Expr::Variable(0)]),
                )])],
                ..selection(3, vec![])
            }],
            vec![0],
            "variable_id",
        ),
        (
            vec![selection(2, vec![]), selection(2, vec![])],
            vec![0, 1],
            "response_key",
        ),
    ];
    for (selections, roots, expected) in cases {
        assert_eq!(
            Plan::builder(&SCHEMA, Kind::Query)
                .selections(selections)
                .roots(roots)
                .introspection(false)
                .build()
                .err()
                .unwrap()
                .code,
            expected
        );
    }
    assert!(
        Plan::builder(&SCHEMA, Kind::Query)
            .selections(vec![selection(0, vec![1]), selection(1, vec![])])
            .roots(vec![0])
            .introspection(false)
            .build()
            .is_ok()
    );
}

#[test]
fn subscription_plans_require_a_subscription_root() {
    let error = Plan::builder(&SCHEMA, Kind::Subscription)
        .selections(vec![selection(0, vec![1]), selection(1, vec![])])
        .roots(vec![0])
        .introspection(false)
        .build()
        .expect_err("schema without a subscription root must reject subscription plans");
    assert_eq!(error.code, "missing_subscription_root");
}

#[cfg(feature = "operation-directives")]
#[test]
fn malformed_operation_directive_variables_are_rejected_before_evaluation() {
    let result = Plan::builder(&SCHEMA, Kind::Query)
        .selections(vec![selection(2, vec![])])
        .roots(vec![0])
        .introspection(false)
        .operation_directives(vec![OperationDirective {
            name: "options".into(),
            arguments: vec![Expr::Object(vec![(
                "values".into(),
                Expr::List(vec![Expr::Variable(0)]),
            )])],
        }])
        .build();
    assert_eq!(result.unwrap_err().code, "directive_variable_id");
}

#[cfg(feature = "operation-directives")]
#[test]
fn build_bounds_field_and_directive_arguments_before_returning_errors() {
    let deep = || (0..20_000).fold(Expr::Null, |v, _| Expr::List(vec![v]));
    let mut field = selection(3, vec![]);
    field.arguments.push(deep());
    let result = Plan::builder(&SCHEMA, Kind::Query)
        .selections(vec![field])
        .roots(vec![0])
        .introspection(false)
        .operation_directives(vec![OperationDirective {
            name: "options".into(),
            arguments: vec![deep()],
        }])
        .build();
    assert_eq!(result.unwrap_err().code, "expression_depth");
}

#[test]
fn bound_schedule_orders_noncontiguous_selection_slots() {
    static ROOTS: Metadata = Metadata {
        mutation: Some(0),
        subscription: Some(0),
        ..SCHEMA
    };
    for kind in [Kind::Query, Kind::Mutation, Kind::Subscription] {
        let plan = Plan::builder(&ROOTS, kind)
            .selections(vec![selection(1, vec![]), selection(0, vec![0])])
            .roots(vec![1])
            .introspection(false)
            .build()
            .unwrap();
        let selected = plan.select(&[]);
        assert_eq!(selected.execution_fields().collect::<Vec<_>>(), [1, 0]);
        assert_eq!(
            selected
                .schedule
                .iter()
                .map(|step| step.len)
                .collect::<Vec<_>>(),
            [2, 1]
        );
    }
}

#[cfg(feature = "interpreter")]
#[test]
fn binding_preserves_offsets_until_completion_needs_a_location() {
    static QUERY: Metadata = Metadata {
        sdl: "type Query { count: Int }",
        ..SCHEMA
    };
    let plan = crate::interpreter::Interpreter::new(&QUERY)
        .unwrap()
        .prepare("# comment\u{2028}still one line\r\n{ count count }", None)
        .unwrap();
    let bound = plan.select_for_dispatch(&[]);
    let FieldLocations::Merged(source, _) = &bound.locations[0] else {
        panic!("expected deferred merged occurrences");
    };
    assert!(!source.is_resolved());
    assert_eq!(bound.execution_fields().len(), 1);
    let mut errors = Vec::new();
    let mut cx = crate::wiring::output::Completion::builder()
        .errors(&mut errors)
        .build();
    cx.field_with_locations("count", Some(bound.locations[0].clone()), |_| {
        crate::wiring::output::CompletionStatus::Complete
    });
    assert!(!source.is_resolved());
    let expected = [
        crate::Location { line: 2, column: 3 },
        crate::Location { line: 2, column: 9 },
    ];
    assert_eq!(bound.locations[0].resolve(), expected);
    assert!(source.is_resolved());
    let field = &plan.selections()[0];
    assert_eq!(&*field.locations, &expected);
    assert_eq!(field.occurrences[1].location, Some(expected[1]));
}

#[cfg(feature = "interpreter")]
#[test]
fn merged_locations_deduplicate_active_fragment_spreads_in_traversal_order() {
    static QUERY: Metadata = Metadata {
        sdl: "type Query { count: Int }",
        ..SCHEMA
    };
    let plan = crate::interpreter::Interpreter::new(&QUERY)
        .unwrap()
        .prepare(
            "query Q($first: Boolean!) {
  ...F @include(if: $first)
  count
  ...F
}
fragment F on Query { count }",
            None,
        )
        .unwrap();
    let (_, positions) = plan.selection_locations().next().unwrap();
    assert_eq!(positions.len(), 3);
    assert_eq!(positions[0], positions[2]);
    for first in [true, false] {
        let bound = plan.select(&[Input::Value(input::Value::Boolean(first))]);
        let expected = if first {
            &positions[..2]
        } else {
            &positions[1..]
        };
        assert_eq!(bound.locations[0].resolve(), expected);
    }
}
