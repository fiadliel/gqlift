"""Representative schema-size, dependency-depth, and nested-width fixtures."""

HEADER = '''#![allow(dead_code, unused_imports, unused_variables)]
use std::{borrow::Cow, future::{Future, poll_fn, ready}, task::Poll};
mod schema { include!(concat!(env!("OUT_DIR"), "/schema.rs")); }
struct Api;
async fn pause() {
    let mut pending = true;
    poll_fn(|cx| {
        if std::mem::take(&mut pending) {
            cx.waker().wake_by_ref();
            Poll::Pending
        } else { Poll::Ready(()) }
    }).await;
}
'''


def main_source(has_inputs):
    if has_inputs:
        execute = '''let inputs = schema::operations::q0::bind(Default::default()).unwrap();
    let future = schema::operations::q0::execute(&Api, &context, &inputs, &mut storage);'''
    else:
        execute = '''#[cfg(not(schema_edited))]
    let future = schema::operations::q0::execute(&Api, &context, &mut storage);
    #[cfg(schema_edited)]
    let inputs = schema::operations::q0::bind(Default::default()).unwrap();
    #[cfg(schema_edited)]
    let future = schema::operations::q0::execute(&Api, &context, &inputs, &mut storage);'''
    return '''fn main() {
    let context = gqlift::ResolverContext::empty();
    let mut storage = schema::operations::q0::Storage::default();
    EXECUTE
    let response = futures::executor::block_on(future);
    assert!(response.errors().is_empty());
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    println!("{}", std::str::from_utf8(&bytes).unwrap());
}
'''.replace("EXECUTE", execute)


def method(owner, name, context, output, body, asynchronous=False):
    if asynchronous:
        return f'''async fn resolve_{name}<'a>(&'a self, cx: schema::objects::{owner}::context::{context}<'a, Self>)
            -> Result<{output}, gqlift::ResolverError> {{ {body} }}'''
    return f'''fn resolve_{name}<'a>(&'a self, cx: schema::objects::{owner}::context::{context}<'a, Self>)
        -> impl Future<Output=Result<{output}, gqlift::ResolverError>> + Send + 'a {{ {body} }}'''


def objects(count, *, add_field=False):
    schema = ["enum Status { READY DONE }", "type Query { " + " ".join(
        f"object{i}: Object{i}!" for i in range(count)) + " }"]
    query_methods, impls, models, types, selected = [], [], [], [], []
    expected = {}
    for index in range(count):
        owner = f"object{index}"
        schema.append(f'''type Object{index} {{
            id: ID! label(prefix: String! = "prefix"): String! score: Int!
            active: Boolean! rating: Float! status: Status! tags: [String!]!
        }}''')
        models.append(f"struct Model{index} {{ id: String, label: String, index: i32 }}")
        types.append(f"type Object{index} = Model{index};")
        query_methods.append(method("query", owner, f"Object{index}", f"Model{index}",
            f'''ready(Ok(Model{index} {{ id: "id{index}".into(), label: "object{index}".into(), index: {index} }}))'''))
        fields = [
            method(owner, "id", "Id", "Cow<'a, str>", "ready(Ok(Cow::Borrowed(cx.parent.id.as_str())))"),
            method(owner, "label", "Label", "Cow<'a, str>", '''pause().await;
                assert_eq!(cx.args.prefix, "prefix");
                Ok(Cow::Borrowed(cx.parent.label.as_str()))''', True),
            method(owner, "score", "Score", "i32", "ready(Ok(cx.parent.index))"),
            method(owner, "active", "Active", "bool", "ready(Ok(true))"),
            method(owner, "rating", "Rating", "f64", "ready(Ok(1.5))"),
            method(owner, "status", "Status", "schema::enums::Status", "ready(Ok(schema::enums::Status::Ready))"),
            method(owner, "tags", "Tags", "Vec<Cow<'a, str>>",
                   '''ready(Ok(vec![Cow::Borrowed(cx.parent.label.as_str()), Cow::Borrowed("tag")]))'''),
        ]
        if add_field and index == 0:
            schema[-1] = schema[-1].replace("id: ID!", "rank: Int! id: ID!")
            fields.insert(0, method(owner, "rank", "Rank", "i32", "ready(Ok(cx.parent.index))"))
        impls.append(f"impl schema::objects::object{index}::Resolvers for Api {{" + "\n".join(fields) + "}")
        selected.append(f"object{index} {{ id label score active rating status tags }}")
        expected[owner] = {"id": f"id{index}", "label": f"object{index}", "score": index,
                           "active": True, "rating": 1.5, "status": "READY", "tags": [f"object{index}", "tag"]}
    source = (HEADER + "\n".join(models) + "impl schema::Schema for Api { type Request=(); type Loaders=();} impl schema::Models for Api {"
              + "".join(types) + "}\nimpl schema::objects::query::Resolvers for Api {"
              + "\n".join(query_methods) + "}\n" + "\n".join(impls) + main_source(True))
    operation = "query Q0 { " + " ".join(selected) + " }\n"
    sdl = "\n".join(schema) + "\n"
    renamed = {("edited" if key == "object0" else key): value for key, value in expected.items()}
    return dict(schema=sdl, operations=operation, source=source,
        resolver_source=source.replace("Cow::Borrowed(cx.parent.label.as_str())", "Cow::Owned(cx.parent.label.clone())", 1),
        operation_edit=operation.replace("object0 {", "edited: object0 {", 1),
        schema_edit=sdl.replace('prefix: String! = "prefix"', 'prefix: String! = "prefix", suffix: String', 1),
        expected=[{"data": expected}], edited_expected=[{"data": renamed}],
        description=f"{count} distinct model/object types plus Query; each selects scalar, enum, list, and argument-bearing outputs")


def chain(depth, deep):
    schema = ["type Query { root: Node0! }"]
    source = [HEADER]
    types, impls = [], []
    for index in range(depth):
        successor = f"next: Node{index + 1}!" if index + 1 < depth else ""
        schema.append(f"type Node{index} {{ value: Int! {successor} }}")
        source.append(f"struct Model{index}(u32);")
        types.append(f"type Node{index}=Model{index};")
        fields = [method(f"node{index}", "value", "Value", "i32", "ready(Ok(cx.parent.0 as i32))")]
        if index + 1 < depth:
            fields.append(method(f"node{index}", "next", "Next", f"Model{index + 1}",
                                 f"ready(Ok(Model{index + 1}(cx.parent.0 + 1)))"))
        impls.append(f"impl schema::objects::node{index}::Resolvers for Api {{" + "\n".join(fields) + "}")
    source.append("impl schema::Schema for Api {type Request=(); type Loaders=();} impl schema::Models for Api {" + "".join(types) + "}")
    source.append("impl schema::objects::query::Resolvers for Api {" + method("query", "root", "Root", "Model0", "ready(Ok(Model0(0)))") + "}")
    source.extend(impls)
    source.append(main_source(False))
    source = "\n".join(source)
    selected, data = "value", {"value": depth - 1}
    if deep:
        for index in reversed(range(depth - 1)):
            selected = "value next { " + selected + " }"
            data = {"value": index, "next": data}
    else:
        data = {"value": 0}
    operation = "query Q0 { root { " + selected + " } }\n"
    sdl = "\n".join(schema) + "\n"
    return dict(schema=sdl, operations=operation, source=source,
        resolver_source=source.replace("ready(Ok(cx.parent.0 as i32))", "ready(Ok(i32::try_from(cx.parent.0).unwrap()))", 1),
        operation_edit=operation.replace("root {", "edited: root {", 1),
        schema_edit=sdl.replace("root: Node0!", "root(suffix: String): Node0!", 1),
        expected=[{"data": {"root": data}}], edited_expected=[{"data": {"edited": data}}],
        description=f"{depth} distinct model/object types in a dependency chain; selection depth {depth if deep else 1}")


def nested(width):
    schema = 'type Query { root: Row! } type Row { value(text: String! = "value"): String! }\n'
    source = HEADER + '''struct Row { label: String }
impl schema::Schema for Api {type Request=();type Loaders=();} impl schema::Models for Api {type Row=Row;}
impl schema::objects::query::Resolvers for Api {''' + method("query", "root", "Root", "Row",
        'ready(Ok(Row { label: "parent".into() }))') + "}\n"
    source += "impl schema::objects::row::Resolvers for Api {" + method("row", "value", "Value", "Cow<'a,str>",
        '''pause().await; assert_eq!(cx.args.text, "value"); Ok(Cow::Borrowed(cx.parent.label.as_str()))''', True) + "}\n"
    source += main_source(True)
    operation = "query Q0 { root { " + " ".join(f"field{i}: value" for i in range(width)) + " } }\n"
    expected = {f"field{i}": "parent" for i in range(width)}
    edited = {("edited0" if key == "field0" else key): value for key, value in expected.items()}
    return dict(schema=schema, operations=operation, source=source,
        resolver_source=source.replace("Cow::Borrowed(cx.parent.label.as_str())", "Cow::Owned(cx.parent.label.clone())", 1),
        operation_edit=operation.replace("field0: value", "edited0: value", 1),
        schema_edit=schema.replace('text: String! = "value"', 'text: String! = "value", suffix: String', 1),
        expected=[{"data": {"root": expected}}], edited_expected=[{"data": {"root": edited}}],
        description=f"one nested parent model with {width} argument-bearing sibling selections and borrowed outputs")


def make(axis, size):
    if axis == "types":
        return objects(size)
    if axis in ("type-chain", "deep-chain"):
        return chain(size, axis == "deep-chain")
    if axis == "nested":
        return nested(size)
    raise ValueError(axis)
