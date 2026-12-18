//! Omission, explicit null, and supplied values.

use std::borrow::Cow;

/// Input presence: omission is distinct from an explicitly provided null.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Input<T> {
    /// No value was provided; a default may apply.
    #[default]
    Missing,
    /// Null was provided; defaults do not apply.
    Null,
    /// A non-null value was provided.
    Value(T),
}
impl<T> From<T> for Input<T> {
    fn from(value: T) -> Self {
        Self::Value(value)
    }
}
impl<'a> From<&'a str> for Input<Cow<'a, str>> {
    fn from(value: &'a str) -> Self {
        Self::Value(Cow::Borrowed(value))
    }
}
impl From<String> for Input<Cow<'_, str>> {
    fn from(value: String) -> Self {
        Self::Value(Cow::Owned(value))
    }
}
impl<'a> From<&'a String> for Input<Cow<'a, str>> {
    fn from(value: &'a String) -> Self {
        Self::Value(Cow::Borrowed(value.as_str()))
    }
}
impl<T> Input<T> {
    /// Borrow a provided value, preserving omission and null.
    pub fn as_ref(&self) -> Input<&T> {
        match self {
            Self::Missing => Input::Missing,
            Self::Null => Input::Null,
            Self::Value(value) => Input::Value(value),
        }
    }

    /// Borrow the dereferenced value, preserving omission and null.
    ///
    /// For example, both `Input<String>` and `Input<Cow<'_, str>>` yield `Input<&str>`.
    pub fn as_deref(&self) -> Input<&T::Target>
    where
        T: std::ops::Deref,
    {
        self.as_ref().map(std::ops::Deref::deref)
    }

    /// Transform a provided value, preserving omission and null.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Input<U> {
        match self {
            Self::Missing => Input::Missing,
            Self::Null => Input::Null,
            Self::Value(value) => Input::Value(f(value)),
        }
    }

    /// Return the provided value, treating omission and explicit null as `None`.
    ///
    /// Use this when [`Self::Missing`] and [`Self::Null`] have the same meaning.
    /// Use [`Self::as_ref`] first to borrow the value instead of moving it.
    /// Keep the presence distinction for patch fields where omission means
    /// leaving the current value unchanged.
    ///
    /// ```
    /// use gqlift::input::Input;
    ///
    /// let input = Input::Value(String::from("Ada"));
    /// let borrowed = input.as_ref().into_option();
    /// assert_eq!(borrowed.map(String::as_str), Some("Ada"));
    /// let owned = input.into_option();
    /// assert_eq!(owned.as_deref(), Some("Ada"));
    /// ```
    pub fn into_option(self) -> Option<T> {
        match self {
            Self::Missing | Self::Null => None,
            Self::Value(value) => Some(value),
        }
    }

    /// Convert an optional patch value, rejecting explicit null.
    ///
    /// Returns `Ok(None)` for omission and `Ok(Some(value))` for a provided value.
    /// Use [`Self::as_ref`] first to borrow the value instead of moving it.
    ///
    /// # Errors
    /// Returns the error from `on_null` for [`Self::Null`]. The closure is called
    /// only for null.
    pub fn reject_null<E>(self, on_null: impl FnOnce() -> E) -> Result<Option<T>, E> {
        match self {
            Self::Missing => Ok(None),
            Self::Null => Err(on_null()),
            Self::Value(value) => Ok(Some(value)),
        }
    }
}
