//! Request-local typed scalar storage used by generated binding code.

use snafu::Snafu;

use super::{Codec, CustomScalar, Input, InputError, Value};
use crate::{PathSegment, scalar};

/// A reference into the current binding's generated scalar columns.
/// References are valid only with the store that created them.
#[derive(Clone, Copy, Debug)]
pub struct ScalarRef {
    pub column: usize,
    pub index: usize,
}

#[derive(Debug, Snafu)]
#[snafu(display("Input binding invariant violated: {detail}."))]
struct BindingInvariant {
    detail: &'static str,
}

fn internal_binding_error(detail: &'static str) -> InputError {
    InputError {
        code: "internal_error",
        path: Vec::new(),
        source: crate::ResolverError::builder()
            .code("internal_error")
            .message("Internal input binding error.")
            .source(BindingInvariantSnafu { detail }.build())
            .build()
            .into(),
        variable_type: None,
    }
}

/// Report an invalid generated binding state without exposing implementation details.
///
/// # Panics
/// Panics in debug builds so protocol mix-ups fail at their source.
#[must_use]
#[track_caller]
pub fn invalid_binding(detail: &'static str) -> InputError {
    debug_assert!(false, "Input binding invariant violated: {detail}");
    internal_binding_error(detail)
}

/// Schema-generated dispatch keeps codec values concrete, including input borrows.
pub trait ScalarCache<'a> {
    fn validate(
        &mut self,
        definition: &CustomScalar,
        value: Value<'a>,
    ) -> Result<Value<'a>, InputError>;
    fn serialize(&self, reference: ScalarRef) -> Result<scalar::Value<'a>, InputError>;
}
pub struct NoCache;
impl<'a> ScalarCache<'a> for NoCache {
    fn validate(
        &mut self,
        definition: &CustomScalar,
        value: Value<'a>,
    ) -> Result<Value<'a>, InputError> {
        (definition.validate)(value)
    }
    fn serialize(&self, _: ScalarRef) -> Result<scalar::Value<'a>, InputError> {
        Err(invalid_binding(
            "cached scalar reference reached standalone decoding",
        ))
    }
}

/// The first scalar needs no allocation; additional values share a typed column.
pub struct ScalarValues<T> {
    first: Option<T>,
    rest: Vec<T>,
}
impl<T> Default for ScalarValues<T> {
    fn default() -> Self {
        Self {
            first: None,
            rest: Vec::new(),
        }
    }
}
impl<T> ScalarValues<T> {
    /// Store one parsed value and return its binding-local index.
    pub fn push(&mut self, value: T) -> usize {
        if self.first.is_none() {
            self.first = Some(value);
            0
        } else {
            self.rest.push(value);
            self.rest.len()
        }
    }
    /// Clone a value into an independent argument owner.
    ///
    /// # Errors
    /// Returns `internal_error` for an index outside this column in release builds.
    ///
    /// # Panics
    /// Panics in debug builds for an index outside this column.
    pub fn cloned(&self, index: usize) -> Result<T, InputError>
    where
        T: Clone,
    {
        self.get(index).cloned()
    }

    /// Read a value from this binding's column.
    ///
    /// # Errors
    /// Returns `internal_error` for an index outside this column in release builds.
    ///
    /// # Panics
    /// Panics in debug builds for an index outside this column.
    pub fn get(&self, index: usize) -> Result<&T, InputError> {
        if index == 0 {
            self.first.as_ref()
        } else {
            self.rest.get(index - 1)
        }
        .ok_or_else(|| invalid_binding("cached scalar index outside its column"))
    }
}

/// Decode validated scalar references through their schema's concrete columns.
pub trait CachedDecode<'a, S>: Codec<'a> {
    fn decode_cached(value: Value<'a>, scalars: &S) -> Result<Self::Coerced, InputError>;
}
impl<'a, N: super::IntoInput<'a>, V: super::Decode<'a>, S> CachedDecode<'a, S>
    for super::Builtin<N, V>
{
    fn decode_cached(value: Value<'a>, _: &S) -> Result<Self::Coerced, InputError> {
        Self::decode(value)
    }
}
impl<'a, C: CachedDecode<'a, S>, S> CachedDecode<'a, S> for super::List<C> {
    fn decode_cached(value: Value<'a>, scalars: &S) -> Result<Self::Coerced, InputError> {
        let Value::List(values) = value else {
            return Err(InputError::new("input_type"));
        };
        let mut decoded = Vec::with_capacity(values.len());
        for (index, value) in values.into_iter().enumerate() {
            decoded.push(
                C::decode_cached(value, scalars)
                    .map_err(|error| error.under(PathSegment::Index(index)))?,
            );
        }
        Ok(decoded)
    }
}
impl<'a, C: CachedDecode<'a, S>, S> CachedDecode<'a, S> for super::Nullable<C> {
    fn decode_cached(value: Value<'a>, scalars: &S) -> Result<Self::Coerced, InputError> {
        if matches!(value, Value::Null) {
            Ok(None)
        } else {
            C::decode_cached(value, scalars).map(Some)
        }
    }
}
impl<'a, C: CachedDecode<'a, S>, S> CachedDecode<'a, S> for super::Boxed<C> {
    fn decode_cached(value: Value<'a>, scalars: &S) -> Result<Self::Coerced, InputError> {
        C::decode_cached(value, scalars).map(Box::new)
    }
}

/// Decode a field while retaining its presence and relative error path.
pub fn decode_cached<'a, C: CachedDecode<'a, S>, S>(
    name: &'static str,
    value: Input<Value<'a>>,
    scalars: &S,
) -> Result<Input<C::Coerced>, InputError> {
    match value {
        Input::Missing => Ok(Input::Missing),
        Input::Null => Ok(Input::Null),
        Input::Value(value) => C::decode_cached(value, scalars)
            .map(Input::Value)
            .map_err(|error| error.under(PathSegment::Field(name))),
    }
}
/// Decode a required cached field.
pub fn required_cached<'a, C: CachedDecode<'a, S>, S>(
    name: &'static str,
    value: Input<Value<'a>>,
    scalars: &S,
) -> Result<C::Coerced, InputError> {
    match decode_cached::<C, S>(name, value, scalars)? {
        Input::Value(value) => Ok(value),
        _ => Err(InputError::new("input_required").under(PathSegment::Field(name))),
    }
}
/// Decode a nullable cached field whose default has already been applied.
pub fn defaulted_cached<'a, C: CachedDecode<'a, S>, S>(
    name: &'static str,
    value: Input<Value<'a>>,
    scalars: &S,
) -> Result<Option<C::Coerced>, InputError> {
    match decode_cached::<C, S>(name, value, scalars)? {
        Input::Value(value) => Ok(Some(value)),
        Input::Null => Ok(None),
        Input::Missing => {
            Err(InputError::new("input_missing_default").under(PathSegment::Field(name)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_binding_failures_keep_details_out_of_public_messages() {
        let error = internal_binding_error("cached scalar index outside its column");
        assert_eq!(error.code, "internal_error");
        assert_eq!(error.message(), "Internal input binding error.");
        assert_eq!(error.resolver_error().code(), Some("internal_error"));
        let mut cause: &dyn std::error::Error = &error;
        while let Some(source) = cause.source() {
            cause = source;
        }
        assert!(
            cause
                .to_string()
                .contains("cached scalar index outside its column")
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(
        expected = "Input binding invariant violated: cached scalar index outside its column"
    )]
    fn out_of_bounds_references_assert_in_debug_builds() {
        let _ = ScalarValues::<u32>::default().get(0);
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn out_of_bounds_references_return_internal_errors_in_release_builds() {
        let error = ScalarValues::<u32>::default().get(0).unwrap_err();
        assert_eq!(error.code, "internal_error");
        assert_eq!(error.message(), "Internal input binding error.");
    }
}
