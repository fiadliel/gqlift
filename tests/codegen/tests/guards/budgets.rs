//! Resolver admission and list charges for guarded selections.

use super::*;

#[test]
fn budget_admission_precedes_guard_and_parent_denial_prevents_children() {
    for dynamic in [false, true] {
        let api = Api::default();
        let request = Request {
            admin: true,
            deny: Some("Query.person"),
            ..Request::default()
        };
        let result = execute(&api, &request, "Nested", dynamic, false, &json!({}));
        assert_eq!(result["data"], json!({"person":null,"public":"public"}));
        assert!(!api.checked().iter().any(|name| name.starts_with("Person.")));
        api.guards.lock().unwrap().clear();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(0).build());
        let context = ResolverContext::borrowed(&request, &());
        let mut output = Vec::new();
        if dynamic {
            use gqlift::schema::Executable;
            let validator = Interpreter::new(&schema::dynamic::METADATA).unwrap();
            let plan = validator
                .prepare(include_str!("../../guard-operations.graphql"), Some("Read"))
                .unwrap();
            block_on(<schema::Definition as Executable<Api>>::run_dynamic_into(
                &api,
                context.with_budget(&budget),
                &plan,
                &json!({}),
                &mut output,
            ))
            .unwrap();
        } else {
            block_on(schema::operations::read::run_into(
                &api,
                context.with_budget(&budget),
                &json!({}),
                &mut output,
            ))
            .unwrap();
        }
        assert_eq!(api.checked(), [] as [&str; 0]);
        let output: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(output["errors"][0]["extensions"]["code"], "execution_limit");
    }
}

#[test]
fn selection_guards_keep_row_budgets_and_check_completed_lists_once() {
    for dynamic in [false, true] {
        for (operation, list_limit, call_limit, succeeds) in [
            ("Aliases", 100, 2, false),
            ("ListRows", 1, 100, false),
            ("ListRows", 3, 100, false),
            ("ListRows", 4, 100, true),
        ] {
            let api = Api::default();
            let request = Request::default();
            let context = ResolverContext::borrowed(&request, &());
            let budget = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_resolver_calls(call_limit)
                    .max_list_items(list_limit)
                    .build(),
            );
            let mut output = Vec::new();
            let registered = schema::registered::Operation::by_name(operation).unwrap();
            if dynamic {
                use gqlift::schema::Executable;
                let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
                let plan = interpreter
                    .prepare(registered.document(), Some(operation))
                    .unwrap();
                block_on(<schema::Definition as Executable<Api>>::run_dynamic_into(
                    &api,
                    context.with_budget(&budget),
                    &plan,
                    &json!({}),
                    &mut output,
                ))
                .unwrap();
            } else {
                block_on(registered.run_into(
                    &api,
                    context.with_budget(&budget),
                    &json!({}),
                    &mut output,
                ))
                .unwrap();
            }
            let response: Value = serde_json::from_slice(&output).unwrap();
            if succeeds {
                assert_eq!(
                    response,
                    json!({"data":{"people":[{"labels":["tag"]},{"labels":["tag"]}]}})
                );
                assert_eq!(budget.stats().list_items, 4);
                assert_eq!(budget.stats().resolver_calls, 3);
            } else {
                assert_eq!(response["errors"].as_array().unwrap().len(), 1);
                assert_eq!(
                    response["errors"][0]["extensions"]["code"],
                    "execution_limit"
                );
                assert!(budget.stats().stopped);
            }
            if list_limit == 1 {
                assert_eq!(api.labels.load(Ordering::Relaxed), 0);
            }
        }
    }
}

#[test]
fn denied_flat_lists_charge_the_same_budget_in_both_executors() {
    use gqlift::schema::Executable;

    let operation = schema::registered::Operation::by_name("FlatRows").unwrap();
    let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(operation.document(), Some("FlatRows"))
        .unwrap();
    // One root plus 33 denied selections over two rows requires 67 admissions.
    // Limits 2 and 66 interrupt the remaining-row denial charge itself.
    for limit in [0, 1, 2, 3, 66, 67, 68] {
        let mut compiled_stats = None;
        for dynamic in [false, true] {
            let api = Api::default();
            let request = Request::default();
            let context = ResolverContext::borrowed(&request, &());
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(limit).build());
            let mut bytes = Vec::new();
            if dynamic {
                block_on(<schema::Definition as Executable<Api>>::run_dynamic_into(
                    &api,
                    context.with_budget(&budget),
                    &plan,
                    &json!({}),
                    &mut bytes,
                ))
                .unwrap();
            } else {
                block_on(operation.run_into(
                    &api,
                    context.with_budget(&budget),
                    &json!({}),
                    &mut bytes,
                ))
                .unwrap();
            }
            let stats = budget.stats();
            assert_eq!(stats.resolver_calls, limit.min(67));
            assert_eq!(stats.stopped, limit < 67);
            assert_eq!(stats.response_bytes, bytes.len());
            if let Some(expected) = compiled_stats {
                // Dynamic responses include source `locations` on field errors, so
                // `response_bytes` differs when errors are emitted.
                assert_eq!(
                    (stats.resolver_calls, stats.list_items, stats.stopped),
                    expected,
                    "limit {limit}: compiled/interpreted parity"
                );
            } else {
                compiled_stats = Some((stats.resolver_calls, stats.list_items, stats.stopped));
            }
            assert!(api.constructors.lock().unwrap().is_empty());
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            let errors = value["errors"].as_array().unwrap();
            if limit < 67 {
                assert_eq!(errors.len(), 1);
                assert_eq!(errors[0]["extensions"]["code"], "execution_limit");
            } else {
                assert_eq!(errors.len(), 66);
                assert!(
                    errors
                        .iter()
                        .all(|e| e["extensions"]["code"] == "forbidden")
                );
            }
        }
    }
}

#[test]
fn flat_selection_guards_reserve_the_first_row_once() {
    for allowed in [false, true] {
        let api = Api::default();
        let request = Request {
            admin: allowed,
            ..Request::default()
        };
        let context = ResolverContext::borrowed(&request, &());
        let budget =
            ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(67).build());
        let mut storage = schema::operations::flat_rows::Storage::default();
        let response = block_on(schema::operations::flat_rows::execute(
            &api,
            context.with_budget(&budget),
            &mut storage,
        ));
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(budget.stats().resolver_calls, 67);
        assert!(!budget.stats().stopped);
        assert_eq!(api.checked().len(), 34);
        assert_eq!(
            api.constructors.lock().unwrap().len(),
            if allowed { 66 } else { 0 }
        );
        assert_eq!(value["data"]["people"].as_array().unwrap().len(), 2);
        if allowed {
            assert!(value.get("errors").is_none());
        } else {
            assert_eq!(value["errors"].as_array().unwrap().len(), 66);
            assert!(
                value["errors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|e| e["extensions"]["code"] == "forbidden")
            );
        }
    }
}
