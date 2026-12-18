//! Interfaces without concrete implementations remain selectable.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Test resolvers use the public async API."
)]

use futures::executor::block_on;
use gqlift::{ResolverContext, ResolverError};

mod schema {
    gqlift::include_schema!("empty-abstracts.rs");
}

struct Api;
impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::Models for Api {
    type Container = ();
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_node(
        &self,
        _: schema::objects::query::context::Node<'_, Self>,
    ) -> gqlift::Result<Option<schema::interfaces::EmptyNode<Self>>> {
        Ok(None)
    }

    async fn resolve_nodes(
        &self,
        _: schema::objects::query::context::Nodes<'_, Self>,
    ) -> gqlift::Result<Vec<Option<schema::interfaces::EmptyNode<Self>>>> {
        Ok(vec![None, None])
    }

    async fn resolve_required_nodes(
        &self,
        _: schema::objects::query::context::RequiredNodes<'_, Self>,
    ) -> gqlift::Result<Vec<schema::interfaces::EmptyNode<Self>>> {
        Ok(Vec::new())
    }

    async fn resolve_required_node(
        &self,
        _: schema::objects::query::context::RequiredNode<'_, Self>,
    ) -> gqlift::Result<schema::interfaces::EmptyNode<Self>> {
        Err(ResolverError::from_code("no_concrete_type"))
    }

    async fn resolve_container(
        &self,
        _: schema::objects::query::context::Container<'_, Self>,
    ) -> gqlift::Result<()> {
        Ok(())
    }
}

impl schema::objects::container::Resolvers for Api {
    async fn resolve_node(
        &self,
        _: schema::objects::container::context::Node<'_, Self>,
    ) -> gqlift::Result<Option<schema::interfaces::EmptyResource<Self>>> {
        Ok(None)
    }
}

fn registered_empty_abstracts(variables: &serde_json::Value) -> serde_json::Value {
    let context = ResolverContext::borrowed(&(), &());
    let mut bytes = Vec::new();
    block_on(schema::operations::empty_abstracts::run_into(
        &Api, context, variables, &mut bytes,
    ))
    .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn registered_required_empty_abstract(variables: &serde_json::Value) -> serde_json::Value {
    let context = ResolverContext::borrowed(&(), &());
    let mut bytes = Vec::new();
    block_on(schema::operations::required_empty_abstract::run_into(
        &Api, context, variables, &mut bytes,
    ))
    .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn interpreted(operation: &str, variables: &serde_json::Value) -> serde_json::Value {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            include_str!("../empty-abstract-operations.graphql"),
            Some(operation),
        )
        .unwrap();
    let inputs = schema::dynamic::decode(&plan, variables).unwrap();
    let mut storage = schema::dynamic::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&(), &());
    let response = block_on(schema::dynamic::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn empty_interfaces_allow_exhaustive_empty_matches() {
    fn check<A: schema::Schema + ?Sized>() {
        // Check the generated public types without naming their hidden variants.
        let _: fn(schema::interfaces::EmptyNode<A>) -> ! = |value| match value {};
        let _: fn(schema::interfaces::EmptyResource<A>) -> ! = |value| match value {};
    }
    check::<Api>();
}

#[test]
fn empty_interfaces_complete_nulls_and_lists() {
    for skip in [false, true] {
        let variables = serde_json::json!({"skip": skip});
        let mut expected = serde_json::json!({"data": {
            "node": null, "emptySelection": null, "nodes": [null, null],
            "requiredNodes": [], "container": {"node": null}
        }});
        if skip {
            expected["data"].as_object_mut().unwrap().remove("node");
        }
        assert_eq!(registered_empty_abstracts(&variables), expected);
        assert_eq!(interpreted("EmptyAbstracts", &variables), expected);
    }
}

#[test]
fn required_empty_interface_propagates_resolver_errors() {
    let variables = serde_json::json!({});
    for response in [
        registered_required_empty_abstract(&variables),
        interpreted("RequiredEmptyAbstract", &variables),
    ] {
        assert_eq!(response["data"], serde_json::Value::Null);
        assert_eq!(response["errors"].as_array().unwrap().len(), 1);
        assert_eq!(
            response["errors"][0]["path"],
            serde_json::json!(["requiredNode"])
        );
    }
}
