//! Shared foreign-task notifications and publication.

use std::{num::NonZeroUsize, task::Waker};

use crate::{
    LoadResult, Loaded,
    cache::{Entry, PublishedResult},
    driver::DriverId,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct WakerKey {
    data: usize,
    vtable: usize,
}

impl WakerKey {
    pub(crate) fn new(waker: &Waker) -> Self {
        // These are the same identities compared by Waker::will_wake. Store
        // addresses without dereferencing them or retaining non-Send pointers.
        Self {
            data: waker.data() as usize,
            vtable: std::ptr::from_ref(waker.vtable()) as usize,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct WaiterRegistration {
    key: WakerKey,
    id: NonZeroUsize,
}

pub(crate) struct Waiter {
    id: NonZeroUsize,
    pub(crate) waker: Waker,
    readers: usize,
}

impl<V, E> Entry<V, E> {
    pub(crate) fn remove_waiter(
        &mut self,
        registration: Option<WaiterRegistration>,
    ) -> Option<Waker> {
        let registration = registration?;
        let waiter = self.waiters.get_mut(&registration.key)?;
        // Teardown may have drained this registration before a new driver
        // registered the same waker. An old request must not release that reader.
        if waiter.id != registration.id {
            return None;
        }
        waiter.readers -= 1;
        (waiter.readers == 0).then(|| {
            self.waiters
                .remove(&registration.key)
                .expect("registered waiter")
                .waker
        })
    }

    // Return replaced wakers for destruction after unlocking.
    pub(crate) fn register_waiter(
        &mut self,
        registration: &mut Option<WaiterRegistration>,
        waker: Option<&Waker>,
        last_waiter: &mut usize,
    ) -> (Option<Waker>, Option<Waker>) {
        let waker = waker.map(|waker| (WakerKey::new(waker), waker));
        if registration.is_some_and(|registration| {
            waker.is_some_and(|(key, _)| key == registration.key)
                && self
                    .waiters
                    .get(&registration.key)
                    .is_some_and(|waiter| waiter.id == registration.id)
        }) {
            return (None, None);
        }
        let previous = self.remove_waiter(registration.take());
        let mut discarded = None;
        if let Some((key, waker)) = waker {
            // A custom RawWaker clone can change its identity. Index the owned
            // clone so a reused input address cannot alias an unrelated task.
            let mut cloned = (!self.waiters.contains_key(&key)).then(|| waker.clone());
            let key = cloned.as_ref().map_or(key, WakerKey::new);
            let waiter = self.waiters.entry(key).or_insert_with(|| {
                *last_waiter += 1;
                let id = NonZeroUsize::new(*last_waiter).expect("nonzero loader waiter");
                Waiter {
                    id,
                    waker: cloned.take().expect("new waiter owns a cloned waker"),
                    readers: 0,
                }
            });
            waiter.readers += 1;
            *registration = Some(WaiterRegistration { key, id: waiter.id });
            discarded = cloned;
        }
        (previous, discarded)
    }

    pub(crate) fn publish(
        &mut self,
        driver_id: DriverId,
        result: LoadResult<Loaded<V>, E>,
        waiters: &mut Vec<Waker>,
    ) {
        self.result = Some(PublishedResult { driver_id, result });
        waiters.extend(self.waiters.drain().map(|(_, waiter)| waiter.waker));
    }
}
