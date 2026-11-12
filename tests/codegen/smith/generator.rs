//! Shared Smith input generation for runtime properties and the compiled corpus.

use std::sync::LazyLock;

use apollo_compiler::{Name, Node, Schema, ast, validation::Valid};
use apollo_smith::DocumentBuilder;
use arbitrary::Unstructured;
use proptest::prelude::*;

pub const REGISTERED_CASES: usize = 32;
pub const CASES: &str = include_str!("cases.graphql");
pub const SDL: &str = include_str!("../smith.graphql");
pub static APOLLO: LazyLock<Valid<Schema>> =
    LazyLock::new(|| Schema::parse_and_validate(SDL, "smith.graphql").unwrap());
static SMITH: LazyLock<apollo_smith::Document> = LazyLock::new(|| {
    let tree = apollo_parser::Parser::new(SDL).parse();
    assert!(tree.errors().next().is_none());
    tree.document().try_into().unwrap()
});

pub fn operations() -> impl Strategy<Value = Result<String, TestCaseError>> {
    // Smith consumes bytes directly. Proptest shrinks and persists their seed;
    // mapping to GraphQL keeps the final failing operation readable.
    prop::collection::vec(any::<u8>(), 128..=2048).prop_map(|bytes| {
        let mut input = Unstructured::new(&bytes);
        let mut builder =
            DocumentBuilder::with_document(&mut input, SMITH.clone()).map_err(|error| {
                TestCaseError::fail(format!("Smith initialization failed: {error}"))
            })?;
        let operation = builder
            .operation_definition()
            .map_err(|error| TestCaseError::reject(format!("Smith generation failed: {error}")))?
            .ok_or_else(|| TestCaseError::reject("Smith generated no operation"))?;
        // Alternate typed fragments in postorder so both inline and named forms
        // survive. The choice is deterministic as Proptest shrinks the input.
        let ast::Definition::OperationDefinition(mut operation) = operation.into() else {
            return Err(TestCaseError::fail("Smith generated a non-operation"));
        };
        let mut fragments = Vec::new();
        lift_fragments(
            &mut operation.make_mut().selection_set,
            &mut fragments,
            &mut true,
        );
        let mut document = ast::Document::new();
        document.definitions.push(operation.into());
        document.definitions.extend(fragments);
        Ok(document.to_string())
    })
}

fn lift_fragments(
    selections: &mut [ast::Selection],
    fragments: &mut Vec<ast::Definition>,
    lift_next: &mut bool,
) {
    for selection in selections {
        match selection {
            ast::Selection::Field(field) => {
                if let Some(selections) = &mut field.make_mut().selection_set {
                    lift_fragments(selections, fragments, lift_next);
                }
            }
            ast::Selection::InlineFragment(fragment) => {
                let fragment = fragment.make_mut();
                lift_fragments(&mut fragment.selection_set, fragments, lift_next);
                if let Some(condition) = &fragment.type_condition {
                    let lift = *lift_next;
                    *lift_next = !*lift_next;
                    if !lift {
                        continue;
                    }
                    let name = Name::new_unchecked(&format!("SmithFragment{}", fragments.len()));
                    fragments.push(
                        ast::FragmentDefinition {
                            description: None,
                            name: name.clone(),
                            type_condition: condition.clone(),
                            directives: ast::DirectiveList::default(),
                            selection_set: std::mem::take(&mut fragment.selection_set),
                        }
                        .into(),
                    );
                    *selection = ast::Selection::FragmentSpread(Node::new(ast::FragmentSpread {
                        fragment_name: name,
                        directives: fragment.directives.clone(),
                    }));
                }
            }
            ast::Selection::FragmentSpread(_) => {}
        }
    }
}

/// Keep every fragment when combining independently generated operations, and
/// give its definition and all spreads a name unique to the registered query.
pub fn registered_document(text: &str, name: &Name) -> Result<String, TestCaseError> {
    fn prefix_selections(selections: &mut [ast::Selection], prefix: &Name) {
        for selection in selections {
            match selection {
                ast::Selection::Field(field) => {
                    if let Some(selections) = &mut field.make_mut().selection_set {
                        prefix_selections(selections, prefix);
                    }
                }
                ast::Selection::InlineFragment(fragment) => {
                    prefix_selections(&mut fragment.make_mut().selection_set, prefix);
                }
                ast::Selection::FragmentSpread(spread) => {
                    let spread = spread.make_mut();
                    spread.fragment_name =
                        Name::new_unchecked(&format!("{prefix}_{}", spread.fragment_name));
                }
            }
        }
    }
    let mut document = ast::Document::parse(text, "smith-generated.graphql")
        .map_err(|error| TestCaseError::fail(format!("cannot parse Smith document: {error}")))?;
    for definition in &mut document.definitions {
        match definition {
            ast::Definition::OperationDefinition(operation) => {
                let operation = operation.make_mut();
                operation.name = Some(name.clone());
                prefix_selections(&mut operation.selection_set, name);
            }
            ast::Definition::FragmentDefinition(fragment) => {
                let fragment = fragment.make_mut();
                fragment.name = Name::new_unchecked(&format!("{name}_{}", fragment.name));
                prefix_selections(&mut fragment.selection_set, name);
            }
            _ => {}
        }
    }
    Ok(document.to_string())
}
