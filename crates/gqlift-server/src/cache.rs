//! CLOCK replacement for prepared operations. The resolver bypasses this cache
//! entirely at capacity zero and prepares misses outside the cache lock.

use std::{collections::HashMap, num::NonZeroUsize};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct CacheKey {
    pub(super) document: [u8; 32],
    pub(super) operation: Option<[u8; 32]>,
}

struct Slot<V> {
    key: CacheKey,
    value: V,
    referenced: bool,
}

pub(super) struct Cache<V> {
    capacity: NonZeroUsize,
    indices: HashMap<CacheKey, usize>,
    slots: Vec<Slot<V>>,
    hand: usize,
    pub(super) hits: usize,
    pub(super) misses: usize,
}

impl<V: Clone> Cache<V> {
    pub(super) fn new(capacity: NonZeroUsize) -> Self {
        Self {
            capacity,
            indices: HashMap::new(),
            slots: Vec::new(),
            hand: 0,
            hits: 0,
            misses: 0,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.slots.len()
    }

    pub(super) fn get(&mut self, key: &CacheKey) -> Option<V> {
        let Some(&index) = self.indices.get(key) else {
            self.misses += 1;
            return None;
        };
        self.hits += 1;
        let slot = &mut self.slots[index];
        slot.referenced = true;
        Some(slot.value.clone())
    }

    // Return the displaced plan so its last reference can drop outside the lock.
    pub(super) fn insert(&mut self, key: CacheKey, value: &V) -> Option<V> {
        // Another request may have prepared the same document meanwhile.
        if self.indices.contains_key(&key) {
            return None;
        }
        let slot = Slot {
            key,
            value: value.clone(),
            referenced: false,
        };
        if self.len() < self.capacity.get() {
            self.indices.insert(key, self.len());
            self.slots.push(slot);
            return None;
        }

        // Only a hit earns a second chance. A full sweep clears every bit,
        // so even a cache with all entries referenced makes progress.
        loop {
            let index = self.hand;
            self.hand = (index + 1) % self.len();
            let candidate = &mut self.slots[index];
            if std::mem::take(&mut candidate.referenced) {
                continue;
            }
            self.indices.remove(&candidate.key);
            self.indices.insert(key, index);
            return Some(std::mem::replace(candidate, slot).value);
        }
    }
}
