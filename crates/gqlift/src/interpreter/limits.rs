//! Bounds on work performed before a runtime operation can execute.

use std::collections::{HashMap, HashSet};

use apollo_compiler::{
    Node,
    ast::{Definition, Document, FragmentDefinition, Selection},
};

use super::Error;

/// Preparation limits for untrusted query text, independent of HTTP body limits.
///
/// Checks cover the entire submitted document before validation, including
/// unselected operations, unused fragments, and statically skipped selections.
/// They bound preparation work, not resolver cost or the number of returned rows.
/// Zero permits none of the corresponding resource; it does not disable a limit.
/// Construct limits with [`Self::builder`] or [`Self::default`].
#[derive(Clone, Copy, Debug, bon::Builder)]
#[non_exhaustive]
pub struct Limits {
    /// Maximum UTF-8 document bytes, checked before copying or parsing the text.
    /// The effective limit is capped at `u32::MAX` to fit field byte offsets.
    #[builder(default = 256 * 1024)]
    pub max_document_bytes: usize,
    /// Maximum lexer tokens. Apollo's independent parser recursion limit remains in force.
    #[builder(default = 16_384)]
    pub max_tokens: usize,
    /// Maximum field depth after expanding fragments; root fields have depth one.
    /// Fragments and list wrappers do not add field depth.
    /// Unused fragment definitions start at depth zero, so their own fields have depth one.
    #[builder(default = 64)]
    pub max_depth: usize,
    /// Maximum expanded selection visits across the entire document.
    /// Fields, inline fragments, and spreads each count, before merging or pruning.
    /// A fragment counts again on each spread; unused fragments are checked too.
    #[builder(default = 10_000)]
    pub max_selections: usize,
    /// Maximum expanded aliased fields across the entire document.
    /// A fragment's aliases count again on each spread; unused fragments are checked too.
    #[builder(default = 100)]
    pub max_aliases: usize,
    /// Maximum expanded root fields per operation, after expanding root fragments.
    /// Unused fragment definitions do not count against this limit.
    #[builder(default = 64)]
    pub max_root_fields: usize,
    /// Maximum directives across the entire document, including operation, variable,
    /// fragment definition, and expanded selection directives.
    #[builder(default = 1_000)]
    pub max_directives: usize,
    /// Maximum concrete field visits before evaluating request directives.
    /// Shared children count once per path through abstract type branches.
    #[builder(default = 10_000)]
    pub max_plan_selections: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self::builder().build()
    }
}

impl Limits {
    pub(super) fn check_document_bytes(&self, bytes: usize) -> Result<(), Error> {
        Self::check(
            "document_bytes",
            self.max_document_bytes.min(u32::MAX as usize),
            bytes,
        )
    }

    pub(super) fn check(resource: &'static str, limit: usize, actual: usize) -> Result<(), Error> {
        if actual > limit {
            Err(Error::LimitExceeded { resource, limit })
        } else {
            Ok(())
        }
    }

    pub(super) fn document(&self, document: &Document) -> Result<(), Error> {
        let fragments: HashMap<_, _> = document
            .definitions
            .iter()
            .filter_map(|definition| match definition {
                Definition::FragmentDefinition(fragment) => {
                    Some((fragment.name.as_str(), fragment))
                }
                _ => None,
            })
            .collect();
        let mut visited = HashSet::new();
        let mut counts = DocumentCounts::default();
        // A bounded iterative walk prevents small fragment DAGs from expanding
        // exponentially in validation. It also handles invalid cycles without
        // recursion; Apollo still supplies their normal validation diagnostics.
        for definition in &document.definitions {
            match definition {
                Definition::OperationDefinition(operation) => {
                    Self::add(
                        "directives",
                        self.max_directives,
                        &mut counts.directives,
                        operation.directives.len(),
                    )?;
                    for variable in &operation.variables {
                        Self::add(
                            "directives",
                            self.max_directives,
                            &mut counts.directives,
                            variable.directives.len(),
                        )?;
                    }
                    let mut root_fields = 0;
                    self.walk(
                        &operation.selection_set,
                        &fragments,
                        &mut visited,
                        &mut counts,
                        Some(&mut root_fields),
                    )?;
                }
                Definition::FragmentDefinition(fragment) => {
                    Self::add(
                        "directives",
                        self.max_directives,
                        &mut counts.directives,
                        fragment.directives.len(),
                    )?;
                }
                _ => {}
            }
        }
        for definition in &document.definitions {
            if let Definition::FragmentDefinition(fragment) = definition
                // Duplicate definitions are invalid, but inspect shadowed
                // bodies too before validation chooses a definition to visit.
                && (!visited.contains(fragment.name.as_str())
                    || !std::ptr::eq(fragments[fragment.name.as_str()], fragment))
            {
                self.walk(
                    &fragment.selection_set,
                    &fragments,
                    &mut visited,
                    &mut counts,
                    None,
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn add(
        resource: &'static str,
        limit: usize,
        counter: &mut usize,
        added: usize,
    ) -> Result<(), Error> {
        let next = counter
            .checked_add(added)
            .ok_or(Error::LimitExceeded { resource, limit })?;
        Self::check(resource, limit, next)?;
        *counter = next;
        Ok(())
    }

    fn walk<'a>(
        &self,
        selections: &'a [Selection],
        fragments: &HashMap<&'a str, &'a Node<FragmentDefinition>>,
        visited: &mut HashSet<&'a str>,
        counts: &mut DocumentCounts,
        mut root_fields: Option<&mut usize>,
    ) -> Result<(), Error> {
        enum Work<'a> {
            Set(std::slice::Iter<'a, Selection>, usize),
            Leave(&'a str),
        }
        let mut pending = vec![Work::Set(selections.iter(), 0)];
        let mut active = HashSet::new();
        while let Some(work) = pending.pop() {
            let (selection, depth) = match work {
                Work::Set(mut selections, depth) => {
                    let Some(selection) = selections.next() else {
                        continue;
                    };
                    pending.push(Work::Set(selections, depth));
                    (selection, depth)
                }
                Work::Leave(name) => {
                    active.remove(name);
                    continue;
                }
            };
            Self::add(
                "expanded_selections",
                self.max_selections,
                &mut counts.selections,
                1,
            )?;
            match selection {
                Selection::Field(field) => {
                    Self::check("field_depth", self.max_depth, depth + 1)?;
                    if depth == 0
                        && let Some(roots) = root_fields.as_deref_mut()
                    {
                        Self::add("root_fields", self.max_root_fields, roots, 1)?;
                    }
                    if field.alias.is_some() {
                        Self::add("aliases", self.max_aliases, &mut counts.aliases, 1)?;
                    }
                    Self::add(
                        "directives",
                        self.max_directives,
                        &mut counts.directives,
                        field.directives.len(),
                    )?;
                    if let Some(children) = &field.selection_set {
                        pending.push(Work::Set(children.iter(), depth + 1));
                    }
                }
                Selection::InlineFragment(fragment) => {
                    Self::add(
                        "directives",
                        self.max_directives,
                        &mut counts.directives,
                        fragment.directives.len(),
                    )?;
                    pending.push(Work::Set(fragment.selection_set.iter(), depth));
                }
                Selection::FragmentSpread(spread) => {
                    Self::add(
                        "directives",
                        self.max_directives,
                        &mut counts.directives,
                        spread.directives.len(),
                    )?;
                    let name = spread.fragment_name.as_str();
                    if let Some(fragment) = fragments.get(name)
                        && active.insert(name)
                    {
                        visited.insert(name);
                        pending.push(Work::Leave(name));
                        pending.push(Work::Set(fragment.selection_set.iter(), depth));
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct DocumentCounts {
    selections: usize,
    aliases: usize,
    directives: usize,
}
