//! Collect validated fields and retain selection structure and lowered output shapes.

use std::{borrow::Cow, collections::HashMap, rc::Rc};

use gqlift_frontend::collect::{self, ChildKey, CollectedField};

use apollo_compiler::Name;

use super::{
    BTreeSet, Error, ExecutableDocument, Field, FieldResolver, Resolution, Schema, contracts,
    guards,
    output::{Cardinality, Composite, Object, Output, ParentCardinality, Scalar},
    types::{self, OutputType},
};

pub(super) struct Context<'a> {
    pub executable_directives: bool,
    pub track_occurrences: bool,
    // Static tasks retain path-specific parent bindings, but their guarded
    // syntax can be collected once per concrete type within this document.
    pub syntax: HashMap<(ChildKey, usize), Rc<[CollectedField]>>,
    pub reachable: &'a BTreeSet<String>,
    pub groups: &'a super::groups::Groups,
    pub instrumented: &'a BTreeSet<(&'a str, &'a str)>,
    pub lookahead: &'a BTreeSet<(&'a str, &'a str)>,
}

pub(super) enum Selection {
    Leaf(Cardinality<Scalar>),
    Composite(CompositeSelection),
}

pub(super) struct CompositeSelection {
    parent: Parent,
    children: Vec<usize>,
}

/// A parent can only be obtained from a composite selection. Its shared shape
/// remains available while collection grows the field arena; operation policies
/// are read through the index rather than captured before preparation finishes.
#[derive(Clone)]
pub(super) struct Parent(Rc<CompositeIdentity>);

struct CompositeIdentity {
    index: usize,
    output: Cardinality<Composite>,
}

impl Parent {
    pub(super) fn index(&self) -> usize {
        self.0.index
    }

    pub(super) fn output(&self) -> Object<'_> {
        self.0.output.object()
    }
}

impl Selection {
    pub(super) fn lower(
        schema: &Schema,
        ty: &OutputType,
        parents: ParentCardinality,
        reachable: &BTreeSet<String>,
        index: usize,
    ) -> Self {
        let name = Name::new(ty.named()).expect("validated output name");
        if types::is_leaf(schema, name.as_str()) {
            Self::Leaf(Cardinality::lower(ty, Scalar::new(name), parents))
        } else {
            Self::Composite(CompositeSelection {
                parent: Parent(Rc::new(CompositeIdentity {
                    index,
                    output: Cardinality::lower(
                        ty,
                        Composite::lower(schema, name, reachable),
                        parents,
                    ),
                })),
                children: Vec::new(),
            })
        }
    }

    pub(super) fn output(&self) -> Output<'_> {
        match self {
            Self::Leaf(Cardinality::Single(named)) => Output::ScalarCell(named),
            Self::Leaf(Cardinality::Repeated(rows)) => Output::ScalarRows(rows),
            Self::Composite(selection) => match selection.output() {
                Object::Single(named) => Output::SingleObject(named),
                Object::Rows(rows) => Output::ObjectRows(rows),
            },
        }
    }

    pub(super) fn children(&self) -> &[usize] {
        match self {
            Self::Leaf(_) => &[],
            Self::Composite(selection) => selection.children(),
        }
    }

    pub(super) fn composite(&self) -> Option<&CompositeSelection> {
        match self {
            Self::Leaf(_) => None,
            Self::Composite(selection) => Some(selection),
        }
    }

    pub(super) fn composite_mut(&mut self) -> Option<&mut CompositeSelection> {
        match self {
            Self::Leaf(_) => None,
            Self::Composite(selection) => Some(selection),
        }
    }
}

impl CompositeSelection {
    pub(super) fn children(&self) -> &[usize] {
        &self.children
    }

    pub(super) fn set_children(&mut self, children: Vec<usize>) {
        self.children = children;
    }

    pub(super) fn parent(&self) -> Parent {
        self.parent.clone()
    }

    pub(super) fn output(&self) -> Object<'_> {
        self.parent.output()
    }
}

impl Cardinality<Composite> {
    fn object(&self) -> Object<'_> {
        match self {
            Cardinality::Single(named) => Object::Single(named),
            Cardinality::Repeated(rows) => Object::Rows(rows),
        }
    }
}

// A recursive descent needs mutable access to the cache. Hold an
// independent handle to shared syntax and move uncached fields directly.
enum Syntax {
    Shared(Rc<[CollectedField]>),
    Fresh(Vec<CollectedField>),
}

impl Context<'_> {
    fn syntax(
        &mut self,
        schema: &Schema,
        document: &ExecutableDocument,
        sets: &[collect::ConditionalSet],
        owner: &str,
        key: Option<(ChildKey, usize)>,
    ) -> Result<Syntax, Error> {
        use std::collections::hash_map::Entry;
        let collect = || {
            collect::fields_for_execution(
                schema,
                document,
                sets,
                owner,
                None,
                self.executable_directives,
            )
        };
        let Some(key) = key else {
            return Ok(Syntax::Fresh(collect()?));
        };
        Ok(Syntax::Shared(match self.syntax.entry(key) {
            Entry::Occupied(entry) => Rc::clone(entry.get()),
            Entry::Vacant(entry) => Rc::clone(entry.insert(collect()?.into())),
        }))
    }
}

/// Collect concrete selection groups and recursively lower their children.
pub(super) fn collect(
    schema: &Schema,
    document: &ExecutableDocument,
    sets: &[gqlift_frontend::collect::ConditionalSet],
    owners: &[String],
    parent: Option<&Parent>,
    fields: &mut Vec<Field>,
    context: &mut Context<'_>,
) -> Result<Vec<usize>, Error> {
    let mut selected = Vec::new();
    let key = (owners.len() > 1)
        .then(|| ChildKey::from_sets(sets))
        .flatten();
    for owner in owners {
        let owner_type = context
            .reachable
            .iter()
            .position(|name| name == owner)
            .unwrap();

        let (cached, fresh) = match context.syntax(
            schema,
            document,
            sets,
            owner,
            key.clone().map(|key| (key, owner_type)),
        )? {
            Syntax::Shared(fields) => (Some(fields), Vec::new()),
            Syntax::Fresh(fields) => (None, fields),
        };
        let shared = cached.as_deref().unwrap_or_default();
        for collected in fresh
            .into_iter()
            .map(Cow::Owned)
            .chain(shared.iter().map(Cow::Borrowed))
        {
            let field = &collected.field;
            let definition = schema.type_field(owner, &field.name).unwrap().clone();
            let ty = OutputType::from_field(schema, &definition);
            let parents = parent.map_or(ParentCardinality::Single, |parent| {
                parent.output().child_parents()
            });
            let index = fields.len();
            let selection = Selection::lower(schema, &ty, parents, context.reachable, index);
            fields.push(Field {
                authorization: guards::Authorization::Disabled,
                index,
                parent: parent.cloned(),
                owner: owner.clone(),
                group: context
                    .groups
                    .get(owner, field.name.as_str())
                    .map(str::to_owned),
                owner_type,
                key: field.alias.as_ref().unwrap_or(&field.name).to_string(),
                name: field.name.to_string(),
                fragments: contracts::fragments(schema, document, &collected),
                selection,
                conditional: false,
                track_occurrences: context.track_occurrences,
                resolution: Resolution::Field(FieldResolver::lower(
                    owner,
                    field.name.as_str(),
                    &definition,
                    context.instrumented,
                    context.lookahead,
                )),
                occurrences: Vec::new(),
                argument_values: field.arguments.clone(),
                argument_definitions: definition.arguments.clone(),
            });
            if let Some(selection) = fields[index]
                .composite()
                .filter(|_| !collected.children.is_empty())
            {
                let object = selection.output();
                let child_parent = selection.parent();
                let owners = object
                    .composite()
                    .members()
                    .map(|(name, _)| name.to_owned())
                    .collect::<Vec<_>>();
                let children = collect(
                    schema,
                    document,
                    &collected.children,
                    &owners,
                    Some(&child_parent),
                    fields,
                    context,
                )?;
                fields[index]
                    .selection
                    .composite_mut()
                    .expect("selection remains composite while collecting descendants")
                    .set_children(children);
            }
            fields[index].occurrences = match collected {
                Cow::Owned(field) => field.occurrences,
                Cow::Borrowed(field) => field.occurrences.clone(),
            };
            selected.push(index);
        }
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "registered collection timing probe"]
    fn registered_abstract_planning_cost() {
        let schema = Schema::parse_and_validate(
            "interface Node { id: ID! next: Node! }
            type Person implements Node { id: ID! next: Node! }
            type Organization implements Node { id: ID! next: Node! }
            type Query { nodes: [Node]! }",
            "schema.graphql",
        )
        .unwrap();
        let reachable = ["Query", "Person", "Organization", "Node"]
            .map(str::to_owned)
            .into();
        let groups = super::super::groups::Groups::default();
        for depth in [1, 3, 5, 7, 9] {
            let mut query = "...Identity".to_string();
            for _ in 1..depth {
                query = format!("...Identity next {{ {query} }}");
            }
            let text = format!(
                "query Q {{ nodes {{ {query} }} }} fragment Identity on Node {{ id __typename }}"
            );
            let document =
                ExecutableDocument::parse_and_validate(&schema, text, "operations.graphql")
                    .unwrap();
            let root = gqlift_frontend::collect::ConditionalSet::root(
                &document.operations.iter().next().unwrap().selection_set,
            );
            let start = std::time::Instant::now();
            for _ in 0..20 {
                let mut context = Context {
                    executable_directives: false,
                    track_occurrences: false,
                    syntax: HashMap::new(),
                    reachable: &reachable,
                    groups: &groups,
                    instrumented: &BTreeSet::new(),
                    lookahead: &BTreeSet::new(),
                };
                let mut fields = Vec::new();
                collect(
                    &schema,
                    &document,
                    std::slice::from_ref(&root),
                    &["Query".to_string()],
                    None,
                    &mut fields,
                    &mut context,
                )
                .unwrap();
                assert_eq!(fields.len(), 5 * ((1 << depth) - 1));
                assert_eq!(context.syntax.len(), 2 * depth);
            }
            eprintln!(
                "{depth} levels, {:?} registered collection",
                start.elapsed() / 20
            );
        }
    }
}
