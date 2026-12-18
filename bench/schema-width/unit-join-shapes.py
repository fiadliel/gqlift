#!/usr/bin/env python3
"""Add a distinct-output fixture to a prepared row-scan experiment."""

import argparse
import json
from pathlib import Path
import shutil


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--experiment-root", type=Path, required=True)
    parser.add_argument("--shapes", type=int, default=32)
    args = parser.parse_args()
    if args.shapes < 1:
        parser.error("at least one output shape is required")
    state = json.loads((args.experiment_root / "state.json").read_text())
    fixture = Path(state["output"]) / "shapes-fixture"
    (fixture / "src").mkdir(parents=True, exist_ok=False)
    count = args.shapes
    schema = "type Query { rows: [Parent!]! }\ntype Parent {\n" + "\n".join(
        f"object{i}: Object{i}!" for i in range(count)) + "\n}\n" + "\n".join(
        f"type Object{i} {{ value: Int! }}" for i in range(count)) + "\n"
    operation = "query All { rows { " + " ".join(
        f"object{i} {{ value }}" for i in range(count)) + " } }"
    (fixture / "schema.graphql").write_text(schema)
    (fixture / "operations.graphql").write_text(operation)
    models = "\n".join(f"struct Model{i}(u32);" for i in range(count))
    types = "\n".join(f"type Object{i} = Model{i};" for i in range(count))
    fields = "\n".join(f'''async fn resolve_object{i}<'a>(&'a self,
        cx: schema::objects::parent::context::Object{i}<'a, Self>) -> gqlift::Result<Model{i}> {{
        Ok(Model{i}(*cx.parent))
    }}''' for i in range(count))
    objects = "\n".join(f'''impl schema::objects::object{i}::Resolvers for Api {{
        async fn resolve_value<'a>(&'a self, cx: schema::objects::object{i}::context::Value<'a, Self>)
            -> gqlift::Result<i32> {{ Ok((cx.parent.0 + {i}) as i32) }}
    }}''' for i in range(count))
    (fixture / "src/main.rs").write_text(f'''#![allow(dead_code)]
use serde_json::{{json, Value}};
mod schema {{ include!(concat!(env!("OUT_DIR"), "/schema.rs")); }}
struct Api;
{models}
impl schema::Schema for Api {{
    type Request = (); type Loaders = ();
}}
impl schema::Models for Api {{
    type Parent = u32;
    {types}
}}
impl schema::objects::query::Resolvers for Api {{
    async fn resolve_rows<'a>(&'a self, _: schema::objects::query::context::Rows<'a, Self>)
        -> gqlift::Result<Vec<u32>> {{ Ok(vec![0, 1]) }}
}}
impl schema::objects::parent::Resolvers for Api {{ {fields} }}
{objects}
fn main() {{
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare(include_str!("../operations.graphql"), None).unwrap();
    let variables = json!({{}});
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut storage = schema::dynamic::Storage::default();
    let response = futures::executor::block_on(schema::dynamic::execute(
        &Api, gqlift::ResolverContext::borrowed(&(), &()), &inputs, &mut storage));
    assert!(response.errors().is_empty());
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    let expected = json!({{"data": {{"rows": (0..2).map(|parent| {{
        let mut fields = serde_json::Map::new();
        for index in 0..{count} {{ fields.insert(format!("object{{index}}"), json!({{"value": parent + index}})); }}
        Value::Object(fields)
    }}).collect::<Vec<_>>() }}}});
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
    println!("{{}}", json!({{"verified": true, "distinct_object_outputs": {count}, "parents": 2}}));
}}
''')
    (fixture / "Cargo.toml").write_text('''[package]
name="gqlift-unit-join-shapes-fixture"
version="0.0.0"
edition="2024"
[workspace]
[dependencies]
gqlift={path="../source/crates/gqlift",features=["interpreter"]}
futures="0.3"
serde_json="1"
[build-dependencies]
gqlift-build={path="../source/crates/gqlift-build"}
''')
    shutil.copyfile(Path(state["fixture"]) / "Cargo.lock", fixture / "Cargo.lock")
    shutil.copyfile(Path(state["fixture"]) / "build.rs", fixture / "build.rs")
    print(fixture)


if __name__ == "__main__":
    main()
