//! Experimental borrowed views of request-selected child fields.
//!
//! Enable selected resolver contexts with the compiler's `lookahead` method.
//! Views describe possible selected work after directive binding. Authorization,
//! null parents, concrete result types, and execution errors can prevent that work.

/// Metadata for one selection, preserving its schema name and response alias.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Info<'a> {
    /// Concrete object declaring the field.
    pub owner: &'a str,
    /// Schema field name.
    pub name: &'a str,
    /// Response alias, or the field name when no alias is present.
    pub key: &'a str,
}

/// Static compiled-selection metadata; only operations needing lookahead emit it.
#[doc(hidden)]
pub struct Node {
    /// Schema names and response key.
    pub info: Info<'static>,
    /// Child selection indices, including each applicable concrete type.
    pub children: &'static [usize],
}

/// Common nongeneric metadata access for compiled bindings and interpreted plans.
#[doc(hidden)]
pub trait Source: Sync {
    /// Active children of one selected field.
    fn children(&self, index: usize) -> &[usize];
    /// Schema names and response key of one selected field.
    fn info(&self, index: usize) -> Info<'_>;
}

/// A borrowed child-selection view, independent of schema and operation types.
#[derive(Clone, Copy)]
pub struct Lookahead<'a> {
    source: Option<&'a dyn Source>,
    index: usize,
}

impl<'a> Lookahead<'a> {
    /// Construct the generator's initial, empty dispatch context.
    #[doc(hidden)]
    #[must_use]
    pub fn empty() -> Self {
        Self {
            source: None,
            index: 0,
        }
    }

    /// Borrow a checked selection from generated inputs or an interpreted plan.
    #[doc(hidden)]
    #[must_use]
    pub fn new(source: &'a dyn Source, index: usize) -> Self {
        Self {
            source: Some(source),
            index,
        }
    }

    /// Iterate active child selections, retaining distinct aliases and type branches.
    pub fn children(self) -> impl Iterator<Item = Field<'a>> + 'a {
        let children = self
            .source
            .map_or(&[][..], |source| source.children(self.index));
        children.iter().map(move |&index| Field {
            view: Self {
                source: self.source,
                index,
            },
        })
    }

    /// Whether any active child has this schema field name, independent of alias.
    #[must_use]
    pub fn has_field(self, name: &str) -> bool {
        self.children().any(|field| field.name() == name)
    }

    /// Whether an active descendant path exists, matching schema names.
    ///
    /// All matching aliases and possible concrete-type branches are considered.
    /// An empty path matches the current selection when this view is nonempty.
    #[must_use]
    pub fn has_path(self, path: &[&str]) -> bool {
        let Some((name, rest)) = path.split_first() else {
            return self.source.is_some();
        };
        self.children()
            .any(|field| field.name() == *name && field.lookahead().has_path(rest))
    }
}

/// One active child selection, with aliases and concrete owners kept distinct.
#[derive(Clone, Copy)]
pub struct Field<'a> {
    view: Lookahead<'a>,
}

impl<'a> Field<'a> {
    fn info(self) -> Info<'a> {
        self.view
            .source
            .expect("selected child has a source")
            .info(self.view.index)
    }

    /// Schema field name, independent of aliases.
    #[must_use]
    pub fn name(self) -> &'a str {
        self.info().name
    }

    /// Client response alias, or the schema name when no alias is present.
    #[must_use]
    pub fn response_key(self) -> &'a str {
        self.info().key
    }

    /// Concrete object declaring this selection.
    ///
    /// Abstract return types can expose selections for several possible owners.
    #[must_use]
    pub fn owner(self) -> &'a str {
        self.info().owner
    }

    /// Inspect this child's own selections.
    #[must_use]
    pub fn lookahead(self) -> Lookahead<'a> {
        self.view
    }
}
