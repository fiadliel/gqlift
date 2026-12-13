//! Borrow model members for generated `fields!` implementations.

use std::{borrow::Cow, marker::PhantomData, ops::Deref};

use super::{Custom, List, Nullable, Text};

/// A member conversion selected by its GraphQL shape and conversion mode.
pub trait Project<'a, Rule, Mode> {
    /// The resolver's borrowed or copied output value.
    type Value;
    /// Convert a borrowed model member without taking ownership of it.
    fn project(&'a self) -> Self::Value;
}

/// Copy a scalar or generated enum of this exact type.
pub struct CopyValue<T>(PhantomData<fn() -> T>);
/// Direct scalar conversion.
pub struct Direct;
/// Follow a text member's dereference chain.
pub struct Through<M>(PhantomData<fn() -> M>);
/// Wrap a non-optional member for a nullable field.
pub struct Present<M>(PhantomData<fn() -> M>);
/// Preserve an optional member for a nullable field.
pub struct Optional<M>(PhantomData<fn() -> M>);
/// Convert each borrowed list element.
pub struct Each<E, M>(PhantomData<fn() -> (E, M)>);

impl<'a> Project<'a, Text, Direct> for str {
    type Value = Cow<'a, str>;

    fn project(&'a self) -> Self::Value {
        Cow::Borrowed(self)
    }
}

impl<'a, T: ?Sized + Deref, M> Project<'a, Text, Through<M>> for T
where
    T::Target: Project<'a, Text, M, Value = Cow<'a, str>>,
{
    type Value = Cow<'a, str>;

    fn project(&'a self) -> Self::Value {
        self.deref().project()
    }
}

impl<'a, T: Copy> Project<'a, CopyValue<T>, Direct> for T {
    type Value = T;

    fn project(&'a self) -> Self::Value {
        *self
    }
}

// Only lossless integer conversions to GraphQL Int. Wider types require
// an application-defined range check and error policy.
macro_rules! widen_int {
    ($($ty:ty),*) => {$(
        impl<'a> Project<'a, CopyValue<i32>, Direct> for $ty {
            type Value = i32;
            fn project(&'a self) -> i32 { i32::from(*self) }
        }
    )*};
}
widen_int!(i8, i16, u8, u16);

impl<'a, 'input: 'a, C: crate::scalar::Scalar> Project<'a, Custom<C>, Direct> for C::Value<'input> {
    type Value = C::Value<'a>;

    fn project(&'a self) -> Self::Value {
        C::borrow(self)
    }
}

impl<'a, T: ?Sized, R, M> Project<'a, Nullable<R>, Present<M>> for T
where
    T: Project<'a, R, M>,
{
    type Value = Option<T::Value>;

    fn project(&'a self) -> Self::Value {
        Some(<Self as Project<'a, R, M>>::project(self))
    }
}

impl<'a, T, R, M> Project<'a, Nullable<R>, Optional<M>> for Option<T>
where
    T: Project<'a, R, M>,
{
    type Value = Option<T::Value>;

    fn project(&'a self) -> Self::Value {
        self.as_ref().map(T::project)
    }
}

impl<'a, T: ?Sized, E: 'a, R, M> Project<'a, List<R>, Each<E, M>> for T
where
    T: AsRef<[E]>,
    E: Project<'a, R, M>,
{
    type Value = Vec<E::Value>;

    fn project(&'a self) -> Self::Value {
        self.as_ref().iter().map(E::project).collect()
    }
}
