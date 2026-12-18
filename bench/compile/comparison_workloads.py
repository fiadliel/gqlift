"""Equivalent mixed schemas for the compile comparison (no external Python deps)."""

import re

from workloads import objects


ENGINES = ("registered", "interpreted", "object", "simple")

DYNAMIC_MAIN = '''fn main() {
    let limits = gqlift::interpreter::Limits::builder()
        .max_root_fields(usize::MAX)
        .build();
    let interpreter = gqlift::interpreter::Interpreter::builder(&schema::dynamic::METADATA)
        .limits(limits)
        .build().unwrap();
    let query = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let plan = interpreter.prepare(&query, None).unwrap();
    let variables = serde_json::json!({});
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut storage = schema::dynamic::Storage::default();
    let context = gqlift::ResolverContext::empty();
    let response = futures::executor::block_on(schema::dynamic::execute(
        &Api, &context, &inputs, &mut storage));
    assert!(response.errors().is_empty(), "{:?}", response.errors());
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    println!("{}", std::str::from_utf8(&bytes).unwrap());
}
'''

ASYNC_MAIN = '''fn main() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish();
    if std::env::args().any(|arg| arg == "--sdl") {
        print!("{}", schema.sdl());
        return;
    }
    let query = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let response = futures::executor::block_on(schema.execute(query));
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    println!("{}", serde_json::to_string(&response).unwrap());
}
'''


def async_source(count, simple=False, schema_edit=False, resolver_edit=False):
    source = ['''#![allow(dead_code, unused_imports, unused_variables)]
use async_graphql::{Object, SimpleObject, ComplexObject, Enum, ID,
    Schema, EmptyMutation, EmptySubscription};
use std::{future::poll_fn, task::Poll};
async fn pause() {
    let mut pending = true;
    poll_fn(|cx| {
        if std::mem::take(&mut pending) {
            cx.waker().wake_by_ref(); Poll::Pending
        } else { Poll::Ready(()) }
    }).await;
}
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Status { Ready, Done }
struct Query;
''']
    roots = []
    for index in range(count):
        init = f'Model{index} {{ id: "id{index}".into(), label: "object{index}".into(), index: {index} }}'
        if simple:
            source.append(f'''#[derive(SimpleObject)]
#[graphql(name = "Object{index}", complex)]
struct Model{index} {{
    id: ID,
    #[graphql(skip)] label: String,
    #[graphql(skip)] index: i32,
    score: i32, active: bool, rating: f64, status: Status, tags: Vec<String>,
}}''')
            init = init[:-1] + f''', score: {index}, active: true, rating: 1.5,
                status: Status::Ready, tags: vec!["object{index}".into(), "tag".into()] }}'''
            annotation = "#[ComplexObject]"
            methods = []
        else:
            source.append(f"struct Model{index} {{ id: String, label: String, index: i32 }}")
            annotation = f'#[Object(name = "Object{index}")]'
            methods = [
                "async fn id(&self) -> ID { ID(self.id.clone()) }",
                "async fn score(&self) -> i32 { self.index }",
                "async fn active(&self) -> bool { true }",
                "async fn rating(&self) -> f64 { 1.5 }",
                "async fn status(&self) -> Status { Status::Ready }",
                'async fn tags(&self) -> Vec<&str> { vec![self.label.as_str(), "tag"] }',
            ]
        suffix = ", suffix: Option<String>" if schema_edit and index == 0 else ""
        output = "String" if resolver_edit and index == 0 else "&str"
        value = "self.label.clone()" if resolver_edit and index == 0 else "self.label.as_str()"
        methods.append(f'''async fn label(&self,
            #[graphql(default_with = "String::from(\\\"prefix\\\")")] prefix: String{suffix}
        ) -> {output} {{ pause().await; assert_eq!(prefix, "prefix"); {value} }}''')
        source.append(f"{annotation}\nimpl Model{index} {{" + "\n".join(methods) + "}")
        roots.append(f"async fn object{index}(&self) -> Model{index} {{ {init} }}")
    source.append("#[Object]\nimpl Query {" + "\n".join(roots) + "}")
    return "\n".join(source) + ASYNC_MAIN


def fixture(engine, count, edit=None):
    spec = objects(count)
    query = spec["operation_edit"] if edit == "operation" else spec["operations"]
    sdl = spec["schema_edit"] if edit == "schema" else spec["schema"]
    if engine in ("object", "simple"):
        source = async_source(count, engine == "simple", edit == "schema", edit == "resolver")
    else:
        source = spec["resolver_source"] if edit == "resolver" else spec["source"]
        if engine == "interpreted":
            source = source[:source.index("fn main() {")] + DYNAMIC_MAIN
    return {"source": source, "schema": sdl, "query": query,
            "operations": query if engine == "registered" else "",
            "expected": spec["edited_expected"] if edit == "operation" else spec["expected"]}


def schema_signature(sdl):
    """Compare every object field, argument/default, and enum in these fixtures.

    This deliberately supports only our flat SDL grammar, not arbitrary GraphQL.
    Scalar/directive/schema declarations exported by async-graphql are irrelevant.
    """
    result = {}
    token = r'"(?:[^"\\]|\\.)*"|[_A-Za-z][_0-9A-Za-z]*|[!:\[\]()=]'
    for kind, name, body in re.findall(r"\b(type|enum)\s+(\w+)\s*\{([^}]*)\}", sdl):
        if kind == "enum":
            result[name] = sorted(body.split())
        else:
            fields = re.findall(r"(\w+)\s*(\([^)]*\))?\s*:\s*([\w\[\]!]+)", body)
            result[name] = sorted((field, re.findall(token, args), output)
                                  for field, args, output in fields)
    return result
