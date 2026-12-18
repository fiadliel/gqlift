//! Exercise the same cancellation schedule on both event executors.
use super::*;
use gqlift::{
    execution::ExecutionLimits,
    operation::ExecutionStatus,
    subscription::{EncodedResponse, Error},
};
use proptest::{prelude::*, test_runner::FileFailurePersistence};
use serde_json::{Value, json};
use std::sync::LazyLock;

static PLAN: LazyLock<gqlift::dynamic::Plan> = LazyLock::new(|| {
    gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)
        .unwrap()
        .prepare(
            include_str!("../../subscription-operations.graphql"),
            Some("Events"),
        )
        .unwrap()
});

#[derive(Debug)]
struct Case {
    calls: usize,
    show: bool,
    terminal: bool,
    prefix: String,
    // Each event can be interrupted repeatedly during context creation (false)
    // or child resolution (true). The middle source error has no children.
    retries: [Vec<bool>; 3],
    fail_context: Option<usize>,
}

enum Attempt {
    Complete,
    Reject,
    Context(oneshot::Receiver<()>),
    Child(oneshot::Receiver<()>),
}

#[derive(Default)]
struct Resources {
    attempt: Mutex<Option<Attempt>>,
    calls: AtomicUsize,
    drops: Arc<AtomicUsize>,
}

impl Resources {
    async fn create(&self, show: bool) -> gqlift::Result<(Request, Loader<Records>)> {
        let index = self.calls.fetch_add(1, Ordering::SeqCst);
        let mut request = Request {
            value: Mutex::new(format!("attempt {index}")),
            _cleanup: Some(cleanup(self.drops.clone())),
            ..Request::default()
        };
        let attempt = self.attempt.lock().unwrap().take().unwrap();
        match attempt {
            Attempt::Complete => {}
            Attempt::Reject => return Err(ResolverError::new("Expired", "expired")),
            Attempt::Context(gate) => gate.await.unwrap(),
            Attempt::Child(gate) if show => request.gate = Mutex::new(Some(gate)),
            Attempt::Child(gate) => request.read_gate = Mutex::new(Some(gate)),
        }
        Ok((request, Loader::new(Records)))
    }
}

fn check_limit(event: &EncodedResponse, resource: &str, limit: usize) {
    assert_eq!(event.status, ExecutionStatus::FieldErrors);
    response::assert_limit(&event.body, resource, limit);
}

impl Case {
    fn calls_needed(&self, index: usize) -> usize {
        // A failed source item only charges the root. Successful items also
        // resolve label, both fresh aliases, and optionally fail.
        if index == 1 {
            1
        } else {
            4 + usize::from(self.show)
        }
    }

    fn check_event(&self, index: usize, attempt: usize, event: &EncodedResponse) {
        if self.calls < self.calls_needed(index) {
            check_limit(event, "resolver_calls", self.calls);
            return;
        }
        let body: Value = serde_json::from_slice(&event.body).unwrap();
        if index == 1 || self.show {
            assert_eq!(event.status, ExecutionStatus::FieldErrors);
            assert_eq!(body.get("data"), Some(&Value::Null));
            let (path, code) = if index == 1 {
                (json!(["changed"]), "event_failed")
            } else {
                (json!(["changed", "fail"]), "child_failed")
            };
            let errors = body["errors"].as_array().unwrap();
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0]["path"], path);
            assert_eq!(errors[0]["extensions"]["code"], code);
        } else {
            assert_eq!(event.status, ExecutionStatus::Success);
            let name = if index == 0 { "first" } else { "last" };
            let value = format!("attempt {attempt}");
            assert_eq!(
                body,
                json!({"data":{"changed":{
                    "label": format!("{}{name}", self.prefix), "fresh":value, "again":value
                }}})
            );
        }
    }

    async fn drive(
        &self,
        api: &Api,
        resources: &Resources,
        mut next: impl AsyncFnMut() -> Result<Option<EncodedResponse>, Error>,
    ) -> Vec<(usize, EncodedResponse)> {
        let mut bodies = Vec::new();
        let mut attempts = 0;
        let mut polls = 0;
        for (index, retries) in self.retries.iter().enumerate() {
            if index == 2 && self.terminal {
                assert!(
                    matches!(next().await, Err(Error::Stream { source }) if source.code() == Some("source_failed"))
                );
                polls += 1;
                break;
            }
            polls += 1;
            for &child in retries {
                let (sender, gate) = oneshot::channel();
                let attempt = if child && index != 1 && self.calls >= self.calls_needed(index) {
                    Attempt::Child(gate)
                } else {
                    Attempt::Context(gate)
                };
                *resources.attempt.lock().unwrap() = Some(attempt);
                let mut pending = Box::pin(next());
                assert!(poll!(pending.as_mut()).is_pending());
                assert!(!sender.is_canceled());
                drop(pending);
                assert!(sender.send(()).is_err());
                attempts += 1;
                assert_eq!(resources.drops.load(Ordering::SeqCst), attempts);
                assert_eq!(
                    api.model_drops.load(Ordering::SeqCst),
                    usize::from(index > 0)
                );
                assert_eq!(api.source_polls.load(Ordering::SeqCst), polls);
                assert_eq!(api.source_drops.load(Ordering::SeqCst), 0);
            }
            if self.fail_context == Some(index) {
                *resources.attempt.lock().unwrap() = Some(Attempt::Reject);
                assert!(
                    matches!(next().await, Err(Error::Context { source }) if source.code() == Some("expired"))
                );
                attempts += 1;
                break;
            }
            *resources.attempt.lock().unwrap() = Some(Attempt::Complete);
            let event = next().await.unwrap().unwrap();
            bodies.push((attempts, event));
            attempts += 1;
            assert_eq!(resources.drops.load(Ordering::SeqCst), attempts);
            assert_eq!(api.source_polls.load(Ordering::SeqCst), polls);
            assert_eq!(
                api.model_drops.load(Ordering::SeqCst),
                1 + usize::from(index == 2)
            );
        }
        if bodies.len() == 3 {
            assert!(next().await.unwrap().is_none());
            polls += 1;
        }
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 2);
        assert!(next().await.unwrap().is_none());
        assert_eq!(api.source_polls.load(Ordering::SeqCst), polls);
        assert_eq!(resources.calls.load(Ordering::SeqCst), attempts);
        assert_eq!(resources.drops.load(Ordering::SeqCst), attempts);
        bodies
    }

    async fn run(&self, interpreted: bool, bytes: usize) -> Vec<(usize, EncodedResponse)> {
        let limits = ExecutionLimits::builder()
            .max_resolver_calls(self.calls)
            .max_response_bytes(bytes)
            .build();
        let api = Api {
            terminal: self.terminal,
            ..Api::default()
        };
        let request = Request::default();
        let loaders = Loader::new(Records);
        let resources = Resources::default();
        let create = || resources.create(self.show);
        let variables = json!({"id":1, "prefix":self.prefix, "show":self.show});
        let options = gqlift::subscription::Options::builder()
            .limits(limits)
            .build();
        if interpreted {
            let inputs = schema::dynamic::decode(&PLAN, &variables).unwrap();
            let mut runner = schema::dynamic::subscription_events::run(
                &api, &request, &inputs, &loaders, create,
            )
            .await
            .unwrap()
            .with_options(options);
            self.drive(&api, &resources, async || runner.next().await)
                .await
        } else {
            use schema::operations::events;
            let inputs = events::decode(&variables).unwrap();
            let mut runner = events::run(&api, &request, &inputs, &loaders, create)
                .await
                .unwrap()
                .with_options(options);
            self.drive(&api, &resources, async || runner.next().await)
                .await
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn event_retries(
        calls in 0..=6usize, boundary in 0..3usize,
        show in any::<bool>(), terminal in any::<bool>(), prefix in ".{0,12}",
        retries in prop::array::uniform3(prop::collection::vec(any::<bool>(), 0..=3)),
        fail_context in prop::option::of(0..3usize),
    ) {
        let case = Case { calls, show, terminal, prefix, retries, fail_context };
        let registered = block_on(case.run(false, usize::MAX));
        let interpreted = block_on(case.run(true, usize::MAX));
        assert_eq!(registered.len(), interpreted.len());
        for (index, ((attempt, left), (other, right))) in registered.iter().zip(&interpreted).enumerate() {
            assert_eq!(attempt, other);
            case.check_event(index, *attempt, left);
            case.check_event(index, *attempt, right);
            if calls < case.calls_needed(index) {
                assert_eq!(left.body, right.body);
            } else {
                response::assert_equivalent(&left.body, &right.body);
            }
        }
        // Error locations change the encoded size. Replay each engine against
        // its own exact byte boundary and one byte below it.
        for (dynamic, baseline) in [(false, registered), (true, interpreted)] {
            if baseline.is_empty() { continue; }
            let size = baseline[boundary % baseline.len()].1.body.len();
            for bytes in [size, size - 1] {
                let limited = block_on(case.run(dynamic, bytes));
                assert_eq!(limited.len(), baseline.len());
                for ((attempt, event), (expected, original)) in limited.iter().zip(&baseline) {
                    assert_eq!(attempt, expected);
                    if original.body.len() > bytes {
                        check_limit(event, "response_bytes", bytes);
                    } else {
                        assert_eq!(event.status, original.status);
                        assert_eq!(event.body, original.body);
                    }
                }
            }
        }
    }
}

#[test]
fn list_event_budget_boundaries() {
    use schema::operations::matrix;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let loaders = Loader::new(Records);
        let create = || std::future::ready(Ok((Request::default(), Loader::new(Records))));
        let variables = json!({});
        let inputs = matrix::decode(&variables).unwrap();
        let plan = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)
            .unwrap()
            .prepare(
                include_str!("../../subscription-operations.graphql"),
                Some("Matrix"),
            )
            .unwrap();
        let dynamic = schema::dynamic::decode(&plan, &variables).unwrap();
        for items in 0..=2 {
            let limits = ExecutionLimits::builder().max_list_items(items).build();
            let options = gqlift::subscription::Options::builder()
                .limits(limits)
                .build();
            let mut left = matrix::run(&api, &request, &inputs, &loaders, create)
                .await
                .unwrap()
                .with_options(options.clone());
            let mut right = schema::dynamic::subscription_matrix::run(
                &api, &request, &dynamic, &loaders, create,
            )
            .await
            .unwrap()
            .with_options(options);
            for event in [
                left.next().await.unwrap().unwrap(),
                right.next().await.unwrap().unwrap(),
            ] {
                if items == 0 {
                    check_limit(&event, "list_items", items);
                } else {
                    assert_eq!(event.status, ExecutionStatus::Success);
                    assert_eq!(
                        serde_json::from_slice::<Value>(&event.body).unwrap(),
                        json!({"data":{"matrix":[{"label":"list item"}]}})
                    );
                }
            }
            assert!(left.next().await.unwrap().is_none());
            assert!(right.next().await.unwrap().is_none());
        }
    });
}
