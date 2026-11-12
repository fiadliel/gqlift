//! Synchronous guards authorize before resolver construction across execution paths.
#![allow(clippy::unused_async_trait_impl)]

use std::{
    borrow::Cow,
    pin::pin,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::{StreamExt, executor::block_on, stream};
use gqlift::{
    ResolverContext, ResolverError,
    execution::{ExecutionBudget, ExecutionLimits},
    operation::Registered,
};
use serde_json::{Value, json};

mod schema {
    gqlift::include_schema!("guards.rs");
}

#[derive(Default)]
struct Request {
    admin: bool,
    deny: Option<&'static str>,
    introspection: bool,
}
#[derive(Default)]
struct Api {
    guards: Mutex<Vec<&'static schema::FieldInfo>>,
    constructors: Mutex<Vec<&'static str>>,
    labels: AtomicUsize,
}
impl Api {
    fn constructed(&self, coordinate: &'static str) {
        self.constructors.lock().unwrap().push(coordinate);
    }
    fn checked(&self) -> Vec<&'static str> {
        self.guards
            .lock()
            .unwrap()
            .iter()
            .map(|field| field.coordinate)
            .collect()
    }
}
impl schema::Schema for Api {
    type Request = Request;
    type Loaders = ();
    type ModelPerson = ();

    fn allow_introspection(&self, request: &Request) -> bool {
        request.introspection
    }
    fn authorize_field(
        &self,
        request: &Request,
        field: &'static schema::FieldInfo,
        response: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        response.constrain_cache(gqlift::CachePolicy::public(std::time::Duration::from_secs(
            60,
        )));
        response.vary("X-Tenant")?;
        self.guards.lock().unwrap().push(field);
        assert_eq!(field.coordinate, format!("{}.{}", field.owner, field.name));
        let annotations = field.directives()?;
        if field.coordinate == "Query.secret" {
            assert_eq!(annotations.auth.unwrap().role, schema::enums::Role::Admin);
            assert_eq!(annotations.scope.iter().next().unwrap().name, "read");
        }
        if field.owner == "Person" {
            assert!(field.owner_directives()?.auth.is_some());
        }
        if request.deny == Some(field.coordinate) || (!request.admin && annotations.auth.is_some())
        {
            return Err(ResolverError::new("Access denied", "forbidden"));
        }
        Ok(())
    }
}
impl schema::objects::Query for Api {
    async fn resolve_public<'a>(
        &'a self,
        cx: schema::objects::query::Public<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.response.constrain_cache(gqlift::CachePolicy::private(
            std::time::Duration::from_secs(10),
        ));
        cx.response.vary("Accept-Language")?;
        Ok("public".into())
    }
    fn resolve_secret<'a>(
        &'a self,
        _: schema::objects::query::Secret<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.constructed("Query.secret");
        std::future::ready(Ok(Some("secret".into())))
    }
    fn resolve_lookup<'a>(
        &'a self,
        cx: schema::objects::query::Lookup<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<i32>>> + Send + 'a {
        self.constructed("Query.lookup");
        std::future::ready(Ok(Some(cx.args.value)))
    }
    async fn resolve_person<'a>(
        &'a self,
        _: schema::objects::query::Person<'a, Self>,
    ) -> gqlift::Result<Option<()>> {
        Ok(Some(()))
    }
    async fn resolve_missing<'a>(
        &'a self,
        _: schema::objects::query::Missing<'a, Self>,
    ) -> gqlift::Result<Option<()>> {
        Ok(None)
    }
    async fn resolve_people<'a>(
        &'a self,
        _: schema::objects::query::People<'a, Self>,
    ) -> gqlift::Result<Vec<()>> {
        Ok(vec![(), ()])
    }
    async fn resolve_named<'a>(
        &'a self,
        _: schema::objects::query::Named<'a, Self>,
    ) -> gqlift::Result<schema::interfaces::Named<Self>> {
        Ok(schema::interfaces::Named::Person(()))
    }
}
impl schema::objects::Person for Api {
    fn resolve_labels<'a>(
        &'a self,
        _: schema::objects::person::Labels<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Vec<Cow<'a, str>>>> + Send + 'a {
        let mut pending = self.labels.fetch_add(1, Ordering::Relaxed) % 2 == 1;
        async move {
            futures::future::poll_fn(|cx| {
                if std::mem::take(&mut pending) {
                    cx.waker().wake_by_ref();
                    std::task::Poll::Pending
                } else {
                    std::task::Poll::Ready(())
                }
            })
            .await;
            Ok(vec![Cow::Borrowed("tag")])
        }
    }

    async fn resolve_name<'a>(
        &'a self,
        _: schema::objects::person::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok("name".into())
    }
    fn resolve_secret<'a>(
        &'a self,
        _: schema::objects::person::Secret<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.constructed("Person.secret");
        std::future::ready(Ok(Some("secret".into())))
    }
    fn resolve_required<'a>(
        &'a self,
        _: schema::objects::person::Required<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Cow<'a, str>>> + Send + 'a {
        self.constructed("Person.required");
        std::future::ready(Ok("required".into()))
    }
}
impl schema::objects::Mutation for Api {
    fn resolve_first<'a>(
        &'a self,
        _: schema::objects::mutation::First<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.constructed("Mutation.first");
        std::future::ready(Ok(Some("first".into())))
    }
    fn resolve_secret<'a>(
        &'a self,
        _: schema::objects::mutation::Secret<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.constructed("Mutation.secret");
        std::future::ready(Ok(Some("secret".into())))
    }
    fn resolve_required<'a>(
        &'a self,
        _: schema::objects::mutation::Required<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Cow<'a, str>>> + Send + 'a {
        self.constructed("Mutation.required");
        std::future::ready(Ok("required".into()))
    }
    fn resolve_after<'a>(
        &'a self,
        _: schema::objects::mutation::After<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.constructed("Mutation.after");
        std::future::ready(Ok(Some("after".into())))
    }
}
impl schema::objects::Subscription for Api {
    async fn subscribe_other_events<'a>(
        &'a self,
        cx: schema::objects::subscription::OtherEvents<'a, Self>,
        (): &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Option<()>>> {
        assert_eq!(cx.args.value, 7);
        self.constructed("Subscription.otherEvents");
        Ok(Box::pin(stream::iter([
            gqlift::subscription::SourceEvent::Event(Ok(Some(()))),
        ])))
    }

    fn subscribe_events<'a>(
        &'a self,
        _: schema::objects::subscription::Events<'a, Self>,
        (): &Self::Loaders,
    ) -> impl Future<Output = gqlift::Result<gqlift::subscription::Source<'a, Option<()>>>> + Send
    {
        self.constructed("Subscription.events");
        std::future::ready(Ok(
            Box::pin(stream::iter([gqlift::subscription::SourceEvent::Event(
                Ok(Some(())),
            )])) as gqlift::subscription::Source<'a, Option<()>>,
        ))
    }
}

fn execute(
    api: &Api,
    request: &Request,
    name: &str,
    dynamic: bool,
    budgeted: bool,
    variables: &Value,
) -> Value {
    use gqlift::{
        operation::Registered,
        schema::{BudgetedExecutable, Executable},
        wiring::IntoResolverContext,
    };
    let operation = schema::registered::Operation::by_name(name).unwrap();
    let context = ResolverContext::new(request, &());
    let mut output = Vec::new();
    let budget = ExecutionBudget::new(ExecutionLimits::default());
    if dynamic {
        let interpreter = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
        let plan = interpreter
            .prepare(operation.document(), Some(name))
            .unwrap();
        if budgeted {
            block_on(
                <schema::Definition as BudgetedExecutable<Api>>::execute_dynamic_budgeted(
                    api,
                    (&context).into_resolver_context(),
                    &budget,
                    &plan,
                    variables,
                    &mut output,
                ),
            )
            .unwrap();
        } else {
            block_on(<schema::Definition as Executable<Api>>::execute_dynamic(
                api,
                (&context).into_resolver_context(),
                &plan,
                variables,
                &mut output,
            ))
            .unwrap();
        }
    } else if budgeted {
        block_on(operation.execute_budgeted(api, &context, &budget, variables, &mut output))
            .unwrap();
    } else {
        block_on(operation.execute(api, &context, variables, &mut output)).unwrap();
    }
    serde_json::from_slice(&output).unwrap()
}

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
            let validator = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
            let plan = validator
                .prepare(
                    include_str!("../guard-operations.graphql"),
                    Some("Arguments"),
                )
                .unwrap();
            assert!(schema::dynamic::decode(&plan, &variables).is_err());
        } else {
            let request = Request::default();
            let context = ResolverContext::new(&request, &());
            assert!(
                block_on(schema::operations::arguments::run_into(
                    &api,
                    &context,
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
fn builtin_fields_are_guarded_after_coarse_introspection_policy() {
    for dynamic in [false, true] {
        let api = Api::default();
        let output = execute(
            &api,
            &Request::default(),
            "Meta",
            dynamic,
            false,
            &json!({}),
        );
        assert_eq!(
            output["errors"][0]["extensions"]["code"],
            "introspection_disabled"
        );
        assert_eq!(api.checked(), [] as [&str; 0]);
        let request = Request {
            introspection: true,
            deny: Some("Query.__type"),
            ..Request::default()
        };
        let output = execute(&api, &request, "Meta", dynamic, false, &json!({}));
        assert_eq!(output["data"]["__typename"], "Query");
        assert_eq!(output["data"]["__type"], Value::Null);
        assert_eq!(output["errors"][0]["path"], json!(["__type"]));
        assert!(api.checked().contains(&"__Schema.queryType"));
        assert!(api.checked().contains(&"__Type.name"));
    }
}

#[test]
fn subscriptions_guard_setup_and_events_using_fresh_request() {
    use schema::operations::events;
    let api = Api::default();
    std::assert_matches!(
        block_on(events::subscribe(&api, &Request::default(), &())).err(),
        Some(gqlift::subscription::Error::Request { .. })
    );
    assert!(api.constructors.lock().unwrap().is_empty());
    let admin = Request {
        admin: true,
        ..Request::default()
    };
    let mut source = block_on(events::subscribe(&api, &admin, &())).unwrap();
    let gqlift::subscription::SourceEvent::Event(event) = block_on(source.next()).unwrap() else {
        unreachable!()
    };
    let denied = Request::default();
    let mut storage = events::Storage::default();
    let cx = ResolverContext::new(&denied, &());
    let response = block_on(events::execute_event(&api, &cx, event, &mut storage));
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    let output: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(output["data"], json!({"events":null}));
    assert_eq!(output["errors"][0]["path"], json!(["events"]));
    assert_eq!(
        api.checked(),
        [
            "Subscription.events",
            "Subscription.events",
            "Subscription.events"
        ]
    );

    api.guards.lock().unwrap().clear();
    let budget = ExecutionBudget::new(ExecutionLimits::default());
    let cx = ResolverContext::new(&admin, &());
    let output = block_on(events::execute_event_budgeted(
        &api,
        &cx,
        &budget,
        Ok(Some(())),
        &mut storage,
    ));
    let mut bytes = Vec::new();
    output.encode_into(&mut bytes).unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        value,
        json!({"data":{"events":{"name":"name","secret":"secret"}}})
    );
    assert_eq!(
        api.checked(),
        ["Subscription.events", "Person.name", "Person.secret"]
    );
}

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
        let context = ResolverContext::new(&request, &());
        let mut output = Vec::new();
        if dynamic {
            use gqlift::{schema::BudgetedExecutable, wiring::IntoResolverContext};
            let validator = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
            let plan = validator
                .prepare(include_str!("../guard-operations.graphql"), Some("Read"))
                .unwrap();
            block_on(
                <schema::Definition as BudgetedExecutable<Api>>::execute_dynamic_budgeted(
                    &api,
                    (&context).into_resolver_context(),
                    &budget,
                    &plan,
                    &json!({}),
                    &mut output,
                ),
            )
            .unwrap();
        } else {
            block_on(schema::operations::read::run_into_budgeted(
                &api,
                &context,
                &budget,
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
fn subscription_runner_checks_fresh_event_resources() {
    use schema::operations::events;
    let api = Api::default();
    let setup = Request {
        admin: true,
        ..Request::default()
    };
    let mut runner = block_on(events::run(&api, &setup, &(), || {
        std::future::ready(Ok((
            Request {
                admin: true,
                deny: Some("Person.secret"),
                ..Request::default()
            },
            (),
        )))
    }))
    .unwrap();
    let response = block_on(runner.next()).unwrap().unwrap();
    let output: Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(
        output["data"],
        json!({"events":{"name":"name","secret":null}})
    );
    assert_eq!(output["errors"][0]["path"], json!(["events", "secret"]));
    assert_eq!(*api.constructors.lock().unwrap(), ["Subscription.events"]);
    assert_eq!(
        api.checked(),
        [
            "Subscription.events",
            "Subscription.events",
            "Person.name",
            "Person.secret"
        ]
    );
}

#[test]
fn full_introspection_with_guards_uses_the_default_stack() {
    let request = Request {
        introspection: true,
        ..Request::default()
    };
    let api = Api::default();
    let operation = schema::registered::Operation::by_name("IntrospectionQuery").unwrap();
    let context = ResolverContext::new(&request, &());
    let mut plain = Vec::new();
    block_on(operation.execute(&api, &context, &json!({}), &mut plain)).unwrap();
    let value: Value = serde_json::from_slice(&plain).unwrap();
    assert!(value.get("errors").is_none());
    assert!(value["data"]["__schema"]["types"].as_array().unwrap().len() > 10);
    let mut budgeted = Vec::new();
    let budget = ExecutionBudget::new(
        ExecutionLimits::builder()
            .max_resolver_calls(1_000_000)
            .max_list_items(1_000_000)
            .build(),
    );
    block_on(operation.execute_budgeted(&api, &context, &budget, &json!({}), &mut budgeted))
        .unwrap();
    assert_eq!(plain, budgeted);
}

#[test]
fn guards_recheck_requests_and_follow_the_executor_layout() {
    for dynamic in [false, true] {
        for budgeted in [false, true] {
            let api = Api::default();
            let interpreter = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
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
                let context = ResolverContext::new(&request, &());
                let budget = ExecutionBudget::new(ExecutionLimits::default());
                let mut output = Vec::new();
                if dynamic {
                    if budgeted {
                        block_on(schema::dynamic::execute_budgeted(
                            &api,
                            &context,
                            &budget,
                            &inputs,
                            &mut dynamic_storage,
                        ))
                        .encode_into(&mut output)
                        .unwrap();
                    } else {
                        block_on(schema::dynamic::execute(
                            &api,
                            &context,
                            &inputs,
                            &mut dynamic_storage,
                        ))
                        .encode_into(&mut output)
                        .unwrap();
                    }
                } else if budgeted {
                    block_on(schema::operations::aliases::execute_budgeted(
                        &api,
                        &context,
                        &budget,
                        &mut compiled_storage,
                    ))
                    .encode_into(&mut output)
                    .unwrap();
                } else {
                    block_on(schema::operations::aliases::execute(
                        &api,
                        &context,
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
            let context = ResolverContext::new(&request, &());
            let budget = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_resolver_calls(call_limit)
                    .max_list_items(list_limit)
                    .build(),
            );
            let mut output = Vec::new();
            let registered = schema::registered::Operation::by_name(operation).unwrap();
            if dynamic {
                use gqlift::{schema::BudgetedExecutable, wiring::IntoResolverContext};
                let interpreter =
                    gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
                let plan = interpreter
                    .prepare(registered.document(), Some(operation))
                    .unwrap();
                block_on(
                    <schema::Definition as BudgetedExecutable<Api>>::execute_dynamic_budgeted(
                        &api,
                        (&context).into_resolver_context(),
                        &budget,
                        &plan,
                        &json!({}),
                        &mut output,
                    ),
                )
                .unwrap();
            } else {
                block_on(registered.execute_budgeted(
                    &api,
                    &context,
                    &budget,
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
    use gqlift::{schema::BudgetedExecutable, wiring::IntoResolverContext};

    let operation = schema::registered::Operation::by_name("FlatRows").unwrap();
    let interpreter = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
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
            let context = ResolverContext::new(&request, &());
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(limit).build());
            let mut bytes = Vec::new();
            if dynamic {
                block_on(
                    <schema::Definition as BudgetedExecutable<Api>>::execute_dynamic_budgeted(
                        &api,
                        (&context).into_resolver_context(),
                        &budget,
                        &plan,
                        &json!({}),
                        &mut bytes,
                    ),
                )
                .unwrap();
            } else {
                block_on(operation.execute_budgeted(
                    &api,
                    &context,
                    &budget,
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
        let context = ResolverContext::new(&request, &());
        let budget =
            ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(67).build());
        let mut storage = schema::operations::flat_rows::Storage::default();
        let response = block_on(schema::operations::flat_rows::execute_budgeted(
            &api,
            &context,
            &budget,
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

#[test]
fn shared_dynamic_event_executor_uses_the_selected_sources_guard() {
    block_on(async {
        let api = Api::default();
        let interpreter = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
        let plan = interpreter
            .prepare(
                "subscription { changed: otherEvents(value: 7) { name } }",
                None,
            )
            .unwrap();
        let variables = json!({});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let setup = Request {
            admin: true,
            ..Request::default()
        };
        let mut runner =
            schema::dynamic::subscription_other_events::run(&api, &setup, &inputs, &(), || {
                std::future::ready(Ok((
                    Request {
                        admin: true,
                        deny: Some("Subscription.otherEvents"),
                        ..Request::default()
                    },
                    (),
                )))
            })
            .await
            .unwrap();
        let response = runner.next().await.unwrap().unwrap();
        let value: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(value["data"], json!({"changed": null}));
        assert_eq!(value["errors"][0]["path"], json!(["changed"]));
        assert_eq!(
            api.checked(),
            ["Subscription.otherEvents", "Subscription.otherEvents"]
        );
        assert_eq!(
            *api.constructors.lock().unwrap(),
            ["Subscription.otherEvents"]
        );
        assert!(runner.next().await.unwrap().is_none());
    });
}

#[test]
fn guards_and_resolvers_share_response_constraints_across_execution_modes() {
    use gqlift::{
        schema::{BudgetedExecutable, Executable},
        wiring::IntoResolverContext,
    };
    let document = "query Cache { public }";
    let interpreter = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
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
                (true, true) => block_on(
                    <schema::Definition as BudgetedExecutable<Api>>::execute_dynamic_budgeted(
                        &api,
                        (&context).into_resolver_context(),
                        &budget,
                        &plan,
                        &variables,
                        &mut output,
                    ),
                ),
                (true, false) => {
                    block_on(<schema::Definition as Executable<Api>>::execute_dynamic(
                        &api,
                        (&context).into_resolver_context(),
                        &plan,
                        &variables,
                        &mut output,
                    ))
                }
                (false, true) => block_on(registered.execute_budgeted(
                    &api,
                    &context,
                    &budget,
                    &variables,
                    &mut output,
                )),
                (false, false) => {
                    block_on(registered.execute(&api, &context, &variables, &mut output))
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
    let interpreter = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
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
                        let mut work = pin!($module::execute_budgeted(&api, &context, &budget, &inputs, &mut storage));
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
                        let response = block_on($module::execute_budgeted(&api, &context, &budget, &inputs, &mut storage));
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
            OperationRequest::Document { text: "query RuntimeCache($private:Boolean!){public @include(if:$private) people{labels}}", name: None }
        } else { OperationRequest::Registered { name: "Cache" } }).unwrap();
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
                        operation.execute_budgeted(
                            &api,
                            &context,
                            &private_budget,
                            &private_variables,
                            &mut private_output
                        ),
                        operation.execute_budgeted(
                            &api,
                            &context,
                            &public_budget,
                            &public_variables,
                            &mut public_output
                        )
                    )
                } else {
                    futures::join!(
                        operation.execute(&api, &context, &private_variables, &mut private_output),
                        operation.execute(&api, &context, &public_variables, &mut public_output)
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

    let interpreter = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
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
                block_on(schema::dynamic::run_budgeted(
                    &api, &context, &budget, &plan, &variables,
                ))
            } else {
                block_on(schema::operations::cache::run_budgeted(
                    &api, &context, &budget, &variables,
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
                    let interpreter =
                        gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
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
                        (false, true) => block_on(schema::operations::cache::run_budgeted(
                            &api, &context, &budget, &variables,
                        )),
                        (true, false) => {
                            block_on(schema::dynamic::run(&api, &context, &plan, &variables))
                        }
                        (true, true) => block_on(schema::dynamic::run_budgeted(
                            &api, &context, &budget, &plan, &variables,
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
    let interpreter = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
    let operation = schema::registered::Operation::by_name("Arguments").unwrap();
    let plan = interpreter
        .prepare(operation.document(), Some("Arguments"))
        .unwrap();
    let mut output = b"prefix:".to_vec();
    let budget = ExecutionBudget::new(ExecutionLimits::default());
    for budgeted in [false, true] {
        let variables = json!({"value": "invalid"});
        let error = if budgeted {
            block_on(schema::dynamic::run_into_budgeted(
                &api,
                &context,
                &budget,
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
            block_on(schema::dynamic::run_budgeted(
                &api,
                &context,
                &budget,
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
