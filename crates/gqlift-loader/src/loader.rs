//! Public loader operations and cache epoch management.

use std::{
    borrow::{Borrow, Cow},
    future::poll_fn,
    hash::Hash,
    sync::{Mutex, PoisonError},
};

use crate::{
    LoadResult, Loaded, Source,
    cache::{FastMap, PendingKeys, State},
    request::Request,
};

/// Selects the borrowed lookup type `Q` for a loader with cache key `K`.
///
/// Ordinary keys use their own type. A borrowed `Cow` can also look up its
/// contents directly, such as a `Cow<str>` ID in a `String` cache.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a lookup key for a loader keyed by `{K}`",
    note = "for String keys, pass &str, &String, or &Cow<str>"
)]
pub trait KeyRef<K, Q: ?Sized>: Borrow<Q> {}

impl<K: Borrow<Q>, Q: ?Sized> KeyRef<K, Q> for Q {}
impl<Q: ToOwned + ?Sized> KeyRef<Q::Owned, Q> for Cow<'_, Q> {}

/// A request-local memoizing loader. The application owns its source and lifetime.
/// Invalid serving returns [`LoadError::Misuse`](crate::LoadError::Misuse) until [`Self::reset`] begins a new epoch.
pub struct Loader<S: Source> {
    /// The backend used by this cache.
    pub source: S,
    // Recover poisoned guards to avoid secondary panics. Queue/cache updates can
    // leave orphaned pending keys or generation gaps after a key operation panics:
    // publication skips absent entries, and generations need only be increasing.
    // In-flight batches have a DropGuard to requeue keys and clear the cutoff.
    // Recovery does not suppress further panics from user key implementations.
    pub(crate) state: Mutex<State<S::Key, S::Value, S::Error>>,
}

impl<S: Source + Default> Default for Loader<S> {
    fn default() -> Self {
        Self::new(S::default())
    }
}

impl<S: Source<Context = ()>> Loader<S> {
    /// Use a source with [`Source::Context`] set to `()` in a request-driven loader set.
    ///
    /// The loader passes `&()` to [`Source::fetch`] for every batch. Declare the
    /// field as [`MappedLoader<S, Request>`](crate::MappedLoader) so Rust can infer
    /// the request type. If the driver also uses `()`, use [`Self::new`] directly.
    ///
    /// ```
    /// use gqlift_loader::{Loader, MappedLoader, Source};
    ///
    /// struct Request { tenant: u64 }
    ///
    /// fn countries<S: Source<Context = ()>>(source: S) -> MappedLoader<S, Request> {
    ///     Loader::without_context(source)
    /// }
    /// ```
    pub fn without_context<Request: Sync>(source: S) -> crate::MappedLoader<S, Request> {
        crate::MapContext::new(Self::new(source), |_| &())
    }
}

impl<S: Source> Loader<S> {
    /// Create an empty loader owning its backend.
    pub fn new(source: S) -> Self {
        Self {
            source,
            state: Mutex::new(State {
                entries: FastMap::default(),
                retired: FastMap::default(),
                pending: PendingKeys::new(),
                last_generation: 0,
                last_waiter: 0,
                flushing_through: None,
                ever_bound: false,
                failure: None,
                driver: None,
                may_have_waiters: false,
            }),
        }
    }

    /// End the cache epoch while retaining table capacity. The exclusive borrow
    /// requires all driver borrows to end first. Loaded handles may keep batches.
    ///
    /// # Panics
    /// Panics if a batch is still being fetched.
    pub fn reset(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        assert!(state.flushing_through.is_none());
        state.entries.clear();
        state.retired.clear();
        state.pending.clear();
        state.last_generation = 0;
        state.last_waiter = 0;
        state.ever_bound = false;
        state.failure = None;
        state.driver = None;
        state.may_have_waiters = false;
    }

    /// Remove a key from the cache used by subsequent loads.
    /// Previously polled loads keep their entry generation and receive its result,
    /// including when a backend batch is still running. Later loads use a fresh
    /// generation; an older batch cannot overwrite it. Returns whether a key was
    /// present. Retired generations are released when their last load finishes or
    /// is dropped; previously returned loaded handles retain their own batch.
    /// Unread queued keys are removed unless an older generation needs an outcome.
    ///
    /// The key may be a borrowed form of [`Source::Key`], such as `str` for `String`.
    pub fn invalidate<Q: Eq + Hash + ?Sized>(&self, key: &(impl KeyRef<S::Key, Q> + ?Sized)) -> bool
    where
        S::Key: Borrow<Q>,
    {
        let key: &Q = key.borrow();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((key, entry)) = state.entries.remove_entry(key) {
            // remove_entry returns an owned key; explicit S::Key lookups below
            // prevent inference from selecting the borrowed Q for retired entries.
            if entry.readers == 0 {
                let pending = state.discard_unused_pending::<S::Key>(&key, &entry);
                drop(state);
                drop((key, entry, pending));
                return true;
            }
            if entry.result.is_none() && !state.pending.is_empty() {
                state.pending.index();
            }
            if let Some(versions) = state.retired.get_mut::<S::Key>(&key) {
                versions.insert(entry.generation, entry);
                drop(state);
                drop(key);
            } else {
                let mut versions = FastMap::default();
                versions.insert(entry.generation, entry);
                state.retired.insert(key, versions);
            }
            true
        } else {
            false
        }
    }

    /// Await a cached or coalesced outcome from the active operation driver.
    /// The returned load future binds to the driver active when it first waits.
    /// If that driver ends before publishing its outcome, the load returns
    /// [`LoadError::Cancelled`](crate::LoadError::Cancelled), even if a later driver serves the same key.
    /// An outcome published by its driver remains readable after that driver ends,
    /// even if the load future has not yet been polled to completion. A new load
    /// can read a cached outcome without an active driver.
    ///
    /// # Panics
    /// Panics if the generation or waiter counter overflows within a cache epoch.
    ///
    /// # Errors
    /// Returns [`LoadError::Backend`](crate::LoadError::Backend) for a source error, [`LoadError::MissingRecord`](crate::LoadError::MissingRecord)
    /// for an omitted key, [`LoadError::Cancelled`](crate::LoadError::Cancelled) after driver cancellation, or
    /// [`LoadError::Misuse`](crate::LoadError::Misuse) if no driver has bound or serving is invalid.
    pub async fn load(&self, key: S::Key) -> LoadResult<Loaded<S::Value>, S::Error> {
        self.load_ref(&key).await
    }

    /// Load owned keys concurrently and return one handle per key in input order.
    ///
    /// Repeated keys share a cached outcome. Empty input returns an empty vector.
    /// Use [`Self::load_many_ref`] to borrow keys or [`crate::rows`] on individual
    /// loads to handle each outcome separately.
    ///
    /// # Errors
    /// Waits for every load and returns the first [`Self::load`] error in input order.
    pub async fn load_many(
        &self,
        keys: impl IntoIterator<Item = S::Key>,
    ) -> LoadResult<Vec<Loaded<S::Value>>, S::Error> {
        crate::try_rows(keys.into_iter().map(|key| self.load(key))).await
    }

    /// Load borrowed keys concurrently with the ordering and cache behavior of
    /// [`Self::load_many`]. Each key follows the lookup rules of [`Self::load_ref`].
    ///
    /// For a `String` cache, pass a slice of strings, a slice of `Cow<str>` IDs,
    /// or an iterator that yields `&str`. Keep the keys alive until the call completes.
    ///
    /// # Errors
    /// Waits for every load and returns the first [`Self::load_ref`] error in input order.
    pub async fn load_many_ref<'a, K, Q>(
        &self,
        keys: impl IntoIterator<Item = &'a K>,
    ) -> LoadResult<Vec<Loaded<S::Value>>, S::Error>
    where
        K: KeyRef<S::Key, Q> + Sync + ?Sized + 'a,
        S::Key: Borrow<Q>,
        Q: Eq + Hash + ToOwned<Owned = S::Key> + Sync + ?Sized,
    {
        crate::try_rows(keys.into_iter().map(|key| self.load_ref(key))).await
    }

    /// Await an outcome using a borrowed key, such as `&str` or `&Cow<str>` for a `String` key.
    /// Keys are copied into owned form only when a new demand must be queued;
    /// cached outcomes and loads joining pending demands need no owned key copy.
    /// The borrowed key must remain available until the load future ends.
    ///
    /// The source key must implement `Borrow<Q>`, and `Q` must implement `Eq + Hash`
    /// and `ToOwned<Owned = S::Key>`. The `Q: Sync` bound keeps the load future `Send`.
    ///
    /// Driver binding and cancellation follow [`Self::load`].
    ///
    /// # Panics
    /// Panics if the generation or waiter counter overflows within a cache epoch.
    ///
    /// # Errors
    /// Returns the same backend and lifecycle errors as [`Self::load`].
    pub async fn load_ref<Q>(
        &self,
        key: &(impl KeyRef<S::Key, Q> + Sync + ?Sized),
    ) -> LoadResult<Loaded<S::Value>, S::Error>
    where
        S::Key: Borrow<Q>,
        Q: Eq + Hash + ToOwned<Owned = S::Key> + Sync + ?Sized,
    {
        let key: &Q = key.borrow();
        let mut request = Request::new(&self.state, key);
        poll_fn(|cx| request.poll_load(cx)).await
    }

    /// Invalidate a borrowed key and await its fresh outcome.
    /// Invalidation happens when this future is first polled. Existing loaded
    /// handles and pending loads retain their previous generation, as with
    /// [`Self::invalidate`]. Borrowed keys, driver binding, and cancellation
    /// follow [`Self::load_ref`].
    ///
    /// # Panics
    /// Panics if the generation or waiter counter overflows within a cache epoch.
    ///
    /// # Errors
    /// Returns the same backend and lifecycle errors as [`Self::load`].
    pub async fn reload_ref<Q>(
        &self,
        key: &(impl KeyRef<S::Key, Q> + Sync + ?Sized),
    ) -> LoadResult<Loaded<S::Value>, S::Error>
    where
        S::Key: Borrow<Q>,
        Q: Eq + Hash + ToOwned<Owned = S::Key> + Sync + ?Sized,
    {
        let key: &Q = key.borrow();
        self.invalidate(key);
        self.load_ref(key).await
    }

    /// Whether any keys await the next backend batch.
    pub fn has_pending(&self) -> bool {
        !self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending
            .is_empty()
    }
}
