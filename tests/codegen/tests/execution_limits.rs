//! Execution budgets preserve completion, cancellation, and compiled/dynamic parity.

use std::{
    borrow::Cow,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    execution::{ExecutionBudget, ExecutionLimits},
};
use gqlift_loader::{Loader, Source, SourceRows};
use serde_json::{Value, json};

mod schema {
    gqlift::include_schema!("execution-limits.rs");
}

mod registered_only {
    gqlift::include_schema!("execution-limits-registered.rs");
}

struct RegisteredOnlyApi;
impl registered_only::Schema for RegisteredOnlyApi {
    type Request = ();
    type Loaders = ();
}
#[allow(clippy::unused_async_trait_impl)]
impl registered_only::objects::query::Resolvers for RegisteredOnlyApi {
    async fn resolve_values<'a>(
        &'a self,
        _: registered_only::objects::query::context::Values<'a, Self>,
    ) -> gqlift::Result<Vec<i32>> {
        Ok(vec![1, 2, 3])
    }
}

#[derive(Default)]
struct Api {
    calls: Mutex<Vec<&'static str>>,
    dropped: AtomicUsize,
    fetches: Arc<AtomicUsize>,
    fetch_drops: Arc<AtomicUsize>,
    pending_backend: bool,
}

impl Api {
    fn call(&self, name: &'static str) {
        self.calls.lock().unwrap().push(name);
    }
    fn loaders(&self) -> Loader<Records> {
        Loader::new(Records {
            fetches: Arc::clone(&self.fetches),
            dropped: Arc::clone(&self.fetch_drops),
            pending: self.pending_backend,
        })
    }
}

struct Records {
    fetches: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
    pending: bool,
}
impl Source for Records {
    type Context = ();
    type Key = usize;
    type Value = i32;
    type Error = gqlift::ResolverError;
    async fn fetch(&self, (): &(), keys: &[usize]) -> SourceRows<usize, i32, Self::Error> {
        self.fetches.fetch_add(1, Ordering::Relaxed);
        let _drop = Pending(&self.dropped);
        if self.pending {
            std::future::pending::<()>().await;
        }
        Ok(keys.iter().map(|&key| (key, Ok(9))).collect())
    }
}

struct Pending<'a>(&'a AtomicUsize);
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = Loader<Records>;
}

impl schema::Models for Api {
    type Node = usize;
}

#[allow(clippy::unused_async_trait_impl)]
impl schema::objects::query::Resolvers for Api {
    async fn resolve_done<'a>(
        &'a self,
        _: schema::objects::query::context::Done<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        self.call("done");
        Ok(Cow::Borrowed("done"))
    }
    fn resolve_pending<'a>(
        &'a self,
        _: schema::objects::query::context::Pending<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.call("pending");
        async move {
            let _drop = Pending(&self.dropped);
            std::future::pending().await
        }
    }
    async fn resolve_nullable<'a>(
        &'a self,
        _: schema::objects::query::context::Nullable<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        self.call("nullable");
        Ok(Some(Cow::Borrowed("value")))
    }
    async fn resolve_node<'a>(
        &'a self,
        _: schema::objects::query::context::Node<'a, Self>,
    ) -> gqlift::Result<usize> {
        self.call("node");
        Ok(0)
    }
    async fn resolve_maybe_node<'a>(
        &'a self,
        _: schema::objects::query::context::MaybeNode<'a, Self>,
    ) -> gqlift::Result<Option<usize>> {
        self.call("maybeNode");
        Ok(Some(0))
    }
    async fn resolve_people<'a>(
        &'a self,
        _: schema::objects::query::context::People<'a, Self>,
    ) -> gqlift::Result<Vec<usize>> {
        self.call("people");
        Ok(vec![0, 1, 2])
    }
    async fn resolve_numbers<'a>(
        &'a self,
        _: schema::objects::query::context::Numbers<'a, Self>,
    ) -> gqlift::Result<Option<Vec<i32>>> {
        self.call("numbers");
        Ok(Some(vec![1, 2, 3]))
    }
    async fn resolve_matrix<'a>(
        &'a self,
        _: schema::objects::query::context::Matrix<'a, Self>,
    ) -> gqlift::Result<Option<Vec<Option<Vec<Option<i32>>>>>> {
        self.call("matrix");
        Ok(Some(vec![
            Some(vec![Some(1), None]),
            None,
            Some(vec![Some(3)]),
        ]))
    }
    async fn resolve_argument<'a>(
        &'a self,
        _: schema::objects::query::context::Argument<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        self.call("argument");
        Ok(Some(Cow::Borrowed("argument")))
    }
    async fn resolve_empty<'a>(
        &'a self,
        _: schema::objects::query::context::Empty<'a, Self>,
    ) -> gqlift::Result<Vec<i32>> {
        self.call("empty");
        Ok(vec![])
    }
    async fn resolve_loaded<'a>(
        &'a self,
        cx: schema::objects::query::context::Loaded<'a, Self>,
    ) -> gqlift::Result<Option<i32>> {
        self.call("loaded");
        Ok(Some(*cx.loaders.load(0).await?))
    }
    async fn resolve_delayed_numbers<'a>(
        &'a self,
        _: schema::objects::query::context::DelayedNumbers<'a, Self>,
    ) -> gqlift::Result<Option<Vec<i32>>> {
        self.call("delayedNumbers");
        let mut yielded = false;
        std::future::poll_fn(|cx| {
            if std::mem::replace(&mut yielded, true) {
                std::task::Poll::Ready(())
            } else {
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        })
        .await;
        Ok(Some(vec![1, 2, 3]))
    }
}

#[allow(clippy::unused_async_trait_impl)]
impl schema::objects::node::Resolvers for Api {
    async fn resolve_next<'a>(
        &'a self,
        cx: schema::objects::node::context::Next<'a, Self>,
    ) -> gqlift::Result<Option<usize>> {
        self.call("next");
        Ok(Some(cx.parent + 1))
    }
    async fn resolve_name<'a>(
        &'a self,
        _: schema::objects::node::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        self.call("name");
        Ok(Cow::Borrowed("name"))
    }
    async fn resolve_optional<'a>(
        &'a self,
        _: schema::objects::node::context::Optional<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        self.call("optional");
        Ok(Some(Cow::Borrowed("optional")))
    }
}

#[allow(clippy::unused_async_trait_impl)]
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_node<'a>(
        &'a self,
        _: schema::objects::mutation::context::Node<'a, Self>,
    ) -> gqlift::Result<Option<usize>> {
        self.call("mutationNode");
        Ok(Some(0))
    }
    async fn resolve_required_node<'a>(
        &'a self,
        _: schema::objects::mutation::context::RequiredNode<'a, Self>,
    ) -> gqlift::Result<usize> {
        self.call("mutationNode");
        Ok(0)
    }
    async fn resolve_people<'a>(
        &'a self,
        _: schema::objects::mutation::context::People<'a, Self>,
    ) -> gqlift::Result<Option<Vec<usize>>> {
        self.call("mutationPeople");
        Ok(Some(vec![0, 1, 2]))
    }
    async fn resolve_values<'a>(
        &'a self,
        _: schema::objects::mutation::context::Values<'a, Self>,
    ) -> gqlift::Result<Option<Vec<i32>>> {
        self.call("mutationValues");
        Ok(Some(vec![1, 2, 3]))
    }
    async fn resolve_fails<'a>(
        &'a self,
        _: schema::objects::mutation::context::Fails<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        self.call("fails");
        Err(gqlift::ResolverError::new(
            "ordinary failure",
            "application_error",
        ))
    }
    async fn resolve_first<'a>(
        &'a self,
        _: schema::objects::mutation::context::First<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        self.call("first");
        Ok(Some(Cow::Borrowed("first")))
    }
    async fn resolve_second<'a>(
        &'a self,
        _: schema::objects::mutation::context::Second<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        self.call("second");
        Ok(Cow::Borrowed("second"))
    }
    async fn resolve_third<'a>(
        &'a self,
        _: schema::objects::mutation::context::Third<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        self.call("third");
        Ok(Some(Cow::Borrowed("third")))
    }
}

fn execute(
    name: &str,
    dynamic: bool,
    api: &Api,
    budget: &ExecutionBudget,
    variables: &Value,
) -> Value {
    execute_with_behavior(
        name,
        dynamic,
        api,
        budget,
        variables,
        gqlift::execution::ErrorBehavior::Propagate,
    )
}

fn execute_with_behavior(
    name: &str,
    dynamic: bool,
    api: &Api,
    budget: &ExecutionBudget,
    variables: &Value,
    behavior: gqlift::execution::ErrorBehavior,
) -> Value {
    use gqlift::{operation::Registered, schema::Executable};
    let operation = schema::registered::Operation::by_name(name).unwrap();
    let request = ();
    let loaders = api.loaders();
    let context = ResolverContext::borrowed(&request, &loaders).with_on_error(behavior);
    let mut output = Vec::new();
    let status = if dynamic {
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter
            .prepare(operation.document(), Some(name))
            .unwrap();
        block_on(<schema::Definition as Executable<Api>>::run_dynamic_into(
            api,
            context.with_budget(budget),
            &plan,
            variables,
            &mut output,
        ))
        .unwrap()
    } else {
        block_on(schema::Definition::run_registered_into(
            operation,
            api,
            context.with_budget(budget),
            variables,
            &mut output,
        ))
        .unwrap()
    };
    let value: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(
        status.status,
        if value.get("errors").is_some() {
            gqlift::operation::ExecutionStatus::FieldErrors
        } else {
            gqlift::operation::ExecutionStatus::Success
        }
    );
    value
}

#[test]
fn exhausted_query_calls_cancel_pending_work_and_discard_completed_siblings() {
    for dynamic in [false, true] {
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(2).build());
        let output = execute("Cancel", dynamic, &api, &budget, &json!({}));
        assert_eq!(output["data"], Value::Null);
        assert_eq!(
            *api.calls.lock().unwrap(),
            if dynamic {
                vec!["done", "pending"]
            } else {
                vec!["pending"]
            }
        );
        assert_eq!(api.dropped.load(Ordering::Relaxed), usize::from(dynamic));
        assert_eq!(budget.stats().resolver_calls, 2);
        assert!(budget.stats().stopped);
        let errors = output["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["extensions"]["code"], "execution_limit");
        assert!(errors[0].get("path").is_none());
    }
}

#[test]
fn query_budget_failure_discards_data_at_nullable_and_required_boundaries() {
    for dynamic in [false, true] {
        for name in ["Bubble", "CancelRequired"] {
            let api = Api::default();
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(2).build());
            let output = execute(name, dynamic, &api, &budget, &json!({}));
            assert_eq!(output["data"], Value::Null, "{name} {output}");
            assert!(
                output["errors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|error| error["extensions"]["code"] == "execution_limit")
            );
        }
    }
}

#[test]
fn returned_lists_are_checked_before_publication_without_truncation() {
    for dynamic in [false, true] {
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_list_items(2).build());
        let output = execute("Lists", dynamic, &api, &budget, &json!({}));
        assert_eq!(output["data"], Value::Null);
        assert_eq!(*api.calls.lock().unwrap(), ["done", "numbers"]);
        assert!(output["errors"][0].get("path").is_none());
        assert_eq!(output["errors"][0]["extensions"]["resource"], "list_items");
        assert_eq!(budget.stats().list_items, 0);
        for maximum in [5, 6] {
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_list_items(maximum).build());
            let output = execute("Matrix", dynamic, &Api::default(), &budget, &json!({}));
            if maximum == 6 {
                assert_eq!(output, json!({"data":{"matrix":[[1,null],null,[3]]}}));
                assert_eq!(budget.stats().list_items, 6);
            } else {
                assert_eq!(output["data"], Value::Null);
                assert!(budget.stats().stopped);
            }
        }
    }
}

#[test]
fn call_budget_counts_parent_rows_and_list_nullability_is_preserved() {
    for dynamic in [false, true] {
        for name in ["Rows", "RequiredRows"] {
            let api = Api::default();
            let budget = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_resolver_calls(3)
                    .max_list_items(3)
                    .build(),
            );
            let output = execute(name, dynamic, &api, &budget, &json!({}));
            assert_eq!(budget.stats().resolver_calls, 3);
            assert_eq!(budget.stats().list_items, 3);
            assert_eq!(output["data"], Value::Null);
            if name == "Rows" {
                assert!(output["errors"][0].get("path").is_none());
            }
        }
    }
}

#[test]
fn serial_mutations_stop_resolver_calls_after_a_limit() {
    for dynamic in [false, true] {
        for name in ["Serial", "NullableSerial"] {
            let api = Api::default();
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(1).build());
            let output = execute(name, dynamic, &api, &budget, &json!({}));
            assert_eq!(*api.calls.lock().unwrap(), ["first"]);
            assert_eq!(
                output["data"],
                if name == "Serial" {
                    Value::Null
                } else {
                    json!({"a":"first", "b":null, "c":null})
                }
            );
        }
    }
}

#[test]
fn skipped_fields_and_fresh_budgets_do_not_reuse_consumption() {
    for dynamic in [false, true] {
        for _ in 0..2 {
            let api = Api::default();
            let budget = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_resolver_calls(2)
                    .max_list_items(0)
                    .build(),
            );
            let output = execute("Skipped", dynamic, &api, &budget, &json!({"skip":true}));
            assert_eq!(
                output,
                json!({"data":{"done":"done", "argument":"argument"}})
            );
            assert!(!budget.stats().stopped);
        }
    }
}

#[test]
fn flat_tasks_and_wide_root_chunks_share_one_budget() {
    for dynamic in [false, true] {
        for name in ["FlatBudget", "WideBudget"] {
            let api = Api::default();
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(4).build());
            let output = execute(name, dynamic, &api, &budget, &json!({}));
            assert!(api.calls.lock().unwrap().len() <= 4);
            assert_eq!(budget.stats().resolver_calls, 4);
            assert_eq!(output["errors"].as_array().unwrap().len(), 1);
            assert_eq!(output["data"], Value::Null);
        }
    }
}

#[test]
fn zero_budgets_allow_empty_lists_but_never_start_disallowed_calls() {
    for dynamic in [false, true] {
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_list_items(0).build());
        assert_eq!(
            execute("Empty", dynamic, &api, &budget, &json!({})),
            json!({"data":{"empty":[]}})
        );
        assert!(!budget.stats().stopped);
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(0).build());
        let output = execute("Empty", dynamic, &api, &budget, &json!({}));
        assert!(output["data"].is_null());
        assert_eq!(output["errors"][0]["extensions"]["code"], "execution_limit");
        assert!(api.calls.lock().unwrap().is_empty());
    }
}

#[test]
fn rejected_field_arguments_do_not_consume_a_resolver_call() {
    for dynamic in [false, true] {
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(1).build());
        let output = execute(
            "ArgumentFailure",
            dynamic,
            &api,
            &budget,
            &json!({"value":null}),
        );
        assert_eq!(output["data"], json!({"done":"done", "argument":null}));
        assert_eq!(budget.stats().resolver_calls, 1);
        assert!(!budget.stats().stopped);
        assert_eq!(*api.calls.lock().unwrap(), ["done"]);
    }
}

#[test]
fn cached_dynamic_plans_accept_a_fresh_budget_for_each_request() {
    use gqlift_server::{OperationRequest, Resolved, Resolver};
    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()
        .unwrap();
    let request = OperationRequest {
        document: gqlift_server::Document::Text("{ done argument(value:2) }"),
        operation_name: None,
    };
    let first = resolver.resolve(request).unwrap();
    let second = resolver.resolve(request).unwrap();
    let (Resolved::Dynamic(first_plan), Resolved::Dynamic(second_plan)) = (&first, &second) else {
        panic!("dynamic plans")
    };
    assert!(std::sync::Arc::ptr_eq(first_plan, second_plan));
    for (operation, maximum) in [(&first, 2), (&second, 1)] {
        let api = Api::default();
        let context = ResolverContext::new((), api.loaders());
        let budget = ExecutionBudget::new(
            ExecutionLimits::builder()
                .max_resolver_calls(maximum)
                .build(),
        );
        let mut bytes = vec![];
        let status = block_on(operation.run_into(
            &api,
            context.with_budget(&budget),
            &json!({}),
            &mut bytes,
        ))
        .unwrap();
        assert_eq!(budget.stats().resolver_calls, maximum);
        assert_eq!(
            status.status,
            if maximum == 2 {
                gqlift::operation::ExecutionStatus::Success
            } else {
                gqlift::operation::ExecutionStatus::FieldErrors
            }
        );
    }
}

struct WakeCounter(AtomicUsize);
impl std::task::Wake for WakeCounter {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn dropping_a_pending_mutation_root_releases_the_budget_waker() {
    use std::{
        future::{Future, pending},
        pin::pin,
        task::{Context, Waker},
    };

    let budget = ExecutionBudget::new(ExecutionLimits::default());
    let task = Arc::new(WakeCounter(AtomicUsize::new(0)));
    let weak = Arc::downgrade(&task);
    {
        let mut root = pin!(gqlift::execution::root(
            Some(&budget),
            pending::<()>(),
            |_| ()
        ));
        let waker = Waker::from(task);
        assert!(
            root.as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        drop(waker);
        assert!(weak.upgrade().is_some());
    }
    assert!(weak.upgrade().is_none());
}

#[test]
fn boundary_wakes_and_drops_every_pending_foreign_row_future() {
    use std::{
        future::{Future, pending},
        task::{Context, Poll},
    };

    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_list_items(0).build());
    let dropped = AtomicUsize::new(0);
    let calls = (0..50).map(|_| {
        gqlift::execution::field(
            Some(&budget),
            || async {
                let _drop = Pending(&dropped);
                pending::<gqlift::Result<()>>().await
            },
            |(), _| true,
        )
    });
    // Above futures-util's queue cutoff, each child gets a distinct waker.
    let mut boundary = Box::pin(gqlift::execution::root(
        Some(&budget),
        futures::future::join_all(calls),
        |error| vec![Err(error)],
    ));
    let wake = Arc::new(WakeCounter(AtomicUsize::new(0)));
    let waker = std::task::Waker::from(Arc::clone(&wake));
    let mut cx = Context::from_waker(&waker);
    assert!(boundary.as_mut().poll(&mut cx).is_pending());
    assert!(!budget.list_items(1));
    assert!(wake.0.load(Ordering::Relaxed) > 0);
    let Poll::Ready(results) = boundary.as_mut().poll(&mut cx) else {
        panic!("boundary must stop")
    };
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0].as_ref().unwrap_err().code(),
        Some("execution_limit")
    );
    drop(boundary);
    assert_eq!(dropped.load(Ordering::Relaxed), 50);
}

#[test]
fn execution_counters_cannot_wrap_and_an_exhausted_budget_stays_stopped() {
    let budget = ExecutionBudget::new(
        ExecutionLimits::builder()
            .max_list_items(usize::MAX)
            .build(),
    );
    assert!(budget.list_items(usize::MAX));
    assert!(!budget.list_items(1));
    assert_eq!(budget.stats().list_items, usize::MAX);
    assert!(!budget.list_items(0));
    assert!(budget.stats().stopped);
}

#[test]
fn queued_loader_batches_do_not_start_after_the_budget_stops() {
    for dynamic in [false, true] {
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(1).build());
        let output = execute("QueuedLoader", dynamic, &api, &budget, &json!({}));
        assert_eq!(output["data"], Value::Null);
        assert_eq!(api.fetches.load(Ordering::Relaxed), 0);
        assert_eq!(
            *api.calls.lock().unwrap(),
            if dynamic { vec!["loaded"] } else { vec![] }
        );
    }
}

#[test]
fn in_flight_loader_fetches_are_dropped_on_exhaustion() {
    for dynamic in [false, true] {
        let api = Api {
            pending_backend: true,
            ..Api::default()
        };
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_list_items(0).build());
        let output = execute("InFlightLoader", dynamic, &api, &budget, &json!({}));
        assert_eq!(output["data"], Value::Null);
        assert_eq!(api.fetches.load(Ordering::Relaxed), 1);
        assert_eq!(api.fetch_drops.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn deep_query_budget_failure_is_an_operation_error_and_discards_data() {
    for dynamic in [false, true] {
        for name in ["DeepBudget", "NestedBudget"] {
            let api = Api::default();
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(5).build());
            let output = execute(name, dynamic, &api, &budget, &json!({}));
            assert_eq!(api.calls.lock().unwrap().len(), 5);
            assert_eq!(output["errors"].as_array().unwrap().len(), 1);
            assert!(output["errors"][0].get("path").is_none());
            assert_eq!(output["data"], Value::Null);
        }
    }
}

#[test]
fn built_in_fields_share_call_and_list_budgets() {
    for dynamic in [false, true] {
        for (name, calls) in [
            ("BuiltinName", 0),
            ("BuiltinList", 2),
            ("BuiltinArguments", 1),
        ] {
            let api = Api::default();
            let budget = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_resolver_calls(calls)
                    .max_list_items(0)
                    .build(),
            );
            let output = execute(name, dynamic, &api, &budget, &json!({}));
            assert!(output["errors"][0].get("path").is_none());
            assert_eq!(output["errors"][0]["extensions"]["code"], "execution_limit");
            assert_eq!(budget.stats().resolver_calls, calls);
            assert_eq!(budget.stats().list_items, 0);
            assert!(budget.stats().stopped);
            assert!(api.calls.lock().unwrap().is_empty());
        }
    }
}

#[test]
fn budgets_also_apply_to_bindings_generated_without_runtime_dispatch() {
    for maximum in [2, 3] {
        let context = ResolverContext::empty();
        let budget =
            ExecutionBudget::new(ExecutionLimits::builder().max_list_items(maximum).build());
        let mut bytes = vec![];
        let status = block_on(registered_only::operations::budget_probe::run_into(
            &RegisteredOnlyApi,
            context.with_budget(&budget),
            &json!({}),
            &mut bytes,
        ))
        .unwrap();
        let output: Value = serde_json::from_slice(&bytes).unwrap();
        if maximum == 3 {
            assert_eq!(output, json!({"data":{"values":[1,2,3]}}));
        } else {
            assert!(output["data"].is_null());
            assert_eq!(
                status.status,
                gqlift::operation::ExecutionStatus::FieldErrors
            );
        }
    }
}

#[test]
fn mutation_budget_failure_discards_the_interrupted_root_and_preserves_completed_roots() {
    for dynamic in [false, true] {
        for (name, maximum, expected, path, calls) in [
            (
                "NestedSerial",
                3,
                json!({"a":"first","b":null,"c":null}),
                json!(["b"]),
                if dynamic {
                    vec!["first", "mutationNode", "optional"]
                } else {
                    vec!["first", "mutationNode"]
                },
            ),
            (
                "RequiredNestedSerial",
                3,
                Value::Null,
                json!(["b"]),
                if dynamic {
                    vec!["first", "mutationNode", "optional"]
                } else {
                    vec!["first", "mutationNode"]
                },
            ),
            (
                "CompletedObject",
                2,
                json!({"a":{"optional":"optional"},"b":null,"c":null}),
                json!(["b"]),
                vec!["mutationNode", "optional"],
            ),
        ] {
            let api = Api::default();
            let budget = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_resolver_calls(maximum)
                    .build(),
            );
            let output = execute(name, dynamic, &api, &budget, &json!({}));
            assert_eq!(
                output["data"], expected,
                "{name} dynamic={dynamic}: {output}"
            );
            assert_eq!(*api.calls.lock().unwrap(), calls);
            assert_eq!(output["errors"].as_array().unwrap().len(), 1);
            assert_eq!(output["errors"][0]["path"], path);
            assert_eq!(output["errors"][0]["extensions"]["code"], "execution_limit");
        }
    }
}

#[test]
fn stopped_mutations_respect_skipped_and_required_remaining_roots() {
    use gqlift::execution::ErrorBehavior::{Null, Propagate};
    for dynamic in [false, true] {
        for (skip, behavior) in [
            (true, Propagate),
            (false, Propagate),
            (true, Null),
            (false, Null),
        ] {
            let api = Api::default();
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(3).build());
            let output = execute_with_behavior(
                "ConditionalSerial",
                dynamic,
                &api,
                &budget,
                &json!({"skip":skip}),
                behavior,
            );
            assert_eq!(
                output["data"],
                if skip {
                    json!({"a":"first","b":null,"d":null})
                } else if behavior == Null {
                    json!({"a":"first","b":null,"c":null,"d":null})
                } else {
                    Value::Null
                }
            );
            assert_eq!(
                *api.calls.lock().unwrap(),
                ["first", "mutationNode", "optional"]
            );
            assert_eq!(output["errors"].as_array().unwrap().len(), 1);
            assert_eq!(output["errors"][0]["path"], json!(["b"]));
        }
    }
}

#[test]
fn mutation_list_exhaustion_preserves_prior_roots_without_starting_later_writes() {
    for dynamic in [false, true] {
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_list_items(2).build());
        let output = execute("ListSerial", dynamic, &api, &budget, &json!({}));
        assert_eq!(output["data"], json!({"a":"first","b":null,"c":null}));
        assert_eq!(*api.calls.lock().unwrap(), ["first", "mutationValues"]);
        assert_eq!(output["errors"].as_array().unwrap().len(), 1);
        assert_eq!(output["errors"][0]["extensions"]["resource"], "list_items");
    }
}

#[test]
fn ordinary_mutation_errors_continue_bubbling_without_stopping_later_roots() {
    for dynamic in [false, true] {
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(3).build());
        let output = execute("Recoverable", dynamic, &api, &budget, &json!({}));
        assert_eq!(
            output["data"],
            json!({"a":"first","failed":null,"c":"third"})
        );
        assert_eq!(*api.calls.lock().unwrap(), ["first", "fails", "third"]);
        assert_eq!(output["errors"].as_array().unwrap().len(), 1);
        assert_eq!(
            output["errors"][0]["extensions"]["code"],
            "application_error"
        );
        assert!(!budget.stats().stopped);
    }
}

#[test]
fn mutation_abort_discards_all_items_of_an_interrupted_object_list() {
    for dynamic in [false, true] {
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(3).build());
        let output = execute("ObjectListSerial", dynamic, &api, &budget, &json!({}));
        assert_eq!(output["data"], json!({"a":"first","b":null,"c":null}));
        assert_eq!(*api.calls.lock().unwrap(), ["first", "mutationPeople"]);
        assert_eq!(output["errors"].as_array().unwrap().len(), 1);
        assert_eq!(output["errors"][0]["path"], json!(["b"]));
    }
}

#[test]
fn wide_mutations_preserve_completed_roots_without_spamming_cancellation_errors() {
    for dynamic in [false, true] {
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(4).build());
        let output = execute("WideSerial", dynamic, &api, &budget, &json!({}));
        let roots = output["data"].as_object().unwrap();
        assert_eq!(roots.len(), 40);
        for index in 0..40 {
            assert_eq!(
                roots[&format!("field{index}")],
                if index < 4 {
                    json!("first")
                } else {
                    Value::Null
                }
            );
        }
        assert_eq!(*api.calls.lock().unwrap(), ["first"; 4]);
        assert_eq!(output["errors"].as_array().unwrap().len(), 1);
        assert_eq!(output["errors"][0]["path"], json!(["field4"]));
    }
}

#[test]
fn exhausted_mutations_report_the_first_selected_root_once() {
    for dynamic in [false, true] {
        let api = Api::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(0).build());
        execute("Empty", dynamic, &api, &budget, &json!({}));
        for (name, path, data) in [
            ("NullableSerial", "a", json!({"a":null,"b":null,"c":null})),
            ("Serial", "first", Value::Null),
        ] {
            let output = execute(name, dynamic, &api, &budget, &json!({}));
            assert_eq!(output["data"], data);
            assert_eq!(output["errors"].as_array().unwrap().len(), 1);
            assert_eq!(output["errors"][0]["path"], json!([path]));
            assert_eq!(output["errors"][0]["extensions"]["code"], "execution_limit");
            assert!(api.calls.lock().unwrap().is_empty());
        }
    }
}

#[test]
fn reusing_an_exhausted_budget_reports_its_original_cause() {
    for dynamic in [false, true] {
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(0).build());
        for _ in 0..2 {
            let api = Api::default();
            let output = execute("Empty", dynamic, &api, &budget, &json!({}));
            assert!(output["data"].is_null());
            assert_eq!(output["errors"].as_array().unwrap().len(), 1);
            assert_eq!(output["errors"][0]["extensions"]["code"], "execution_limit");
            assert!(api.calls.lock().unwrap().is_empty());
        }
    }
}

#[test]
fn max_response_bytes_bounds_encoded_output_for_registered_and_dynamic_queries() {
    for dynamic in [false, true] {
        // `{"data":{"empty":[]}}` is 21 bytes.
        let api = Api::default();
        let ok_budget =
            ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(21).build());
        assert_eq!(
            execute("Empty", dynamic, &api, &ok_budget, &json!({})),
            json!({"data":{"empty":[]}})
        );
        assert_eq!(ok_budget.stats().response_bytes, 21);
        assert!(!ok_budget.stats().stopped);

        let tight_budget =
            ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(20).build());
        let output = execute("Empty", dynamic, &api, &tight_budget, &json!({}));
        assert!(output["data"].is_null());
        assert_eq!(output["errors"][0]["extensions"]["code"], "execution_limit");
        assert_eq!(
            output["errors"][0]["extensions"]["resource"],
            "response_bytes"
        );
        assert_eq!(output["errors"][0]["extensions"]["limit"], "20");
        assert!(tight_budget.stats().stopped);
    }
}

#[test]
fn reusable_storage_retains_budget_through_ordinary_encoding() {
    use schema::{dynamic, operations::empty};
    let api = Api::default();
    let resources = ResolverContext::new((), api.loaders());
    let context = resources.with_on_error(gqlift::execution::ErrorBehavior::Propagate);
    let plan = gqlift::interpreter::Interpreter::new(&dynamic::METADATA)
        .unwrap()
        .prepare("query Empty { empty }", None)
        .unwrap();
    let variables = json!({});
    let inputs = dynamic::decode(&plan, &variables).unwrap();
    for interpreted in [false, true] {
        for limit in [20, 21] {
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(limit).build());
            let mut output = b"prefix".to_vec();
            let result = if interpreted {
                let mut storage = dynamic::Storage::default();
                let response = block_on(dynamic::execute(
                    &api,
                    context.with_budget(&budget),
                    &inputs,
                    &mut storage,
                ));
                response.encode_into(&mut output).unwrap()
            } else {
                let mut storage = empty::Storage::default();
                let response = block_on(empty::execute(
                    &api,
                    context.with_budget(&budget),
                    &mut storage,
                ));
                response.encode_into(&mut output).unwrap()
            };
            assert!(output.starts_with(b"prefix"));
            let body: Value = serde_json::from_slice(&output[6..]).unwrap();
            if limit == 21 {
                assert_eq!(body, json!({"data":{"empty":[]}}));
                assert_eq!(budget.stats().response_bytes, 21);
            } else {
                assert_eq!(result.cache_policy, gqlift::CachePolicy::NoStore);
                assert_eq!(
                    body["errors"][0]["extensions"]["resource"],
                    "response_bytes"
                );
                assert_eq!(budget.stats().response_bytes, 0);
            }
            assert_eq!(budget.stats().stopped, limit == 20);
        }
    }
}
