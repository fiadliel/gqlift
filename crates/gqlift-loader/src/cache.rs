//! Cache generations, pending keys, and driver bindings.

use std::{borrow::Borrow, collections::HashMap, hash::Hash, num::NonZeroUsize, task::Waker};

use crate::{
    LoadError, LoadResult, Loaded,
    driver::DriverId,
    waiters::{Waiter, WaiterRegistration, WakerKey},
};

pub(crate) struct PublishedResult<V, E> {
    pub(crate) driver_id: DriverId,
    pub(crate) result: LoadResult<Loaded<V>, E>,
}

pub(crate) struct Entry<V, E> {
    pub(crate) generation: NonZeroUsize,
    pub(crate) result: Option<PublishedResult<V, E>>,
    pub(crate) readers: usize,
    // Requests sharing a foreign-task waker share a registration. Cancellation
    // and waker changes release it; publication and teardown drain the table.
    pub(crate) waiters: HashMap<WakerKey, Waiter>,
}

pub(crate) struct PendingKeys<K> {
    keys: Vec<K>,
    pub(crate) indexed: Option<IndexedKeys<K>>,
}

pub(crate) struct IndexedKeys<K> {
    pub(crate) slots: Vec<Option<K>>,
    queued: HashMap<K, usize>,
}

impl<K: Clone + Eq + Hash> PendingKeys<K> {
    pub(crate) fn new() -> Self {
        Self {
            keys: Vec::new(),
            indexed: None,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.indexed
            .as_ref()
            .map_or(self.keys.is_empty(), |indexed| indexed.queued.is_empty())
    }

    pub(crate) fn enqueue<Q>(&mut self, key: &Q)
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ToOwned<Owned = K> + ?Sized,
    {
        if let Some(indexed) = &mut self.indexed {
            if indexed.queued.contains_key(key) {
                return;
            }
            let owned = key.to_owned();
            indexed.queued.insert(owned.clone(), indexed.slots.len());
            indexed.slots.push(Some(owned));
        } else {
            self.keys.push(key.to_owned());
        }
    }

    // New entries have unique keys until invalidation allows a key to be queued
    // again. Build the index only for invalidation or batch cancellation.
    pub(crate) fn index(&mut self) {
        if self.indexed.is_none() {
            let queued = self
                .keys
                .iter()
                .enumerate()
                .map(|(slot, key)| (key.clone(), slot))
                .collect();
            self.indexed = Some(IndexedKeys {
                slots: std::mem::take(&mut self.keys)
                    .into_iter()
                    .map(Some)
                    .collect(),
                queued,
            });
        }
    }

    // Preserve the order of other demands and return stored keys for destruction
    // after unlocking. Vacant slots make bulk invalidation linear overall.
    pub(crate) fn remove<Q: Eq + Hash + ?Sized>(&mut self, key: &Q) -> (Option<K>, Option<K>)
    where
        K: Borrow<Q>,
    {
        self.index();
        let indexed = self.indexed.as_mut().expect("indexed pending keys");
        if let Some((queued, slot)) = indexed.queued.remove_entry(key) {
            (indexed.slots[slot].take(), Some(queued))
        } else {
            (None, None)
        }
    }

    pub(crate) fn take(&mut self) -> (Vec<K>, HashMap<K, usize>) {
        if let Some(indexed) = self.indexed.take() {
            (
                indexed.slots.into_iter().flatten().collect(),
                indexed.queued,
            )
        } else {
            (std::mem::take(&mut self.keys), HashMap::new())
        }
    }

    pub(crate) fn requeue_if(&mut self, keys: &[K], keep: impl Fn(&K) -> bool) {
        for key in keys {
            if keep(key) {
                self.index();
                self.enqueue(key);
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.keys.clear();
        self.indexed = None;
    }
}

pub(crate) struct Driver {
    pub(crate) id: DriverId,
    pub(crate) waker: Waker,
    // Only needed when a combinator gives serving its own task/queue waker.
    // Direct serving is polled after each pending operation poll by the driver.
    pub(crate) serving_waker: Option<Waker>,
}

pub(crate) struct State<K, V, E> {
    pub(crate) entries: HashMap<K, Entry<V, E>>,
    // Allocated only when invalidation overlaps a polled load future.
    pub(crate) retired: HashMap<K, HashMap<NonZeroUsize, Entry<V, E>>>,
    pub(crate) pending: PendingKeys<K>,
    pub(crate) last_generation: usize,
    pub(crate) last_waiter: usize,
    // Every unpublished generation through this cutoff is in the current fetch.
    pub(crate) flushing_through: Option<usize>,
    // Retained after unbinding so late loads observe cancellation, not misuse.
    pub(crate) ever_bound: bool,
    pub(crate) failure: Option<LoadError<E>>,
    pub(crate) driver: Option<Driver>,
    // Removing registrations may leave this conservative flag set. Ordinary
    // driver-waker loads never require a cache scan.
    pub(crate) may_have_waiters: bool,
}

impl<K: Clone + Eq + Hash, V, E> State<K, V, E> {
    // Called after removing a generation. Only a current entry or
    // a retired reader outside the active fetch can still need the queued key.
    // Return both owned keys for destruction after releasing the state lock.
    pub(crate) fn discard_unused_pending<Q: Eq + Hash + ?Sized>(
        &mut self,
        key: &Q,
        removed: &Entry<V, E>,
    ) -> (Option<K>, Option<K>)
    where
        K: Borrow<Q>,
    {
        let cutoff = self.flushing_through.unwrap_or(0);
        if self.pending.is_empty()
            || removed.result.is_some()
            || removed.generation.get() <= cutoff
            || self.entries.contains_key(key)
            || self.retired.get(key).is_some_and(|versions| {
                versions
                    .values()
                    .any(|entry| entry.result.is_none() && entry.generation.get() > cutoff)
            })
        {
            return (None, None);
        }
        self.pending.remove(key)
    }

    pub(crate) fn requeue_unpublished(&mut self, keys: &[K]) {
        let Self {
            entries,
            retired,
            pending,
            ..
        } = self;
        pending.requeue_if(keys, |key| {
            entries.get(key).is_some_and(|entry| entry.result.is_none())
                || retired
                    .get(key)
                    .is_some_and(|versions| versions.values().any(|entry| entry.result.is_none()))
        });
    }

    pub(crate) fn fail(&mut self, message: &'static str) -> Vec<Waker> {
        self.failure = Some(LoadError::Misuse(message));
        let mut waiters = self.take_waiters();
        waiters.extend(
            self.driver
                .as_mut()
                .and_then(|driver| driver.serving_waker.take()),
        );
        waiters.extend(self.driver.as_ref().map(|driver| driver.waker.clone()));
        waiters
    }

    pub(crate) fn take_waiters(&mut self) -> Vec<Waker> {
        if !std::mem::take(&mut self.may_have_waiters) {
            return Vec::new();
        }
        self.entries
            .values_mut()
            .chain(
                self.retired
                    .values_mut()
                    .flat_map(|versions| versions.values_mut()),
            )
            .flat_map(|entry| std::mem::take(&mut entry.waiters))
            .map(|(_, waiter)| waiter.waker)
            .collect()
    }

    pub(crate) fn remove_waiter<Q: Eq + Hash + ?Sized>(
        &mut self,
        key: &Q,
        generation: NonZeroUsize,
        registration: Option<WaiterRegistration>,
    ) -> Option<Waker>
    where
        K: Borrow<Q>,
    {
        let registration = registration?;
        let entry = self
            .entries
            .get_mut(key)
            .filter(|entry| entry.generation == generation)
            .or_else(|| self.retired.get_mut(key)?.get_mut(&generation))?;
        entry.remove_waiter(Some(registration))
    }

    // Return application-owned data so callers can drop it after unlocking.
    pub(crate) fn prune<Q: Eq + Hash + ?Sized>(
        &mut self,
        key: &Q,
        generation: NonZeroUsize,
    ) -> Option<(Entry<V, E>, Option<K>)>
    where
        K: Borrow<Q>,
    {
        let versions = self.retired.get_mut(key)?;
        if versions.get(&generation)?.readers != 0 {
            return None;
        }
        let entry = versions.remove(&generation)?;
        let key = if versions.is_empty() {
            self.retired.remove_entry(key).map(|(key, _)| key)
        } else {
            None
        };
        Some((entry, key))
    }

    pub(crate) fn release<Q: Eq + Hash + ?Sized>(
        &mut self,
        key: &Q,
        generation: NonZeroUsize,
    ) -> Option<(Entry<V, E>, Option<K>)>
    where
        K: Borrow<Q>,
    {
        if let Some(entry) = self
            .entries
            .get_mut(key)
            .filter(|entry| entry.generation == generation)
        {
            entry.readers -= 1;
            None
        } else if let Some(entry) = self
            .retired
            .get_mut(key)
            .and_then(|versions| versions.get_mut(&generation))
        {
            entry.readers -= 1;
            self.prune(key, generation)
        } else {
            None
        }
    }
}
