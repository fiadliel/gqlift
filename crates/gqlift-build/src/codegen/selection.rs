//! Collect validated fields and retain selection structure and lowered output shapes.

use std::rc::Rc;

use apollo_compiler::Name;

use super::{
    BTreeSet, Error, ExecutableDocument, Field, FieldResolver, Resolution, Schema, contracts,
    guards,
    output::{Cardinality, Composite, Object, Output, ParentCardinality, Scalar},
    types::{self, OutputType},
};

pub(super) struct Context<'a> {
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

/// Collect concrete selection groups and recursively lower their children.
pub(super) fn collect(
    schema: &Schema,
    document: &ExecutableDocument,
    sets: &[gqlift_frontend::collect::ConditionalSet],
    owners: &[String],
    parent: Option<&Parent>,
    fields: &mut Vec<Field>,
    context: &Context<'_>,
) -> Result<Vec<usize>, Error> {
    let mut selected = Vec::new();
    for owner in owners {
        let collected = gqlift_frontend::collect::fields(schema, document, sets, owner)?;
        let owner_type = context
            .reachable
            .iter()
            .position(|name| name == owner)
            .unwrap();
        for collected in collected {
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
                resolution: Resolution::Field(FieldResolver::lower(
                    owner,
                    field.name.as_str(),
                    &definition,
                    context.instrumented,
                    context.lookahead,
                )),
                occurrences: collected.occurrences,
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
            selected.push(index);
        }
    }
    Ok(selected)
}
