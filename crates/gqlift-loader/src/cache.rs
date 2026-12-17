//! Cache generations, pending keys, and driver bindings.

use std::{borrow::Borrow, collections::HashMap, hash::Hash, num::NonZeroUsize, task::Waker};

use foldhash::fast::RandomState;

use crate::{
    LoadError, LoadResult, Loaded,
    driver::DriverId,
    waiters::{Waiter, WaiterRegistration, WakerKey},
};

/// Faster request-local hashing trades away some of `SipHash`'s flood resistance for client-supplied keys.
pub(crate) type FastMap<K, V> = HashMap<K, V, RandomState>;

pub(crate) fn fast_map_with_capacity<K, V>(capacity: usize) -> FastMap<K, V> {
    HashMap::with_capacity_and_hasher(capacity, RandomState::default())
}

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
    pub(crate) waiters: FastMap<WakerKey, Waiter>,
}

pub(crate) struct PendingKeys<K> {
    keys: Vec<K>,
    pub(crate) indexed: Option<IndexedKeys<K>>,
}

pub(crate) struct IndexedKeys<K> {
    pub(crate) slots: Vec<Option<K>>,
    queued: FastMap<K, usize>,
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
            let removed = indexed.slots[slot].take();
            self.compact();
            (removed, Some(queued))
        } else {
            (None, None)
        }
    }

    // Compact only after at least half the slots have been vacated, keeping
    // bulk removals linear. Move live keys in demand order without cloning them.
    fn compact(&mut self) {
        let Some(index) = &mut self.indexed else {
            return;
        };
        let live = index.queued.len();
        if live == 0 {
            self.indexed = None;
            return;
        }
        if live > index.slots.len() / 2 {
            return;
        }
        index.slots.retain(Option::is_some);
        for (slot, key) in index.slots.iter().flatten().enumerate() {
            *index.queued.get_mut(key).expect("queued key") = slot;
        }
        // Leave room for reloads without retaining a formerly large batch.
        let target = (live * 2).max(8);
        if index.slots.capacity() / 2 >= target {
            index.slots.shrink_to(target);
        }
        if index.queued.capacity() / 2 >= target {
            index.queued.shrink_to(target);
        }
    }

    pub(crate) fn take(&mut self) -> (Vec<K>, FastMap<K, usize>) {
        if let Some(indexed) = self.indexed.take() {
            (
                indexed.slots.into_iter().flatten().collect(),
                indexed.queued,
            )
        } else {
            (std::mem::take(&mut self.keys), FastMap::default())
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
    pub(crate) entries: FastMap<K, Entry<V, E>>,
    // Allocated only when invalidation overlaps a polled load future.
    pub(crate) retired: FastMap<K, FastMap<NonZeroUsize, Entry<V, E>>>,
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

    // Called after the fetch guard has requeued unfinished keys and all
    // waiters have been drained. No reader of an unpublished generation can
    // consume a replacement driver's result. Keep only current keys for retry.
    pub(crate) fn cancel_pending(&mut self) -> Vec<K> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let mut discarded = Vec::new();
        let queued = self
            .pending
            .indexed
            .iter()
            .flat_map(|index| index.queued.keys());
        for key in self.pending.keys.iter().chain(queued) {
            // Published outcomes still belong to their original readers.
            if let Some(versions) = self.retired.get_mut(key) {
                versions.retain(|_, entry| entry.result.is_some());
                if versions.is_empty() {
                    let (key, _) = self.retired.remove_entry(key).expect("retired key");
                    discarded.push(key);
                }
            }

            // Detach old bindings even if invalidation happens after teardown.
            // A late drop must not decrement the replacement's reader count.
            if let Some(entry) = self.entries.get_mut(key)
                && entry.readers != 0
            {
                self.last_generation += 1;
                entry.generation =
                    NonZeroUsize::new(self.last_generation).expect("nonzero loader generation");
                entry.readers = 0;
            }
        }
        // Invalidation and requeue both index the queue. Only the indexed
        // form can contain keys that no longer have a current entry.
        if let Some(index) = &mut self.pending.indexed {
            for (key, slot) in index
                .queued
                .extract_if(|key, _| !self.entries.contains_key(key))
            {
                discarded.push(key);
                discarded.extend(index.slots[slot].take());
            }
            self.pending.compact();
        }
        discarded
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
