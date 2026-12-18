//! Borrow model members for generated and handwritten resolvers.

use std::{
    borrow::{Borrow, Cow},
    marker::PhantomData,
    ops::Deref,
};

use super::{Custom, List, Nullable, Text};

/// A member conversion selected by its GraphQL shape and conversion mode.
pub trait Project<'a, Rule, Mode> {
    /// The resolver's borrowed or copied output value.
    type Value;
    /// Convert a borrowed model member without taking ownership of it.
    fn project(&'a self) -> Self::Value;
}

/// Recover the rule that `fields!` normally gets from the schema.
/// Custom scalar codecs cannot be inferred from their Rust value type.
pub trait Target {
    /// Projection rule for this resolver result.
    type Rule;
}

impl Target for i32 {
    type Rule = CopyValue<Self>;
}
impl Target for f64 {
    type Rule = CopyValue<Self>;
}
impl Target for bool {
    type Rule = CopyValue<Self>;
}
impl Target for Cow<'_, str> {
    type Rule = Text;
}
impl<T: Target> Target for Option<T> {
    type Rule = Nullable<T::Rule>;
}
impl<T: Target> Target for Vec<T> {
    type Rule = BorrowedList<T::Rule>;
}

/// Convert a borrowed model member into a resolver's expected output type.
///
/// Supports mapped domain enums, generated enums, built-in scalars, and nested
/// lists and options. Lists allocate a vector at each level. Text borrows from
/// the source. Enum elements can be owned or borrowed, including inside
/// `Option`. A domain enum needs neither `Copy` nor `Clone`.
///
/// List sources must implement [`Borrow<[T]>`](std::borrow::Borrow), as
/// vectors, slices, and arrays do. To return UTF-8 bytes as integers,
/// call `text.as_bytes().to_output()` explicitly.
///
/// The resolver return type or a local type annotation selects the conversion.
/// For a mapped enum list, return `Ok(cx.parent.history.to_output())`.
/// You can return converted enums from a local collection after an `.await`.
/// For text, the source must outlive the returned borrow. To return a local
/// `String`, use [`Cow::Owned`](std::borrow::Cow::Owned).
///
/// For custom scalar codecs, use a direct `fields!` member or call the codec's
/// [`borrow`](crate::scalar::Scalar::borrow) method explicitly.
///
/// ```
/// use gqlift::prelude::*;
///
/// let counts = vec![Some(3_u8), None];
/// let result: Vec<Option<i32>> = counts.to_output();
/// assert_eq!(result, [Some(3), None]);
/// ```
///
/// Use this bound for generic helpers. Leave `Mode` as a type parameter so
/// Rust can infer the conversion from the source and output types.
///
/// ```
/// use gqlift::ToOutput;
///
/// fn counts<'a, T, Mode>(source: &'a T) -> Vec<i32>
/// where
///     T: ToOutput<'a, Vec<i32>, Mode> + ?Sized,
/// {
///     source.to_output()
/// }
///
/// assert_eq!(counts(&[3_u8, 5]), [3, 5]);
/// assert_eq!(counts(&[10_i16, -2]), [10, -2]);
/// ```
#[diagnostic::on_unimplemented(
    message = "cannot convert `{Self}` into `{Output}`",
    label = "check the enum mapping, list shape, and nullability",
    note = "use a slice for a list, or convert the value explicitly in the resolver"
)]
pub trait ToOutput<'a, Output, Mode> {
    /// Convert this value by reference into the expected resolver output.
    #[must_use]
    fn to_output(&'a self) -> Output;
}

#[diagnostic::do_not_recommend]
impl<'a, T: ?Sized, Output: Target, Mode> ToOutput<'a, Output, Mode> for T
where
    T: Project<'a, Output::Rule, Mode, Value = Output>,
{
    fn to_output(&'a self) -> Output {
        self.project()
    }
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

// Delegate references only for copied outputs. Text has its own Deref
// path and custom scalars decide how to borrow their values.
impl<'a, T, V, M> Project<'a, CopyValue<V>, Through<M>> for &T
where
    T: Project<'a, CopyValue<V>, M, Value = V>,
{
    type Value = V;

    fn project(&'a self) -> V {
        <T as Project<'a, CopyValue<V>, M>>::project(*self)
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

/// Lists inferred from a Rust result require a borrowed slice. Unlike
/// `AsRef<[u8]>`, this excludes strings. Schema-directed `fields!` members
/// keep their existing `AsRef` contract.
pub struct BorrowedList<R>(PhantomData<fn() -> R>);

impl<'a, T: ?Sized, E: 'a, R, M> Project<'a, BorrowedList<R>, Each<E, M>> for T
where
    T: Borrow<[E]>,
    E: Project<'a, R, M>,
{
    type Value = Vec<E::Value>;

    fn project(&'a self) -> Self::Value {
        <[E] as Project<'a, List<R>, Each<E, M>>>::project(self.borrow())
    }
}
