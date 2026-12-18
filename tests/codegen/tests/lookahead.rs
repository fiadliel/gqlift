//! Experimental lookahead preserves request inclusion and occurrence identity.
#![allow(clippy::unused_async_trait_impl)]

use std::{borrow::Cow, sync::Mutex};

use futures::{executor::block_on, stream};
use gqlift::{
    ResolverContext,
    execution::{ExecutionBudget, ExecutionLimits},
    lookahead::Lookahead,
    operation::Registered,
    schema::Executable,
};
use serde_json::{Value, json};

mod schema {
    gqlift::include_schema!("lookahead.rs");
}

#[derive(Default)]
struct Api {
    seen: Mutex<Vec<(String, Value)>>,
}

fn snapshot(view: Lookahead<'_>) -> Value {
    let mut fields = view
        .children()
        .map(|field| {
            json!({
                "owner": field.owner(), "name": field.name(), "key": field.response_key(),
                "children": snapshot(field.lookahead())["fields"],
            })
        })
        .collect::<Vec<_>>();
    fields.sort_by_key(|field| {
        (
            field["owner"].as_str().unwrap().to_owned(),
            field["key"].as_str().unwrap().to_owned(),
        )
    });
    json!({"fields": fields, "name": view.has_field("name"), "secret": view.has_field("secret"),
        "friendName": view.has_path(&["friends", "name"]), "friendSecret": view.has_path(&["friends", "secret"])})
}

impl Api {
    fn record(&self, coordinate: impl Into<String>, view: Lookahead<'_>) {
        self.seen
            .lock()
            .unwrap()
            .push((coordinate.into(), snapshot(view)));
    }
}

impl schema::Schema for Api {
    type Request = bool;
    type Loaders = ();

    fn authorize_field(
        &self,
        deny_secret: &bool,
        field: &'static schema::FieldInfo,
        _response: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        if *deny_secret && field.name == "secret" {
            return Err(gqlift::ResolverError::new("Denied", "forbidden"));
        }
        Ok(())
    }
}

impl schema::Models for Api {
    type Person = ();
    type Robot = ();
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_person<'a>(
        &'a self,
        cx: schema::objects::query::context::Person<'a, Self>,
    ) -> gqlift::Result<()> {
        self.record("Query.person", cx.lookahead);
        Ok(())
    }
    async fn resolve_people<'a>(
        &'a self,
        cx: schema::objects::query::context::People<'a, Self>,
    ) -> gqlift::Result<Vec<()>> {
        self.record("Query.people", cx.lookahead);
        Ok(vec![(), ()])
    }
    async fn resolve_node<'a>(
        &'a self,
        cx: schema::objects::query::context::Node<'a, Self>,
    ) -> gqlift::Result<schema::interfaces::Named<Self>> {
        self.record("Query.node", cx.lookahead);
        Ok(schema::interfaces::Named::Person(()))
    }
}

impl schema::objects::person::Resolvers for Api {
    async fn resolve_name<'a>(
        &'a self,
        _: schema::objects::person::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok("person".into())
    }
    async fn resolve_secret<'a>(
        &'a self,
        _: schema::objects::person::context::Secret<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        Ok(Some("secret".into()))
    }
    async fn resolve_friends<'a>(
        &'a self,
        cx: schema::objects::person::context::Friends<'a, Self>,
    ) -> gqlift::Result<Vec<()>> {
        self.record(format!("Person.friends({})", cx.args.limit), cx.lookahead);
        Ok(vec![(); usize::try_from(cx.args.limit).unwrap()])
    }
}

impl schema::objects::robot::Resolvers for Api {
    async fn resolve_name<'a>(
        &'a self,
        _: schema::objects::robot::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok("robot".into())
    }
    async fn resolve_serial<'a>(
        &'a self,
        _: schema::objects::robot::context::Serial<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok("r1".into())
    }
}

impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_change<'a>(
        &'a self,
        cx: schema::objects::mutation::context::Change<'a, Self>,
    ) -> gqlift::Result<()> {
        self.record("Mutation.change", cx.lookahead);
        Ok(())
    }
}

impl schema::objects::subscription::Resolvers for Api {
    async fn subscribe_events<'a>(
        &'a self,
        _: schema::objects::subscription::context::Events<'a, Self>,
        (): &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, ()>> {
        Ok(Box::pin(stream::iter([
            gqlift::subscription::SourceEvent::Event(Ok(())),
        ])))
    }
}

fn execute(
    name: &str,
    variables: &Value,
    dynamic: bool,
    budgeted: bool,
    deny: bool,
) -> (Value, Vec<(String, Value)>) {
    let api = Api::default();
    let operation = schema::registered::Operation::by_name(name).unwrap();
    let context = ResolverContext::borrowed(&deny, &());
    let budget = ExecutionBudget::new(ExecutionLimits::default());
    let mut bytes = Vec::new();
    if dynamic {
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter
            .prepare(operation.document(), Some(name))
            .unwrap();
        if budgeted {
            block_on(<schema::Definition as Executable<Api>>::run_dynamic_into(
                &api,
                context.with_budget(&budget),
                &plan,
                variables,
                &mut bytes,
            ))
            .unwrap();
        } else {
            block_on(<schema::Definition as Executable<Api>>::run_dynamic_into(
                &api, context, &plan, variables, &mut bytes,
            ))
            .unwrap();
        }
    } else if budgeted {
        block_on(operation.run_into(&api, context.with_budget(&budget), variables, &mut bytes))
            .unwrap();
    } else {
        block_on(operation.run_into(&api, context, variables, &mut bytes)).unwrap();
    }
    let mut seen = api.seen.into_inner().unwrap();
    seen.sort_by_key(|entry| entry.0.clone());
    (serde_json::from_slice(&bytes).unwrap(), seen)
}

#[test]
fn compiled_and_interpreted_views_match_with_and_without_budgets() {
    for (name, variables) in [
        ("Basic", json!({})),
        ("Conditional", json!({"show":true,"hide":false})),
        ("Conditional", json!({"show":false,"hide":true})),
        ("Aliases", json!({})),
        ("Merged", json!({"show":false})),
        ("Abstract", json!({})),
        ("Rows", json!({})),
        ("Flat", json!({})),
        ("Write", json!({})),
        ("SkipParent", json!({"skip":true})),
    ] {
        let expected = execute(name, &variables, false, false, false);
        assert!(
            expected.0.get("errors").is_none(),
            "{name}: {:?}",
            expected.0
        );
        for (dynamic, budgeted) in [(true, false), (false, true), (true, true)] {
            assert_eq!(
                execute(name, &variables, dynamic, budgeted, false),
                expected,
                "{name}, dynamic={dynamic}, budgeted={budgeted}"
            );
        }
    }
}

#[test]
fn aliases_keep_independent_child_views_and_arguments() {
    let (_, seen) = execute("Aliases", &json!({}), false, false, false);
    let parent = &seen
        .iter()
        .find(|entry| entry.0 == "Query.person")
        .unwrap()
        .1;
    assert_eq!(parent["friendName"], true);
    assert_eq!(parent["friendSecret"], true);
    let fields = parent["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0]["name"], "friends");
    assert_eq!(fields[0]["key"], "first");
    assert_eq!(fields[1]["key"], "second");
    let first = &seen
        .iter()
        .find(|entry| entry.0 == "Person.friends(1)")
        .unwrap()
        .1;
    let second = &seen
        .iter()
        .find(|entry| entry.0 == "Person.friends(2)")
        .unwrap()
        .1;
    assert_eq!(first["name"], true);
    assert_eq!(first["secret"], false);
    assert_eq!(second["name"], false);
    assert_eq!(second["secret"], true);
}

#[test]
fn conditions_merged_fields_and_possible_type_branches_are_visible() {
    let (_, seen) = execute(
        "Conditional",
        &json!({"show":false,"hide":true}),
        false,
        false,
        false,
    );
    assert_eq!(seen[0].1["fields"], json!([]));
    let (_, seen) = execute("Merged", &json!({"show":false}), false, false, false);
    assert_eq!(seen[0].1["fields"].as_array().unwrap().len(), 2);
    let (_, seen) = execute("Abstract", &json!({}), false, false, false);
    let fields = seen[0].1["fields"].as_array().unwrap();
    assert!(
        fields
            .iter()
            .any(|field| field["owner"] == "Person" && field["name"] == "secret")
    );
    assert!(
        fields
            .iter()
            .any(|field| field["owner"] == "Robot" && field["name"] == "serial")
    );
    assert_eq!(
        execute("SkipParent", &json!({"skip":true}), false, false, false).1,
        Vec::<(String, Value)>::new()
    );
}

#[test]
fn lookahead_does_not_promise_that_authorization_will_admit_children() {
    for dynamic in [false, true] {
        let (response, seen) = execute(
            "Conditional",
            &json!({"show":true,"hide":false}),
            dynamic,
            false,
            true,
        );
        assert_eq!(response["errors"][0]["extensions"]["code"], "forbidden");
        assert_eq!(seen[0].1["secret"], true);
    }
}

#[test]
fn supplied_subscription_events_expose_child_lookahead() {
    let api = Api::default();
    let context = ResolverContext::borrowed(&false, &());
    let mut storage = schema::operations::watch::Storage::default();
    let inputs =
        schema::operations::watch::bind(schema::operations::watch::Variables::default()).unwrap();
    let response = block_on(schema::operations::watch::execute_event(
        &api,
        context,
        &inputs,
        Ok(()),
        &mut storage,
    ));
    assert!(response.errors().is_empty());
    assert_eq!(api.seen.lock().unwrap()[0].0, "Person.friends(1)");
    assert_eq!(api.seen.lock().unwrap()[0].1["name"], true);
}
