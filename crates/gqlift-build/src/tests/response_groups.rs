use super::*;

#[test]
fn repeated_operations_share_decoders_and_static_response_groups() {
    let schema = "type Query { person(id: ID!): Person! unused(arg: Int!): Int } type Person { id: ID! name(prefix: String = \"\"): String! }";
    let operations = r#"
                query First($id: ID!) { person(id: $id) { id name } }
                query Second { person(id: "two") { id name } }
                query Aliased { person(id: "three") { other: id name } }
            "#;
    for runtime_dispatch in [false, true] {
        let code = Options::builder()
            .runtime_dispatch(runtime_dispatch)
            .introspection(false)
            .build()
            .generate_text(schema, operations)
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
        let code = Options::builder()
            .runtime_dispatch(runtime_dispatch)
            .build()
            .generate_text(schema, queries)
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
