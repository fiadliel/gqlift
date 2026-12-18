use super::{Charge, ExecutionBudget, ExecutionLimits, SelectionAdmission, admit_selection, ready};
use crate::{ResolverError, input::InputError};

#[test]
fn row_capacity_includes_only_first_row_and_remaining_admissions() {
    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(3).build());
    assert!(budget.charge(Charge::Resolvers(1)));
    assert_eq!(budget.row_capacity(2), 2);
    assert_eq!(budget.row_capacity(100_000), 3);
    assert!(budget.charge(Charge::Resolvers(2)));
    assert_eq!(budget.row_capacity(100_000), 1);
    assert_eq!(budget.stats().resolver_calls, 3);
    assert!(!budget.stats().stopped);
}

#[test]
fn pinned_rows_survive_batch_moves_and_drop_in_place() {
    use std::{
        cell::Cell,
        future::Future,
        marker::PhantomPinned,
        pin::Pin,
        sync::atomic::{AtomicUsize, Ordering},
        task::{Context, Poll, Waker},
    };

    struct Row<'a> {
        index: usize,
        remaining: Cell<usize>,
        address: Cell<Option<usize>>,
        drops: &'a AtomicUsize,
        _pin: PhantomPinned,
    }

    impl Future for Row<'_> {
        type Output = crate::Result<usize>;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let address = std::ptr::from_ref(&*self).addr();
            if let Some(previous) = self.address.replace(Some(address)) {
                assert_eq!(previous, address);
            }
            if self.remaining.get() == 0 {
                return Poll::Ready(Ok(self.index));
            }
            self.remaining.set(self.remaining.get() - 1);
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }

    impl Drop for Row<'_> {
        fn drop(&mut self) {
            assert_eq!(self.address.get(), Some(std::ptr::from_ref(self).addr()));
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    let drops = AtomicUsize::new(0);
    let make_batch = || {
        let slots = (0..5)
            .map(|index| super::FieldSlot::Running {
                future: Row {
                    index,
                    remaining: Cell::new((4 - index) % 3),
                    address: Cell::new(None),
                    drops: &drops,
                    _pin: PhantomPinned,
                },
            })
            .collect();
        super::join_fields(slots, None, |_, _| true)
    };
    let mut cx = Context::from_waker(Waker::noop());
    let mut batch = make_batch();
    assert!(Pin::new(&mut batch).poll(&mut cx).is_pending());
    assert_eq!(drops.load(Ordering::Relaxed), 2);
    {
        let mut moved = Box::pin(batch);
        assert!(moved.as_mut().poll(&mut cx).is_pending());
        let Poll::Ready(results) = moved.as_mut().poll(&mut cx) else {
            panic!("all rows ready")
        };
        assert_eq!(
            results
                .into_iter()
                .collect::<crate::Result<Vec<_>>>()
                .unwrap(),
            [0, 1, 2, 3, 4]
        );
    }
    assert_eq!(drops.load(Ordering::Relaxed), 5);
    let mut cancelled = make_batch();
    assert!(Pin::new(&mut cancelled).poll(&mut cx).is_pending());
    drop(cancelled);
    assert_eq!(drops.load(Ordering::Relaxed), 10);
}

fn sample_input_error() -> InputError {
    InputError::invalid("invalid_argument")
}

#[test]
fn concurrent_row_charges_freeze_exactly_the_admitted_work() {
    let budget = ExecutionBudget::new(ExecutionLimits {
        max_resolver_calls: 1000,
        max_list_items: 3001,
        max_response_bytes: 64,
    });
    let start = std::sync::Barrier::new(8);
    let mut totals = [0; 2];
    std::thread::scope(|scope| {
        let workers = (0..8)
            .map(|i| {
                let charge = if i % 2 == 0 {
                    Charge::Resolvers(1)
                } else {
                    Charge::ListItems(3)
                };
                let budget = &budget;
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    let mut admitted = 0;
                    while budget.charge(charge) {
                        admitted += 1;
                    }
                    admitted
                })
            })
            .collect::<Vec<_>>();
        for (i, worker) in workers.into_iter().enumerate() {
            totals[i % 2] += worker.join().unwrap();
        }
    });
    let stats = budget.stats();
    assert!(stats.stopped);
    assert_eq!(stats.resolver_calls, totals[0]);
    assert_eq!(stats.list_items, totals[1] * 3);
    assert!(stats.resolver_calls == 1000 || stats.list_items == 3000);
    assert!(!budget.charge(Charge::Resolvers(1)));
    assert!(!budget.list_items(1));
    assert_eq!(budget.stats(), stats);
}

#[test]
fn encoding_overflow_freezes_both_admission_counters() {
    let budget = ExecutionBudget::new(ExecutionLimits::default());
    assert!(budget.charge(Charge::Resolvers(2)));
    assert!(budget.list_items(3));
    budget.record_response_bytes(5);
    let before = budget.stats();
    assert_eq!(
        (
            before.resolver_calls,
            before.list_items,
            before.response_bytes
        ),
        (2, 3, 5)
    );
    let error = budget.response_limit_exceeded();
    assert!(!budget.charge(Charge::Resolvers(1)));
    assert!(!budget.list_items(0));
    assert!(!budget.list_items(1));
    assert_eq!(budget.error().unwrap().message(), error.message());
    assert_eq!(
        budget.stats(),
        super::ExecutionStats {
            stopped: true,
            response_bytes: 0,
            ..before
        }
    );
}

#[test]
fn admit_selection_zero_count_skips_authorize_and_charging() {
    let budget = ExecutionBudget::new(ExecutionLimits {
        max_resolver_calls: 0,
        max_list_items: 0,
        max_response_bytes: usize::MAX,
    });
    let mut called = false;
    let outcome = admit_selection(Some(&budget), 0, Ok(&42), || {
        called = true;
        Ok(())
    });
    std::assert_matches!(outcome, SelectionAdmission::Empty);
    assert!(!called);
    assert_eq!(budget.stats().resolver_calls, 0);
    assert!(!budget.stats().stopped);
}

#[test]
fn admit_selection_zero_count_ignores_argument_error() {
    let budget = ExecutionBudget::new(ExecutionLimits {
        max_resolver_calls: 5,
        max_list_items: 0,
        max_response_bytes: usize::MAX,
    });
    let err = sample_input_error();
    let mut called = false;
    let outcome = admit_selection::<()>(Some(&budget), 0, Err(&err), || {
        called = true;
        Ok(())
    });
    std::assert_matches!(outcome, SelectionAdmission::Empty);
    assert!(!called);
    assert_eq!(budget.stats().resolver_calls, 0);
    assert!(!budget.stats().stopped);
}

#[test]
fn admit_selection_argument_error_precedes_authorization_without_charging() {
    let budget = ExecutionBudget::new(ExecutionLimits {
        max_resolver_calls: 5,
        max_list_items: 0,
        max_response_bytes: usize::MAX,
    });
    let err = sample_input_error();
    let mut called = false;
    let outcome = admit_selection::<()>(Some(&budget), 3, Err(&err), || {
        called = true;
        Ok(())
    });
    std::assert_matches!(outcome, SelectionAdmission::Denied(_));
    assert!(!called);
    assert_eq!(budget.stats().resolver_calls, 0);
}

#[test]
fn admit_selection_argument_error_with_exhausted_budget_returns_stopped() {
    let budget = ExecutionBudget::new(ExecutionLimits {
        max_resolver_calls: 0,
        max_list_items: 0,
        max_response_bytes: usize::MAX,
    });
    // Trigger exhaustion on the budget first.
    let _ = ready(Some(&budget), || Ok(()), |(), _| true);
    assert!(budget.stats().stopped);

    let err = sample_input_error();
    let mut called = false;
    let outcome = admit_selection::<()>(Some(&budget), 2, Err(&err), || {
        called = true;
        Ok(())
    });
    std::assert_matches!(outcome, SelectionAdmission::Stopped);
    assert!(!called);
}

#[test]
fn admit_selection_success_charges_first_row_only() {
    let budget = ExecutionBudget::new(ExecutionLimits {
        max_resolver_calls: 5,
        max_list_items: 0,
        max_response_bytes: usize::MAX,
    });
    let outcome = admit_selection(Some(&budget), 4, Ok(&42), || Ok(()));
    std::assert_matches!(outcome, SelectionAdmission::Admitted(&42));
    assert_eq!(budget.stats().resolver_calls, 1);
    assert!(!budget.stats().stopped);
}

#[test]
fn admit_selection_denial_charges_all_reached_rows() {
    let budget = ExecutionBudget::new(ExecutionLimits {
        max_resolver_calls: 5,
        max_list_items: 0,
        max_response_bytes: usize::MAX,
    });
    let outcome = admit_selection(Some(&budget), 3, Ok(()), || {
        Err(ResolverError::new("denied", "forbidden"))
    });
    match outcome {
        SelectionAdmission::Denied(error) => assert_eq!(error.code(), Some("forbidden")),
        _ => panic!("expected denied"),
    }
    assert_eq!(budget.stats().resolver_calls, 3);
    assert!(!budget.stats().stopped);
}

#[test]
fn admit_selection_denial_stops_when_budget_exhausted() {
    let budget = ExecutionBudget::new(ExecutionLimits {
        max_resolver_calls: 2,
        max_list_items: 0,
        max_response_bytes: usize::MAX,
    });
    let outcome = admit_selection(Some(&budget), 3, Ok(()), || {
        Err(ResolverError::new("denied", "forbidden"))
    });
    std::assert_matches!(outcome, SelectionAdmission::Stopped);
    assert_eq!(budget.stats().resolver_calls, 2);
    assert!(budget.stats().stopped);
}

#[test]
fn admit_selection_exhausted_budget_skips_authorize() {
    let budget = ExecutionBudget::new(ExecutionLimits {
        max_resolver_calls: 0,
        max_list_items: 0,
        max_response_bytes: usize::MAX,
    });
    let mut called = false;
    let outcome = admit_selection(Some(&budget), 1, Ok(()), || {
        called = true;
        Ok(())
    });
    std::assert_matches!(outcome, SelectionAdmission::Stopped);
    assert!(!called);
    assert!(budget.stats().stopped);
}

#[test]
fn admit_selection_unrestricted_mode() {
    let ok = admit_selection(None, 3, Ok(&7), || Ok(()));
    std::assert_matches!(ok, SelectionAdmission::Admitted(&7));

    let denied = admit_selection(None, 3, Ok(()), || {
        Err(ResolverError::new("denied", "forbidden"))
    });
    std::assert_matches!(denied, SelectionAdmission::Denied(_));
}
