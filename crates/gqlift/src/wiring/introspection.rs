//! Static schema descriptions consumed by generated introspection resolvers.
//!
//! The generator assigns records to schema types, wrappers, fields, arguments,
//! enum values, and directives. References use record indices so recursive types
//! need neither recursive construction nor a runtime schema compiler.
//!
//! These hidden public descriptors connect generated code to the runtime.
//! Changes to their fields, variants, or methods require updating the generator
//! and runtime together.

mod visibility;

use std::borrow::Cow;

pub use visibility::{ALL_VISIBLE, Visibility};

use crate::wiring::output::{IntoValue, Value as OutputValue, impl_into_value_codec};

/// An immutable, generated schema description. Record zero describes `__Schema`.
pub struct Schema {
    /// All descriptions, including named types and wrapper types.
    pub records: &'static [Record],
    /// Named types sorted by GraphQL name, for binary-search lookup.
    pub type_names: &'static [(&'static str, usize)],
}

/// One object in the introspection graph.
pub struct Record {
    /// The introspection object type, such as `__Type` or `__Field`.
    pub typename: &'static str,
    /// Non-null field values. Omitted fields resolve to null.
    pub fields: &'static [(&'static str, Value)],
}

/// One statically generated introspection field value.
pub enum Value {
    /// Text or an enum's GraphQL spelling.
    Text(&'static str),
    /// A Boolean leaf.
    Boolean(bool),
    /// A referenced object record.
    Object(usize),
    /// An ordered list of referenced records.
    Objects(&'static [usize]),
    /// An ordered list of enum spellings.
    Enums(&'static [&'static str]),
}

/// An introspection model stored in ordinary execution columns.
#[derive(Clone, Copy)]
pub struct Object {
    schema: &'static Schema,
    index: usize,
}

impl Schema {
    /// The schema description returned by `__schema`.
    #[must_use]
    pub fn root(&'static self) -> Object {
        Object {
            schema: self,
            index: 0,
        }
    }

    /// Find a named type, returning null for an unknown name.
    #[must_use]
    pub fn type_by_name(&'static self, name: &str) -> Option<Object> {
        let position = self
            .type_names
            .binary_search_by(|(candidate, _)| candidate.cmp(&name))
            .ok()?;
        Some(Object {
            schema: self,
            index: self.type_names[position].1,
        })
    }
}

impl Object {
    fn value(self, field: &str) -> Option<&'static Value> {
        self.schema.records[self.index]
            .fields
            .iter()
            .find_map(|(name, value)| (*name == field).then_some(value))
    }

    /// Read a text or enum leaf.
    #[must_use]
    pub fn text(self, field: &str) -> Option<Cow<'static, str>> {
        match self.value(field)? {
            Value::Text(value) => Some(Cow::Borrowed(value)),
            _ => None,
        }
    }

    /// Read a Boolean leaf.
    #[must_use]
    pub fn boolean(self, field: &str) -> Option<bool> {
        match self.value(field)? {
            Value::Boolean(value) => Some(*value),
            _ => None,
        }
    }

    /// Read a referenced object.
    #[must_use]
    pub fn object(self, field: &str) -> Option<Self> {
        match self.value(field)? {
            Value::Object(index) => Some(Self {
                index: *index,
                ..self
            }),
            _ => None,
        }
    }

    /// Read an object list, applying the introspection deprecation filter.
    #[must_use]
    pub fn objects(self, field: &str, include_deprecated: bool) -> Option<Vec<Self>> {
        self.objects_where(field, include_deprecated, |_| true)
    }

    /// Filter hidden objects and fields before publishing the list.
    #[must_use]
    pub fn visible_objects(
        self,
        field: &str,
        include_deprecated: bool,
        visibility: &Visibility,
    ) -> Option<Vec<Self>> {
        self.objects_where(field, include_deprecated, |object| {
            visibility.allows_link(self, field, *object)
        })
    }

    fn objects_where(
        self,
        field: &str,
        include_deprecated: bool,
        visible: impl Fn(&Self) -> bool,
    ) -> Option<Vec<Self>> {
        match self.value(field)? {
            Value::Objects(indices) => Some(
                indices
                    .iter()
                    .filter_map(|&index| {
                        let object = Self { index, ..self };
                        (visible(&object)
                            && (include_deprecated || object.boolean("isDeprecated") != Some(true)))
                        .then_some(object)
                    })
                    .collect(),
            ),
            _ => None,
        }
    }

    /// Read an enum leaf.
    #[must_use]
    pub fn enumeration(self, field: &str) -> Option<Enum> {
        match self.value(field)? {
            Value::Text(value) => Some(Enum(value)),
            _ => None,
        }
    }

    /// Read an enum list.
    #[must_use]
    pub fn enumerations(self, field: &str) -> Option<Vec<Enum>> {
        match self.value(field)? {
            Value::Enums(values) => Some(values.iter().map(|value| Enum(value)).collect()),
            _ => None,
        }
    }
}

/// A generated introspection enum leaf with its exact GraphQL name.
#[derive(Clone, Copy)]
pub struct Enum(&'static str);

impl_into_value_codec!(Enum, 'a => Self);

impl<'a> IntoValue<'a> for Enum {
    fn into_value(self) -> crate::Result<OutputValue<'a>> {
        Ok(OutputValue::Enum(self.0))
    }
}
