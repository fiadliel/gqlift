//! Unusual GraphQL names compile cleanly and preserve their wire spelling.

#![deny(non_camel_case_types, non_snake_case)]
#![allow(clippy::unused_async_trait_impl)]

use std::num::NonZeroU32;

use futures::executor::block_on;
use gqlift::{ResolverContext, operation::Registered};
use serde_json::{Value, json};

#[deny(warnings)]
mod schema {
    gqlift::include_schema!("names.rs");
}

#[deny(warnings)]
mod subscription_only_schema {
    gqlift::include_schema!("names-subscription-only.rs");
}

#[derive(Clone, Copy)]
struct Object {
    __: i32,
    enum_value: schema::enums::_1Enum,
    scalar_value: NonZeroU32,
}

struct Models {
    id: i32,
}

struct Api;

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::Models for Api {
    type _1Object = Object;
    type Request = i32;
    type Loaders = i32;
    type Models = Models;
}

impl schema::objects::_1_::Resolvers for Api {
    async fn resolve_models(
        &self,
        _: schema::objects::_1_::context::Models<'_, Self>,
    ) -> gqlift::Result<Self::Models> {
        Ok(Models { id: 7 })
    }

    async fn resolve_request(
        &self,
        _: schema::objects::_1_::context::Request<'_, Self>,
    ) -> gqlift::Result<<Self as schema::Models>::Request> {
        Ok(42)
    }

    async fn resolve_resolvers(
        &self,
        _: schema::objects::_1_::context::Resolvers<'_, Self>,
    ) -> gqlift::Result<i32> {
        Ok(8)
    }

    async fn resolve_gen(
        &self,
        cx: schema::objects::_1_::context::Gen<'_, Self>,
    ) -> gqlift::Result<i32> {
        Ok(cx.args.r#gen)
    }

    async fn resolve_1_object(
        &self,
        cx: schema::objects::_1_::context::_1Object<'_, Self>,
    ) -> gqlift::Result<Object> {
        let choice = match cx.args.choice {
            schema::inputs::values::_1Choice::_1Value(value)
            | schema::inputs::values::_1Choice::__(value) => *value,
        };
        let value = cx.args._1_input._1_input + cx.args._1_input.__ + cx.args.__ + choice;
        Ok(Object {
            __: value,
            enum_value: schema::enums::_1Enum::_1Value,
            scalar_value: NonZeroU32::new(6).unwrap(),
        })
    }

    async fn resolve_(
        &self,
        _: schema::objects::_1_::context::__<'_, Self>,
    ) -> gqlift::Result<i32> {
        Ok(7)
    }

    async fn resolve_interface(
        &self,
        _: schema::objects::_1_::context::Interface<'_, Self>,
    ) -> gqlift::Result<Option<schema::interfaces::_1Interface<Self>>> {
        Ok(None)
    }

    async fn resolve_union(
        &self,
        _: schema::objects::_1_::context::Union<'_, Self>,
    ) -> gqlift::Result<Option<schema::unions::_1Union<Self>>> {
        Ok(None)
    }
}

impl schema::objects::request::Resolvers for Api {
    async fn resolve_loaders(
        &self,
        cx: schema::objects::request::context::Loaders<'_, Self>,
    ) -> gqlift::Result<<Self as schema::Models>::Loaders> {
        Ok(*cx.parent)
    }
}

impl schema::objects::loaders::Resolvers for Api {
    async fn resolve_value(
        &self,
        cx: schema::objects::loaders::context::Value<'_, Self>,
    ) -> gqlift::Result<i32> {
        Ok(*cx.parent)
    }
}

impl schema::objects::models::Resolvers for Api {
    schema::objects::models::fields!(id);
}

#[test]
fn model_names_can_match_schema_resources_and_the_models_trait() {
    let mut output = Vec::new();
    block_on(schema::operations::collision::run_into(
        &Api,
        &ResolverContext::empty(),
        &json!({}),
        &mut output,
    ))
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap(),
        json!({"data": {"request": {"loaders": {"value": 42}}, "models": {"id": 7}}})
    );
}

impl schema::objects::_1_object::Resolvers for Api {
    schema::objects::_1_object::fields!(__, enum_value, scalar_value);
}

impl schema::objects::_1_subscription::Resolvers for Api {
    async fn subscribe_1_field<'a>(
        &'a self,
        _: schema::objects::_1_subscription::context::_1Field<'a, Self>,
        (): &<Self as schema::Schema>::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, i32>> {
        Ok(Box::pin(futures::stream::empty()))
    }

    async fn subscribe_<'a>(
        &'a self,
        _: schema::objects::_1_subscription::context::__<'a, Self>,
        (): &<Self as schema::Schema>::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, i32>> {
        Ok(Box::pin(futures::stream::empty()))
    }
}

#[test]
fn rust_2024_keywords_keep_their_graphql_spelling() {
    use schema::operations::r#gen;

    let variables = r#gen::Variables::builder().r#gen(42).build();
    assert_eq!(variables.r#gen, 42);
    let operation = schema::registered::Operation::by_name("Gen").unwrap();
    let response = block_on(operation.run(
        &Api,
        ResolverContext::borrowed(&(), &()),
        &json!({"gen": 42}),
    ))
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&response.body).unwrap(),
        json!({"data": {"gen": 42}})
    );
}

#[test]
fn numeric_and_underscore_names_match_on_registered_and_runtime_paths() {
    let variables = json!({"_1Input": {"_1Input": 1, "_": 2}, "_": 3, "choice": {"_": 4}});
    let mut registered = Vec::new();
    block_on(schema::operations::_1_query::run_into(
        &Api,
        ResolverContext::borrowed(&(), &()),
        &variables,
        &mut registered,
    ))
    .unwrap();

    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(include_str!("../name-operations.graphql"), Some("_1Query"))
        .unwrap();
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut storage = schema::dynamic::Storage::default();
    let mut runtime = Vec::new();
    block_on(schema::dynamic::execute(
        &Api,
        ResolverContext::borrowed(&(), &()),
        &inputs,
        &mut storage,
    ))
    .encode_into(&mut runtime)
    .unwrap();
    assert_eq!(registered, runtime);
    assert_eq!(
        serde_json::from_slice::<Value>(&runtime).unwrap(),
        json!({"data": {"_1Object": {"_": 10, "enumValue": "_1Value", "scalarValue": 6}, "_": 7, "resolvers": 8}}),
    );
}

#[test]
fn native_builders_preserve_escaped_fields_and_wire_names() {
    let input = schema::inputs::_1Input::builder()
        .field_1_input(1)
        .field__(2)
        .build();
    let variables = schema::operations::_1_query::Variables::builder()
        .field_1_input(input)
        .field__(3)
        .choice(schema::inputs::_1Choice::__(4))
        .build();
    assert_eq!(variables.__, 3);
    assert_eq!(variables._1_input.__, 2);
    let inputs = schema::operations::_1_query::bind(variables).unwrap();
    let mut storage = schema::operations::_1_query::Storage::default();
    let mut output = Vec::new();
    block_on(schema::operations::_1_query::execute(
        &Api,
        ResolverContext::borrowed(&(), &()),
        &inputs,
        &mut storage,
    ))
    .encode_into(&mut output)
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap()["data"]["_1Object"]["_"],
        10,
    );
}

#[test]
fn underscore_only_operation_names_remain_distinct() {
    for (name, run) in [("_", 0), ("___", 1)] {
        let operation = schema::registered::Operation::by_name(name).unwrap();
        assert_eq!(operation.name(), name);
        let mut output = Vec::new();
        let variables = json!({});
        let cx = ResolverContext::borrowed(&(), &());
        match run {
            0 => block_on(schema::operations::__::run_into(
                &Api,
                &cx,
                &variables,
                &mut output,
            )),
            1 => block_on(schema::operations::___::run_into(
                &Api,
                &cx,
                &variables,
                &mut output,
            )),
            _ => unreachable!(),
        }
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap(),
            json!({"data": {"_": 7}})
        );
    }
}

mod runtime_only {
    use super::*;

    #[deny(warnings)]
    mod schema {
        gqlift::include_schema!("runtime-only.rs");
    }

    struct Api;

    impl schema::Schema for Api {
        type Request = ();
        type Loaders = ();
    }

    impl schema::objects::query::Resolvers for Api {
        async fn resolve_(
            &self,
            _: schema::objects::query::context::__<'_, Self>,
        ) -> gqlift::Result<i32> {
            Ok(42)
        }
    }

    #[test]
    fn generated_definition_connects_a_runtime_only_server() {
        use gqlift_server::{OperationRequest, Resolved, Resolver};
        let disabled = Resolver::<schema::Definition>::builder().build().unwrap();
        std::assert_matches!(
            disabled.resolve(OperationRequest {
                document: gqlift_server::Document::Text("{ _ }"),
                operation_name: None
            }),
            Err(gqlift_server::Error::DocumentsDisabled)
        );

        let resolver = Resolver::<schema::Definition>::builder()
            .runtime_documents(true)
            .build()
            .unwrap();
        let operation = resolver
            .resolve(OperationRequest {
                document: gqlift_server::Document::Text("{ _ }"),
                operation_name: None,
            })
            .unwrap();
        std::assert_matches!(operation, Resolved::Dynamic(_));
        let mut output = Vec::new();
        block_on(operation.run_into(&Api, &ResolverContext::empty(), &json!({}), &mut output))
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap(),
            json!({"data":{"_":42}})
        );
    }

    #[test]
    fn runtime_queries_and_introspection_work_without_registered_operations() {
        let key = schema::directives::DEFINITIONS
            .iter()
            .find(|definition| definition.name == "key")
            .unwrap();
        assert!(key.repeatable);
        assert_eq!(key.arguments[0].ty, "FieldSet!");
        assert!(
            schema::directives::metadata()
                .unwrap()
                .get("@key")
                .unwrap()
                .is_empty()
        );
        assert_eq!(schema::registered::Operation::ALL, []);
        assert!(schema::registered::Operation::by_name("Ping").is_none());
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter
            .prepare("{ _ __schema { queryType { name } } }", None)
            .unwrap();
        let variables = json!({});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let mut storage = schema::dynamic::Storage::default();
        let mut output = Vec::new();
        block_on(schema::dynamic::execute(
            &Api,
            ResolverContext::borrowed(&(), &()),
            &inputs,
            &mut storage,
        ))
        .encode_into(&mut output)
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap(),
            json!({"data": {"_": 42, "__schema": {"queryType": {"name": "Query"}}}}),
        );
    }
}
