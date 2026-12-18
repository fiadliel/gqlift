//! Standalone application fixture for the contract comparison probe.
use std::{borrow::Cow, sync::atomic::AtomicUsize};

use futures::executor::block_on;
use gqlift::{ResolverContext, wiring::serde_json};
use serde_json::json;

#[allow(dead_code)]
mod schema {
    include!("schema.rs");
}
struct Person {
    id: String,
    name: String,
    note: Option<String>,
}
struct Api;
impl schema::Schema for Api {
    type Request = AtomicUsize;
    type Loaders = ();
}

impl schema::Models for Api {
    type Person = Person;
}
impl schema::objects::person::Resolvers for Api {
    schema::objects::person::fields!(id, name, note);
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_people(
        &self,
        _cx: schema::objects::query::context::People<'_, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        Ok(vec![Person {
            id: "1".into(),
            name: "Ada".into(),
            note: None,
        }])
    }
    async fn resolve_count(
        &self,
        _cx: schema::objects::query::context::Count<'_, Self>,
    ) -> gqlift::Result<i32> {
        Ok(7)
    }
    async fn resolve_missing(
        &self,
        _cx: schema::objects::query::context::Missing<'_, Self>,
    ) -> gqlift::Result<Option<Cow<'_, str>>> {
        Ok(None)
    }
}

fn main() {
    use schema::operations::people as op;
    let iterations: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let variables = json!({"details":true});
    let mut storage = op::Storage::default();
    let mut output = Vec::with_capacity(1024);
    let mut execute = || {
        output.clear();
        let inputs = op::decode(&variables).unwrap();
        let response = block_on(op::execute(&Api, context, &inputs, &mut storage));
        response.encode_into(&mut output).unwrap();
        std::hint::black_box(&output);
    };
    for _ in 0..1000 {
        execute();
    }
    let start = std::time::Instant::now();
    for _ in 0..iterations {
        execute();
    }
    let elapsed = start.elapsed().as_nanos();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        json!({"data":{"result":[{"id":"1","name":"Ada","note":null}],"count":7,"maybe":null}})
    );
    println!("{elapsed}");
}
