//! Guard checks during subscription setup and event delivery.

use super::*;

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
    let cx = ResolverContext::borrowed(&denied, &());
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
    let cx = ResolverContext::borrowed(&admin, &());
    let output = block_on(events::execute_event(
        &api,
        cx.with_budget(&budget),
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
fn shared_dynamic_event_executor_uses_the_selected_sources_guard() {
    block_on(async {
        let api = Api::default();
        let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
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
