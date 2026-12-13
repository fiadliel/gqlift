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
    /// Data needed by this source. Keep result-affecting data fixed per cache epoch.
    ///
    /// If this source needs no request data, set `Context = ()` and construct
    /// it with [`crate::Loader::without_context`] for a non-unit request.
    /// When the application request contains this context, use [`Serve::map_context`]
    /// to borrow it. Only the projection depends on the surrounding request type.
    ///
    /// ```
    /// use gqlift_loader::{Loader, MappedLoader, Serve, Source};
    ///
    /// struct Tenant(u64);
    /// struct Request { tenant: Tenant }
    ///
    /// fn users<S: Source<Context = Tenant>>(source: S) -> MappedLoader<S, Request> {
    ///     Loader::new(source).map_context(|request: &Request| &request.tenant)
    /// }
    /// ```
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
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot serve loader requests with context `{C}`",
    note = "each loader must serve the driver's context. Use Serve::map_context to project a different source context"
)]
pub trait Serve<C: Sync>: Sync {
    /// Serve this loader or set with a borrowed part of a larger request.
    ///
    /// The projection runs once when serving starts. Use `(&loader).map_context(...)`
    /// to keep ownership of the original loader. Mapping preserves cache entries,
    /// so the projected data must stay consistent throughout the cache epoch.
    /// See [`MappedLoader`] for naming an owned, mapped loader.
    ///
    /// ```
    /// use gqlift_loader::{Serve, drive};
    /// struct Request { reads: () }
    /// let set = ((), ()).map_context(|request: &Request| &request.reads);
    /// let request = Request { reads: () };
    /// assert_eq!(futures::executor::block_on(drive(async { 7 }, &set, &request)), 7);
    /// ```
    #[must_use]
    fn map_context<Request: Sync>(self, project: fn(&Request) -> &C) -> MapContext<Self, Request, C>
    where
        Self: Sized,
    {
        MapContext::new(self, project)
    }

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
/// Use normal named struct syntax, including generics, `where` clauses,
/// visibility, and conditional attributes. Only enabled fields participate.
/// Each must serve the same driver context. Use [`MapContext`] to adapt it.
/// Derive `Default` when every field has a default constructor.
///
/// ```compile_fail
/// gqlift_loader::loaders! { struct Unsupported(()); }
/// ```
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
    ($item:item) => {
        #[derive($crate::__LoaderSet)]
        #[gqlift_loader($crate)]
        $item
    };
    ($($other:tt)*) => {
        compile_error!("loaders! expects one struct with named fields");
    };
}

// Keep the composed set generic so Send checking preserves borrowed sources.
#[doc(hidden)]
pub async fn __serve_fields<C: Sync, L: Serve<C> + Send>(
    fields: L,
    context: &C,
    progress: &Progress,
) {
    fields.serve(context, progress).await;
}

/// A loader that accepts the driver's `Request` and supplies [`Source::Context`] to its source.
///
/// If the source needs part of the request, use [`Serve::map_context`] to
/// borrow it. If the source uses `()`, use [`crate::Loader::without_context`].
/// To adapt a borrowed loader or a whole loader set, use [`MapContext`].
pub type MappedLoader<S, Request> = MapContext<crate::Loader<S>, Request, <S as Source>::Context>;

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

impl<C: Sync, T: Sync, L: Serve<T>> MapContext<L, C, T> {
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
