//! Monotone, execution-local constraints on the encoded response.

use std::{
    sync::atomic::{AtomicU8, AtomicU64, Ordering},
    sync::{Mutex, PoisonError},
    time::Duration,
};

/// Whether a stored response may be shared between users.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheScope {
    /// Shared and private caches may store the response.
    Public,
    /// Only private caches may store the response.
    Private,
}

/// Cache constraints ordered from neutral to most restrictive.
///
/// Joining is associative, commutative, and idempotent. Applications must account
/// for every field that can affect cacheability, including unannotated fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CachePolicy {
    /// No contribution yet; HTTP finalization conservatively emits `no-store`.
    #[default]
    Unspecified,
    /// Restrict storage to private caches without supplying a freshness lifetime.
    /// Alone, this still finalizes to `no-store`.
    PrivateOnly,
    /// Permit storage with this scope and maximum freshness lifetime.
    Store {
        /// Permitted cache audience.
        scope: CacheScope,
        /// Maximum freshness lifetime; HTTP encoding rounds down to seconds.
        max_age: Duration,
    },
    /// Prohibit storage. Further contributions cannot relax this constraint.
    NoStore,
}

impl CachePolicy {
    /// Permit shared caching for at most this duration.
    #[must_use]
    pub const fn public(max_age: Duration) -> Self {
        Self::Store {
            scope: CacheScope::Public,
            max_age,
        }
    }

    /// Permit private caching for at most this duration.
    #[must_use]
    pub const fn private(max_age: Duration) -> Self {
        Self::Store {
            scope: CacheScope::Private,
            max_age,
        }
    }

    /// Combine constraints without depending on contribution order or count.
    #[must_use]
    pub fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::NoStore, _) | (_, Self::NoStore) => Self::NoStore,
            (Self::Unspecified, policy) | (policy, Self::Unspecified) => policy,
            (Self::PrivateOnly, Self::PrivateOnly) => Self::PrivateOnly,
            (Self::PrivateOnly, Self::Store { max_age, .. })
            | (Self::Store { max_age, .. }, Self::PrivateOnly) => Self::private(max_age),
            (
                Self::Store {
                    scope: left,
                    max_age: a,
                },
                Self::Store {
                    scope: right,
                    max_age: b,
                },
            ) => Self::Store {
                scope: if left == CacheScope::Private || right == CacheScope::Private {
                    CacheScope::Private
                } else {
                    CacheScope::Public
                },
                max_age: a.min(b),
            },
        }
    }
}

/// Constraints shared by guards and resolvers during one execution.
///
/// Generated execution storage owns and resets this accumulator for each run.
/// Contributions are synchronized and
/// can only tighten policy. No directive names or interpretation are built in.
/// Lifetimes are capped at `Duration::from_nanos(u64::MAX - 1)` (about 584 years),
/// reserving `u64::MAX` to mean that no lifetime has been contributed.
#[derive(Debug)]
pub struct ResponsePolicy {
    cache: Option<CacheConstraints>,
    vary: Option<Mutex<crate::Vary>>,
}

impl ResponsePolicy {
    /// Construct an accumulator with no contributions.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            vary: Some(Mutex::new(crate::Vary::new())),
            cache: Some(CacheConstraints {
                state: AtomicU8::new(0),
                max_age: AtomicU64::new(u64::MAX),
            }),
        }
    }

    /// A non-storing sink for source setup, where streaming headers are already fixed.
    pub const STREAM: Self = Self {
        cache: None,
        vary: None,
    };

    /// Add a request header that can influence this execution's response.
    ///
    /// Contributions union case-insensitively, and `*` dominates. Declare the
    /// dependency even when the request lacks this header. Generated storage
    /// resets dependencies for every execution, including after cancellation.
    /// Streaming source/event contributions cannot change connection headers;
    /// configure those dependencies on the transport before starting the stream.
    ///
    /// # Errors
    /// Rejects invalid header names. Pass one name per call, or `*`.
    pub fn vary(&self, name: &str) -> Result<(), crate::InvalidVaryField> {
        if let Some(vary) = &self.vary {
            vary.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(name)
        } else {
            // Validate contributions to the streaming sink as well.
            crate::vary::validate_field(name)
        }
    }

    /// Snapshot header dependencies after all contributing tasks finish.
    #[must_use]
    pub fn vary_fields(&self) -> crate::Vary {
        self.vary.as_ref().map_or_else(crate::Vary::new, |vary| {
            vary.lock().unwrap_or_else(PoisonError::into_inner).clone()
        })
    }

    /// Add a cache constraint. Repeated contributions have no additional effect.
    pub fn constrain_cache(&self, policy: CachePolicy) {
        if let Some(cache) = &self.cache {
            let state = match policy {
                CachePolicy::Unspecified => return,
                CachePolicy::PrivateOnly => 2,
                CachePolicy::NoStore => 3,
                CachePolicy::Store { scope, max_age } => {
                    let nanos = u64::try_from(max_age.as_nanos())
                        .unwrap_or(u64::MAX - 1)
                        .min(u64::MAX - 1);
                    cache.max_age.fetch_min(nanos, Ordering::Relaxed);
                    match scope {
                        CacheScope::Public => 1,
                        CacheScope::Private => 2,
                    }
                }
            };
            cache.state.fetch_max(state, Ordering::Relaxed);
        }
    }

    /// Read accumulated constraints after execution completes.
    ///
    /// Call after all contributing tasks finish. The two atomic loads are not a
    /// transactional snapshot while contributions are in flight. Task completion
    /// supplies synchronization; individual updates need only relaxed ordering.
    #[must_use]
    pub fn cache(&self) -> CachePolicy {
        let Some(cache) = &self.cache else {
            return CachePolicy::NoStore;
        };
        let state = cache.state.load(Ordering::Relaxed);
        if state == 3 {
            return CachePolicy::NoStore;
        }
        let nanos = cache.max_age.load(Ordering::Relaxed);
        if nanos == u64::MAX {
            return if state == 2 {
                CachePolicy::PrivateOnly
            } else {
                CachePolicy::Unspecified
            };
        }
        CachePolicy::Store {
            scope: if state == 2 {
                CacheScope::Private
            } else {
                CacheScope::Public
            },
            max_age: Duration::from_nanos(nanos),
        }
    }
}

// State is ordered Unspecified < Public < Private < NoStore. A private-only
// restriction leaves max_age untouched, so it cannot enable caching by itself.
#[derive(Debug)]
struct CacheConstraints {
    state: AtomicU8,
    max_age: AtomicU64,
}

impl Default for ResponsePolicy {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_vary_contributions_are_owned_and_execution_local() {
        let response = ResponsePolicy::new();
        assert!(response.vary_fields().is_empty());
        std::thread::scope(|threads| {
            for name in ["Accept-Language", "X-Tenant", "accept-language", "X-TENANT"] {
                let response = &response;
                threads.spawn(move || response.vary(name).unwrap());
            }
        });
        let snapshot = response.vary_fields();
        assert_eq!(
            snapshot.iter().collect::<Vec<_>>(),
            ["accept-language", "x-tenant"]
        );
        response.vary("*").unwrap();
        response.vary("Accept").unwrap();
        assert_eq!(response.vary_fields().iter().collect::<Vec<_>>(), ["*"]);
        assert_eq!(
            snapshot.iter().collect::<Vec<_>>(),
            ["accept-language", "x-tenant"]
        );
        assert!(ResponsePolicy::new().vary_fields().is_empty());
        assert!(response.vary("bad name").is_err());
        ResponsePolicy::STREAM.vary("Accept-Language").unwrap();
        assert!(ResponsePolicy::STREAM.vary_fields().is_empty());
        assert!(ResponsePolicy::STREAM.vary("bad name").is_err());
    }

    #[test]
    fn cache_constraints_form_a_join_semilattice() {
        let policies = [
            CachePolicy::Unspecified,
            CachePolicy::public(Duration::ZERO),
            CachePolicy::public(Duration::from_secs(60)),
            CachePolicy::private(Duration::from_millis(1500)),
            CachePolicy::private(Duration::from_secs(90)),
            CachePolicy::NoStore,
            CachePolicy::PrivateOnly,
        ];
        for a in policies {
            assert_eq!(a.join(a), a);
            assert_eq!(a.join(CachePolicy::Unspecified), a);
            assert_eq!(a.join(CachePolicy::NoStore), CachePolicy::NoStore);
            for b in policies {
                assert_eq!(a.join(b), b.join(a));
                for c in policies {
                    assert_eq!(a.join(b).join(c), a.join(b.join(c)));
                }
            }
        }
        assert_eq!(
            policies[2].join(policies[4]),
            CachePolicy::private(Duration::from_secs(60))
        );
    }

    #[test]
    fn concurrent_contributions_and_fresh_executions() {
        let response = ResponsePolicy::default();
        assert_eq!(response.cache(), CachePolicy::Unspecified);
        std::thread::scope(|threads| {
            for seconds in 1..=8 {
                let response = &response;
                threads.spawn(move || {
                    response.constrain_cache(CachePolicy::public(Duration::from_secs(seconds)));
                    response.constrain_cache(CachePolicy::private(Duration::from_secs(10)));
                });
            }
        });
        assert_eq!(
            response.cache(),
            CachePolicy::private(Duration::from_secs(1))
        );
        response.constrain_cache(CachePolicy::NoStore);
        response.constrain_cache(CachePolicy::public(Duration::from_secs(60)));
        assert_eq!(response.cache(), CachePolicy::NoStore);
        assert_eq!(ResponsePolicy::new().cache(), CachePolicy::Unspecified);
        ResponsePolicy::STREAM.constrain_cache(CachePolicy::public(Duration::from_secs(60)));
        assert_eq!(ResponsePolicy::STREAM.cache(), CachePolicy::NoStore);
    }
    #[test]
    fn atomic_accumulation_matches_join_in_both_orders() {
        let policies = [
            CachePolicy::Unspecified,
            CachePolicy::PrivateOnly,
            CachePolicy::public(Duration::ZERO),
            CachePolicy::public(Duration::from_nanos(17)),
            CachePolicy::private(Duration::from_secs(10)),
            CachePolicy::NoStore,
        ];
        for a in policies {
            for b in policies {
                for contributions in [[a, b], [b, a]] {
                    let response = ResponsePolicy::new();
                    for policy in contributions {
                        response.constrain_cache(policy);
                    }
                    assert_eq!(response.cache(), a.join(b));
                }
            }
        }
    }

    #[test]
    fn absent_lifetimes_zero_and_saturation_remain_distinct() {
        let response = ResponsePolicy::new();
        response.constrain_cache(CachePolicy::PrivateOnly);
        assert_eq!(response.cache(), CachePolicy::PrivateOnly);
        for duration in [
            Duration::MAX,
            Duration::from_nanos(u64::MAX),
            Duration::from_nanos(u64::MAX - 1),
        ] {
            let response = ResponsePolicy::new();
            response.constrain_cache(CachePolicy::public(duration));
            assert_eq!(
                response.cache(),
                CachePolicy::public(Duration::from_nanos(u64::MAX - 1))
            );
            response.constrain_cache(CachePolicy::PrivateOnly);
            response.constrain_cache(CachePolicy::public(Duration::ZERO));
            assert_eq!(response.cache(), CachePolicy::private(Duration::ZERO));
        }
    }

    #[test]
    fn concurrent_scope_and_lifetime_updates_join_after_tasks_complete() {
        let response = ResponsePolicy::new();
        std::thread::scope(|threads| {
            threads.spawn(|| response.constrain_cache(CachePolicy::PrivateOnly));
            for nanos in [19, 2, 700, 3, 40] {
                let response = &response;
                threads.spawn(move || {
                    response.constrain_cache(CachePolicy::public(Duration::from_nanos(nanos)));
                });
            }
        });
        assert_eq!(
            response.cache(),
            CachePolicy::private(Duration::from_nanos(2))
        );
        std::thread::scope(|threads| {
            threads.spawn(|| response.constrain_cache(CachePolicy::NoStore));
            threads.spawn(|| response.constrain_cache(CachePolicy::public(Duration::ZERO)));
        });
        assert_eq!(response.cache(), CachePolicy::NoStore);
    }
}
