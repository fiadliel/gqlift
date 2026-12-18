//! Response constraints across guards, resolvers, and executions.

use super::*;

#[test]
fn guards_and_resolvers_share_response_constraints_across_execution_modes() {
    use gqlift::schema::Executable;
    let document = "query Cache { public }";
    let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare(document, Some("Cache")).unwrap();
    // Use an existing registered operation that selects the same public field.
    let registered = schema::registered::Operation::ALL
        .iter()
        .copied()
        .find(|operation| {
            operation.document().contains("public")
                && operation.kind() == gqlift::operation::Kind::Query
        })
        .unwrap();
    for dynamic in [false, true] {
        for budgeted in [false, true] {
            let api = Api::default();
            let context = ResolverContext::new(
                Request {
                    admin: true,
                    introspection: true,
                    ..Request::default()
                },
                (),
            );
            let variables = json!({"show": true});
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(100).build());
            let mut output = Vec::new();
            let result = match (dynamic, budgeted) {
                (true, true) => {
                    block_on(<schema::Definition as Executable<Api>>::run_dynamic_into(
                        &api,
                        context.with_budget(&budget),
                        &plan,
                        &variables,
                        &mut output,
                    ))
                }
                (true, false) => {
                    block_on(<schema::Definition as Executable<Api>>::run_dynamic_into(
                        &api,
                        context.as_borrowed(),
                        &plan,
                        &variables,
                        &mut output,
                    ))
                }
                (false, true) => block_on(registered.run_into(
                    &api,
                    context.with_budget(&budget),
                    &variables,
                    &mut output,
                )),
                (false, false) => {
                    block_on(registered.run_into(&api, &context, &variables, &mut output))
                }
            }
            .unwrap();
            assert_eq!(
                result.cache_policy,
                gqlift::CachePolicy::private(std::time::Duration::from_secs(10))
            );
        }
    }
}

#[test]
fn reused_context_and_storage_do_not_retain_previous_or_cancelled_policies() {
    use std::time::Duration;

    use futures::poll;
    use gqlift::CachePolicy;
    use schema::{dynamic as interpreted, operations::cache as registered};

    let api = Api::default();
    let context = ResolverContext::new(
        Request {
            admin: true,
            ..Request::default()
        },
        (),
    );
    let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            "query RuntimeCache($private:Boolean!){public @include(if:$private) people{labels}}",
            None,
        )
        .unwrap();
    macro_rules! verify {
        ($module:ident $(, $plan:expr)?) => {{
            let mut storage = $module::Storage::default();
            for budgeted in [false, true] {
                let variables = json!({"private": true});
                let inputs = $module::decode($($plan,)? &variables).unwrap();
                let budget = ExecutionBudget::new(ExecutionLimits::default());
                block_on(async {
                    if budgeted {
                        let mut work = pin!($module::execute(&api, context.with_budget(&budget), &inputs, &mut storage));
                        assert!(poll!(work.as_mut()).is_pending());
                    } else {
                        let mut work = pin!($module::execute(&api, &context, &inputs, &mut storage));
                        assert!(poll!(work.as_mut()).is_pending());
                    }
                });
                let mut retained = Vec::new();
                for private in [false, true, false] {
                    let variables = json!({"private": private});
                    let inputs = $module::decode($($plan,)? &variables).unwrap();
                    let budget = ExecutionBudget::new(ExecutionLimits::default());
                    let mut output = Vec::new();
                    let expected = if private { CachePolicy::private(Duration::from_secs(10)) } else { CachePolicy::public(Duration::from_secs(60)) };
                    let result = if budgeted {
                        let response = block_on($module::execute(&api, context.with_budget(&budget), &inputs, &mut storage));
                        assert_eq!(response.cache_policy(), expected);
                        response.encode_into(&mut output).unwrap()
                    } else {
                        let response = block_on($module::execute(&api, &context, &inputs, &mut storage));
                        assert_eq!(response.cache_policy(), expected);
                        response.encode_into(&mut output).unwrap()
                    };
                    assert_eq!(result.cache_policy, expected);
                    let expected_vary = if private { vec!["accept-language", "x-tenant"] } else { vec!["x-tenant"] };
                    assert_eq!(result.vary.iter().collect::<Vec<_>>(), expected_vary);
                    retained.push(result);
                }
                assert_eq!(retained[0].vary.iter().collect::<Vec<_>>(), ["x-tenant"]);
                assert_eq!(retained[1].vary.iter().collect::<Vec<_>>(), ["accept-language", "x-tenant"]);
                assert_eq!(retained[0].cache_policy, CachePolicy::public(Duration::from_secs(60)));
                assert_eq!(retained[1].cache_policy, CachePolicy::private(Duration::from_secs(10)));
            }
        }};
    }
    verify!(registered);
    verify!(interpreted, &plan);
}

#[test]
fn concurrent_executions_share_resources_but_have_independent_policies() {
    use std::time::Duration;

    use gqlift::{CachePolicy, operation::ExecutionStatus};
    use gqlift_server::{OperationRequest, Resolver};

    let api = Api::default();
    let context = ResolverContext::new(
        Request {
            admin: true,
            ..Request::default()
        },
        (),
    );
    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()
        .unwrap();
    for dynamic in [false, true] {
        let operation = resolver.resolve(if dynamic {
            OperationRequest { document: gqlift_server::Document::Text("query RuntimeCache($private:Boolean!){public @include(if:$private) people{labels}}"), operation_name: None }
        } else { OperationRequest { document: gqlift_server::Document::Id(gqlift::operation::Registered::document_id(schema::operations::cache::OPERATION)), operation_name: None } }).unwrap();
        for budgeted in [false, true] {
            let mut private_output = Vec::new();
            let mut public_output = Vec::new();
            let private_variables = json!({"private":true});
            let public_variables = json!({"private":false});
            let private_budget = ExecutionBudget::new(ExecutionLimits::default());
            let public_budget = ExecutionBudget::new(ExecutionLimits::default());
            let (private, public) = block_on(async {
                if budgeted {
                    futures::join!(
                        operation.run_into(
                            &api,
                            context.with_budget(&private_budget),
                            &private_variables,
                            &mut private_output
                        ),
                        operation.run_into(
                            &api,
                            context.with_budget(&public_budget),
                            &public_variables,
                            &mut public_output
                        )
                    )
                } else {
                    futures::join!(
                        operation.run_into(&api, &context, &private_variables, &mut private_output),
                        operation.run_into(&api, &context, &public_variables, &mut public_output)
                    )
                }
            });
            let private = private.unwrap();
            let public = public.unwrap();
            assert_eq!(
                private.vary.iter().collect::<Vec<_>>(),
                ["accept-language", "x-tenant"]
            );
            assert_eq!(public.vary.iter().collect::<Vec<_>>(), ["x-tenant"]);
            assert_eq!(private.status, ExecutionStatus::Success);
            assert_eq!(public.status, ExecutionStatus::Success);
            assert_eq!(
                private.cache_policy,
                CachePolicy::private(Duration::from_secs(10))
            );
            assert_eq!(
                public.cache_policy,
                CachePolicy::public(Duration::from_secs(60))
            );
        }
    }
}

#[test]
fn vary_dependencies_survive_guard_denial_and_encoding_budget_errors() {
    use gqlift::operation::ExecutionStatus;

    let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let operation = schema::registered::Operation::by_name("Cache").unwrap();
    let plan = interpreter
        .prepare(operation.document(), Some("Cache"))
        .unwrap();
    for runtime in [false, true] {
        for denied in [false, true] {
            let api = Api::default();
            let context = ResolverContext::new(
                Request {
                    admin: true,
                    deny: denied.then_some("Query.public"),
                    ..Request::default()
                },
                (),
            );
            let variables = json!({"private":true});
            let limits = if denied {
                ExecutionLimits::default()
            } else {
                ExecutionLimits::builder().max_response_bytes(1).build()
            };
            let budget = ExecutionBudget::new(limits);
            let result = if runtime {
                block_on(schema::dynamic::run(
                    &api,
                    context.with_budget(&budget),
                    &plan,
                    &variables,
                ))
            } else {
                block_on(schema::operations::cache::run(
                    &api,
                    context.with_budget(&budget),
                    &variables,
                ))
            }
            .unwrap();
            assert_eq!(result.status, ExecutionStatus::FieldErrors);
            assert_eq!(result.cache_policy, gqlift::CachePolicy::NoStore);
            let expected = if denied {
                vec!["x-tenant"]
            } else {
                vec!["accept-language", "x-tenant"]
            };
            assert_eq!(result.vary.iter().collect::<Vec<_>>(), expected);
        }
    }
}
