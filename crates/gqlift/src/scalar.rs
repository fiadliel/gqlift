//! Typed scalar conversion, independent of schema names and API descriptions.
//!
//! A codec can be implemented on the value itself or on a separate adapter for a
//! standard-library or third-party type. Schema metadata is deliberately separate
//! from this runtime contract.

use std::{
    borrow::Cow,
    fmt::{self, Debug},
};

use snafu::Snafu;

/// A schema-independent wire value exchanged by custom scalar codecs.
///
/// Used for both parsing inputs and serializing outputs. Integers retain their
/// exact value during conversion. Unlike [`crate::input::Value`], this vocabulary
/// has no omission or GraphQL literal syntax. The runtime validates serialized
/// outputs before response encoding.
#[derive(Clone, Debug, PartialEq)]
pub enum Value<'a> {
    /// Null inside a list or object. Top-level nullability belongs to the adapter.
    Null,
    /// Unicode text, optionally borrowing the input or application storage.
    String(Cow<'a, str>),
    /// An integer. JSON output supports the signed and unsigned 64-bit ranges.
    Integer(i128),
    /// A floating-point number. Nonfinite output is rejected before encoding.
    Float(f64),
    /// A Boolean.
    Boolean(bool),
    /// Ordered values within an opaque scalar.
    List(Vec<Value<'a>>),
    /// Object entries in serialization order. Keys must be unique.
    Object(Vec<(Cow<'a, str>, Value<'a>)>),
}

impl Value<'_> {
    /// The value's wire kind.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        match self {
            Self::Null => Kind::Null,
            Self::String(_) => Kind::String,
            Self::Integer(_) => Kind::Integer,
            Self::Float(_) => Kind::Float,
            Self::Boolean(_) => Kind::Boolean,
            Self::List(_) => Kind::List,
            Self::Object(_) => Kind::Object,
        }
    }

    /// Borrow strings and object keys, materializing only container storage.
    #[must_use]
    pub fn as_borrowed(&self) -> Value<'_> {
        match self {
            Self::Null => Value::Null,
            Self::String(value) => Value::String(Cow::Borrowed(value)),
            Self::Integer(value) => Value::Integer(*value),
            Self::Float(value) => Value::Float(*value),
            Self::Boolean(value) => Value::Boolean(*value),
            Self::List(values) => Value::List(values.iter().map(Self::as_borrowed).collect()),
            Self::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| (Cow::Borrowed(key.as_ref()), value.as_borrowed()))
                    .collect(),
            ),
        }
    }
    /// Read an integer without truncation or string coercion.
    ///
    /// # Errors
    /// Returns `scalar_type` for a non-integer primitive.
    pub fn integer(self) -> Result<i128, Error> {
        match self {
            Self::Integer(value) => Ok(value),
            value => Err(Error::Type {
                expected: Kind::Integer,
                actual: value.kind(),
            }),
        }
    }
}

/// A scalar conversion failure, before an API adapter attaches a response path.
#[derive(Debug, Snafu)]
pub enum Error {
    /// A codec returned null instead of a non-null scalar value.
    #[snafu(display("Top-level scalar nullability belongs to the API adapter."))]
    Null,
    /// An object contains an ambiguous repeated key.
    #[snafu(display("Duplicate scalar object key {name:?}."))]
    DuplicateField {
        /// Repeated key.
        name: String,
    },
    /// A conversion failure within an opaque scalar container.
    #[snafu(display("Scalar container conversion failed."))]
    At {
        /// Relative object key or list index.
        segment: crate::PathSegment,
        /// Original conversion failure.
        source: Box<Error>,
    },
    /// The wire value has an incompatible type.
    #[snafu(display("Expected {expected}, received {actual}."))]
    Type {
        /// Required wire kind.
        expected: Kind,
        /// Supplied wire kind.
        actual: Kind,
    },
    /// An integer is outside the inclusive domain bounds.
    #[snafu(display("Integer {value} is outside {minimum} through {maximum}."))]
    Range {
        /// Rejected value.
        value: i128,
        /// Inclusive lower bound.
        minimum: i128,
        /// Inclusive upper bound.
        maximum: i128,
    },
    /// A floating-point output is not a JSON number.
    #[snafu(display("Float values must be finite."))]
    NonfiniteFloat,
    /// An integer exceeds the encoder's signed/unsigned 64-bit representation.
    #[snafu(display("Integer {value} cannot be represented by the JSON encoder."))]
    IntegerEncodingRange {
        /// Rejected integer.
        value: i128,
    },
    /// An integer supplied as text exceeds even the scalar wire's i128 range.
    #[snafu(display("Integer {value} cannot be represented by the JSON encoder."))]
    IntegerTextEncodingRange {
        /// Rejected integer text, preserved without rounding or truncation.
        value: String,
    },
    /// Application validation with its structured error retained as the cause.
    #[snafu(display("Custom scalar validation failed."))]
    Custom {
        /// Application error implementing its own display policy.
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl Error {
    /// Attach an object key or list index without losing the conversion cause.
    #[must_use]
    pub fn under(self, segment: crate::PathSegment) -> Self {
        Self::At {
            segment,
            source: Box::new(self),
        }
    }

    fn causes(&self) -> impl Iterator<Item = &Self> {
        std::iter::successors(Some(self), |error| match error {
            Self::At { source, .. } => Some(source.as_ref()),
            _ => None,
        })
    }

    pub(crate) fn path_and_reason(&self) -> (Vec<crate::PathSegment>, &Self) {
        let mut path = Vec::new();
        let mut reason = self;
        for cause in self.causes() {
            if let Self::At { segment, .. } = cause {
                path.push(segment.clone());
            }
            reason = cause;
        }
        (path, reason)
    }

    pub(crate) fn reason(&self) -> &Self {
        self.causes().last().unwrap_or(self)
    }

    /// Stable diagnostic category for protocol adapters.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Null => "scalar_null",
            Self::DuplicateField { .. } => "scalar_duplicate_field",
            Self::At { .. } => self.reason().code(),
            Self::Type { .. } => "scalar_type",
            Self::Range { .. }
            | Self::IntegerEncodingRange { .. }
            | Self::IntegerTextEncodingRange { .. } => "scalar_range",
            Self::NonfiniteFloat => "nonfinite_float",
            Self::Custom { .. } => "scalar_value",
        }
    }
}

/// A wire kind, independent of any API schema vocabulary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Nested null.
    Null,
    /// Unicode text.
    String,
    /// Exact integer.
    Integer,
    /// Floating-point number.
    Float,
    /// Boolean.
    Boolean,
    /// Ordered values.
    List,
    /// Named values.
    Object,
}

impl fmt::Display for Kind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Null => "null",
            Self::String => "a string",
            Self::Integer => "an integer",
            Self::Float => "a float",
            Self::Boolean => "a Boolean",
            Self::List => "a list",
            Self::Object => "an object",
        })
    }
}

/// A typed scalar codec shared by input conversion and output normalization.
///
/// GraphQL names, nullability, defaults, and schema-description metadata belong
/// to adapters. A codec accepts a non-null wire value, which may contain nested
/// lists, objects, and nulls. It should accept its own serialized values and use
/// deterministic conversion. Objects require unique keys; enum literals are not
/// implicitly converted to strings.
pub trait Scalar {
    /// The actual Rust value used by native inputs and resolver signatures.
    type Value<'a>: Clone + Debug + Send + Sync;

    /// Validate and construct a Rust value from a wire value.
    ///
    /// # Errors
    /// Returns an error for an incompatible wire kind or invalid value.
    fn parse(value: Value<'_>) -> Result<Self::Value<'_>, Error>;

    /// Parse a transport number that does not distinguish integer and float kinds.
    ///
    /// The default preserves floating-point values, including negative zero.
    /// Integer codecs override this to accept finite integral numbers. A typed
    /// float literal goes through `parse` instead.
    ///
    /// # Errors
    /// Returns an error if the number cannot satisfy the scalar's input contract.
    fn parse_number<'a>(value: f64) -> Result<Self::Value<'a>, Error> {
        Self::parse(Value::Float(value))
    }

    /// Normalize a Rust value for the shared encoder.
    ///
    /// # Errors
    /// Returns an error if the value cannot satisfy the scalar's wire contract.
    fn serialize(value: Self::Value<'_>) -> Result<Value<'_>, Error>;

    /// Borrow a stored argument for the resolver's shorter lifetime.
    ///
    /// Numeric codecs normally copy; text codecs can return a borrowed view even
    /// when the stored value owns its text.
    fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a>;
}

pub(crate) fn object_keys<T>(fields: &[(Cow<'_, str>, T)]) -> Result<(), Error> {
    let mut seen = std::collections::BTreeSet::new();
    for (key, _) in fields {
        if !seen.insert(key.as_ref()) {
            return Err(Error::DuplicateField {
                name: key.to_string(),
            }
            .under(crate::PathSegment::OwnedField(key.to_string())));
        }
    }
    Ok(())
}
