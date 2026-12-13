//! Generated Rust is an observable contract during generator-only refactors.

use std::fmt::Write;

#[test]
fn nullable_argument_docs_show_presence_and_typed_fallbacks() {
    let generated = gqlift_build::generate(
        "type Query {
            search(namePrefix: String, type: Int, tags: [String!], limit: Int = 10, id: ID!): Int!
        }",
        "",
    )
    .unwrap();
    for hint in [
        "Input::Missing",
        "Input::Null",
        "Input::Value(value)",
        r#"`cx.args.name_prefix.into_option().unwrap_or("")`"#,
        "`cx.args.r#type.into_option()`",
        "`cx.args.tags.into_option()`",
    ] {
        assert!(generated.contains(hint), "missing hover guidance: {hint}");
    }
    assert!(!generated.contains("cx.args.limit.into_option()"));
    assert!(!generated.contains("cx.args.id.into_option()"));
}

#[test]
fn nested_conditional_query_mutation_and_subscription() {
    let generated = gqlift_build::generate(
        r#"
        type Query { value: Int! item: Item items: [Item!]! }
        type Item { id: ID! name(prefix: String = ""): String child: Item }
        type Mutation { set(id: ID!): Item }
        type Subscription { changed: Item }
        "#,
        r"
        query Read($include: Boolean!) {
            value
            item { id child @include(if: $include) { id } }
            items { id name }
        }
        query Plain { value item { id } }
        mutation Update($id: ID!) {
            first: set(id: $id) { id child { id } }
            second: set(id: $id) { id }
        }
        subscription Changed { changed { id child { id } } }
        ",
    )
    .unwrap();
    insta::assert_snapshot!(generated);
}

#[test]
fn last_variable_use_follows_binding_order_inside_nested_arguments() {
    let source = gqlift_build::generate(
        "input Filter { ids: [ID!]! } type Query { find(id: ID!, filter: Filter): Int! }",
        "query Find($id: ID!, $show: Boolean!) {
            first: find(id: $id) @include(if: $show)
            second: find(filter: { ids: [$id, $id] }, id: $id)
        }",
    )
    .unwrap();
    // Schema order binds id before filter even though the query reverses them.
    let compact = source.split_whitespace().collect::<String>();
    let (before, after) = compact.split_once("Expr::LastVariable(0usize)").unwrap();
    assert_eq!(before.matches("Expr::Variable(0usize)").count(), 3);
    assert!(before.contains("Expr::List("));
    assert!(!after.contains("Expr::Variable(0usize)"));
    assert_eq!(compact.matches("Expr::LastVariable(").count(), 1);
}

#[test]
fn wide_root_helper_boundary() {
    for width in [32, 33] {
        let mut operation = String::from("query Wide {");
        for index in 0..width {
            write!(operation, " field{index}: value").unwrap();
        }
        operation.push('}');
        let generated = gqlift_build::generate("type Query { value: Int! }", &operation).unwrap();
        insta::assert_snapshot!(format!("wide_roots_{width}"), generated);
    }
}

#[test]
fn nested_to_flat_task_boundary() {
    for width in [32, 33] {
        let mut operation = String::from("query Rows($include: Boolean!) { items {");
        for index in 0..width {
            write!(operation, " field{index}: id @include(if: $include)").unwrap();
        }
        operation.push_str("} }");
        let generated = gqlift_build::generate(
            "type Query { items: [Item!]! } type Item { id: ID! }",
            &operation,
        )
        .unwrap();
        insta::assert_snapshot!(format!("row_fields_{width}"), generated);
    }
}

#[test]
fn shared_helpers_across_operations() {
    // Both queries use flat tasks. The leading scalar shifts the second query's
    // column indices while its leaf tasks and response groups remain reusable.
    let mut children = String::new();
    for index in 0..33 {
        let field = if index % 2 == 0 { "id" } else { "name" };
        write!(children, " field{index}: {field}").unwrap();
    }
    let operations = format!(
        "query First {{ item {{ {children} }} }}
         query Second {{ value item {{ {children} }} }}"
    );
    let generated = gqlift_build::generate(
        "type Query { value: Int! item: Item! } type Item { id: ID! name: String }",
        &operations,
    )
    .unwrap();
    assert_eq!(generated.matches("fn __gqlift_leaf_").count(), 2);
    assert_eq!(generated.matches("fn __gqlift_response_").count(), 2);
    insta::assert_snapshot!(generated);
}

#[test]
fn nested_aliases_only_change_operation_keys() {
    let schema = "type Query { item: Item! } type Item { id: ID! child: Item }";
    let first = "query First { item { id child { id } } }";
    let second = "query Second { item { label: id nested: child { other: id } } }";
    let generated = gqlift_build::generate(schema, &format!("{first} {second}")).unwrap();
    // One completion and one encoding helper for each of the two levels.
    assert_eq!(generated.matches("fn __gqlift_response_").count(), 4);
}

#[test]
fn nested_scalar_helpers_share_only_repeated_single_parent_fields() {
    let generated = gqlift_build::generate(
        "type Query { item: Item items: [Item!]! } type Item { id: ID! name(n: Int!): String }",
        "query Read { item { id name(n: 1) } items { id name(n: 2) } }
         query Other($show: Boolean!) { item { label: name(n: 3) @include(if: $show) } }",
    )
    .unwrap();
    assert_eq!(generated.matches("fn __gqlift_scalar_name").count(), 1);
    assert_eq!(generated.matches("::__gqlift_scalar_name::<").count(), 2);
    assert!(!generated.contains("fn __gqlift_scalar_id"));
}
