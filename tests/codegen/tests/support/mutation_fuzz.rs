//! Model serial admission independently of both execution engines. The fixture
//! commits writes before returning errors or waiting on child resolvers.
use std::sync::{LazyLock, Mutex};

use futures::{FutureExt, channel::oneshot, executor::block_on};
use gqlift::{
    ResolverContext,
    execution::{ExecutionBudget, ExecutionLimits},
    operation::ExecutionStatus,
    schema::BudgetedExecutable,
    wiring::IntoResolverContext,
};
use proptest::{prelude::*, test_runner::FileFailurePersistence};
use serde_json::{Value, json};

use super::{Api, Loads, State, response, schema};

static PLAN: LazyLock<gqlift::dynamic::Plan> = LazyLock::new(|| {
    gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)
        .unwrap()
        .prepare(
            include_str!("../../mutation-operations.graphql"),
            Some("WriteSequence"),
        )
        .unwrap()
});

#[derive(Clone, Copy, Debug)]
enum Failure {
    None,
    Root,
    Child,
    Cancel,
}

#[derive(Clone, Copy, Debug)]
struct Case {
    lead: bool,
    invalid_number: bool,
    batch: bool,
    count: i32,
    required: bool,
    label: bool,
    commit: bool,
    tail: bool,
    failure: Failure,
    calls: usize,
    items: usize,
}

impl Case {
    fn value(self) -> i32 {
        if self.invalid_number { -1 } else { 1 }
    }

    fn variables(self) -> Value {
        json!({
            "lead": self.lead, "value": self.value(), "batch": self.batch, "count": self.count,
            "required": self.required, "label": self.label, "commit": self.commit, "tail": self.tail,
        })
    }
}

#[derive(Default, Debug)]
struct Expected {
    writes: Vec<String>,
    permissions: Vec<Vec<String>>,
    calls: Vec<&'static str>,
    items: usize,
    stopped: bool,
    cancelled: bool,
    errors: Vec<(Value, &'static str)>,
}

impl Expected {
    fn admit(&mut self, case: Case, root: &str, resolver: &'static str) -> bool {
        if self.calls.len() == case.calls {
            self.errors.push((json!([root]), "execution_limit"));
            self.stopped = true;
            return false;
        }
        self.calls.push(resolver);
        true
    }

    // Selected but unreached roots complete as null after a budget stop.
    // A non-null root in that suffix nullifies the entire data object.
    fn data(&self, case: Case) -> Value {
        let root = if case.required { "hard" } else { "soft" };
        let mut data = json!({});
        if case.lead {
            data["lead"] = if case.invalid_number || self.calls.is_empty() {
                Value::Null
            } else {
                json!(1.0)
            };
        }
        if case.batch {
            data["batch"] = if self.calls.contains(&"setNumbers")
                && self.items == usize::try_from(case.count).unwrap()
            {
                json!((0..case.count).collect::<Vec<_>>())
            } else {
                Value::Null
            };
        }
        data[root] = match self.permissions.first().map(|batch| batch[0].as_str()) {
            Some("Ada:label") if matches!(case.failure, Failure::Child) => json!({"display":null}),
            Some("Ada:label") => json!({"display":"Ada"}),
            Some("Ada:name") if !matches!(case.failure, Failure::Child) => json!({"saved":"Ada"}),
            _ => Value::Null,
        };
        if case.required && data[root].is_null() {
            return Value::Null;
        }
        if case.commit {
            if !self.calls.contains(&"setNumber") {
                return Value::Null;
            }
            data["commit"] = json!(2.0);
        }
        if case.tail {
            data["tail"] = if self
                .permissions
                .iter()
                .any(|batch| batch[0] == "Grace:name")
            {
                json!({"saved":"Grace"})
            } else {
                Value::Null
            };
        }
        data
    }

    fn simulate(&mut self, case: Case) {
        if case.lead {
            if !self.admit(case, "lead", "setMaybeNumber") {
                return;
            }
            self.writes.push(format!("number:{}", case.value()));
            if case.invalid_number {
                self.errors.push((json!(["lead"]), "nonfinite_float"));
            }
        }
        if case.batch {
            if !self.admit(case, "batch", "setNumbers") {
                return;
            }
            self.writes.push(format!("numbers:{}", case.count));
            let count = usize::try_from(case.count).unwrap();
            if count > case.items {
                self.errors.push((json!(["batch"]), "execution_limit"));
                self.stopped = true;
                return;
            }
            self.items = count;
        }
        let root = if case.required { "hard" } else { "soft" };
        if !self.admit(
            case,
            root,
            if case.required {
                "renameRequired"
            } else {
                "renamePerson"
            },
        ) {
            return;
        }
        self.writes.push("Ada".into());
        if matches!(case.failure, Failure::Root) {
            self.errors.push((json!([root]), "rename_failed"));
            if case.required {
                return;
            }
        } else {
            if !self.admit(case, root, if case.label { "label" } else { "name" }) {
                return;
            }
            if case.label {
                self.permissions.push(vec!["Ada:label".into()]);
                if matches!(case.failure, Failure::Child) {
                    self.errors.push((json!([root, "display"]), "label_failed"));
                }
            } else {
                self.permissions.push(vec!["Ada:name".into()]);
                if matches!(case.failure, Failure::Cancel) {
                    self.cancelled = true;
                    return;
                }
                if matches!(case.failure, Failure::Child) {
                    self.errors.push((json!([root, "saved"]), "name_failed"));
                    if case.required {
                        return;
                    }
                }
            }
        }
        if case.commit {
            if !self.admit(case, "commit", "setNumber") {
                return;
            }
            self.writes.push("number:2".into());
        }
        if case.tail && self.admit(case, "tail", "renamePerson") {
            self.writes.push("Grace".into());
            if self.admit(case, "tail", "name") {
                self.permissions.push(vec!["Grace:name".into()]);
            }
        }
    }
}

fn run(
    case: Case,
    expected: &Expected,
    interpreted: bool,
    limit: usize,
    overflow: bool,
) -> Vec<u8> {
    let (release, gate) = oneshot::channel();
    let state = State {
        fail_root: matches!(case.failure, Failure::Root),
        fail_name: matches!(case.failure, Failure::Child),
        fail_label: matches!(case.failure, Failure::Child),
        name_gate: Mutex::new(matches!(case.failure, Failure::Cancel).then_some(gate)),
        ..State::default()
    };
    let loads = Loads::default();
    let context = ResolverContext::new(&state, &loads);
    let budget = ExecutionBudget::new(
        ExecutionLimits::builder()
            .max_resolver_calls(case.calls)
            .max_list_items(case.items)
            .max_response_bytes(limit)
            .build(),
    );
    let variables = case.variables();
    let mut bytes = Vec::new();
    let execute = async {
        let cx = (&context).into_resolver_context();
        if interpreted {
            schema::Definition::execute_dynamic_budgeted(
                &Api, cx, &budget, &PLAN, &variables, &mut bytes,
            )
            .await
        } else {
            let op = schema::registered::Operation::by_name("WriteSequence").unwrap();
            schema::Definition::execute_registered_budgeted(
                op, &Api, cx, &budget, &variables, &mut bytes,
            )
            .await
        }
    };
    if expected.cancelled {
        // Both fixture loaders are immediately ready. Drop while Ada's name
        // is blocked, then prove the receiver and its child future are gone.
        assert!(execute.now_or_never().is_none());
        assert!(release.send(()).is_err());
        assert_eq!(
            state.name_drops.load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert!(bytes.is_empty());
    } else if overflow {
        drop(release);
        assert_eq!(
            block_on(execute).unwrap().status,
            ExecutionStatus::FieldErrors
        );
        response::assert_limit(&bytes, "response_bytes", limit);
    } else {
        drop(release);
        let result = block_on(execute).unwrap();
        assert_eq!(
            result.status,
            if expected.errors.is_empty() {
                ExecutionStatus::Success
            } else {
                ExecutionStatus::FieldErrors
            }
        );
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body.get("data"), Some(&expected.data(case)), "{body}");
        let errors = body["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| (e["path"].clone(), e["extensions"]["code"].as_str().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(errors, expected.errors, "{body}");
    }
    let stats = budget.stats();
    assert_eq!(stats.resolver_calls, expected.calls.len());
    assert_eq!(*state.calls.lock().unwrap(), expected.calls);
    assert_eq!(stats.list_items, expected.items);
    assert_eq!(stats.stopped, expected.stopped || overflow);
    assert_eq!(stats.response_bytes, if overflow { 0 } else { bytes.len() });
    assert_eq!(*state.writes.lock().unwrap(), expected.writes);
    let last = expected
        .writes
        .iter()
        .rev()
        .find(|w| matches!(w.as_str(), "Ada" | "Grace"));
    assert_eq!(
        state.database.lock().unwrap().name,
        last.map_or("Original", String::as_str)
    );
    assert_eq!(
        *loads.permissions.source.batches.lock().unwrap(),
        expected.permissions
    );
    bytes
}

fn check(
    [lead, invalid_number, batch, required, label, commit, tail]: [bool; 7],
    count: i32,
    calls: usize,
    items: usize,
    failure: Failure,
) {
    let case = Case {
        lead,
        invalid_number,
        batch,
        required,
        label,
        commit,
        tail,
        count,
        failure,
        calls,
        items,
    };
    let mut expected = Expected::default();
    expected.simulate(case);
    let exercise = |interpreted| {
        let baseline = run(case, &expected, interpreted, usize::MAX, false);
        if !expected.cancelled {
            // Encoding happens after the writes. Replaying with a smaller
            // response budget must preserve every resolver and side effect.
            let size = baseline.len();
            assert_eq!(run(case, &expected, interpreted, size, false), baseline);
            run(case, &expected, interpreted, size - 1, true);
        }
        baseline
    };
    let registered = exercise(false);
    let interpreted = exercise(true);
    if !expected.cancelled {
        response::assert_equivalent(&registered, &interpreted);
    }
}

const FAILURES: [Failure; 4] = [
    Failure::None,
    Failure::Root,
    Failure::Child,
    Failure::Cancel,
];

#[test]
#[ignore = "Exhaustive sweep of 115,200 serial mutation configurations"]
fn all_serial_writes() {
    for bits in 0..128 {
        let flags = std::array::from_fn(|i| bits & (1 << i) != 0);
        for count in 0..=4 {
            for calls in 0..=8 {
                for items in 0..=4 {
                    for failure in FAILURES {
                        check(flags, count, calls, items, failure);
                    }
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn serial_writes(
        flags in any::<[bool; 7]>(),
        count in 0..=4i32, calls in 0..=8usize, items in 0..=4usize,
        failure in prop::sample::select(FAILURES.to_vec()),
    ) {
        check(flags, count, calls, items, failure);
    }
}
