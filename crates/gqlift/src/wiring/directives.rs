//! Shared storage and descriptors for generated schema annotations.
//!
//! Generated modules retain their schema-specific directive enums and typed
//! accessors. These contracts provide their provenance, iteration, and caches.

use std::{collections::BTreeMap, sync::OnceLock};

use crate::input::InputError;

/// The source position of an application or its containing extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    /// Source path relative to `CARGO_MANIFEST_DIR`, with native separators
    /// normalized to `/`. Paths outside that directory use only their filename.
    pub file: &'static str,
    /// One-based line number.
    pub line: usize,
    /// One-based column number, counting Unicode scalar values.
    pub column: usize,
}

/// One application in the validated schema's declaration order.
#[derive(Clone, Debug)]
pub struct Application<D> {
    /// Arguments coerced using this directive's definition.
    pub directive: D,
    /// Original application position, when available.
    pub source: Option<Source>,
    /// Whether the annotation was contributed by an extension.
    pub is_extension: bool,
    /// Position of the contributing extension, when available.
    pub extension: Option<Source>,
}

/// Variable names are borrowed from the generated contract or runtime plan.
#[derive(Clone, Copy, Debug)]
pub enum VariableNames<'a> {
    /// Registered operation.
    Registered(&'static [&'static str]),
    /// Interpreted operation.
    Dynamic(&'a [crate::dynamic::Variable]),
}

impl<'a> VariableNames<'a> {
    /// Iterate variable names in definition order without allocating.
    pub fn iter(self) -> impl ExactSizeIterator<Item = &'a str> {
        let len = match self {
            Self::Registered(vars) => vars.len(),
            Self::Dynamic(vars) => vars.len(),
        };
        (0..len).map(move |index| match self {
            Self::Registered(vars) => vars[index],
            Self::Dynamic(vars) => vars[index].name.as_str(),
        })
    }
}

/// Position and active multiplicity of a resolver's selection in the bound operation.
#[derive(Clone, Copy, Debug)]
pub struct Occurrences {
    index: usize,
    count: usize,
}

impl Occurrences {
    /// An ordinary field with one unannotated occurrence needs no lookup.
    pub const SINGLE: Self = Self::new(usize::MAX, 1);

    /// Select a field from the operation's sparse bindings.
    #[must_use]
    pub const fn new(index: usize, count: usize) -> Self {
        Self { index, count }
    }
}

/// Carry the current field separately from the operation view used by context factories.
#[derive(Clone, Copy)]
pub struct ResolverDirectives<O> {
    /// Typed operation view.
    pub operation: O,
    /// Active field occurrences for this invocation.
    pub occurrences: Occurrences,
}

impl<O> ResolverDirectives<O> {
    /// Start with the common single unannotated selection.
    pub fn new(operation: O) -> Self {
        Self {
            operation,
            occurrences: Occurrences::SINGLE,
        }
    }

    /// Attach the selection for an annotated or merged field.
    #[must_use]
    pub fn with_occurrences(self, occurrences: Occurrences) -> Self {
        Self {
            occurrences,
            ..self
        }
    }
}

/// Sparse directive groups ordered by variable or field index. Each annotated
/// field retains a group per active occurrence, including unannotated siblings.
#[derive(Debug)]
pub struct Bindings<'a, D> {
    /// Definitions, including variables without directives.
    pub names: VariableNames<'a>,
    /// Annotated variables in declaration order.
    pub variables: Vec<(usize, Vec<Application<D>>)>,
    /// Merged occurrences in field index and collection order.
    pub fields: Vec<(usize, Vec<Application<D>>)>,
}

impl<'a, D> Bindings<'a, D> {
    /// Empty storage for direct resolver tests and argument-free operations.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            names: VariableNames::Registered(&[]),
            variables: Vec::new(),
            fields: Vec::new(),
        }
    }

    /// Reborrow invariant custom scalars for a subscription event.
    pub fn reborrow<'b, T>(
        &'b self,
        convert: impl Fn(&'b [Application<D>]) -> Vec<Application<T>>,
    ) -> Bindings<'b, T> {
        Bindings {
            names: self.names,
            variables: self
                .variables
                .iter()
                .map(|(i, v)| (*i, convert(v)))
                .collect(),
            fields: self.fields.iter().map(|(i, v)| (*i, convert(v))).collect(),
        }
    }

    /// Applications on each variable definition.
    pub fn variables(&self) -> impl ExactSizeIterator<Item = (&'a str, &[Application<D>])> {
        let mut annotated = self.variables.iter().peekable();
        self.names.iter().enumerate().map(move |(index, name)| {
            let values = annotated
                .next_if(|(i, _)| *i == index)
                .map_or(&[][..], |(_, v)| v.as_slice());
            (name, values)
        })
    }

    /// Applications on each active field occurrence.
    pub fn selections(
        &self,
        Occurrences { index, count }: Occurrences,
    ) -> impl ExactSizeIterator<Item = &[Application<D>]> {
        let start = if index == usize::MAX {
            self.fields.len()
        } else {
            self.fields.partition_point(|(i, _)| *i < index)
        };
        (0..count).map(move |n| {
            self.fields
                .get(start + n)
                .filter(|(i, _)| *i == index)
                .map_or(&[][..], |(_, v)| v.as_slice())
        })
    }
}

/// A directive argument's schema contract.
#[derive(Clone, Copy, Debug)]
pub struct ArgumentDefinition {
    /// GraphQL argument name.
    pub name: &'static str,
    /// Schema description.
    pub description: Option<&'static str>,
    /// GraphQL type spelling, including list and non-null wrappers.
    pub ty: &'static str,
    /// Default in GraphQL literal syntax; `None` means no default.
    pub default_value: Option<&'static str>,
    /// Whether this argument is deprecated.
    pub is_deprecated: bool,
    /// Deprecation explanation, including the built-in default reason.
    pub deprecation_reason: Option<&'static str>,
}

/// A directive's definition, independent of its applications.
#[derive(Clone, Copy, Debug)]
pub struct Definition {
    /// GraphQL directive name, without `@`.
    pub name: &'static str,
    /// Schema description.
    pub description: Option<&'static str>,
    /// Whether multiple applications on one schema element are permitted.
    pub repeatable: bool,
    /// Allowed GraphQL directive location names.
    pub locations: &'static [&'static str],
    /// Arguments in definition order.
    pub arguments: &'static [ArgumentDefinition],
    /// Whether this directive is deprecated.
    pub is_deprecated: bool,
    /// Deprecation explanation, including the built-in default reason.
    pub deprecation_reason: Option<&'static str>,
}

/// Borrowed applications of one repeatable directive, retaining occurrence order.
#[derive(Debug)]
pub struct Repeated<'a, D, T: 'a> {
    values: &'a [Application<D>],
    select: fn(&'a Application<D>) -> Option<&'a T>,
}

impl<D, T> Copy for Repeated<'_, D, T> {}
impl<D, T> Clone for Repeated<'_, D, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, D, T: 'a> IntoIterator for Repeated<'a, D, T> {
    type Item = &'a T;
    type IntoIter = std::iter::FilterMap<
        std::slice::Iter<'a, Application<D>>,
        fn(&'a Application<D>) -> Option<&'a T>,
    >;

    fn into_iter(self) -> Self::IntoIter {
        self.values.iter().filter_map(self.select)
    }
}

impl<'a, D, T: 'a> IntoIterator for &Repeated<'a, D, T> {
    type Item = &'a T;
    type IntoIter = <Repeated<'a, D, T> as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        (*self).into_iter()
    }
}

impl<'a, D, T> Repeated<'a, D, T> {
    /// Select one directive kind from ordered applications without allocation.
    #[must_use]
    pub const fn new(
        values: &'a [Application<D>],
        select: fn(&'a Application<D>) -> Option<&'a T>,
    ) -> Self {
        Self { values, select }
    }

    /// Iterate over typed details without allocating or cloning values.
    pub fn iter(&self) -> <Self as IntoIterator>::IntoIter {
        self.into_iter()
    }

    /// Number of occurrences of this directive.
    #[must_use]
    pub fn len(&self) -> usize {
        self.iter().count()
    }

    /// Whether this directive is absent.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }
}

/// Coerced annotation views indexed by schema coordinate.
#[derive(Debug)]
pub struct Metadata<V: 'static> {
    schema: &'static V,
    elements: BTreeMap<&'static str, &'static V>,
    interface_fields: &'static [(&'static str, &'static [&'static str])],
}

impl<V> Metadata<V> {
    /// Index existing schema elements, sharing one view for unannotated elements.
    ///
    /// # Errors
    /// Returns an annotation coercion error from any indexed element.
    pub fn try_new(
        schema: &'static V,
        empty: &'static V,
        empty_coordinates: &[&'static str],
        elements: impl IntoIterator<Item = Result<(&'static str, &'static V), InputError>>,
    ) -> Result<Self, InputError> {
        let mut index = empty_coordinates
            .iter()
            .map(|&name| (name, empty))
            .collect::<BTreeMap<_, _>>();
        for element in elements {
            let (coordinate, view) = element?;
            index.insert(coordinate, view);
        }
        Ok(Self {
            schema,
            elements: index,
            interface_fields: &[],
        })
    }

    /// Attach the compiler's table sorted by implementing field coordinate.
    #[doc(hidden)]
    #[must_use]
    pub fn with_interface_fields(
        mut self,
        fields: &'static [(&'static str, &'static [&'static str])],
    ) -> Self {
        debug_assert!(
            fields.is_sorted_by(|a, b| a.0 < b.0),
            "implementing field coordinates must be strictly sorted"
        );
        self.interface_fields = fields;
        self
    }

    /// Returns coordinates of interface fields implemented by this field.
    ///
    /// For example, `Person.id` can implement both `Node.id` and `Record.id`.
    /// Look up each coordinate with [`Self::get`] to read its own annotations.
    /// Unknown coordinates and fields without interfaces return an empty slice.
    #[must_use]
    pub fn interface_fields(&self, coordinate: &str) -> &'static [&'static str] {
        self.interface_fields
            .binary_search_by_key(&coordinate, |&(field, _)| field)
            .map_or(&[], |index| self.interface_fields[index].1)
    }

    /// Lists indexed schema coordinates, including elements without directives.
    /// The schema itself has no coordinate. Use [`Self::schema`] to read its annotations.
    pub fn coordinates(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.elements.keys().copied()
    }

    /// Look up a schema element such as `Query.secret`, `Role.ADMIN`, or `@auth(role:)`.
    /// Existing elements without annotations return an empty view; unknown elements
    /// return `None`. Lookup does not rebuild or scan the view's fields.
    #[must_use]
    pub fn get(&self, coordinate: &str) -> Option<&'static V> {
        self.elements.get(coordinate).copied()
    }

    /// Annotations on the schema itself, which has no schema coordinate.
    #[must_use]
    pub fn schema(&self) -> &'static V {
        self.schema
    }
}

type Initializer<D> = fn() -> Result<Vec<Application<D>>, InputError>;

/// One schema element's cached applications and generated typed view.
pub struct Element<D: 'static, V: 'static> {
    coordinate: &'static str,
    initialize: Option<Initializer<D>>,
    values: OnceLock<Result<Vec<Application<D>>, InputError>>,
    view: OnceLock<V>,
}

impl<D, V> Element<D, V> {
    /// Defer coercion until schema metadata is first requested.
    #[must_use]
    pub const fn new(coordinate: &'static str, initialize: Option<Initializer<D>>) -> Self {
        Self {
            coordinate,
            initialize,
            values: OnceLock::new(),
            view: OnceLock::new(),
        }
    }

    /// The schema coordinate used to index this element's view.
    #[must_use]
    pub fn coordinate(&self) -> &'static str {
        self.coordinate
    }

    /// Coerce applications and construct their view once, caching either outcome.
    ///
    /// # Errors
    /// Returns a cached annotation coercion error.
    pub fn get(
        &'static self,
        view: fn(&'static [Application<D>]) -> V,
    ) -> Result<&'static V, InputError> {
        let values = self
            .values
            .get_or_init(|| {
                self.initialize
                    .map_or_else(|| Ok(Vec::new()), |build| build())
            })
            .as_ref()
            .map_err(Clone::clone)?;
        Ok(self.view.get_or_init(|| view(values)))
    }
}

/// Attach a schema coordinate and directive name to an annotation coercion error.
///
/// # Errors
/// Returns the original failure with the annotation's schema path.
pub fn at<D>(
    result: Result<D, InputError>,
    coordinate: &'static str,
    directive: &'static str,
) -> Result<D, InputError> {
    result.map_err(|error| {
        error
            .under(crate::PathSegment::Field(directive))
            .under(crate::PathSegment::Field(coordinate))
    })
}

/// Built-in GraphQL directive definitions and coerced detail types shared across generated schemas.
pub mod builtins {
    use std::{borrow::Cow, marker::PhantomData};

    use super::{ArgumentDefinition, Definition};

    /// Coerced arguments of `@skip`.
    ///
    /// Directs the executor to skip this field or fragment when the `if` argument is true.
    #[derive(Clone, Debug)]
    pub struct Skip<'a> {
        /// Skipped when true.
        pub r#if: bool,
        _lifetime: PhantomData<&'a ()>,
    }

    impl Skip<'_> {
        /// Construct a coerced `@skip` value.
        #[doc(hidden)]
        #[must_use]
        pub const fn new(r#if: bool) -> Self {
            Self {
                r#if,
                _lifetime: PhantomData,
            }
        }
    }

    /// Coerced arguments of `@include`.
    ///
    /// Directs the executor to include this field or fragment only when the `if` argument is true.
    #[derive(Clone, Debug)]
    pub struct Include<'a> {
        /// Included when true.
        pub r#if: bool,
        _lifetime: PhantomData<&'a ()>,
    }

    impl Include<'_> {
        /// Construct a coerced `@include` value.
        #[doc(hidden)]
        #[must_use]
        pub const fn new(r#if: bool) -> Self {
            Self {
                r#if,
                _lifetime: PhantomData,
            }
        }
    }

    /// Coerced arguments of `@deprecated`.
    ///
    /// Marks an element of a GraphQL schema as no longer supported.
    #[derive(Clone, Debug)]
    pub struct Deprecated<'a> {
        /// Explains why this element was deprecated, usually also including a suggestion for how
        /// to access supported similar data. Formatted using the Markdown syntax, as specified by
        /// [CommonMark](https://commonmark.org/).
        pub reason: Cow<'a, str>,
        _lifetime: PhantomData<&'a ()>,
    }

    impl<'a> Deprecated<'a> {
        /// Construct a coerced `@deprecated` value.
        #[doc(hidden)]
        #[must_use]
        pub const fn new(reason: Cow<'a, str>) -> Self {
            Self {
                reason,
                _lifetime: PhantomData,
            }
        }
    }

    /// Coerced arguments of `@oneOf`.
    ///
    /// Indicates an Input Object is a `OneOf` Input Object.
    #[derive(Clone, Debug)]
    pub struct OneOf<'a> {
        _lifetime: PhantomData<&'a ()>,
    }

    impl OneOf<'_> {
        /// Construct a coerced `@oneOf` value.
        #[doc(hidden)]
        #[must_use]
        #[allow(
            clippy::new_without_default,
            reason = "Generated decoders construct built-in directives through the hidden constructor."
        )]
        pub const fn new() -> Self {
            Self {
                _lifetime: PhantomData,
            }
        }
    }

    /// Coerced arguments of `@specifiedBy`.
    ///
    /// Exposes a URL that specifies the behavior of this scalar.
    #[derive(Clone, Debug)]
    pub struct SpecifiedBy<'a> {
        /// The URL that specifies the behavior of this scalar.
        pub url: Cow<'a, str>,
        _lifetime: PhantomData<&'a ()>,
    }

    impl<'a> SpecifiedBy<'a> {
        /// Construct a coerced `@specifiedBy` value.
        #[doc(hidden)]
        #[must_use]
        pub const fn new(url: Cow<'a, str>) -> Self {
            Self {
                url,
                _lifetime: PhantomData,
            }
        }
    }

    /// Built-in `@skip` definition.
    pub const SKIP: Definition = Definition {
        name: "skip",
        description: Some(
            "Directs the executor to skip this field or fragment when the `if` argument is true.",
        ),
        repeatable: false,
        locations: &["FIELD", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"],
        arguments: &[ArgumentDefinition {
            name: "if",
            description: Some("Skipped when true."),
            ty: "Boolean!",
            default_value: None,
            is_deprecated: false,
            deprecation_reason: None,
        }],
        is_deprecated: false,
        deprecation_reason: None,
    };

    /// Built-in `@include` definition.
    pub const INCLUDE: Definition = Definition {
        name: "include",
        description: Some(
            "Directs the executor to include this field or fragment only when the `if` argument is true.",
        ),
        repeatable: false,
        locations: &["FIELD", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"],
        arguments: &[ArgumentDefinition {
            name: "if",
            description: Some("Included when true."),
            ty: "Boolean!",
            default_value: None,
            is_deprecated: false,
            deprecation_reason: None,
        }],
        is_deprecated: false,
        deprecation_reason: None,
    };

    /// Built-in `@deprecated` definition.
    pub const DEPRECATED: Definition = Definition {
        name: "deprecated",
        description: Some("Marks an element of a GraphQL schema as no longer supported."),
        repeatable: false,
        locations: &[
            "FIELD_DEFINITION",
            "ARGUMENT_DEFINITION",
            "INPUT_FIELD_DEFINITION",
            "ENUM_VALUE",
            "DIRECTIVE_DEFINITION",
        ],
        arguments: &[ArgumentDefinition {
            name: "reason",
            description: Some(
                "Explains why this element was deprecated, usually also including a suggestion for how to access supported similar data. Formatted using the Markdown syntax, as specified by [CommonMark](https://commonmark.org/).",
            ),
            ty: "String!",
            default_value: Some("\"No longer supported\""),
            is_deprecated: false,
            deprecation_reason: None,
        }],
        is_deprecated: false,
        deprecation_reason: None,
    };

    /// Built-in `@oneOf` definition.
    pub const ONE_OF: Definition = Definition {
        name: "oneOf",
        description: Some("Indicates an Input Object is a OneOf Input Object."),
        repeatable: false,
        locations: &["INPUT_OBJECT"],
        arguments: &[],
        is_deprecated: false,
        deprecation_reason: None,
    };

    /// Built-in `@specifiedBy` definition.
    pub const SPECIFIED_BY: Definition = Definition {
        name: "specifiedBy",
        description: Some("Exposes a URL that specifies the behavior of this scalar."),
        repeatable: false,
        locations: &["SCALAR"],
        arguments: &[ArgumentDefinition {
            name: "url",
            description: Some("The URL that specifies the behavior of this scalar."),
            ty: "String!",
            default_value: None,
            is_deprecated: false,
            deprecation_reason: None,
        }],
        is_deprecated: false,
        deprecation_reason: None,
    };
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::Metadata;

    #[test]
    #[should_panic(expected = "implementing field coordinates must be strictly sorted")]
    fn rejects_unsorted_interface_fields() {
        let metadata = Metadata::try_new(&(), &(), &[], []).unwrap();
        let _ = metadata
            .with_interface_fields(&[("Team.id", &["Node.id"]), ("Person.id", &["Node.id"])]);
    }
}
