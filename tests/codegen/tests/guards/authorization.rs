//! Guard ordering, selection metadata, and field denial.

use super::*;

#[test]
fn denial_is_a_field_error_before_constructor_and_metadata_ignores_aliases() {
    for dynamic in [false, true] {
        for budgeted in [false, true] {
            let api = Api::default();
            let output = execute(
                &api,
                &Request::default(),
                "Read",
                dynamic,
                budgeted,
                &json!({}),
            );
            assert_eq!(output["data"], json!({"public":"public", "alias":null}));
            assert_eq!(output["errors"][0]["path"], json!(["alias"]));
            assert_eq!(output["errors"][0]["extensions"]["code"], "forbidden");
            assert!(api.constructors.lock().unwrap().is_empty());
            assert_eq!(api.checked(), ["Query.public", "Query.secret"]);
            let field = api.guards.lock().unwrap()[1];
            assert!(std::ptr::eq(
                field.directives().unwrap(),
                field.directives().unwrap()
            ));
        }
    }
}

#[test]
fn success_skips_missing_parents_and_uses_concrete_owner_without_inheritance() {
    for dynamic in [false, true] {
        let api = Api::default();
        let admin = Request {
            admin: true,
            ..Request::default()
        };
        assert_eq!(
            execute(&api, &admin, "Read", dynamic, false, &json!({}))["data"]["alias"],
            "secret"
        );
        api.guards.lock().unwrap().clear();
        assert_eq!(
            execute(
                &api,
                &Request::default(),
                "Conditional",
                dynamic,
                false,
                &json!({"skip":true})
            ),
            json!({"data":{"missing":null}})
        );
        assert_eq!(api.checked(), ["Query.missing"]);
        api.guards.lock().unwrap().clear();
        let output = execute(
            &api,
            &Request::default(),
            "Rows",
            dynamic,
            false,
            &json!({}),
        );
        assert_eq!(
            output["data"],
            json!({"people":[{"secret":null},{"secret":null}], "named":{"name":"name","__typename":"Person"}})
        );
        assert_eq!(output["errors"].as_array().unwrap().len(), 2);
        // Error completion stays per row even if authorization is later cached.
        assert!(api.checked().contains(&"Person.secret"));
        assert!(api.checked().contains(&"Person.name"));
        assert!(!api.checked().iter().any(|name| name.starts_with("Named.")));
    }
}

#[test]
fn required_denials_bubble_and_nullable_mutation_denials_keep_other_results() {
    for dynamic in [false, true] {
        for budgeted in [false, true] {
            let api = Api::default();
            let output = execute(
                &api,
                &Request::default(),
                "Nested",
                dynamic,
                budgeted,
                &json!({}),
            );
            assert_eq!(output["data"], json!({"person":null,"public":"public"}));
            assert!(api.constructors.lock().unwrap().is_empty());
            let output = execute(
                &api,
                &Request::default(),
                "Write",
                dynamic,
                budgeted,
                &json!({}),
            );
            assert_eq!(
                output["data"],
                json!({"first":"first","secret":null,"after":"after"})
            );
            assert_eq!(
                *api.constructors.lock().unwrap(),
                ["Mutation.first", "Mutation.after"]
            );
            api.constructors.lock().unwrap().clear();
            assert_eq!(
                execute(
                    &api,
                    &Request::default(),
                    "Required",
                    dynamic,
                    budgeted,
                    &json!({})
                )["data"],
                Value::Null
            );
            assert_eq!(*api.constructors.lock().unwrap(), ["Mutation.first"]);
        }
    }
}

#[test]
fn argument_failure_does_not_call_guard_or_resolver() {
    for dynamic in [false, true] {
        let api = Api::default();
        let variables = json!({"value":"invalid"});
        if dynamic {
            let validator = Interpreter::new(&schema::dynamic::METADATA).unwrap();
            let plan = validator
                .prepare(
                    include_str!("../../guard-operations.graphql"),
                    Some("Arguments"),
                )
                .unwrap();
            assert!(schema::dynamic::decode(&plan, &variables).is_err());
        } else {
            let request = Request::default();
            let context = ResolverContext::borrowed(&request, &());
            assert!(
                block_on(schema::operations::arguments::run_into(
                    &api,
                    context,
                    &variables,
                    &mut Vec::new()
                ))
                .is_err()
            );
        }
        assert_eq!(api.checked(), [] as [&str; 0]);
        assert!(api.constructors.lock().unwrap().is_empty());
    }
}

#[test]
fn guards_recheck_requests_and_follow_the_executor_layout() {
    for dynamic in [false, true] {
        for budgeted in [false, true] {
            let api = Api::default();
            let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
            let plan = interpreter
                .prepare("query { people { first: secret second: secret } }", None)
                .unwrap();
            let variables = json!({});
            let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
            let mut compiled_storage = schema::operations::aliases::Storage::default();
            let mut dynamic_storage = schema::dynamic::Storage::default();
            for allowed in [false, true, false] {
                api.guards.lock().unwrap().clear();
                api.constructors.lock().unwrap().clear();
                let request = Request {
                    admin: allowed,
                    ..Request::default()
                };
                let context = ResolverContext::borrowed(&request, &());
                let budget = ExecutionBudget::new(ExecutionLimits::default());
                let mut output = Vec::new();
                if dynamic {
                    if budgeted {
                        block_on(schema::dynamic::execute(
                            &api,
                            context.with_budget(&budget),
                            &inputs,
                            &mut dynamic_storage,
                        ))
                        .encode_into(&mut output)
                        .unwrap();
                    } else {
                        block_on(schema::dynamic::execute(
                            &api,
                            context,
                            &inputs,
                            &mut dynamic_storage,
                        ))
                        .encode_into(&mut output)
                        .unwrap();
                    }
                } else if budgeted {
                    block_on(schema::operations::aliases::execute(
                        &api,
                        context.with_budget(&budget),
                        &mut compiled_storage,
                    ))
                    .encode_into(&mut output)
                    .unwrap();
                } else {
                    block_on(schema::operations::aliases::execute(
                        &api,
                        context,
                        &mut compiled_storage,
                    ))
                    .encode_into(&mut output)
                    .unwrap();
                }
                let response: Value = serde_json::from_slice(&output).unwrap();
                assert_eq!(
                    api.checked()
                        .iter()
                        .filter(|&&field| field == "Person.secret")
                        .count(),
                    if dynamic { 2 } else { 4 }
                );
                assert_eq!(
                    api.constructors
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|&&field| field == "Person.secret")
                        .count(),
                    if allowed { 4 } else { 0 }
                );
                if allowed {
                    assert_eq!(
                        response,
                        json!({"data":{"people":[{"first":"secret","second":"secret"},{"first":"secret","second":"secret"}]}})
                    );
                } else {
                    assert_eq!(
                        response["data"],
                        json!({"people":[{"first":null,"second":null},{"first":null,"second":null}]})
                    );
                    let errors = response["errors"].as_array().unwrap();
                    assert_eq!(errors.len(), 4);
                    for error in errors {
                        assert_eq!(error["extensions"]["code"], "forbidden");
                        assert_eq!(error["message"], "Access denied");
                    }
                }
                if budgeted {
                    assert_eq!(budget.stats().resolver_calls, 5);
                }
            }
        }
    }
}
