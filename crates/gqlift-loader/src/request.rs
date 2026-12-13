//! Load future bindings, cache reads, and cancellation.

use std::{
    borrow::Borrow,
    collections::HashMap,
    hash::Hash,
    num::NonZeroUsize,
    sync::{Mutex, PoisonError},
    task::{Context, Poll},
};

use crate::{
    LoadError, LoadResult, Loaded,
    cache::{Entry, State},
    driver::DriverId,
    error::no_driver_error,
    waiters::WaiterRegistration,
};

#[derive(Clone, Copy)]
struct RequestBinding {
    driver_id: DriverId,
    generation: NonZeroUsize,
}

// Direct load futures store no waker, so entry lifetime follows load futures rather
// than the waiter list. Cancellation releases the same reader as normal completion.
pub(crate) struct Request<'a, K, V, E, Q: ?Sized>
where
    K: Clone + Eq + Hash + Borrow<Q>,
    Q: Eq + Hash + ToOwned<Owned = K>,
{
    state: &'a Mutex<State<K, V, E>>,
    key: &'a Q,
    binding: Option<RequestBinding>,
    waiter: Option<WaiterRegistration>,
}

impl<'a, K, V, E, Q: ?Sized> Request<'a, K, V, E, Q>
where
    K: Clone + Eq + Hash + Borrow<Q>,
    Q: Eq + Hash + ToOwned<Owned = K>,
{
    pub(crate) fn new(state: &'a Mutex<State<K, V, E>>, key: &'a Q) -> Self {
        Self {
            state,
            key,
            binding: None,
            waiter: None,
        }
    }

    fn read_published(&mut self, entry: &mut Entry<V, E>) -> Option<LoadResult<Loaded<V>, E>> {
        let published = entry.result.as_ref()?;
        // Publication, rather than the current driver, decides whether
        // a bound load completed before its own driver ended.
        let result = if self
            .binding
            .is_none_or(|binding| binding.driver_id == published.driver_id)
        {
            published.result.clone()
        } else {
            Err(LoadError::Cancelled)
        };
        if self.binding.take().is_some() {
            self.waiter = None; // Publication has drained the registration.
            entry.readers -= 1;
        }
        Some(result)
    }

    pub(crate) fn poll_load(&mut self, cx: &mut Context<'_>) -> Poll<LoadResult<Loaded<V>, E>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let active_driver = state.driver.as_ref().map(|driver| driver.id);
        let ever_bound = state.ever_bound;
        if let Some(error) = &state.failure {
            return Poll::Ready(Err(error.clone()));
        }
        let State {
            entries,
            retired,
            pending,
            last_generation,
            last_waiter,
            driver,
            may_have_waiters,
            ..
        } = &mut *state;
        let previous = self
            .binding
            .and_then(|binding| retired.get_mut(self.key)?.get_mut(&binding.generation));
        let is_retired = previous.is_some();
        // Existing entries use borrowed lookups. Own keys only on an active-driver
        // miss, so cache hits and lifecycle errors cannot drop a duplicate key.
        let (entry, new_entry) = if let Some(entry) = previous {
            (entry, false)
        } else if let Some(binding) = self.binding {
            let Some(entry) = entries
                .get_mut(self.key)
                .filter(|entry| entry.generation == binding.generation)
            else {
                // Defensive: live bindings always retain a current or retired entry.
                debug_assert!(false, "a live load binding must retain its cache entry");
                return Poll::Ready(Err(LoadError::Cancelled));
            };
            (entry, false)
        } else if let Some(entry) = entries.get_mut(self.key) {
            (entry, false)
        } else {
            if active_driver.is_none() {
                return Poll::Ready(Err(no_driver_error(ever_bound)));
            }
            pending.enqueue(self.key);
            *last_generation += 1;
            (
                entries.entry(self.key.to_owned()).or_insert_with(|| Entry {
                    generation: NonZeroUsize::new(*last_generation)
                        .expect("nonzero loader generation"),
                    result: None,
                    readers: 0,
                    waiters: HashMap::new(),
                }),
                true,
            )
        };
        if let Some(result) = self.read_published(entry) {
            let removed = if is_retired && entry.readers == 0 {
                let generation = entry.generation;
                state.prune(self.key, generation)
            } else {
                None
            };
            drop(state);
            drop(removed);
            return Poll::Ready(result);
        }
        if let Some(binding) = self.binding
            && active_driver != Some(binding.driver_id)
        {
            return Poll::Ready(Err(LoadError::Cancelled));
        }
        let Some(active_driver) = active_driver else {
            return Poll::Ready(Err(no_driver_error(ever_bound)));
        };
        if self.binding.is_none() {
            entry.readers += 1;
            self.binding = Some(RequestBinding {
                driver_id: active_driver,
                generation: entry.generation,
            });
        }
        let driver = driver
            .as_mut()
            .expect("an active driver owns pending loads");
        let foreign = !cx.waker().will_wake(&driver.waker);
        let previous =
            entry.register_waiter(&mut self.waiter, foreign.then(|| cx.waker()), last_waiter);
        if foreign {
            *may_have_waiters = true;
        }
        let work_waker = if new_entry {
            driver
                .serving_waker
                .take()
                .or_else(|| foreign.then(|| driver.waker.clone()))
        } else {
            None
        };
        drop(state);
        drop(previous);
        // Mark a serving child ready in its combinator. Without a separate
        // serving waker, only foreign consumers need to wake the driver.
        if let Some(waker) = work_waker {
            waker.wake();
        }
        Poll::Pending
    }
}

impl<K, V, E, Q: ?Sized> Drop for Request<'_, K, V, E, Q>
where
    K: Clone + Eq + Hash + Borrow<Q>,
    Q: Eq + Hash + ToOwned<Owned = K>,
{
    fn drop(&mut self) {
        if let Some(binding) = self.binding {
            let removed = {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                let waiter = state.remove_waiter(self.key, binding.generation, self.waiter);
                let retired = state.release(self.key, binding.generation);
                let pending = retired
                    .as_ref()
                    .map(|(entry, _)| state.discard_unused_pending(self.key, entry));
                (waiter, retired, pending)
            };
            drop(removed);
        }
    }
}
