//! Source contracts and composition of loader sets.

use std::{
    future::Future,
    hash::Hash,
    ops::{Deref, DerefMut},
    pin::pin,
};

use futures_util::future::select;

use crate::Progress;

/// Raw backend outcomes. Returned order may differ from demand order.
/// Both the batch and individual rows may fail with the application's error.
pub type SourceRows<K, V, E> = Result<Vec<(K, Result<V, E>)>, E>;

/// An application backend serving a batch of keys independently of other loaders.
pub trait Source: Sync {
    /// Request data passed when fetching; keep result-affecting data fixed per epoch.
    type Context: Sync;
    /// The application-owned cache identity.
    type Key: Clone + Eq + Hash + Send + Sync;
    /// The backend's retained row type.
    type Value: Send + Sync;
    /// Application backend failure. It need not implement Clone or Error.
    type Error: Send + Sync;

    /// Fetch queued keys. Missing returned keys become [`LoadError::MissingRecord`](crate::LoadError::MissingRecord) failures.
    /// Unrequested keys are discarded; for duplicate keys, the last outcome wins.
    ///
    /// Backend implementations must not await loads served by this driver.
    fn fetch(
        &self,
        context: &Self::Context,
        keys: &[Self::Key],
    ) -> impl Future<Output = SourceRows<Self::Key, Self::Value, Self::Error>> + Send;
}

/// The application chooses its loader set. Serving is the engine's only
/// requirement; source types, key types, and cache policy stay with the app.
///
/// Custom combinators must initially poll each child's serving future to bind
/// it to the driver. After that, they can rely on normal wakeups, including
/// when using [`futures_util::stream::FuturesUnordered`]. A [`Loader`](crate::Loader) registers
/// its serving waker so newly queued keys notify its combinator. Each loader
/// instance must appear only once, including through references or [`MapContext`].
/// Propagate unexpected child completion immediately so the driver detects it.
pub trait Serve<C: Sync>: Sync {
    /// Serve indefinitely until dropped by the driver. Publish progress after
    /// making outcomes available; implementations must not complete normally.
    fn serve(&self, context: &C, progress: &Progress) -> impl Future<Output = ()> + Send;
}

/// Declare a named loader set with an automatically implemented [`Serve`].
///
/// Fields hold serving types such as [`Loader`](crate::Loader), [`MapContext`], references, or
/// other loader sets. Construct the struct normally, then pass it to [`drive`](crate::drive).
/// All fields serve concurrently using the existing pair implementation.
///
/// The declaration accepts struct and field attributes, visibility, and optional
/// lifetime parameters for borrowed sources. Field types must serve the same
/// driver context; use [`MapContext`] when sources need different contexts.
///
/// Only structs with named fields and optional lifetime parameters are supported.
/// Type parameters, const generics, `where` clauses, and tuple structs are not
/// supported. Conditional attributes (`cfg` and `cfg_attr`) on the struct or its
/// fields are also unsupported: attributes are copied to the struct declaration,
/// while the generated serving implementation always includes every field. Put
/// `#[cfg(...)]` on the entire macro invocation to conditionally declare a set.
///
/// ```
/// use gqlift_loader::{Loader, Source, loaders};
///
/// # struct Users;
/// # impl Source for Users {
/// #     type Context = ();
/// #     type Key = u64;
/// #     type Value = u64;
/// #     type Error = std::io::Error;
/// #     async fn fetch(&self, _: &(), keys: &[u64])
/// #         -> gqlift_loader::SourceRows<u64, u64, Self::Error>
/// #     { Ok(keys.iter().map(|&key| (key, Ok(key))).collect()) }
/// # }
/// loaders! {
///     /// Request-local reads.
///     struct Loaders {
///         users: Loader<Users>,
///         other_users: Loader<Users>,
///     }
/// }
///
/// # async fn example() -> Result<(), gqlift_loader::LoadError<std::io::Error>> {
/// let loaders = Loaders {
///     users: Loader::new(Users),
///     other_users: Loader::new(Users),
/// };
/// let user = gqlift_loader::drive(loaders.users.load(1), &loaders, &()).await?;
/// assert_eq!(*user, 1);
/// # Ok(())
/// # }
/// ```
#[macro_export]
macro_rules! loaders {
    (
        $(#[$attr:meta])*
        $vis:vis struct $name:ident $(<$($lifetime:lifetime),+ $(,)?>)? {
            $($(#[$field_attr:meta])* $field_vis:vis $field:ident: $ty:ty),* $(,)?
        }
    ) => {
        $(#[$attr])*
        $vis struct $name $(<$($lifetime),+>)? {
            $($(#[$field_attr])* $field_vis $field: $ty),*
        }

        impl<$($($lifetime,)+)? __GqliftContext: ::core::marker::Sync>
            $crate::Serve<__GqliftContext> for $name $(<$($lifetime),+>)?
        where
            $($ty: $crate::Serve<__GqliftContext>,)*
        {
            fn serve(
                &self,
                context: &__GqliftContext,
                progress: &$crate::Progress,
            ) -> impl ::core::future::Future<Output = ()> + ::core::marker::Send {
                // Keep the serving future generic over the composed set so
                // Send checking preserves any lifetimes in concrete field types.
                async fn serve_fields<C, L>(fields: L, context: &C, progress: &$crate::Progress)
                where
                    C: ::core::marker::Sync,
                    L: $crate::Serve<C> + ::core::marker::Send,
                {
                    $crate::Serve::serve(&fields, context, progress).await;
                }
                serve_fields($crate::loaders!(@refs self; $($field),*), context, progress)
            }
        }
    };
    (@refs $this:ident;) => { () };
    (@refs $this:ident; $field:ident) => { &$this.$field };
    (@refs $this:ident; $field:ident, $($rest:ident),+) => {
        (&$this.$field, $crate::loaders!(@refs $this; $($rest),+))
    };
}

/// A loader or loader set served with a borrowed part of the driver's context.
///
/// Use explicit projections to compose sources with different context types, or
/// to select different fields of the same type. The adapter owns `L`, which may
/// itself be a reference, and dereferences to it for access to loader methods.
/// It adds no cache or driver: serving delegates to the wrapped loader set.
pub struct MapContext<L, C, T> {
    inner: L,
    project: fn(&C) -> &T,
}

impl<L, C, T> MapContext<L, C, T> {
    /// Wrap a loader set with a projection from the driver's context to its context.
    ///
    /// Takes a function pointer or noncapturing closure. Captured closures are not
    /// accepted; keep state needed by the projection in the driver's context.
    /// The projection is called once when serving starts and must select context
    /// whose result-affecting data stays fixed for the wrapped loaders' cache
    /// epoch. It does not change the epoch or invalidate cached outcomes.
    #[must_use]
    pub fn new(inner: L, project: fn(&C) -> &T) -> Self {
        Self { inner, project }
    }
}

impl<L, C, T> Deref for MapContext<L, C, T> {
    type Target = L;

    fn deref(&self) -> &L {
        &self.inner
    }
}

impl<L, C, T> DerefMut for MapContext<L, C, T> {
    fn deref_mut(&mut self) -> &mut L {
        &mut self.inner
    }
}

impl<C: Sync, T: Sync, L: Serve<T>> Serve<C> for MapContext<L, C, T> {
    async fn serve(&self, context: &C, progress: &Progress) {
        self.inner.serve((self.project)(context), progress).await;
    }
}

impl<C: Sync> Serve<C> for () {
    async fn serve(&self, _context: &C, _progress: &Progress) {
        std::future::pending::<()>().await;
    }
}

impl<C: Sync, T: Serve<C>> Serve<C> for &T {
    async fn serve(&self, context: &C, progress: &Progress) {
        T::serve(self, context, progress).await;
    }
}

impl<C: Sync, L: Serve<C>, R: Serve<C>> Serve<C> for (L, R) {
    async fn serve(&self, context: &C, progress: &Progress) {
        // Propagate either child's unexpected completion to the driver.
        // Waiting for both would hide it behind a healthy, pending sibling.
        let left = pin!(self.0.serve(context, progress));
        let right = pin!(self.1.serve(context, progress));
        select(left, right).await;
    }
}
