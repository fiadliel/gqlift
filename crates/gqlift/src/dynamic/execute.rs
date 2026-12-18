//! Resolver dispatch, dependency scheduling, and response completion.

use std::{future::Future, pin::Pin, sync::Arc};

use super::{Plan, Selected};
use crate::{
    FieldError, ResolverError, Response,
    execution::{ExecutionBudget, SelectionAdmission},
    operation::Kind,
    wiring::{
        self,
        input::InputError,
        output::{Aborted, Buffer, Completion, CompletionStatus, FieldKey, ObjectWriter},
    },
};

/// A boxed field future used only by the dynamic representation.
pub type Resolve<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Synchronous field-authorization hook passed into [`RowBatch`].
#[doc(hidden)]
pub type AuthorizeFn<C> = fn(C, usize) -> Result<(), ResolverError>;

/// Boxed row resolver retained for [`RowBatch::resolve_guarded`].
#[doc(hidden)]
pub type AsyncRowResolver<'a, C, P, A, T> =
    fn(C, P, usize, &'a A) -> Resolve<'a, Result<T, ResolverError>>;

/// Per-row synchronous resolver function pointer passed into [`RowBatch::resolve_ready`].
#[doc(hidden)]
pub type ReadyRowResolver<'a, C, P, A, T> = fn(C, P, usize, &'a A) -> Result<T, ResolverError>;

/// Per-selection inputs for dynamic row resolution.
#[doc(hidden)]
pub struct RowBatch<'a, C, P, A, D> {
    pub context: C,
    pub root: bool,
    pub parents: P,
    pub count: usize,
    pub arguments: &'a Result<A, InputError>,
    pub destination: D,
    pub budget: Option<&'a ExecutionBudget>,
    pub authorize: Option<(AuthorizeFn<C>, usize)>,
}

/// Schema-adapter hooks for publishing and accounting one output shape.
#[doc(hidden)]
pub struct RowHooks<T, D, O> {
    pub publish: fn(crate::wiring::output::Rows<T>, D) -> O,
    pub check: fn(&T, &ExecutionBudget) -> bool,
}

impl<T, D, O> RowHooks<T, D, O> {
    fn publish_error(self, error: ResolverError, root: bool, count: usize, destination: D) -> O {
        let rows = if root {
            crate::wiring::output::Rows::One(Err(error))
        } else {
            let mut results = Vec::with_capacity(count);
            for _ in 0..count {
                results.push(Err(error.clone()));
            }
            crate::wiring::output::Rows::Many(results)
        };
        (self.publish)(rows, destination)
    }
}

/// Shape-independent admission outcome for a [`RowBatch`].
enum Admission<'a, A> {
    /// At least one row is admitted and ready to resolve.
    Ready(&'a A, usize),
    /// Zero parent rows reached this selection.
    Empty,
    /// Argument coercion or field authorization failed.
    Denied(ResolverError, usize),
    /// Budget exhausted; caller must park forever until its execution boundary drops it.
    Stopped,
}

/// Admit `row` against the execution budget; row 0 is already admitted by `prepare`.
fn admit_row(row: usize, budget: Option<&ExecutionBudget>) -> bool {
    if row > 0 {
        let _ = crate::execution::ready(budget, || Ok(()), |(), _| true);
        !crate::execution::stopped(budget)
    } else {
        true
    }
}

impl<'a, C, P, A, D> RowBatch<'a, C, P, A, D>
where
    C: Copy + Send + 'a,
    P: Clone + Send + 'a,
    A: Sync + 'a,
    D: Send + 'a,
{
    fn prepare(&self) -> Admission<'a, A> {
        let count = if self.root { 1 } else { self.count };
        match crate::execution::admit_selection(self.budget, count, self.arguments.as_ref(), || {
            match self.authorize {
                Some((guard, field_index)) => guard(self.context, field_index),
                None => Ok(()),
            }
        }) {
            SelectionAdmission::Empty => Admission::Empty,
            SelectionAdmission::Admitted(arguments) => Admission::Ready(arguments, count),
            SelectionAdmission::Denied(error) => Admission::Denied(error, count),
            SelectionAdmission::Stopped => Admission::Stopped,
        }
    }

    /// Resolve one reached selection with shared admission and result accounting.
    /// Budgeted callers must enclose this work in an operation or mutation-root boundary.
    pub fn resolve<T, O, F>(
        self,
        resolver: impl Fn(C, P, usize, &'a A) -> F + Send + 'a,
        hooks: RowHooks<T, D, O>,
    ) -> Resolve<'a, O>
    where
        T: Send + 'a,
        O: Send + 'a,
        F: Future<Output = crate::Result<T>> + Send + 'a,
    {
        let admission = self.prepare();
        self.resolve_prepared(admission, resolver, hooks)
    }

    /// Keep a large unselected resolver out of the selected field's storage.
    /// Both factories invoke the selected resolver immediately. The fallback
    /// boxes the individual future before it enters the shared enum.
    pub fn resolve_bounded<T, O, F>(
        self,
        inline: impl Fn(C, P, usize, &'a A) -> F + Send + 'a,
        boxed: impl Fn(C, P, usize, &'a A) -> Resolve<'a, crate::Result<T>> + Send + 'a,
        hooks: RowHooks<T, D, O>,
    ) -> Resolve<'a, O>
    where
        T: Send + 'a,
        O: Send + 'a,
        F: Future<Output = crate::Result<T>> + Send + 'a,
    {
        // Common loader futures fit in 256 bytes. Leave headroom for
        // instrumentation without reserving arbitrary amounts per parent.
        const MAX_INLINE_BYTES: usize = 512;
        // A const branch prevents debug builds from instantiating both schedulers.
        if const { size_of::<F>() > MAX_INLINE_BYTES } {
            self.resolve(boxed, hooks)
        } else {
            self.resolve(inline, hooks)
        }
    }

    /// Run a loader-aware guard once for all reached rows of this selection.
    pub fn resolve_guarded<T, O, F>(
        self,
        resolver: AsyncRowResolver<'a, C, P, A, T>,
        hooks: RowHooks<T, D, O>,
        guard: impl FnOnce() -> F + Send + 'a,
    ) -> Resolve<'a, O>
    where
        T: Send + 'a,
        O: Send + 'a,
        F: Future<Output = crate::Result<()>> + Send + 'a,
    {
        let admission = self.prepare();
        let Admission::Ready(arguments, count) = admission else {
            return self.resolve_prepared(admission, resolver, hooks);
        };
        Box::pin(async move {
            match SelectionAdmission::Admitted(arguments)
                .authorize_async(self.budget, count, guard)
                .await
            {
                SelectionAdmission::Admitted(args) => {
                    self.resolve_rows(args, count, resolver, &hooks).await
                }
                SelectionAdmission::Denied(error) => {
                    hooks.publish_error(error, self.root, count, self.destination)
                }
                SelectionAdmission::Stopped => std::future::pending().await,
                SelectionAdmission::Empty => unreachable!("already admitted"),
            }
        })
    }

    fn resolve_prepared<T: Send + 'a, O: Send + 'a, F>(
        self,
        admission: Admission<'a, A>,
        resolver: impl Fn(C, P, usize, &'a A) -> F + Send + 'a,
        hooks: RowHooks<T, D, O>,
    ) -> Resolve<'a, O>
    where
        F: Future<Output = crate::Result<T>> + Send + 'a,
    {
        let (arguments, count) = match admission {
            Admission::Ready(arguments, count) => (arguments, count),
            Admission::Empty => {
                let output = (hooks.publish)(
                    crate::wiring::output::Rows::Many(Vec::new()),
                    self.destination,
                );
                return Box::pin(std::future::ready(output));
            }
            Admission::Denied(error, count) => {
                let output = hooks.publish_error(error, self.root, count, self.destination);
                return Box::pin(std::future::ready(output));
            }
            Admission::Stopped => return Box::pin(std::future::pending()),
        };
        Box::pin(self.resolve_rows(arguments, count, resolver, &hooks))
    }

    fn resolve_rows<T: Send + 'a, O: Send + 'a, F, R>(
        self,
        arguments: &'a A,
        count: usize,
        resolver: R,
        hooks: &RowHooks<T, D, O>,
    ) -> impl Future<Output = O> + Send + 'a + use<'a, C, P, A, D, T, O, F, R>
    where
        R: Fn(C, P, usize, &'a A) -> F + Send + 'a,
        F: Future<Output = crate::Result<T>> + Send + 'a,
    {
        let RowHooks { publish, check } = *hooks;
        let Self {
            context,
            root,
            parents,
            destination,
            budget,
            ..
        } = self;
        async move {
            if root || count == 1 {
                if crate::execution::stopped(budget) {
                    return std::future::pending().await;
                }
                let result = resolver(context, parents, 0, arguments).await;
                if crate::execution::stopped(budget) {
                    return std::future::pending().await;
                }
                if let Ok(value) = &result
                    && !crate::execution::check_result(budget, value, check)
                {
                    return std::future::pending().await;
                }
                publish(crate::wiring::output::Rows::One(result), destination)
            } else {
                // Row zero is already charged. No budget can admit more
                // than its remaining calls, even if other fields run first.
                let capacity = budget.map_or(count, |b| b.row_capacity(count));
                let mut slots = Vec::with_capacity(capacity);
                for row in 0..count {
                    if !admit_row(row, budget) {
                        return std::future::pending().await;
                    }
                    let future = resolver(context, parents.clone(), row, arguments);
                    slots.push(crate::execution::FieldSlot::Running { future });
                }
                let results = crate::execution::join_fields(slots, budget, check).await;
                publish(crate::wiring::output::Rows::Many(results), destination)
            }
        }
    }

    /// Resolve synchronous meta-fields without allocating an async state machine.
    /// Requires the same budget boundary as [`Self::resolve`].
    pub fn resolve_ready<T, O>(
        self,
        resolver: ReadyRowResolver<'a, C, P, A, T>,
        hooks: RowHooks<T, D, O>,
    ) -> Resolve<'a, O>
    where
        T: Send + 'a,
        O: Send + 'a,
    {
        let (arguments, count) = match self.prepare() {
            Admission::Ready(arguments, count) => (arguments, count),
            Admission::Empty => {
                let output = (hooks.publish)(
                    crate::wiring::output::Rows::Many(Vec::new()),
                    self.destination,
                );
                return Box::pin(std::future::ready(output));
            }
            Admission::Denied(error, count) => {
                let output = hooks.publish_error(error, self.root, count, self.destination);
                return Box::pin(std::future::ready(output));
            }
            Admission::Stopped => return Box::pin(std::future::pending()),
        };
        let output = if self.root || count == 1 {
            let result = resolver(self.context, self.parents, 0, arguments);
            if let Ok(value) = &result
                && !crate::execution::check_result(self.budget, value, hooks.check)
            {
                return Box::pin(std::future::pending());
            }
            (hooks.publish)(crate::wiring::output::Rows::One(result), self.destination)
        } else {
            let mut results = Vec::with_capacity(count);
            for row in 0..count {
                if !admit_row(row, self.budget) {
                    return Box::pin(std::future::pending());
                }
                let result = resolver(self.context, self.parents.clone(), row, arguments);
                if let Ok(value) = &result
                    && !crate::execution::check_result(self.budget, value, hooks.check)
                {
                    return Box::pin(std::future::pending());
                }
                results.push(result);
            }
            (hooks.publish)(crate::wiring::output::Rows::Many(results), self.destination)
        };
        Box::pin(std::future::ready(output))
    }
}

/// Published typed results and shared parents for descendant work.
pub struct Publication<C, P> {
    /// Results normalized by the shared output shape protocol.
    pub column: C,
    /// Frozen object parents, or None for scalar output.
    pub parents: Option<P>,
}
/// Schema-level resolver dispatch, independent of registered operations.
///
/// Custom adapters use [`Plan::selections`] and [`Plan::select`] together.
/// Bind arguments once per selection ID and allocate destinations in
/// [`Selected::execution_fields`] order. Each visit has an independent slot.
pub trait Dispatch: Send + Sync {
    /// Error behavior for the current execution.
    fn on_error(context: Self::Context<'_>) -> crate::execution::ErrorBehavior;
    /// Active operation budget, if any.
    fn budget<'a>(context: Self::Context<'a>) -> Option<&'a ExecutionBudget>
    where
        Self: 'a;
    /// Build an empty root after cancellation without invoking its resolver.
    fn aborted_root<'a>(field: usize, error: Option<ResolverError>) -> Self::Column<'a>
    where
        Self: 'a;
    /// Whether an unexecuted root must propagate null to the whole response.
    fn root_required(field: usize) -> bool;
    /// Borrowed API and request context, separate from schema identity.
    type Context<'a>: Copy + Send + Sync
    where
        Self: 'a;
    /// Tagged borrowed slices of concrete application models.
    type Parents<'a>: Clone + Send + Sync
    where
        Self: 'a;
    /// One exclusively borrowed model column, consumed during publication.
    type Destination<'a>: Send
    where
        Self: 'a;
    /// Schema field's typed argument owner.
    type Arguments<'a>: Send + Sync
    where
        Self: 'a;
    /// Schema field's typed output column.
    type Column<'a>: Column<'a> + Send
    where
        Self: 'a;
    /// Select the root parent.
    fn root<'a>() -> Self::Parents<'a>
    where
        Self: 'a;
    /// Attach an optional selection view without changing disabled adapter layouts.
    #[allow(
        clippy::inline_always,
        reason = "The disabled adapter must erase even in unoptimized builds."
    )]
    #[inline(always)]
    fn selection_context<'a>(
        context: Self::Context<'a>,
        _selected: &'a Selected<'a>,
        _index: usize,
    ) -> Self::Context<'a>
    where
        Self: 'a,
    {
        context
    }
    /// Generated adapters prune concrete variants with no parent rows.
    #[doc(hidden)]
    fn has_rows<'a>(_parents: &Self::Parents<'a>, _owner: usize) -> bool
    where
        Self: 'a,
    {
        true
    }
    /// Split one generated branch into the current column and disjoint child
    /// storage. Custom adapters using Plan::select always supply flat spans.
    #[doc(hidden)]
    fn split_branch<'a>(
        _destination: &mut Option<Self::Destination<'a>>,
        _output: Option<usize>,
        _count: usize,
    ) -> Vec<Option<Self::Destination<'a>>>
    where
        Self: 'a,
    {
        unreachable!("incremental storage requires generated dispatch")
    }
    /// Invoke a field's existing application resolver over its parent rows.
    fn resolve<'a>(
        context: Self::Context<'a>,
        field: usize,
        parents: Self::Parents<'a>,
        arguments: &'a Result<Self::Arguments<'a>, InputError>,
        destination: Option<Self::Destination<'a>>,
    ) -> Resolve<'a, Publication<Self::Column<'a>, Self::Parents<'a>>>
    where
        Self: 'a;
}
/// A generated sum of concrete columns; delegates policy to `output::Shape`.
pub trait Column<'a> {
    /// Whether publication observed no errors or non-null nulls in this column.
    fn is_clean(&self) -> bool;
    /// Complete one row; object leaves call back into child field connections.
    fn complete(
        &mut self,
        row: usize,
        cx: &mut Completion<'_>,
        object: impl FnMut(crate::wiring::output::ObjectRow, &mut Completion<'_>) -> CompletionStatus,
    ) -> CompletionStatus;
    /// Encode one row with the existing JSON adapter.
    ///
    /// # Errors
    /// Returns an error if a scalar or the object callback fails to encode.
    fn write(
        &self,
        row: usize,
        output: &mut Buffer<'_>,
        object: impl FnMut(crate::wiring::output::ObjectRow, &mut Buffer<'_>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted>;
}

struct Node<C> {
    key: Arc<str>,
    locations: super::FieldLocations,
    owner: usize,
    column: C,
    children: Vec<Node<C>>,
}
fn subtree_destinations<'a, T>(
    mut steps: &'a [super::plan::Step],
    mut destinations: &'a mut [Option<T>],
    count: usize,
) -> impl ExactSizeIterator<Item = (&'a [super::plan::Step], &'a mut [Option<T>])> {
    (0..count).map(move |_| {
        let (child_steps, rest) = steps.split_at(steps[0].len);
        steps = rest;
        let (child_destinations, rest) =
            std::mem::take(&mut destinations).split_at_mut(child_steps.len());
        destinations = rest;
        (child_steps, child_destinations)
    })
}
// Flat plans split the prebound schedule into disjoint spans. Shared plans
// instead split a reusable storage tree one level at a time, only descending
// into the concrete types present in each batch.
enum Children<'work, T> {
    Flat(&'work [super::plan::Step], &'work mut [Option<T>]),
    Branches(Vec<Option<T>>),
}

struct Work<'work, T> {
    index: usize,
    destination: Option<T>,
    children: Children<'work, T>,
}

fn branch<'a, 'work, D: Dispatch + 'a>(
    selected: &Selected<'_>,
    index: usize,
    mut destination: Option<D::Destination<'a>>,
) -> Work<'work, D::Destination<'a>> {
    let field = selected.selections[index].field;
    let branches = D::split_branch(
        &mut destination,
        selected.plan.schema().fields[field].output,
        selected.order.fields(index + 1).len(),
    );
    Work {
        index,
        destination,
        children: Children::Branches(branches),
    }
}

fn split_work<'a, 'work, D: Dispatch + 'a>(
    selected: &Selected<'_>,
    steps: &'work [super::plan::Step],
    destinations: &'work mut [Option<D::Destination<'a>>],
) -> Work<'work, D::Destination<'a>> {
    let (destination, descendants) = destinations.split_first_mut().expect("subtree destination");
    let index = steps[0].index;
    if selected.branching(index) {
        branch::<D>(selected, index, destination.take())
    } else {
        Work {
            index,
            destination: destination.take(),
            children: Children::Flat(&steps[1..], descendants),
        }
    }
}

fn subtree<'a: 'work, 'work, D: Dispatch + 'a>(
    dispatch: D::Context<'a>,
    selected: &'a Selected<'a>,
    work: Work<'work, D::Destination<'a>>,
    parents: D::Parents<'a>,
    arguments: &'a [Result<D::Arguments<'a>, InputError>],
) -> Resolve<'work, Node<D::Column<'a>>> {
    let Work {
        index,
        destination,
        children,
    } = work;
    Box::pin(async move {
        let field = selected.selections[index].field;
        let publication = D::resolve(
            D::selection_context(dispatch, selected, index),
            field,
            parents,
            &arguments[index],
            destination,
        )
        .await;
        finish_subtree::<D>(dispatch, selected, index, children, publication, arguments).await
    })
}
#[allow(
    clippy::manual_async_fn,
    reason = "Keep Send explicit for associated dispatch types."
)]
fn finish_subtree<'a: 'work, 'work, D: Dispatch + 'a>(
    dispatch: D::Context<'a>,
    selected: &'a Selected<'a>,
    index: usize,
    work: Children<'work, D::Destination<'a>>,
    publication: Publication<D::Column<'a>, D::Parents<'a>>,
    arguments: &'a [Result<D::Arguments<'a>, InputError>],
) -> impl Future<Output = Node<D::Column<'a>>> + Send + 'work {
    async move {
        let fields = selected.order.fields(index + 1);
        let mut children = if let Some(parents) = publication.parents {
            // Fields of a concrete owner usually occur together. Project its
            // batch once per run, before splitting storage or boxing futures.
            let schema = selected.plan.schema();
            let mut last = None;
            let mut has_rows = |child: usize| {
                let field = selected.selections[child].field;
                let owner = schema.fields[field].owner;
                if let Some((previous, present)) = last
                    && previous == owner
                {
                    return present;
                }
                let present = D::has_rows(&parents, owner);
                last = Some((owner, present));
                present
            };
            let resolve = |work| subtree::<D>(dispatch, selected, work, parents.clone(), arguments);
            match work {
                Children::Flat(steps, destinations) => {
                    let spans = subtree_destinations(steps, destinations, fields.len());
                    let run = |(steps, destinations)| {
                        resolve(split_work::<D>(selected, steps, destinations))
                    };
                    // Keep the exact size hint when all batches are populated.
                    // On a miss, consume every span but only check the suffix.
                    if let Some(empty) = fields.iter().position(|&child| !has_rows(child)) {
                        gqlift_loader::rows_unpin(spans.enumerate().filter_map(|(i, span)| {
                            (i < empty || (i > empty && has_rows(span.0[0].index)))
                                .then(|| run(span))
                        }))
                        .await
                    } else {
                        gqlift_loader::rows_unpin(spans.map(run)).await
                    }
                }
                Children::Branches(branches) => {
                    gqlift_loader::rows_unpin(fields.iter().zip(branches).filter_map(
                        |(&child, destination)| {
                            has_rows(child)
                                .then(|| resolve(branch::<D>(selected, child, destination)))
                        },
                    ))
                    .await
                }
            }
        } else {
            assert_eq!(fields, [] as [usize; 0]);
            Vec::new()
        };
        let selection = &selected.selections[index];
        let field = &selected.plan.schema().fields[selection.field];
        // Bound order can interleave concrete types. Group only after resolver
        // work so batching is unchanged and each type retains response order.
        if children.len() > LINEAR_CHILDREN && field.objects.len() > 1 {
            children.sort_by_key(|child| child.owner);
        }
        Node {
            key: Arc::clone(&selection.key),
            locations: selected.locations[index].clone(),
            owner: field.owner,
            column: publication.column,
            children,
        }
    }
}
// For short lists a bounded scan costs less than grouping and binary search.
// Both completion and encoding check the owner within this candidate slice.
const LINEAR_CHILDREN: usize = 16;

fn child_range<C>(children: &[Node<C>], owner: usize) -> std::ops::Range<usize> {
    if children.len() <= LINEAR_CHILDREN {
        return 0..children.len();
    }
    let first = children[0].owner;
    let last = children[children.len() - 1].owner;
    if owner < first || owner > last {
        return 0..0;
    }
    let start = if owner == first {
        0
    } else {
        children.partition_point(|child| child.owner < owner)
    };
    let end = if owner == last {
        children.len()
    } else {
        start + children[start..].partition_point(|child| child.owner == owner)
    };
    start..end
}

#[test]
fn owner_ranges_match_filtering_for_sparse_and_single_type_batches() {
    let children = [2, 4, 7]
        .into_iter()
        .flat_map(|owner| std::iter::repeat_n(owner, LINEAR_CHILDREN + 1))
        .map(|owner| Node {
            key: Arc::from("field"),
            locations: super::FieldLocations::Known(Arc::default()),
            owner,
            column: (),
            children: Vec::new(),
        })
        .collect::<Vec<_>>();
    for len in LINEAR_CHILDREN + 1..=children.len() {
        let batch = &children[..len];
        for owner in 0..=8 {
            let expected = (0..len).filter(|&i| batch[i].owner == owner);
            assert!(child_range(batch, owner).eq(expected));
        }
    }
}

impl<'a, C: Column<'a>> Node<C> {
    fn is_clean(&self) -> bool {
        self.column.is_clean() && self.children.iter().all(Self::is_clean)
    }
    fn complete_at(&mut self, cx: &mut Completion<'_>) -> CompletionStatus {
        cx.field_with_locations(
            FieldKey::Runtime(Arc::clone(&self.key)),
            Some(self.locations.clone()),
            |cx| self.complete(0, cx),
        )
    }
    fn complete_root(
        &mut self,
        errors: &mut Vec<FieldError>,
        on_error: crate::execution::ErrorBehavior,
    ) -> CompletionStatus {
        let clean = self.is_clean();
        if clean && !cfg!(debug_assertions) {
            return CompletionStatus::Complete;
        }
        let mut scratch = Vec::new();
        let status = self.complete_at(
            &mut Completion::builder()
                .errors(if clean { &mut scratch } else { errors })
                .on_error(on_error)
                .build(),
        );
        if clean {
            debug_assert!(
                !status.propagates_null() && scratch.is_empty(),
                "clean dynamic root must produce no completion failures"
            );
            return CompletionStatus::Complete;
        }
        status
    }
    fn complete(&mut self, row: usize, cx: &mut Completion<'_>) -> CompletionStatus {
        let children = &mut self.children;
        self.column.complete(row, cx, |row, cx| {
            let mut status = CompletionStatus::Complete;
            let range = child_range(children, row.object);
            for child in children[range]
                .iter_mut()
                .filter(|child| child.owner == row.object)
            {
                status.merge(cx.field_with_locations(
                    FieldKey::Runtime(Arc::clone(&child.key)),
                    Some(child.locations.clone()),
                    |cx| child.complete(row.index, cx),
                ));
            }
            status
        })
    }
    fn write(&self, row: usize, output: &mut Buffer<'_>) -> Result<(), Aborted> {
        self.column.write(row, output, |row, output| {
            let mut writer = ObjectWriter::new(output);
            let range = child_range(&self.children, row.object);
            for child in self.children[range]
                .iter()
                .filter(|child| child.owner == row.object)
            {
                writer.field(&child.key, |output| child.write(row.index, output))?;
            }
            writer.finish()
        })
    }
}
/// Completed interpreted response columns, using common response/error handling.
pub struct Data<C> {
    roots: Vec<Node<C>>,
}
impl<'a, C: Column<'a>> crate::execution::Completed<'a> for Data<C> {
    fn take_errors(
        &mut self,
        errors: &mut Vec<FieldError>,
        on_error: crate::execution::ErrorBehavior,
    ) -> CompletionStatus {
        let clean = self.roots.iter().all(Node::is_clean);
        if clean && !cfg!(debug_assertions) {
            return CompletionStatus::Complete;
        }
        let mut scratch = Vec::new();
        let mut cx = Completion::builder()
            .errors(if clean { &mut scratch } else { errors })
            .on_error(on_error)
            .build();
        let mut status = CompletionStatus::Complete;
        for root in &mut self.roots {
            status.merge(root.complete_at(&mut cx));
        }
        if clean {
            debug_assert!(
                !status.propagates_null() && scratch.is_empty(),
                "clean dynamic columns must produce no completion failures"
            );
            return CompletionStatus::Complete;
        }
        status
    }
    fn encode_data(&self, output: &mut Buffer<'_>) -> Result<(), Aborted> {
        let mut writer = ObjectWriter::new(output);
        for root in &self.roots {
            writer.field(&root.key, |output| root.write(0, output))?;
        }
        writer.finish()
    }
}
/// Execute dependency subtrees using the cached bound traversal schedule.
/// Destinations must follow `Selected::execution_fields`.
/// Callers drive this future with the application's shared loader driver.
/// This function owns budget cancellation for the query or each serial mutation root.
///
/// # Panics
/// Panics when polled if arguments do not match the plan's selections or
/// destinations do not match its bound traversal schedule.
pub fn execute<'a, D: Dispatch + 'a>(
    dispatch: D::Context<'a>,
    plan: &'a Plan,
    selected_fields: &'a Selected<'a>,
    arguments: &'a [Result<D::Arguments<'a>, InputError>],
    mut destinations: Vec<Option<D::Destination<'a>>>,
) -> impl Future<Output = Response<'a, Data<D::Column<'a>>>> + Send + 'a {
    let work = async move {
        assert!(
            std::ptr::eq(plan, selected_fields.plan),
            "selection state belongs to another plan"
        );
        assert_eq!(arguments.len(), selected_fields.selections.len());
        assert_eq!(destinations.len(), selected_fields.schedule.len());
        let mut roots = subtree_destinations(
            &selected_fields.schedule,
            &mut destinations,
            selected_fields.order.fields(0).len(),
        );
        let on_error = D::on_error(dispatch);
        if plan.kind() == Kind::Mutation {
            let mut mutation_roots = crate::execution::MutationRoots::default();
            let mut completed = Vec::with_capacity(roots.len());
            let mut errors = Vec::new();
            let mut status = CompletionStatus::Complete;
            for (steps, destinations) in roots {
                let index = steps[0].index;
                let selected = &selected_fields.selections[index];
                let empty = move |error| -> Node<D::Column<'a>> {
                    Node {
                        key: Arc::clone(&selected.key),
                        locations: selected_fields.locations[index].clone(),
                        owner: plan.schema().fields[selected.field].owner,
                        column: D::aborted_root(selected.field, error),
                        children: Vec::new(),
                    }
                };
                let root = if let Some(skipped) = mutation_roots.skipped_status(
                    D::budget(dispatch),
                    on_error,
                    D::root_required(selected.field),
                ) {
                    status = skipped;
                    empty(None)
                } else {
                    let mut root = crate::execution::root(
                        D::budget(dispatch),
                        subtree::<D>(
                            dispatch,
                            selected_fields,
                            split_work::<D>(selected_fields, steps, destinations),
                            D::root(),
                            arguments,
                        ),
                        move |error| empty(Some(error)),
                    )
                    .await;
                    status = root.complete_root(&mut errors, on_error);
                    root
                };
                completed.push(root);
                if status.propagates_null() {
                    break;
                }
            }
            wiring::completed(Data { roots: completed }, errors, status)
        } else if roots.len() == 1 {
            let (steps, destinations) = roots.next().expect("single root");
            let root = subtree::<D>(
                dispatch,
                selected_fields,
                split_work::<D>(selected_fields, steps, destinations),
                D::root(),
                arguments,
            )
            .await;
            wiring::complete(Data { roots: vec![root] }, on_error)
        } else {
            let roots = gqlift_loader::rows_unpin(roots.map(|(steps, destinations)| {
                subtree::<D>(
                    dispatch,
                    selected_fields,
                    split_work::<D>(selected_fields, steps, destinations),
                    D::root(),
                    arguments,
                )
            }))
            .await;
            wiring::complete(Data { roots }, on_error)
        }
    };
    // Each mutation root owns its cancellation boundary.
    let query_budget = match plan.kind() {
        Kind::Mutation => None,
        _ => D::budget(dispatch),
    };
    crate::execution::optional_query(query_budget, work)
}
/// Execute a subscription event from an already published root value.
/// Each event owns its budget cancellation boundary.
/// The generated adapter owns root publication and source-specific storage.
/// Destinations must follow `Selected::event_fields`, including the unused root
/// slot. The bound traversal spans are reused; all destination borrows and
/// descendant futures remain local to this execution attempt.
#[doc(hidden)]
pub fn execute_event<'a, D: Dispatch + 'a>(
    dispatch: D::Context<'a>,
    plan: &'a Plan,
    selected: &'a Selected<'a>,
    arguments: &'a [Result<D::Arguments<'a>, InputError>],
    mut destinations: Vec<Option<D::Destination<'a>>>,
    publication: Publication<D::Column<'a>, D::Parents<'a>>,
) -> impl Future<Output = Response<'a, Data<D::Column<'a>>>> + Send + 'a {
    let work = async move {
        assert_eq!(plan.kind(), Kind::Subscription);
        assert!(std::ptr::eq(plan, selected.plan));
        assert_eq!(arguments.len(), selected.selections.len());
        assert_eq!(destinations.len(), selected.schedule.len());
        assert_eq!(selected.order.fields(0).len(), 1);
        let work = split_work::<D>(selected, &selected.schedule, &mut destinations);
        let root = finish_subtree::<D>(
            dispatch,
            selected,
            work.index,
            work.children,
            publication,
            arguments,
        )
        .await;
        wiring::complete(Data { roots: vec![root] }, D::on_error(dispatch))
    };
    crate::execution::optional_query(D::budget(dispatch), work)
}
