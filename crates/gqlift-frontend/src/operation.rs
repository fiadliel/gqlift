use std::{borrow::Cow, collections::BTreeSet};

use apollo_compiler::{
    ExecutableDocument,
    executable::{Operation, Selection},
};

/// Whether an operation selects `__schema` or `__type` at any depth.
///
/// Includes reachable fragments and skipped fields; `__typename` is unaffected.
/// Call this on the validated document before pruning selections.
#[must_use]
pub fn uses_introspection(document: &ExecutableDocument, operation: &Operation) -> bool {
    operation
        .all_fields(document)
        .any(|field| matches!(field.name.as_str(), "__schema" | "__type"))
}

/// Serialize one validated operation and its transitive fragment dependencies.
///
/// Used identically by the generator and runtime operation matching. Whitespace,
/// comments, and insignificant commas are discarded by parsing. Descriptions on
/// operations, variables, and fragments are stripped here. Other operation
/// definitions are excluded only after whole-document validation.
///
/// # Panics
/// The document must contain every referenced fragment and have no fragment cycles.
#[must_use]
pub fn operation_document(document: &ExecutableDocument, operation: &Operation) -> String {
    let mut fragments = BTreeSet::new();
    let mut pending = vec![&operation.selection_set];
    while let Some(set) = pending.pop() {
        for selection in &set.selections {
            match selection {
                Selection::Field(field) => pending.extend(field.selection_set.iter()),
                Selection::InlineFragment(fragment) => pending.push(&fragment.selection_set),
                Selection::FragmentSpread(spread) => {
                    if fragments.insert(spread.fragment_name.as_str()) {
                        pending.push(&document.fragments[&spread.fragment_name].selection_set);
                    }
                }
            }
        }
    }
    let mut operation = Cow::Borrowed(operation);
    if operation.description.is_some()
        || operation
            .variables
            .iter()
            .any(|variable| variable.description.is_some())
    {
        let operation = operation.to_mut();
        operation.description = None;
        for variable in &mut operation.variables {
            if variable.description.is_some() {
                variable.make_mut().description = None;
            }
        }
    }
    let mut normalized = operation.serialize().no_indent().to_string();
    for name in fragments {
        normalized.push('\n');
        let mut fragment = Cow::Borrowed(document.fragments[name].as_ref());
        if fragment.description.is_some() {
            fragment.to_mut().description = None;
        }
        normalized.push_str(&fragment.serialize().no_indent().to_string());
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn introspection_detection_uses_selected_operation_before_pruning() {
        let schema = apollo_compiler::Schema::parse_and_validate(
            "type Query { schema: String, type: String, nested: Query }",
            "schema",
        )
        .unwrap();
        let document = ExecutableDocument::parse_and_validate(
            &schema,
            r#"
            query Ordinary { __typename schema type }
            query Schema { nested { alias: __schema @skip(if: true) { queryType { name } } } }
            query Type { ...A @skip(if: true) }
            fragment A on Query { nested { ...B } }
            fragment B on Query { alias: __type(name: "Query") { name } }
        "#,
            "query",
        )
        .unwrap();
        for (name, expected) in [("Ordinary", false), ("Schema", true), ("Type", true)] {
            assert_eq!(
                uses_introspection(&document, document.operations.get(Some(name)).unwrap()),
                expected
            );
        }
    }

    fn normalized(text: &str) -> String {
        let schema = apollo_compiler::Schema::parse_and_validate(
            "type Query { a(prefix: String): String, b: String }",
            "schema",
        )
        .unwrap();
        let document = ExecutableDocument::parse_and_validate(&schema, text, "query").unwrap();
        operation_document(&document, document.operations.get(Some("Q")).unwrap())
    }

    #[test]
    fn descriptions_do_not_change_operation_identity() {
        let bare = r#"query Q($prefix: String = "hello") { ...A }
            fragment A on Query { a(prefix: $prefix) ...B }
            fragment B on Query { b }"#;
        let described = r#""Operation documentation" query Q("Variable documentation" $prefix: String = "hello") { ...A }
            "Fragment documentation" fragment A on Query { a(prefix: $prefix) ...B }
            "Transitive documentation" fragment B on Query { b }"#;
        assert_eq!(normalized(bare), normalized(described));
        assert_eq!(
            normalized(bare),
            normalized(&described.replace("documentation", "reworded"))
        );
    }

    #[test]
    fn normalized_operation_uses_transitive_fragments_and_ignores_definition_order() {
        let left = "query Q { ...A } fragment A on Query { a ...B } fragment B on Query { b } query Other { a }";
        let right = "# comment\nfragment B on Query {b,} query Q{...A} fragment A on Query{a,...B}";
        assert_eq!(normalized(left), normalized(right));
        assert_ne!(normalized("query Q { a b }"), normalized("query Q { b a }"));
        assert_ne!(
            normalized("query Q { a }"),
            normalized("query Q { alias: a }")
        );
        assert_ne!(
            normalized(r#"query Q { a(prefix: "a b") }"#),
            normalized(r#"query Q { a(prefix: "ab") }"#)
        );
    }
}
