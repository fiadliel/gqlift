//! Convenience execution APIs and owned results.

use super::*;

#[test]
fn convenient_execution_returns_owned_policy_and_budget_failures() {
    use std::time::Duration;

    use gqlift::{CachePolicy, operation::ExecutionStatus};

    for runtime in [false, true] {
        for budgeted in [false, true] {
            for private in [false, true] {
                // Everything borrowed by execution is gone before inspecting the result.
                let response = {
                    let api = Api::default();
                    let context = ResolverContext::new(Request::default(), ());
                    let variables = json!({"private": private});
                    let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
                    let operation = schema::registered::Operation::by_name("Cache").unwrap();
                    let plan = interpreter
                        .prepare(operation.document(), Some("Cache"))
                        .unwrap();
                    let budget = ExecutionBudget::new(
                        ExecutionLimits::builder().max_resolver_calls(0).build(),
                    );
                    match (runtime, budgeted) {
                        (false, false) => {
                            block_on(schema::operations::cache::run(&api, &context, &variables))
                        }
                        (false, true) => block_on(schema::operations::cache::run(
                            &api,
                            context.with_budget(&budget),
                            &variables,
                        )),
                        (true, false) => {
                            block_on(schema::dynamic::run(&api, &context, &plan, &variables))
                        }
                        (true, true) => block_on(schema::dynamic::run(
                            &api,
                            context.with_budget(&budget),
                            &plan,
                            &variables,
                        )),
                    }
                    .unwrap()
                };
                let body: Value = serde_json::from_slice(&response.body).unwrap();
                let expected_vary = if budgeted {
                    vec![]
                } else if private {
                    vec!["accept-language", "x-tenant"]
                } else {
                    vec!["x-tenant"]
                };
                assert_eq!(response.vary.iter().collect::<Vec<_>>(), expected_vary);
                if budgeted {
                    assert_eq!(response.status, ExecutionStatus::FieldErrors);
                    assert_eq!(response.cache_policy, CachePolicy::NoStore);
                    assert!(body["data"].is_null());
                    assert_eq!(body["errors"][0]["extensions"]["code"], "execution_limit");
                } else {
                    assert_eq!(response.status, ExecutionStatus::Success);
                    assert_eq!(
                        response.cache_policy,
                        if private {
                            CachePolicy::private(Duration::from_secs(10))
                        } else {
                            CachePolicy::public(Duration::from_secs(60))
                        }
                    );
                    assert_eq!(body["data"]["people"][0]["labels"], json!(["tag"]));
                }
            }
        }
    }
}

#[test]
fn runtime_convenience_validates_before_execution_and_appends_output() {
    let api = Api::default();
    let context = ResolverContext::new(Request::default(), ());
    let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let operation = schema::registered::Operation::by_name("Arguments").unwrap();
    let plan = interpreter
        .prepare(operation.document(), Some("Arguments"))
        .unwrap();
    let mut output = b"prefix:".to_vec();
    let budget = ExecutionBudget::new(ExecutionLimits::default());
    for budgeted in [false, true] {
        let variables = json!({"value": "invalid"});
        let error = if budgeted {
            block_on(schema::dynamic::run_into(
                &api,
                context.with_budget(&budget),
                &plan,
                &variables,
                &mut output,
            ))
        } else {
            block_on(schema::dynamic::run_into(
                &api,
                &context,
                &plan,
                &variables,
                &mut output,
            ))
        }
        .unwrap_err();
        std::assert_matches!(error, gqlift::operation::Error::Input { .. });
        assert_eq!(output, b"prefix:");
        assert_eq!(api.checked(), [] as [&str; 0]);
    }
    let result = block_on(schema::dynamic::run_into(
        &api,
        &context,
        &plan,
        &json!({"value": 3}),
        &mut output,
    ))
    .unwrap();
    assert_eq!(result.status, gqlift::operation::ExecutionStatus::Success);
    assert_eq!(
        serde_json::from_slice::<Value>(&output[7..]).unwrap()["data"]["lookup"],
        3
    );

    let subscription = interpreter
        .prepare("subscription { events { name } }", None)
        .unwrap();
    for budgeted in [false, true] {
        let error = if budgeted {
            block_on(schema::dynamic::run(
                &api,
                context.with_budget(&budget),
                &subscription,
                &Value::Null,
            ))
        } else {
            block_on(schema::dynamic::run(
                &api,
                &context,
                &subscription,
                &Value::Null,
            ))
        }
        .unwrap_err();
        std::assert_matches!(error, gqlift::operation::Error::SubscriptionRequiresStream);
    }
}
