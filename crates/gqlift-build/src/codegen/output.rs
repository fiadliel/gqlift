//! Lowered output representations shared by publication and parent borrowing.

use apollo_compiler::Name;

use super::{
    BTreeSet, Schema, TokenStream, format_ident, names, object_trait, quote, subscriptions,
    types::{self, Nullability, OutputType},
};

/// Ownership of published models, independent of which resolver supplies them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ownership {
    Owned,
    Shared,
}

/// Cardinality of the input rows, inherited while lowering the selection tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ParentCardinality {
    Single,
    Rows,
}

/// A named leaf cannot describe a list.
pub(super) struct Named<T> {
    leaf: T,
    nullability: Nullability,
}

pub(super) enum Wrapped<T> {
    Named(Named<T>),
    List {
        inner: Box<Self>,
        nullability: Nullability,
    },
}

/// Repetition comes from a list output or from plural parent rows.
/// A named output with a single parent cannot enter this representation.
pub(super) enum Repeated<T> {
    List {
        inner: Box<Wrapped<T>>,
        nullability: Nullability,
        parents: ParentCardinality,
    },
    Parents(Named<T>),
}

pub(super) trait Leaf {
    fn name(&self) -> &Name;
}

pub(super) struct Scalar(Name);
impl Scalar {
    pub(super) fn new(name: Name) -> Self {
        Self(name)
    }
}
impl Leaf for Scalar {
    fn name(&self) -> &Name {
        &self.0
    }
}

enum Members {
    Concrete(usize),
    Abstract(Vec<(String, usize)>),
}

pub(super) struct Composite {
    name: Name,
    members: Members,
}
impl Leaf for Composite {
    fn name(&self) -> &Name {
        &self.name
    }
}

impl Composite {
    pub(super) fn is_abstract(&self) -> bool {
        matches!(self.members, Members::Abstract(_))
    }

    pub(super) fn members(&self) -> impl Iterator<Item = (&str, usize)> {
        let (concrete, abstracts) = match &self.members {
            Members::Concrete(id) => (Some((self.name.as_str(), *id)), [].as_slice()),
            Members::Abstract(members) => (None, members.as_slice()),
        };
        concrete
            .into_iter()
            .chain(abstracts.iter().map(|(name, id)| (name.as_str(), *id)))
    }
}

impl<T: Leaf> Named<T> {
    fn ty(&self) -> OutputType {
        OutputType::Named {
            name: self.leaf.name().clone(),
            nullability: self.nullability,
        }
    }
}

impl<T: Leaf> Wrapped<T> {
    fn lower(ty: &OutputType, leaf: T) -> Self {
        match ty {
            OutputType::Named { nullability, .. } => Self::Named(Named {
                leaf,
                nullability: *nullability,
            }),
            OutputType::List { inner, nullability } => Self::List {
                inner: Box::new(Self::lower(inner, leaf)),
                nullability: *nullability,
            },
        }
    }

    fn leaf(&self) -> &T {
        match self {
            Self::Named(named) => &named.leaf,
            Self::List { inner, .. } => inner.leaf(),
        }
    }

    fn ty(&self) -> OutputType {
        match self {
            Self::Named(named) => named.ty(),
            Self::List { inner, nullability } => OutputType::List {
                inner: Box::new(inner.ty()),
                nullability: *nullability,
            },
        }
    }
}

impl<T: Leaf> Repeated<T> {
    fn leaf(&self) -> &T {
        match self {
            Self::List { inner, .. } => inner.leaf(),
            Self::Parents(named) => &named.leaf,
        }
    }

    fn ty(&self) -> OutputType {
        match self {
            Self::List {
                inner, nullability, ..
            } => OutputType::List {
                inner: Box::new(inner.ty()),
                nullability: *nullability,
            },
            Self::Parents(named) => named.ty(),
        }
    }

    fn parents(&self) -> ParentCardinality {
        match self {
            Self::List { parents, .. } => *parents,
            Self::Parents(_) => ParentCardinality::Rows,
        }
    }
}

/// Borrowed emission view; owning shapes belong to leaf or composite selections.
#[derive(Clone, Copy)]
pub(super) enum Output<'a> {
    ScalarCell(&'a Named<Scalar>),
    ScalarRows(&'a Repeated<Scalar>),
    SingleObject(&'a Named<Composite>),
    ObjectRows(&'a Repeated<Composite>),
}

pub(super) enum Cardinality<T> {
    Single(Named<T>),
    Repeated(Repeated<T>),
}

impl<T: Leaf> Cardinality<T> {
    pub(super) fn lower(ty: &OutputType, leaf: T, parents: ParentCardinality) -> Self {
        match ty {
            OutputType::Named { nullability, .. } => {
                let named = Named {
                    leaf,
                    nullability: *nullability,
                };
                match parents {
                    ParentCardinality::Single => Self::Single(named),
                    ParentCardinality::Rows => Self::Repeated(Repeated::Parents(named)),
                }
            }
            OutputType::List { inner, nullability } => Self::Repeated(Repeated::List {
                inner: Box::new(Wrapped::lower(inner, leaf)),
                nullability: *nullability,
                parents,
            }),
        }
    }
}

impl Composite {
    pub(super) fn lower(schema: &Schema, name: Name, reachable: &BTreeSet<String>) -> Self {
        let members = if types::abstract_type(schema, name.as_str()) {
            Members::Abstract(
                types::members(schema, name.as_str())
                    .into_iter()
                    .map(|name| {
                        let id = reachable
                            .iter()
                            .position(|value| value == &name)
                            .expect("reachable concrete output");
                        (name, id)
                    })
                    .collect(),
            )
        } else {
            Members::Concrete(
                reachable
                    .iter()
                    .position(|value| value == name.as_str())
                    .expect("reachable concrete output"),
            )
        };
        Self { name, members }
    }
}

impl<'a> Output<'a> {
    pub(super) fn ty(self) -> OutputType {
        match self {
            Self::ScalarCell(named) => named.ty(),
            Self::ScalarRows(rows) => rows.ty(),
            Self::SingleObject(named) => named.ty(),
            Self::ObjectRows(rows) => rows.ty(),
        }
    }

    pub(super) fn name(self) -> &'a str {
        match self {
            Self::ScalarCell(named) => named.leaf.name().as_str(),
            Self::ScalarRows(rows) => rows.leaf().name().as_str(),
            Self::SingleObject(named) => named.leaf.name().as_str(),
            Self::ObjectRows(rows) => rows.leaf().name().as_str(),
        }
    }

    pub(super) fn parents(self) -> ParentCardinality {
        match self {
            Self::ScalarCell(_) | Self::SingleObject(_) => ParentCardinality::Single,
            Self::ScalarRows(rows) => rows.parents(),
            Self::ObjectRows(rows) => rows.parents(),
        }
    }

    pub(super) fn column_type(self, schema: &Schema, lifetime: &TokenStream) -> TokenStream {
        match self {
            Self::ScalarCell(_) => quote!(::gqlift::wiring::output::ScalarCell<#lifetime>),
            Self::ScalarRows(_) => quote!(::gqlift::wiring::output::ScalarColumn<#lifetime>),
            Self::SingleObject(_) | Self::ObjectRows(_) => {
                let shape = types::response_shape(schema, &self.ty());
                quote!(::gqlift::wiring::output::Column<#lifetime, #shape>)
            }
        }
    }

    pub(super) fn object(self) -> Option<Object<'a>> {
        match self {
            Self::SingleObject(named) => Some(Object::Single(named)),
            Self::ObjectRows(rows) => Some(Object::Rows(rows)),
            Self::ScalarCell(_) | Self::ScalarRows(_) => None,
        }
    }

    pub(super) fn members(self) -> impl Iterator<Item = (&'a str, usize)> {
        self.object()
            .into_iter()
            .flat_map(|object| object.composite().members())
    }

    pub(super) fn is_abstract(self) -> bool {
        self.object()
            .is_some_and(|object| object.composite().is_abstract())
    }

    pub(super) fn is_empty_abstract(self) -> bool {
        self.object().is_some_and(|object| {
            matches!(&object.composite().members, Members::Abstract(members) if members.is_empty())
        })
    }
}

/// Only composite outputs expose model storage and descendant publication.
#[derive(Clone, Copy)]
pub(super) enum Object<'a> {
    Single(&'a Named<Composite>),
    Rows(&'a Repeated<Composite>),
}

impl<'a> Object<'a> {
    pub(super) fn composite(self) -> &'a Composite {
        match self {
            Self::Single(named) => &named.leaf,
            Self::Rows(rows) => rows.leaf(),
        }
    }

    pub(super) fn child_parents(self) -> ParentCardinality {
        match self {
            Self::Single(_) => ParentCardinality::Single,
            Self::Rows(_) => ParentCardinality::Rows,
        }
    }

    pub(super) fn parent_type(self, model: &TokenStream) -> TokenStream {
        match self {
            Self::Single(_) => quote!(::std::option::Option<&'a #model>),
            Self::Rows(_) => quote!(&'a [#model]),
        }
    }

    pub(super) fn store_type(self, schema: &Schema, ownership: Ownership) -> TokenStream {
        let output = self.composite();
        let name = output.name.as_str();
        match self {
            Self::Single(_) => {
                let required = OutputType::non_null_named(output.name.clone());
                let model = if ownership == Ownership::Shared {
                    subscriptions::event_type(schema, &required)
                } else {
                    types::rust_type(schema, &required, quote!(A), &quote!(super::super::))
                };
                quote!(::std::option::Option<#model>)
            }
            Self::Rows(_) if ownership == Ownership::Owned => {
                types::store_type(schema, name, &quote!(A))
            }
            Self::Rows(_) if output.is_abstract() => {
                let columns = format_ident!("Columns_{name}");
                let models = output
                    .members()
                    .map(|(name, _)| model_type(schema, name, ownership));
                quote!(#columns<#(#models),*>)
            }
            Self::Rows(_) => {
                let model = model_type(schema, name, ownership);
                quote!(::std::vec::Vec<#model>)
            }
        }
    }

    pub(super) fn publish(
        self,
        shape: &TokenStream,
        results: &TokenStream,
        store: &TokenStream,
    ) -> TokenStream {
        match self {
            Self::Single(_) => {
                quote!(::gqlift::wiring::output::publish_single::<#shape>(#results, #store))
            }
            Self::Rows(_) => {
                quote!(::gqlift::wiring::output::publish::<#shape>(#results, #store).into_response())
            }
        }
    }

    pub(super) fn parent_borrow(
        self,
        schema: &Schema,
        owner: &str,
        store: &TokenStream,
    ) -> TokenStream {
        let output = self.composite();
        match (self, &output.members) {
            (Self::Single(_), Members::Abstract(_)) => {
                let module =
                    format_ident!("{}", names::abstract_module(schema, output.name.as_str()));
                let union = object_trait(output.name.as_str());
                let variant = object_trait(owner);
                quote!(match (#store).as_ref() {
                    ::std::option::Option::Some(super::super::#module::#union::#variant(value)) => ::std::option::Option::Some(value),
                    _ => ::std::option::Option::None,
                })
            }
            (Self::Single(_), Members::Concrete(_)) => quote!((#store).as_ref()),
            (Self::Rows(_), Members::Abstract(members)) => {
                let id = members
                    .iter()
                    .find(|(name, _)| name == owner)
                    .expect("concrete parent belongs to abstract output")
                    .1;
                let member = format_ident!("type_{id}");
                quote!(&(#store).#member)
            }
            (Self::Rows(_), Members::Concrete(_)) => quote!(&*#store),
        }
    }

    pub(super) fn parent_values(
        self,
        schema: &Schema,
        ownership: Ownership,
        owner: &str,
        parents: &TokenStream,
    ) -> TokenStream {
        let values = match self {
            Self::Single(_) => parents.clone(),
            Self::Rows(_) => quote!(#parents.iter()),
        };
        if ownership == Ownership::Shared && !types::query_root(schema, owner) {
            quote!(#values.map(::std::sync::Arc::as_ref))
        } else {
            values
        }
    }
}

pub(super) fn model_type(schema: &Schema, name: &str, ownership: Ownership) -> TokenStream {
    let model = types::model_type(schema, name, &quote!(A));
    if ownership == Ownership::Shared && !types::query_root(schema, name) {
        quote!(::std::sync::Arc<#model>)
    } else {
        model
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowering_preserves_wrappers_and_inherited_parent_cardinality() {
        let schema = Schema::parse_and_validate(
            r"
            type Query {
                text: String object: Item! items: [Item!]!
                nested: [[Item]!] scalars: [[String!]!]!
                abstract: Node optionalAbstract: [Node]
            }
            type Item implements Node { id: ID! }
            interface Node { id: ID! }
        ",
            "outputs.graphql",
        )
        .unwrap();
        let reachable = ["Item", "Node", "Query"]
            .map(str::to_owned)
            .into_iter()
            .collect();
        let fields = &schema.types["Query"].as_object().unwrap().fields;
        for parents in [ParentCardinality::Single, ParentCardinality::Rows] {
            for (name, definition) in fields {
                let lowered = OutputType::from_field(&schema, definition);
                let selection = super::super::selection::Selection::lower(
                    &schema, &lowered, parents, &reachable, 0,
                );
                let output = selection.output();
                assert_eq!(output.ty(), lowered, "{name}");
                assert_eq!(output.parents(), parents, "{name}");
                if let Some(object) = output.object() {
                    assert_eq!(
                        object.composite().is_abstract(),
                        matches!(name.as_str(), "abstract" | "optionalAbstract")
                    );
                    let singular = parents == ParentCardinality::Single
                        && matches!(name.as_str(), "object" | "abstract");
                    assert_eq!(matches!(object, Object::Single(_)), singular, "{name}");
                    assert_eq!(
                        object.child_parents(),
                        if singular {
                            ParentCardinality::Single
                        } else {
                            ParentCardinality::Rows
                        }
                    );
                    assert_eq!(
                        object.composite().members().collect::<Vec<_>>(),
                        [("Item", 0)]
                    );
                } else {
                    assert_eq!(
                        matches!(output, Output::ScalarCell(_)),
                        parents == ParentCardinality::Single && name == "text"
                    );
                }
            }
        }
    }
}
