//! Per-execution error behavior and optional budgets cancelled at query or mutation-root boundaries.

use std::{
    future::Future,
    pin::Pin,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
};

pub use gqlift_loader::Serve;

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

/// Owns the budget's waker for one query or the active serial mutation root.
struct BudgetRegistration<'a> {
    budget: &'a ExecutionBudget,
}
impl BudgetRegistration<'_> {
    fn poll_work<F: Future>(
        &self,
        future: Pin<&mut F>,
        cx: &mut Context<'_>,
    ) -> Result<Poll<F::Output>, ResolverError> {
        self.budget.register(cx.waker());
        if let Some(error) = self.budget.error() {
            return Err(error);
        }
        let result = future.poll(cx);
        // Exhaustion wins even when this poll finishes a mutation root: that
        // root is reported as interrupted rather than retaining its result.
        if let Some(error) = self.budget.error() {
            return Err(error);
        }
        Ok(result)
    }
}
impl Drop for BudgetRegistration<'_> {
    fn drop(&mut self) {
        let waker = self
            .budget
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .waker
            .take();
        drop(waker);
    }
}

pin_project_lite::pin_project! {
    /// Serial execution keeps only the active root future inline.
    #[doc(hidden)]
    pub struct RootBoundary<'a, F, H> {
        // Release the budget's waker before dropping the pending work.
        registration: Option<BudgetRegistration<'a>>,
        #[pin]
        future: F,
        abort: Option<H>,
    }
}
impl<F: Future, H: FnOnce(ResolverError) -> F::Output + Unpin> Future for RootBoundary<'_, F, H> {
    type Output = F::Output;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let Some(registration) = this.registration else {
            return this.future.poll(cx);
        };
        registration
            .poll_work(this.future, cx)
            .unwrap_or_else(|error| Poll::Ready(this.abort.take().expect("active boundary")(error)))
    }
}

/// Query cancellation produces an operation error without retaining partial data.
#[doc(hidden)]
pub struct QueryBoundary<'a, F> {
    registration: BudgetRegistration<'a>,
    future: Pin<Box<F>>,
}
impl<'b, F: Future<Output = crate::Response<'b, D>>, D> Future for QueryBoundary<'_, F> {
    type Output = crate::Response<'b, D>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        this.registration
            .poll_work(this.future.as_mut(), cx)
            .unwrap_or_else(|error| Poll::Ready(crate::wiring::aborted(error)))
    }
}
/// Cancel a whole query while retaining ordinary mutation-root cancellation separately.
#[doc(hidden)]
pub fn query<F>(budget: &ExecutionBudget, future: F) -> QueryBoundary<'_, F> {
    QueryBoundary {
        registration: BudgetRegistration { budget },
        future: Box::pin(future),
    }
}

pin_project_lite::pin_project! {
    /// Optional query cancellation boundary without boxing unbudgeted queries.
    #[project = OptionalQueryBoundaryProj]
    #[doc(hidden)]
    pub enum OptionalQueryBoundary<'a, F> {
        Unrestricted { #[pin] future: F },
        Budgeted { boundary: QueryBoundary<'a, F> },
    }
}
impl<'b, F: Future<Output = crate::Response<'b, D>>, D> Future for OptionalQueryBoundary<'_, F> {
    type Output = crate::Response<'b, D>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.project() {
            OptionalQueryBoundaryProj::Unrestricted { future } => future.poll(cx),
            OptionalQueryBoundaryProj::Budgeted { boundary } => Pin::new(boundary).poll(cx),
        }
    }
}
/// Wrap a query in a cancellation boundary only when an explicit budget is active.
#[doc(hidden)]
#[inline]
pub fn optional_query<F>(
    budget: Option<&ExecutionBudget>,
    future: F,
) -> OptionalQueryBoundary<'_, F> {
    match budget {
        Some(budget) => OptionalQueryBoundary::Budgeted {
            boundary: query(budget, future),
        },
        None => OptionalQueryBoundary::Unrestricted { future },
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

/// Admission state shared by registered and interpreted serial mutations.
#[doc(hidden)]
#[derive(Default)]
pub struct MutationRoots {
    started: bool,
}

impl MutationRoots {
    /// Call once per selected root. The first root always enters the cancellation
    /// boundary so even a previously exhausted budget reports a single field error.
    /// Later roots only contribute their nullability after cancellation.
    #[inline]
    pub fn skipped_status(
        &mut self,
        budget: Option<&ExecutionBudget>,
        on_error: ErrorBehavior,
        required: bool,
    ) -> Option<CompletionStatus> {
        if !self.started {
            self.started = true;
            return None;
        }
        stopped(budget).then_some(if required && on_error == ErrorBehavior::Propagate {
            CompletionStatus::PropagateNull
        } else {
            CompletionStatus::Complete
        })
    }
}

/// Enclose a serial mutation root in a cancellation boundary when a budget is active.
#[doc(hidden)]
#[inline]
pub fn root<
    'a,
    F: Future + Send + 'a,
    H: FnOnce(ResolverError) -> F::Output + Send + Unpin + 'a,
>(
    budget: Option<&'a ExecutionBudget>,
    future: F,
    abort: H,
) -> RootBoundary<'a, F, H> {
    RootBoundary {
        registration: budget.map(|budget| BudgetRegistration { budget }),
        future,
        abort: budget.map(|_| abort),
    }
}

pin_project_lite::pin_project! {
    #[project = FieldSlotProj]
    pub(crate) enum FieldSlot<F, T> {
        Running { #[pin] future: F },
        Done { result: Option<crate::Result<T>> },
    }
}

// The slice is finalized before the first poll. Keep pin projection private to
// this owner so callers can only replace pinned elements through Pin::set.
struct PinnedRows<T>(Pin<Box<[T]>>);

impl<T> PinnedRows<T> {
    fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = Pin<&mut T>> {
        #[expect(
            unsafe_code,
            reason = "project a pinned slice onto its disjoint elements"
        )]
        // SAFETY: the boxed slice never reallocates or exposes unpinned access.
        // Each element stays in place until dropped (including on cancellation).
        // The iterator borrows the owner exclusively and yields each slot once.
        unsafe {
            self.0
                .as_mut()
                .get_unchecked_mut()
                .iter_mut()
                .map(|slot| Pin::new_unchecked(slot))
        }
    }
}

struct Fields<'a, F, T> {
    slots: PinnedRows<FieldSlot<F, T>>,
    budget: Option<&'a ExecutionBudget>,
    check: fn(&T, &ExecutionBudget) -> bool,
}

impl<F: Future<Output = crate::Result<T>>, T> Future for Fields<'_, F, T> {
    type Output = Vec<crate::Result<T>>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut pending = false;
        for mut slot in this.slots.iter_mut() {
            if stopped(this.budget) {
                return Poll::Pending;
            }
            if let FieldSlotProj::Running { future } = slot.as_mut().project() {
                match future.poll(cx) {
                    Poll::Pending => pending = true,
                    Poll::Ready(result) => {
                        if let Ok(value) = &result
                            && !check_result(this.budget, value, this.check)
                        {
                            return Poll::Pending;
                        }
                        slot.set(FieldSlot::Done {
                            result: Some(result),
                        });
                    }
                }
            }
        }
        if pending {
            Poll::Pending
        } else {
            let slots = this.slots.iter_mut();
            let mut results = Vec::with_capacity(slots.len());
            for slot in slots {
                let FieldSlotProj::Done { result } = slot.project() else {
                    unreachable!("all rows completed");
                };
                results.push(result.take().expect("row result taken once"));
            }
            Poll::Ready(results)
        }
    }
}

/// Join admitted resolver futures in one pinned allocation, preserving parent order.
pub(crate) fn join_fields<'a, T: Send + 'a, F: Future<Output = crate::Result<T>> + Send + 'a>(
    slots: Vec<FieldSlot<F, T>>,
    budget: Option<&'a ExecutionBudget>,
    check: fn(&T, &ExecutionBudget) -> bool,
) -> impl Future<Output = Vec<crate::Result<T>>> + Send + 'a {
    Fields {
        slots: PinnedRows(Box::into_pin(slots.into_boxed_slice())),
        budget,
        check,
    }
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

#[cfg(test)]
mod tests {
    use super::{
        Charge, ExecutionBudget, ExecutionLimits, SelectionAdmission, admit_selection, ready,
    };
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
}
