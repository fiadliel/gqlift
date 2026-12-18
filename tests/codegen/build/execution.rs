//! Resolver execution, guards, telemetry, and resource limits.

use std::fmt::Write;

pub(super) fn subscriptions() -> Result<(), Box<dyn std::error::Error>> {
    use gqlift_build::endpoints::{Binding, Endpoint, Method, Response, Source, StreamFormat};
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema("subscriptions.graphql")
        .scalar("InvariantText", "crate::InvariantText")
        .operations("subscription-operations.graphql")
        .contract_operations(vec!["Optional".into(), "OptionalLabels".into()])
        .endpoints(vec![
            Endpoint::builder()
                .operation("Ticks")
                .name("stream")
                .path("/ticks")
                .method(Method::Get)
                .projection("ticks")
                .responses(vec![Response::stream(StreamFormat::ServerSentEvents)])
                .build(),
            Endpoint::builder()
                .operation("Events")
                .name("stream")
                .path("/events/{id}")
                .method(Method::Get)
                .projection("changed")
                .responses(vec![Response::stream(StreamFormat::ServerSentEvents)])
                .bindings(vec![
                    Binding::builder()
                        .variable("id")
                        .name("id")
                        .source(Source::Path)
                        .build(),
                    Binding::builder()
                        .variable("prefix")
                        .name("prefix")
                        .source(Source::Query)
                        .build(),
                    Binding::builder()
                        .variable("show")
                        .name("show")
                        .source(Source::Query)
                        .build(),
                ])
                .build(),
        ])
        .output("subscriptions.rs")
        .build()
        .compile()?;
    Ok(())
}

pub(super) fn telemetry() -> Result<(), Box<dyn std::error::Error>> {
    for instrumented in [false, true] {
        let mut compiler = gqlift_build::Compiler::builder()
            .schema("telemetry.graphql")
            .operations("telemetry-operations.graphql")
            .runtime_dispatch(true)
            .contract_operations(vec!["Observed".into()])
            .output(if instrumented {
                "telemetry.rs"
            } else {
                "telemetry-baseline.rs"
            });
        if instrumented {
            for coordinate in [
                "Query.people",
                "Query.lookup",
                "Query.optionalFailure",
                "Person.value",
                "Person.score",
            ] {
                compiler = compiler.instrument_resolver(coordinate);
            }
        }
        compiler.build().compile()?;
    }
    Ok(())
}

pub(super) fn destinations() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let mut schema = String::from("type Mutation { unused: Int }\ntype Query {\n");
    let mut models = String::new();
    let mut query = String::from("impl schema::objects::query::Resolvers for Api {\n");
    let mut objects = String::new();
    for index in 0..70 {
        writeln!(schema, "item{index}: Record{index}!")?;
        writeln!(models, "type Record{index} = Record;")?;
        writeln!(query, "async fn resolve_item{index}<'a>(&'a self, _: schema::objects::query::context::Item{index}<'a, Self>) -> gqlift::Result<Record> {{
            self.calls.lock().unwrap().push({index});
            Ok(Record {{ value: {index}, drops: Arc::clone(&self.drops) }})
        }}")?;
        writeln!(
            objects,
            "impl schema::objects::record{index}::Resolvers for Api {{ schema::objects::record{index}::fields!(value); }}"
        )?;
    }
    schema.push_str("}\n");
    query.push_str("}\n");
    for index in 0..70 {
        writeln!(schema, "type Record{index} {{ value: Int! }}")?;
    }
    gqlift_build::write_if_changed(out.join("destination-types.graphql"), schema)?;
    gqlift_build::Compiler::builder()
        .schema(out.join("destination-types.graphql"))
        .runtime_dispatch(true)
        .introspection(false)
        .output(out.join("destinations.rs"))
        .build()
        .compile()?;
    gqlift_build::write_if_changed(
        out.join("destination-resolvers.rs"),
        format!("impl schema::Schema for Api {{ type Request = (); type Loaders = (); }} impl schema::Models for Api {{ {models} }}
            {query} {objects}
            impl schema::objects::mutation::Resolvers for Api {{
                async fn resolve_unused(&self, _: schema::objects::mutation::context::Unused<'_, Self>) -> gqlift::Result<Option<i32>> {{ Ok(None) }}
            }}"),
    )?;
    Ok(())
}

pub(super) fn dynamic_allocations() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    for (name, count) in [("narrow", 1), ("shared", 2), ("wide", 70), ("oversized", 2)] {
        let mut schema = String::from(
            "type Query { item(label: String!): Record0! items(count: Int!): [Record0!]! unused(input: WideInput): Wide! }\ninput WideInput {\n",
        );
        let mut models = String::new();
        let mut objects = String::new();
        for index in 0..count {
            writeln!(schema, "f{index}: String")?;
            writeln!(models, "type Record{index} = i32;")?;
            let body = if name == "oversized" && index == 1 {
                "super::oversized_value(*cx.parent)"
            } else {
                "self.value(*cx.parent)"
            };
            writeln!(objects, "impl schema::objects::record{index}::Resolvers for Api {{
                fn resolve_value<'a>(&'a self, cx: schema::objects::record{index}::context::Value<'a, Self>)
                    -> impl std::future::Future<Output = gqlift::Result<i32>> + Send + 'a {{ {body} }}
            }}")?;
        }
        schema.push_str("}\n");
        for index in 0..count {
            writeln!(schema, "type Record{index} {{ value: Int! }}")?;
        }
        schema.push_str("union Wide = Record0");
        for index in 1..count {
            write!(schema, " | Record{index}")?;
        }
        gqlift_build::write_if_changed(out.join(format!("allocations-{name}.graphql")), schema)?;
        gqlift_build::Compiler::builder()
            .schema(out.join(format!("allocations-{name}.graphql")))
            .runtime_dispatch(true)
            .introspection(false)
            .output(out.join(format!("allocations-{name}.rs")))
            .build()
            .compile()?;
        gqlift_build::write_if_changed(
            out.join(format!("allocations-{name}-resolvers.rs")),
            format!("impl schema::Schema for Api {{ type Request = (); type Loaders = (); }} impl schema::Models for Api {{ {models} }}
                impl schema::objects::query::Resolvers for Api {{
                    async fn resolve_item(&self, cx: schema::objects::query::context::Item<'_, Self>) -> gqlift::Result<i32> {{
                        assert_eq!(cx.args.label, \"answer\");
                        Ok(42)
                    }}
                    async fn resolve_items(&self, cx: schema::objects::query::context::Items<'_, Self>) -> gqlift::Result<Vec<i32>> {{
                        Ok((0..cx.args.count).collect())
                    }}
                    async fn resolve_unused(&self, _: schema::objects::query::context::Unused<'_, Self>) -> gqlift::Result<schema::unions::Wide<Self>> {{
                        unreachable!(\"unselected resolver\")
                    }}
                }} {objects}"),
        )?;
    }
    Ok(())
}

pub(super) fn on_error() -> Result<(), Box<dyn std::error::Error>> {
    let operations =
        std::path::PathBuf::from(std::env::var("OUT_DIR")?).join("on-error-operations.graphql");
    let wide = (0..34)
        .map(|i| format!("v{i}: required"))
        .collect::<Vec<_>>()
        .join(" ");
    gqlift_build::write_if_changed(
        &operations,
        format!(
            "{}\nquery Wide {{ {wide} }}\nquery ConditionalWide($show: Boolean!) {{ {wide} item @include(if: $show) {{ value }} }}",
            include_str!("../on-error-operations.graphql"),
        ),
    )?;
    gqlift_build::Compiler::builder()
        .schema("on-error.graphql")
        .operations(operations)
        .runtime_dispatch(true)
        .authorize_field(true)
        .operation_directives(true)
        .output("on-error.rs")
        .build()
        .compile()?;
    Ok(())
}

pub(super) fn lookahead() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_build::Compiler::builder()
        .schema("lookahead.graphql")
        .operations("lookahead-operations.graphql")
        .runtime_dispatch(true)
        .authorize_field(true)
        .lookahead("Query.person")
        .lookahead("Query.people")
        .lookahead("Query.node")
        .lookahead("Person.friends")
        .lookahead("Mutation.change")
        .split_files(true)
        .output("lookahead.rs")
        .build()
        .compile()?;
    Ok(())
}

pub(super) fn guards() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_build::Compiler::builder()
        .schema("guards-only.graphql")
        .operations("guards-only-operations.graphql")
        .runtime_dispatch(true)
        .authorize_operation(true)
        .output("guards-only.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .schema("operation-guards.graphql")
        .operations("operation-guard-queries.graphql")
        .runtime_dispatch(true)
        .operation_directives(true)
        .authorize_operation(true)
        .authorize_field(true)
        .async_guard_directive("permission")
        .output("operation-guards.rs")
        .build()
        .compile()?;
    for (sync, output) in [(true, "async-guards.rs"), (false, "async-only.rs")] {
        gqlift_build::Compiler::builder()
            .schema("async-guards.graphql")
            .operations("async-guard-operations.graphql")
            .runtime_dispatch(true)
            .authorize_field(sync)
            .async_guard_directive("permission")
            .async_guard_directive("audit")
            .contract_operations(vec!["Read".into(), "PublicOnly".into()])
            .output(output)
            .build()
            .compile()?;
    }
    let guard_operations =
        std::path::PathBuf::from(std::env::var("OUT_DIR")?).join("guard-operations.graphql");
    // Reuse the full introspection shape that previously exposed stack overflows.
    let introspection_query = include_str!("../introspection-operations.graphql")
        .split("query Probe")
        .next()
        .unwrap();
    gqlift_build::write_if_changed(
        &guard_operations,
        format!(
            "{}\n{introspection_query}",
            include_str!("../guard-operations.graphql")
        ),
    )?;
    gqlift_build::Compiler::builder()
        .schema("guards.graphql")
        .operations(guard_operations)
        .runtime_dispatch(true)
        .authorize_field(true)
        .split_files(true)
        .output("guards.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .schema("guards-registered-only.graphql")
        .operations("guard-registered-only-operations.graphql")
        .authorize_field(true)
        .introspection(false)
        .output("guards-registered-only.rs")
        .build()
        .compile()?;
    Ok(())
}

pub(super) fn execution_limits() -> Result<(), Box<dyn std::error::Error>> {
    let mut operations = String::from(
        r#"
        query Cancel { done pending trigger: nullable after: nullable }
        query CancelRequired { done pending trigger: nullable must: done }
        query Bubble { done maybeNode { name optional } after: nullable }
        query Rows { people { optional } }
        query RequiredRows { people { name } }
        query Lists { done numbers after: nullable }
        query Matrix { matrix }
        query Skipped($skip: Boolean!) { done pending @skip(if: $skip) argument(value: 1) }
        query ArgumentFailure($value: Int = 1) { done argument(value: $value) }
        query Empty { empty }
        query QueuedLoader { loaded trigger: nullable }
        query InFlightLoader { loaded delayedNumbers }
        query BuiltinName { __typename }
        query BuiltinList { __schema { types { name } } }
        query BuiltinArguments { __type(name: "Query") { name } }
        mutation Serial { first second third }
        mutation NullableSerial { a: first b: first c: third }
        mutation NestedSerial { a: first b: node { safe: optional limited: optional } c: third }
        mutation RequiredNestedSerial { a: first b: requiredNode { safe: optional limited: optional } c: third }
        mutation ConditionalSerial($skip: Boolean!) { a: first b: node { safe: optional limited: optional } c: second @skip(if: $skip) d: third }
        mutation CompletedObject { a: node { optional } b: first c: third }
        mutation ListSerial { a: first b: values c: third }
        mutation ObjectListSerial { a: first b: people { optional } c: third }
        mutation Recoverable { a: first failed: fails c: third }
        query FlatBudget { node {
    "#,
    );
    for index in 0..40 {
        write!(operations, " field{index}: optional")?;
    }
    operations.push_str(" } } query WideBudget {");
    for index in 0..40 {
        write!(operations, " field{index}: nullable")?;
    }
    operations.push_str(" } mutation WideSerial {");
    for index in 0..40 {
        write!(operations, " field{index}: first")?;
    }
    operations.push_str(" }");
    for (name, depth) in [("DeepBudget", 17), ("NestedBudget", 11)] {
        write!(operations, " query {name} {{ node {{ ")?;
        for _ in 0..depth {
            operations.push_str("next { ");
        }
        operations.push_str("optional ");
        for _ in 0..depth + 2 {
            operations.push_str("} ");
        }
    }
    let output = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let registered_schema = output.join("execution-limits-registered.graphql");
    let registered_operations = output.join("execution-limits-registered-operations.graphql");
    gqlift_build::write_if_changed(&registered_schema, "type Query { values: [Int!]! }")?;
    gqlift_build::write_if_changed(&registered_operations, "query BudgetProbe { values }")?;
    gqlift_build::Compiler::builder()
        .schema(&registered_schema)
        .operations(&registered_operations)
        .output("execution-limits-registered.rs")
        .build()
        .compile()?;
    let path = output.join("execution-limit-operations.graphql");
    gqlift_build::write_if_changed(&path, operations)?;
    gqlift_build::Compiler::builder()
        .schema("execution-limits.graphql")
        .operations(&path)
        .runtime_dispatch(true)
        .output("execution-limits.rs")
        .build()
        .compile()?;
    Ok(())
}
