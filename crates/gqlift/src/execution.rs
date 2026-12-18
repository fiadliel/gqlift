//! Per-execution error behavior and optional budgets cancelled at query or mutation-root boundaries.

mod boundary;
mod rows;
#[cfg(test)]
mod tests;

use std::{
    future::Future,
    pin::Pin,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
};

#[doc(hidden)]
pub use boundary::{
    MutationRoots, OptionalQueryBoundary, QueryBoundary, RootBoundary, optional_query, query, root,
};
pub use gqlift_loader::Serve;
pub(crate) use rows::{FieldSlot, join_fields};

use crate::ResolverError;
pub use crate::wiring::{Completed, output::CompletionStatus};

/// How execution errors affect the GraphQL response.
///
/// This is selected per execution, independently of schema nullability.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorBehavior {
    /// Bubble errors through non-null positions to the nearest nullable ancestor.
    #[default]
    Propagate,
    /// Replace only the failed position with null, including non-null positions.
    /// Clients must inspect error paths before reading these values.
    Null,
}

impl<'de> serde::Deserialize<'de> for ErrorBehavior {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // JSON's enum deserializer also accepts externally tagged objects.
        // A request's onError property must be a string.
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = ErrorBehavior;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("PROPAGATE or NULL")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                match value {
                    "PROPAGATE" => Ok(ErrorBehavior::Propagate),
                    "NULL" => Ok(ErrorBehavior::Null),
                    _ => Err(E::unknown_variant(value, &["PROPAGATE", "NULL"])),
                }
            }
        }
        deserializer.deserialize_str(Visitor)
    }
}

/// Per-operation settings shared by execution and response encoding.
///
/// Pass these to [`crate::ResolverContext::with_options`] or a context factory
/// runner. Defaults propagate non-null failures and impose no execution budget.
#[derive(Clone, Copy, Debug, Default, bon::Builder)]
pub struct ExecutionOptions<'a> {
    /// Fresh budget for this operation. The response borrows it through encoding.
    pub budget: Option<&'a ExecutionBudget>,
    /// How execution errors affect the GraphQL response.
    #[builder(default)]
    pub on_error: ErrorBehavior,
}

/// Limits shared by one execution. Zero admits no work of that kind.
#[derive(Clone, Copy, Debug, bon::Builder)]
#[non_exhaustive]
pub struct ExecutionLimits {
    /// Maximum field resolver calls, across all parent rows.
    #[builder(default = 10_000)]
    pub max_resolver_calls: usize,
    /// Maximum returned GraphQL list items, including nested lists and null items.
    #[builder(default = 100_000)]
    pub max_list_items: usize,
    /// Maximum encoded JSON response bytes.
    #[builder(default = 16 * 1024 * 1024)]
    pub max_response_bytes: usize,
}
impl Default for ExecutionLimits {
    fn default() -> Self {
        Self::builder().build()
    }
}

/// Work admitted by an operation budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExecutionStats {
    /// Admitted resolver calls, including calls interrupted later.
    pub resolver_calls: usize,
    /// Admitted list items.
    pub list_items: usize,
    /// Encoded response bytes admitted during serialization.
    pub response_bytes: usize,
    /// Whether a limit stopped execution.
    pub stopped: bool,
}
#[derive(Debug, Default)]
struct State {
    // While running, only response_bytes lives here. On exhaustion the
    // counters are frozen here before stopped is published.
    stats: ExecutionStats,
    error: Option<ResolverError>,
    waker: Option<Waker>,
}

/// Create one fresh budget per operation; do not share it across concurrent executions.
///
/// Budgeted queries discard their data on exhaustion. Mutations preserve completed
/// roots where nullability permits. Cancellation cannot roll back writes or
/// preempt synchronous resolver work.
#[derive(Debug)]
pub struct ExecutionBudget {
    limits: ExecutionLimits,
    remaining_calls: AtomicUsize,
    remaining_items: AtomicUsize,
    state: Mutex<State>,
    stopped: AtomicBool,
}

#[derive(Clone, Copy)]
enum Charge {
    Resolvers(usize),
    ListItems(usize),
}

impl ExecutionBudget {
    /// Start an unused budget.
    #[must_use]
    pub fn new(limits: ExecutionLimits) -> Self {
        Self {
            limits,
            remaining_calls: AtomicUsize::new(limits.max_resolver_calls),
            remaining_items: AtomicUsize::new(limits.max_list_items),
            state: Mutex::default(),
            stopped: AtomicBool::new(false),
        }
    }
    /// Initial storage for a selection whose first row has been admitted.
    /// Admission still charges each subsequent row against the live counter.
    pub(crate) fn row_capacity(&self, count: usize) -> usize {
        count.min(
            self.remaining_calls
                .load(Ordering::Relaxed)
                .saturating_add(1),
        )
    }

    /// Read the admitted work and stop state.
    #[must_use]
    pub fn stats(&self) -> ExecutionStats {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.stats.stopped {
            return state.stats;
        }
        // Counts only decrease. A stable call count across the item read
        // gives one snapshot even when other rows are being admitted.
        loop {
            let calls = self.remaining_calls.load(Ordering::Acquire);
            let items = self.remaining_items.load(Ordering::Acquire);
            if calls == self.remaining_calls.load(Ordering::Acquire) {
                return ExecutionStats {
                    resolver_calls: self.limits.max_resolver_calls - calls,
                    list_items: self.limits.max_list_items - items,
                    ..state.stats
                };
            }
        }
    }

    fn charge(&self, charge: Charge) -> bool {
        let (remaining, amount) = match charge {
            Charge::Resolvers(n) => (&self.remaining_calls, n),
            Charge::ListItems(n) => (&self.remaining_items, n),
        };
        if amount == 0 {
            return !self.stopped.load(Ordering::Acquire);
        }
        // Each counter controls admission independently. A failed subtraction
        // leaves it intact, so an oversized list never consumes a partial batch.
        if remaining
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_sub(amount)
            })
            .is_ok()
        {
            return true;
        }
        self.exhaust(charge);
        false
    }

    #[cold]
    fn exhaust(&self, charge: Charge) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.error.is_some() {
            return;
        }
        let (resource, limit) = match charge {
            Charge::Resolvers(_) => ("resolver_calls", self.limits.max_resolver_calls),
            Charge::ListItems(_) => ("list_items", self.limits.max_list_items),
        };
        let error = Self::limit_error(resource, limit);
        self.stop(&mut state, error);
        // Denied rows count individually up to the limit.
        if matches!(charge, Charge::Resolvers(_)) {
            state.stats.resolver_calls = limit;
        }
        let waker = state.waker.take();
        drop(state);
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn limit_error(resource: &'static str, limit: usize) -> ResolverError {
        ResolverError::builder()
            .message(format!("{resource} exceeds {limit}"))
            .code("execution_limit")
            .extension("resource", resource)
            .extension("limit", limit.to_string())
            .build()
    }

    // Only the first failure may drain the counters. Swapping to zero makes
    // every racing positive charge either part of the snapshot or fail its
    // atomic subtraction. No sentinel is needed, even for usize::MAX limits.
    fn stop(&self, state: &mut State, error: ResolverError) {
        debug_assert!(state.error.is_none());
        state.stats.resolver_calls =
            self.limits.max_resolver_calls - self.remaining_calls.swap(0, Ordering::Relaxed);
        state.stats.list_items =
            self.limits.max_list_items - self.remaining_items.swap(0, Ordering::Relaxed);
        state.error = Some(error);
        state.stats.stopped = true;
        self.stopped.store(true, Ordering::Release);
    }

    /// Reserve returned items before publication or descendant execution.
    #[doc(hidden)]
    pub fn list_items(&self, n: usize) -> bool {
        self.charge(Charge::ListItems(n))
    }
    /// Maximum encoded response size, including any tool result envelope.
    #[must_use]
    pub fn max_response_bytes(&self) -> usize {
        self.limits.max_response_bytes
    }
    /// Record the size after successful bounded encoding. Outer encoders
    /// replace the intermediate byte count with the final size.
    #[doc(hidden)]
    pub fn record_response_bytes(&self, bytes: usize) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stats
            .response_bytes = bytes;
    }
    /// Discard intermediate output and stop the budget on encoding overflow.
    #[doc(hidden)]
    pub fn response_limit_exceeded(&self) -> ResolverError {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.stats.response_bytes = 0;
        let error = Self::limit_error("response_bytes", self.limits.max_response_bytes);
        if state.error.is_none() {
            self.stop(&mut state, error.clone());
        }
        error
    }
    fn error(&self) -> Option<ResolverError> {
        if !self.stopped.load(Ordering::Acquire) {
            return None;
        }
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .error
            .clone()
    }
    fn register(&self, waker: &Waker) {
        if self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .waker
            .as_ref()
            .is_some_and(|old| old.will_wake(waker))
        {
            return;
        }
        let next = waker.clone();
        let old = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .waker
            .replace(next);
        drop(old);
    }
}

/// Result-size check applied when a budgeted field resolves.
#[doc(hidden)]
pub trait ListCheck<T>: Send + Sync {
    fn check(&self, value: &T, budget: &ExecutionBudget) -> bool;
}
/// Zero-sized check for non-list fields.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct NoCheck;
impl<T> ListCheck<T> for NoCheck {
    #[inline]
    fn check(&self, _: &T, _: &ExecutionBudget) -> bool {
        true
    }
}
impl<T> ListCheck<T> for fn(&T, &ExecutionBudget) -> bool {
    #[inline]
    fn check(&self, value: &T, budget: &ExecutionBudget) -> bool {
        self(value, budget)
    }
}

pin_project_lite::pin_project! {
    /// A denied field stays pending until its execution boundary is dropped.
    ///
    /// Every budgeted caller must enclose this future in `query`, `optional_query`,
    /// or `root`: the owner reports the single budget error and drops unfinished
    /// fields. Without that boundary a denied field will never complete or arrange
    /// its own wakeup.
    #[project = CountedProj]
    #[doc(hidden)]
    pub enum Counted<'a, F, C> {
        Denied,
        Unrestricted {
            #[pin]
            future: F,
        },
        Budgeted {
            #[pin]
            future: F,
            budget: &'a ExecutionBudget,
            check: C,
        },
    }
}
impl<F: Future<Output = crate::Result<T>>, T, C: ListCheck<T>> Future for Counted<'_, F, C> {
    type Output = crate::Result<T>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.project() {
            CountedProj::Denied => Poll::Pending,
            CountedProj::Unrestricted { future } => future.poll(cx),
            CountedProj::Budgeted {
                future,
                budget,
                check,
            } => {
                if budget.stopped.load(Ordering::Acquire) {
                    return Poll::Pending;
                }
                match future.poll(cx) {
                    Poll::Ready(Ok(value)) if !check.check(&value, budget) => Poll::Pending,
                    other => other,
                }
            }
        }
    }
}

/// Whether the active execution budget has been exhausted.
#[doc(hidden)]
#[inline]
#[must_use]
pub fn stopped(budget: Option<&ExecutionBudget>) -> bool {
    budget.is_some_and(|budget| budget.stopped.load(Ordering::Acquire))
}

/// Charge returned list items against the active budget, if any.
#[doc(hidden)]
#[inline]
pub fn check_result<T>(
    budget: Option<&ExecutionBudget>,
    value: &T,
    check: fn(&T, &ExecutionBudget) -> bool,
) -> bool {
    budget.is_none_or(|budget| check(value, budget))
}

/// Admit and wrap an asynchronous field resolver with optional budget accounting.
#[doc(hidden)]
#[inline]
pub fn field<'a, T: 'a, F: Future<Output = crate::Result<T>> + Send + 'a>(
    budget: Option<&'a ExecutionBudget>,
    create: impl FnOnce() -> F,
    check: fn(&T, &ExecutionBudget) -> bool,
) -> Counted<'a, F, fn(&T, &ExecutionBudget) -> bool> {
    match budget {
        None => Counted::Unrestricted { future: create() },
        Some(budget) => {
            if budget.charge(Charge::Resolvers(1)) {
                Counted::Budgeted {
                    future: create(),
                    budget,
                    check,
                }
            } else {
                Counted::Denied
            }
        }
    }
}

/// Admit and wrap a non-list asynchronous field resolver without storing a check pointer.
#[doc(hidden)]
#[inline]
pub fn field_unchecked<'a, T: 'a, F: Future<Output = crate::Result<T>> + Send + 'a>(
    budget: Option<&'a ExecutionBudget>,
    create: impl FnOnce() -> F,
) -> Counted<'a, F, NoCheck> {
    match budget {
        None => Counted::Unrestricted { future: create() },
        Some(budget) => {
            if budget.charge(Charge::Resolvers(1)) {
                Counted::Budgeted {
                    future: create(),
                    budget,
                    check: NoCheck,
                }
            } else {
                Counted::Denied
            }
        }
    }
}

/// Wrap an already-admitted asynchronous field resolver with optional budget accounting.
#[doc(hidden)]
#[inline]
pub fn admitted_field<'a, T: 'a, F: Future<Output = crate::Result<T>> + Send + 'a>(
    budget: Option<&'a ExecutionBudget>,
    create: impl FnOnce() -> F,
    check: fn(&T, &ExecutionBudget) -> bool,
) -> Counted<'a, F, fn(&T, &ExecutionBudget) -> bool> {
    match budget {
        None => Counted::Unrestricted { future: create() },
        Some(budget) => Counted::Budgeted {
            future: create(),
            budget,
            check,
        },
    }
}

/// Wrap an already-admitted non-list asynchronous field resolver without storing a check pointer.
#[doc(hidden)]
#[inline]
pub fn admitted_field_unchecked<'a, T: 'a, F: Future<Output = crate::Result<T>> + Send + 'a>(
    budget: Option<&'a ExecutionBudget>,
    create: impl FnOnce() -> F,
) -> Counted<'a, F, NoCheck> {
    match budget {
        None => Counted::Unrestricted { future: create() },
        Some(budget) => Counted::Budgeted {
            future: create(),
            budget,
            check: NoCheck,
        },
    }
}

/// Admit and run a synchronous resolver or guard with optional budget accounting.
#[doc(hidden)]
#[inline]
pub fn ready<T>(
    budget: Option<&ExecutionBudget>,
    create: impl FnOnce() -> crate::Result<T>,
    check: fn(&T, &ExecutionBudget) -> bool,
) -> crate::Result<T> {
    let Some(budget) = budget else {
        return create();
    };
    if !budget.charge(Charge::Resolvers(1)) {
        return Err(budget.error().expect("exhausted budget"));
    }
    let value = create()?;
    if !check(&value, budget) {
        return Err(budget.error().expect("exhausted budget"));
    }
    Ok(value)
}

/// Stream synchronous metadata rows directly into publication. With a budget,
/// finish admission first so an interrupted batch cannot publish partial data.
///
/// # Cancellation contract
///
/// With `Some(budget)`, run the enclosing work under [`query`] or [`optional_query`]
/// (or [`root`] for a mutation root) using the same budget. On exhaustion, this
/// future and generated single-row metadata calls can stay pending forever.
/// A custom executor that awaits them directly can hang. Its boundary must
/// detect exhaustion, drop the pending work, and report the budget error.
#[doc(hidden)]
#[inline]
pub async fn ready_rows<T, I: ExactSizeIterator<Item = T>>(
    budget: Option<&ExecutionBudget>,
    mut rows: I,
) -> std::iter::Chain<std::vec::IntoIter<T>, I> {
    let mut checked = Vec::new();
    if budget.is_some() {
        checked.reserve(rows.len());
        for result in &mut rows {
            if stopped(budget) {
                std::future::pending::<()>().await;
            }
            checked.push(result);
        }
    }
    checked.into_iter().chain(rows)
}

/// Charge a subscription event before awaiting its guard, then account for list items.
#[doc(hidden)]
pub async fn ready_async<T, F: Future<Output = crate::Result<T>>>(
    budget: Option<&ExecutionBudget>,
    create: impl FnOnce() -> F,
    check: fn(&T, &ExecutionBudget) -> bool,
) -> crate::Result<T> {
    ready(budget, || Ok(()), |(), _| true)?;
    let value = create().await?;
    if let Some(budget) = budget
        && !check(&value, budget)
    {
        return Err(budget.error().expect("exhausted budget"));
    }
    Ok(value)
}

/// Outcome of admitting a reached selection against argument validity, authorization, and budget.
#[doc(hidden)]
#[derive(Debug)]
pub enum SelectionAdmission<A> {
    /// No parent rows reached this selection.
    Empty,
    /// Proceed to resolve the selection (row 0 is already admitted).
    Admitted(A),
    /// Selection failed before resolver execution (argument error or authorization denial).
    Denied(ResolverError),
    /// Operation budget was exhausted; caller must park until its cancellation boundary drops it.
    Stopped,
}

fn charge_denied_rows(budget: Option<&ExecutionBudget>, count: usize) {
    if let Some(budget) = budget
        && count > 1
    {
        budget.charge(Charge::Resolvers(count - 1));
    }
}

impl<A> SelectionAdmission<A> {
    /// Check a previously admitted selection before starting any of its rows.
    #[doc(hidden)]
    pub async fn authorize_async<F: Future<Output = crate::Result<()>>>(
        self,
        budget: Option<&ExecutionBudget>,
        count: usize,
        check: impl FnOnce() -> F,
    ) -> Self {
        if !matches!(self, Self::Admitted(_)) {
            return self;
        }
        let decision = check().await;
        if decision.is_err() {
            charge_denied_rows(budget, count);
        }
        if stopped(budget) {
            Self::Stopped
        } else if let Err(error) = decision {
            Self::Denied(error)
        } else {
            self
        }
    }
}

/// Admit a reached selection against argument errors, authorization, and the execution budget.
///
/// Zero-row selections skip argument errors, authorization, and charging.
/// Otherwise argument failures precede authorization and charge no resolver calls.
/// When `count > 0` and arguments are valid, row 0 is charged while running `authorize`.
/// On denial, remaining reached rows (`1..count`) are charged so denial accounting
/// matches per-row resolver charging.
#[doc(hidden)]
pub fn admit_selection<A>(
    budget: Option<&ExecutionBudget>,
    count: usize,
    arguments: Result<A, &crate::input::InputError>,
    authorize: impl FnOnce() -> crate::Result<()>,
) -> SelectionAdmission<A> {
    let outcome = if count == 0 {
        Ok(None)
    } else {
        match arguments {
            Err(error) => Err(error.resolver_error()),
            Ok(arguments) => {
                let decision = ready(budget, authorize, |(), _| true);
                if decision.is_err() {
                    charge_denied_rows(budget, count);
                }
                decision.map(|()| Some(arguments))
            }
        }
    };
    if stopped(budget) {
        SelectionAdmission::Stopped
    } else {
        match outcome {
            Ok(None) => SelectionAdmission::Empty,
            Ok(Some(arguments)) => SelectionAdmission::Admitted(arguments),
            Err(error) => SelectionAdmission::Denied(error),
        }
    }
}

// State Send explicitly across the generated dispatch boundary. Inferring it
// through the loader driver's opaque future fails for borrowed schema families.
#[doc(hidden)]
pub fn drive<'a, C: Sync + 'a, L: gqlift_loader::Serve<C> + 'a, F: Future + Send + 'a>(
    operation: F,
    loaders: &'a L,
    context: &'a C,
) -> impl Future<Output = F::Output> + Send + 'a {
    gqlift_loader::drive(operation, loaders, context)
}
