//! Scalar values need no equality implementation in native or validated inputs.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "Exercise generated async resolver contracts."
)]

use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    scalar::{Error, Kind, Scalar, Value as Wire},
};
use serde_json::{Value, json};

#[path = "support/execution.rs"]
mod execution;

mod schema {
    gqlift::include_schema!("non-eq-scalars.rs");
}

/// A scalar deliberately lacking `PartialEq`.
#[derive(Clone, Debug)]
pub struct Opaque(String);

impl Scalar for Opaque {
    type Value<'a> = Self;

    fn parse(value: Wire<'_>) -> Result<Self, Error> {
        match value {
            Wire::String(value) => Ok(Self(value.into_owned())),
            value => Err(Error::Type {
                expected: Kind::String,
                actual: value.kind(),
            }),
        }
    }

    fn serialize<'a>(value: Self) -> Result<Wire<'a>, Error> {
        Ok(Wire::String(value.0.into()))
    }

    fn borrow<'a, 'input: 'a>(value: &'a Self) -> Self {
        value.clone()
    }
}

struct Api;
impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

fn selected<'a>(choice: &'a schema::inputs::values::Choice<'_>) -> &'a Opaque {
    use schema::inputs::values::Choice;
    match choice {
        Choice::Object(input) => &input.value,
        Choice::Next(choice) => selected(choice),
    }
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_direct<'a>(
        &'a self,
        cx: schema::objects::query::context::Direct<'a, Self>,
    ) -> gqlift::Result<Opaque> {
        Ok(cx.args.value.clone())
    }

    async fn resolve_nested<'a>(
        &'a self,
        cx: schema::objects::query::context::Nested<'a, Self>,
    ) -> gqlift::Result<Opaque> {
        Ok(selected(&cx.args.input.choice).clone())
    }
}

fn run(name: &str, variables: &Value, interpreted: bool) -> Value {
    let bytes = block_on(execution::run::<schema::Definition, _>(
        &Api,
        ResolverContext::borrowed(&(), &()),
        interpreted,
        include_str!("../non-eq-scalar-operations.graphql"),
        name,
        variables,
    ))
    .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn non_eq_scalars_work_in_variables_recursive_objects_and_one_of_inputs() {
    for interpreted in [false, true] {
        assert_eq!(
            run("Direct", &json!({"value":"direct"}), interpreted),
            json!({"data":{"direct":"direct"}})
        );
        assert_eq!(
            run(
                "Nested",
                &json!({"input":{
                "choice":{"next":{"object":{"value":"selected"}}},
                        "nodes":[{"next":{"value":"node"}}]
                    }}),
                interpreted
            ),
            json!({"data":{"nested":"selected"}})
        );
        assert_eq!(
            run("Literal", &json!({}), interpreted),
            json!({"data":{"nested":"selected"}})
        );
    }
}

#[test]
fn native_binding_and_completion_accept_non_eq_values() {
    use gqlift::input::Input;
    use schema::{
        inputs::{Choice, Envelope, Leaf, Node},
        operations::{direct, nested},
    };
    let inputs = direct::bind(
        direct::Variables::builder()
            .value(Opaque("native".into()))
            .build(),
    )
    .unwrap();
    let mut storage = direct::Storage::default();
    let mut bytes = Vec::new();
    block_on(direct::execute(
        &Api,
        ResolverContext::borrowed(&(), &()),
        &inputs,
        &mut storage,
    ))
    .encode_into(&mut bytes)
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"data":{"direct":"native"}})
    );

    let input = Envelope::builder()
        .choice(Choice::Next(Box::new(Choice::Object(
            Leaf::builder().value(Opaque("selected".into())).build(),
        ))))
        .nodes(vec![
            Node::builder()
                .next(Box::new(
                    Node::builder().value(Opaque("node".into())).build(),
                ))
                .build(),
        ])
        .build();
    std::assert_matches!(input.nodes[0].value, Input::Missing);
    let inputs = nested::bind(nested::Variables::builder().input(input).build()).unwrap();
    let mut storage = nested::Storage::default();
    bytes.clear();
    block_on(nested::execute(
        &Api,
        ResolverContext::borrowed(&(), &()),
        &inputs,
        &mut storage,
    ))
    .encode_into(&mut bytes)
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"data":{"nested":"selected"}})
    );
}
