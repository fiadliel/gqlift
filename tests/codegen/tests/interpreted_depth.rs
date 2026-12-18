//! Runtime depth probes run on ordinary test threads in isolated child processes.

use std::{future::Future, pin::pin, process::Command, sync::atomic::Ordering, task::Context};

mod schema {
    gqlift::include_schema!("interpreted-depth-probe.rs");
}

#[path = "support/depth.rs"]
mod fixture;
use fixture::{Api, expected};

const PROBE: &str = "GQLIFT_INTERPRETED_DEPTH_PROBE";
// The final scalar adds one field level below the chain of root/next objects.
const MAX_NODES: usize = 128 - 1;

fn operation(kind: &str, depth: usize) -> String {
    let mut source = format!("{kind} RuntimeDepth {{ root {{ ");
    for index in 0..depth {
        source.push_str("value ");
        if index + 1 < depth {
            source.push_str("next { ");
        }
    }
    for _ in 0..=depth {
        source.push_str("} ");
    }
    source
}

fn execute(
    plan: &gqlift::dynamic::Plan,
    api: &Api,
    storage: &mut schema::dynamic::Storage<Api>,
) -> Vec<u8> {
    fn send(_: &impl Send) {}
    let execution_context = gqlift::ResolverContext::empty();
    let variables = serde_json::json!({});
    let inputs = schema::dynamic::decode(plan, &variables).unwrap();
    let started = api.started.load(Ordering::Relaxed);
    let future = schema::dynamic::execute(api, &execution_context, &inputs, storage);
    send(&future);
    assert_eq!(api.started.load(Ordering::Relaxed), started);
    eprintln!("Executing and completing");
    let response = futures::executor::block_on(future);
    eprintln!("Encoding");
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    eprintln!("Dropping response");
    bytes
}

fn cancel(plan: &gqlift::dynamic::Plan, api: &Api, storage: &mut schema::dynamic::Storage<Api>) {
    let execution_context = gqlift::ResolverContext::empty();
    let variables = serde_json::json!({});
    let inputs = schema::dynamic::decode(plan, &variables).unwrap();
    {
        let mut future = pin!(schema::dynamic::execute(
            api,
            &execution_context,
            &inputs,
            storage,
        ));
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(futures::task::noop_waker_ref()))
                .is_pending()
        );
        assert_eq!(api.started.load(Ordering::Relaxed), 1);
        assert_eq!(api.dropped.load(Ordering::Relaxed), 0);
        eprintln!("Cancelling pending work");
    }
    assert_eq!(api.dropped.load(Ordering::Relaxed), 1);
    assert_eq!(execute(plan, api, storage), expected(MAX_NODES).as_bytes());
    assert_eq!(api.started.load(Ordering::Relaxed), MAX_NODES);
    assert_eq!(api.dropped.load(Ordering::Relaxed), MAX_NODES);
}

fn error(bytes: &[u8]) {
    let body: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert!(body["data"].is_null());
    assert_eq!(body["errors"].as_array().unwrap().len(), 1);
    let failure = &body["errors"][0];
    assert_eq!(failure["extensions"]["code"], "deep_failure");
    assert_eq!(failure["locations"].as_array().unwrap().len(), 1);
    let path = failure["path"].as_array().unwrap();
    assert_eq!(path.len(), 44);
    assert_eq!(path[0], "root");
    assert_eq!(path[43], "value");
    assert!(path[1..43].iter().all(|part| part == "next"));
}

#[test]
fn interpreted_probe_child() {
    let Ok(case) = std::env::var(PROBE) else {
        return;
    };
    let [kind, depth, pending, mode]: [&str; 4] =
        case.split(':').collect::<Vec<_>>().try_into().unwrap();
    let depth: usize = depth.parse().unwrap();
    eprintln!("Preparing {case}");
    let interpreter = gqlift::interpreter::Interpreter::builder(&schema::dynamic::METADATA)
        .limits(
            gqlift::interpreter::Limits::builder()
                .max_depth(256)
                .build(),
        )
        .build()
        .unwrap();
    let result = interpreter.prepare(&operation(kind, depth), None);
    if mode == "reject_plan" {
        std::assert_matches!(result, Err(gqlift::interpreter::Error::Plan { source }) if source.code == "field_depth");
        return;
    }
    if mode == "reject" {
        std::assert_matches!(result, Err(gqlift::interpreter::Error::Validation { .. }));
        return;
    }
    let plan = result.unwrap();
    let api = Api {
        pending: pending == "pending",
        failed: (mode == "error").then_some(42),
        ..Api::default()
    };
    let mut storage = schema::dynamic::Storage::default();
    match mode {
        "execute" => {
            // Reuse one prepared plan and its model-column storage after response drop.
            for run in 1..=2 {
                assert_eq!(
                    execute(&plan, &api, &mut storage),
                    expected(depth).as_bytes()
                );
                assert_eq!(api.started.load(Ordering::Relaxed), run * (depth - 1));
                assert_eq!(api.dropped.load(Ordering::Relaxed), run * (depth - 1));
            }
        }
        "cancel" => cancel(&plan, &api, &mut storage),
        "error" => error(&execute(&plan, &api, &mut storage)),
        _ => panic!("unknown depth probe mode"),
    }
    eprintln!("Dropping storage and plan");
}

#[test]
fn interpreted_depths_fit_the_default_test_thread_stack() {
    let mut cases = Vec::new();
    for kind in ["query", "mutation"] {
        for depth in [1, 16, 32, 50, 64, 100, MAX_NODES] {
            for pending in ["ready", "pending"] {
                cases.push(format!("{kind}:{depth}:{pending}:execute"));
            }
        }
        cases.push(format!("{kind}:{MAX_NODES}:pending:cancel"));
        for pending in ["ready", "pending"] {
            cases.push(format!("{kind}:{MAX_NODES}:{pending}:error"));
        }
        cases.push(format!("{kind}:128:ready:reject_plan"));
        cases.push(format!("{kind}:129:ready:reject"));
    }
    let executable = std::env::current_exe().unwrap();
    let mut failures = Vec::new();
    for case in &cases {
        let output = Command::new(&executable)
            .args(["--exact", "interpreted_probe_child", "--nocapture"])
            .env(PROBE, case)
            .output()
            .unwrap();
        if !output.status.success() {
            failures.push(format!(
                "{case}: {}\n{}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    eprintln!("Passed {} isolated depth probes", cases.len());
}
