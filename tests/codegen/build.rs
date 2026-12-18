//! Generates resolver contracts and registered query wiring for generated-code integration tests.

use std::fmt::Write;

#[path = "smith/generator.rs"]
mod smith_generator;

fn smith() -> Result<(), Box<dyn std::error::Error>> {
    use apollo_compiler::{ExecutableDocument, Name};
    use proptest::{
        strategy::{Strategy, ValueTree},
        test_runner::{Config, RngAlgorithm, TestCaseError, TestRng, TestRunner},
    };

    // Explicit RNG bytes keep the compiled corpus independent of runtime
    // PROPTEST_* settings. The input and field bounds cap Rust compilation work.
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[1; 32]);
    let mut runner = TestRunner::new_with_rng(Config::default(), rng);
    let strategy = smith_generator::operations();
    let mut operations = String::from(smith_generator::CASES);
    let mut count = 0;
    for _ in 0..1024 {
        let generated = strategy
            .new_tree(&mut runner)
            .map_err(|error| std::io::Error::other(error.to_string()))?
            .current();
        let text = match generated {
            Ok(text) => text,
            Err(TestCaseError::Reject(_)) => continue,
            Err(error) => return Err(std::io::Error::other(error.to_string()).into()),
        };
        if text.len() > 4096 {
            continue;
        }
        let document = ExecutableDocument::parse_and_validate(
            &smith_generator::APOLLO,
            &text,
            "smith-generated.graphql",
        )
        .map_err(|error| std::io::Error::other(error.to_string()))?;
        let operation = document
            .operations
            .get(None)
            .map_err(|error| std::io::Error::other(error.message().to_string()))?;
        if operation.root_fields(&document).count() > 32
            || operation.all_fields(&document).count() > 64
        {
            continue;
        }
        let name = Name::new(&format!("Smith{count}"))?;
        let registered = smith_generator::registered_document(&text, &name)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        writeln!(operations, "{registered}")?;
        count += 1;
        if count == smith_generator::REGISTERED_CASES {
            break;
        }
    }
    if count != smith_generator::REGISTERED_CASES {
        return Err(std::io::Error::other(format!(
            "Smith generated only {count} registered operations within 1024 attempts"
        ))
        .into());
    }
    let path = std::path::PathBuf::from(std::env::var("OUT_DIR")?).join("smith-operations.graphql");
    gqlift_build::write_if_changed(&path, operations)?;
    gqlift_build::Compiler::builder()
        .schema("smith.graphql")
        .operations(path)
        .runtime_dispatch(true)
        .output("smith.rs")
        .build()
        .compile()?;
    Ok(())
}

fn generate(
    output: &str,
    schema: &str,
    operations: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    gqlift_build::write_if_changed(
        std::path::PathBuf::from(std::env::var("OUT_DIR")?).join(output),
        gqlift_build::generate(schema, operations)?,
    )?;
    Ok(())
}

fn field_helpers() -> Result<(), Box<dyn std::error::Error>> {
    generate(
        "field-evolution.rs",
        "type Query { person: Person! }
         type Person { lookup(prefix: String!): String child: Person children: [Person!]! badge: Badge! }
         type Badge { rank: Int! }",
        "",
    )?;
    generate(
        "field-helpers.rs",
        r"enum Status { ACTIVE ARCHIVED }
        type Query { person: Person! }
        type Person {
            id: ID! displayName: String! coercedName: String! note: String
            age: Int active: Boolean! rating: Float! type: String!
            labels: [String]
            matrix: [[Int]] statuses: [Status!]! child: Child children: [Child!]!
            badge: Badge!
            lookup(prefix: String!): String
        }
        type Child { id: ID! }
        type Badge { rank: Int! }",
        "query Fields { person { id displayName coercedName note age active rating type labels matrix statuses child { id } children { id } badge { rank } } }",
    )?;
    Ok(())
}

fn subscriptions() -> Result<(), Box<dyn std::error::Error>> {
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

fn telemetry() -> Result<(), Box<dyn std::error::Error>> {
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

fn names() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_build::Compiler::builder()
        .schema("names.graphql")
        .operations("name-operations.graphql")
        .runtime_dispatch(true)
        .scalar("_1Scalar", "::gqlift::scalars::NonZeroU32")
        .output("names.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .schema("runtime-only.graphql")
        .runtime_dispatch(true)
        .output("runtime-only.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .schema("names.graphql")
        .operations("subscription-only-name-operations.graphql")
        .scalar("_1Scalar", "::gqlift::scalars::NonZeroU32")
        .output("names-subscription-only.rs")
        .build()
        .compile()?;
    Ok(())
}

fn introspection() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .introspection_visibility(true)
        .authorize_field(true)
        .schema("introspection-visibility.graphql")
        .operations("introspection-visibility-operations.graphql")
        .output("introspection-visibility.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .introspection(false)
        .split_files(false) // The test checks the entry file for introspection metadata.
        .schema("introspection.graphql")
        .operations("introspection-disabled-operations.graphql")
        .output("introspection-disabled.rs")
        .build()
        .compile()?;
    for (file, runtime_dispatch) in [
        ("introspection.rs", true),
        ("introspection-registered.rs", false),
    ] {
        gqlift_build::Compiler::builder()
            .runtime_dispatch(runtime_dispatch)
            .schema("introspection.graphql")
            .operations("introspection-operations.graphql")
            .output(file)
            .build()
            .compile()?;
    }
    Ok(())
}

fn query_root() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let combined = out.join("query-root-all-operations.graphql");
    let registered = out.join("query-root-registered-operations.graphql");
    let common = include_str!("query-root-operations.graphql");
    let introspection = include_str!("query-root-introspection-operations.graphql");
    gqlift_build::write_if_changed(
        &combined,
        format!(
            "{common}\n{}\n{introspection}",
            include_str!("query-root-task-operations.graphql")
        ),
    )?;
    gqlift_build::write_if_changed(&registered, format!("{common}\n{introspection}"))?;
    for (file, runtime_dispatch, introspection, operations) in [
        ("query-root.rs", true, true, combined.as_path()),
        (
            "query-root-disabled.rs",
            true,
            false,
            std::path::Path::new("query-root-operations.graphql"),
        ),
        (
            "query-root-registered.rs",
            false,
            true,
            registered.as_path(),
        ),
    ] {
        gqlift_build::Compiler::builder()
            .schema("query-root.graphql")
            .operations(operations)
            .runtime_dispatch(runtime_dispatch)
            .introspection(introspection)
            .output(file)
            .build()
            .compile()?;
    }
    Ok(())
}

fn contract_endpoints() -> Vec<gqlift_build::endpoints::Endpoint> {
    use gqlift_build::endpoints::{Binding, Endpoint, Method, Response, Source};
    let endpoint = Endpoint::builder()
        .operation("Transport")
        .name("people")
        .path("/people/{person}")
        .method(Method::Post)
        .bindings(
            [
                ("id", "person", Source::Path),
                ("limit", "pageSize", Source::Query),
                ("ids", "tag", Source::Query),
                ("flag", "details", Source::Query),
                ("filter", "where", Source::QueryJson),
                ("score", "strength", Source::Body),
            ]
            .into_iter()
            .map(|(variable, name, source)| {
                Binding::builder()
                    .variable(variable)
                    .name(name)
                    .source(source)
                    .build()
            })
            .collect(),
        )
        .build();
    let mut projected = endpoint.clone();
    projected.name = "projected".into();
    projected.projection = Some("chosen".into());
    let mutation = Endpoint::builder()
        .operation("Update")
        .name("patch")
        .method(Method::Patch)
        .responses(vec![Response::json(202)])
        .path("/people")
        .projection("result")
        .build();
    let mut upsert = mutation.clone();
    upsert.name = "upsert".into();
    upsert.responses = vec![
        Response::json(200)
            .example("updated", serde_json::json!({"value":{"id":"1","name":"Ada"}}))
            .example("literals", serde_json::json!({"value":[u64::MAX, i64::MIN, 1.5, true, null, "quote \" and newline\n✓"]})),
        Response::json(201).header(
            "Location",
            serde_json::json!({"required":true,"schema":{"type":"string"}}),
        ),
        Response::empty(204),
    ];
    upsert.request_headers.insert(
        "X-Client".into(),
        serde_json::json!({"schema":{"type":"string"}}),
    );
    let conditional = Endpoint::builder()
        .operation("Null")
        .name("conditional")
        .method(Method::Get)
        .path("/conditional")
        .conditional_get(true)
        .vary(vec!["Accept-Language".into()])
        .build();
    vec![
        endpoint,
        projected,
        mutation,
        upsert,
        conditional,
        Endpoint::builder()
            .operation("Null")
            .name("missing")
            .method(Method::Get)
            .path("/missing")
            .projection("missing")
            .conditional_get(true)
            .on_null(Response::empty(404).description("Not found"))
            .build(),
        Endpoint::builder()
            .operation("FilterPeople")
            .name("search")
            .path("/people/{id}/search")
            .method(Method::Post)
            .projection("chosen")
            .bindings(vec![Binding::body_root("input"), Binding::query("limit")])
            .build(),
        Endpoint::builder()
            .operation("SkipParent")
            .name("by_header")
            .path("/by-header")
            .method(Method::Get)
            .bindings(vec![Binding::header("X-Skip").variable("skip")])
            .conditional_get(true)
            .build(),
        wide_metadata_endpoint(),
    ]
}

// Wide metadata must compile with the consumer's default recursion limit.
fn wide_metadata_endpoint() -> gqlift_build::endpoints::Endpoint {
    use gqlift_build::endpoints::{Endpoint, Method, Response};
    use serde_json::{Map, Value, json};

    let record: Map<String, Value> = (0..128)
        .map(|index| (format!("field_{index}"), Value::from(index)))
        .collect();
    let properties: Map<String, Value> = record
        .keys()
        .map(|key| (key.clone(), json!({"type":"integer"})))
        .collect();
    let header = json!({"schema":{"type":"object","properties":properties}, "example":record});
    let array: Vec<_> = (0..128).map(Value::from).collect();
    Endpoint::builder()
        .operation("Null")
        .name("wide_metadata")
        .method(Method::Get)
        .path("/wide")
        .responses(vec![
            Response::json(200)
                .header("X-Wide", header.clone())
                .example("wide", json!({"value":record}))
                .example("wide_array", json!({"value":array}))
                .example("empty", json!({"value":{"object":{},"array":[]}})),
        ])
        .request_headers(Map::from_iter([("X-Wide".into(), header)]))
        .build()
}

fn operation_contracts() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_build::Compiler::builder()
        .schema("rest-inputs.graphql")
        .operations("rest-input-operations.graphql")
        .operation_contracts(true)
        .output("rest-inputs.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .schema("object-components.graphql")
        .operations("object-component-operations.graphql")
        .operation_contracts(true)
        .output("object-components.rs")
        .build()
        .compile()?;
    let endpoints = contract_endpoints();
    for enabled in [false, true] {
        gqlift_build::Compiler::builder()
            .schema("contracts.graphql")
            .operations("contract-operations.graphql")
            .scalar("Score", "::gqlift::scalars::BoundedU32<1, 10>")
            .scalar("JSON", "::gqlift::scalars::serde_json::Json")
            .operation_contracts(enabled)
            .split_files(false) // The test compares operation declarations in the entry files.
            .endpoints(if enabled {
                endpoints.clone()
            } else {
                Vec::new()
            })
            .output(if enabled {
                "contracts.rs"
            } else {
                "contracts-disabled.rs"
            })
            .build()
            .compile()?;
    }
    for enabled in [false, true] {
        gqlift_build::Compiler::builder()
            .schema("../../bench/compile/contracts/schema.graphql")
            .operations("../../bench/compile/contracts/operations.graphql")
            .operation_contracts(enabled)
            .output(if enabled {
                "contracts-bench.rs"
            } else {
                "contracts-bench-disabled.rs"
            })
            .build()
            .compile()?;
    }
    for enabled in [false, true] {
        gqlift_build::Compiler::builder()
            .schema("scalar-contract.graphql")
            .operations("scalar-contract-operations.graphql")
            .scalar("Token", "crate::Codec")
            .operation_contracts(enabled)
            .output(if enabled {
                "scalar-contract.rs"
            } else {
                "scalar-contract-disabled.rs"
            })
            .build()
            .compile()?;
    }
    gqlift_build::Compiler::builder()
        .schema("scalar-contract.graphql")
        .operations("scalar-contract-operations.graphql")
        .scalar("Token", "crate::Codec")
        .contract_operations(vec!["Count".into()])
        .output("scalar-contract-selected.rs")
        .build()
        .compile()?;
    Ok(())
}

fn destinations() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let mut schema = String::from("type Mutation { unused: Int }\ntype Query {\n");
    let mut models = String::new();
    let mut query = String::from("impl schema::objects::query::Resolvers for Api {\n");
    let mut objects = String::new();
    for index in 0..70 {
        writeln!(schema, "item{index}: Record{index}!")?;
        writeln!(models, "type ModelRecord{index} = Record;")?;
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
        format!("impl schema::Schema for Api {{ type Request = (); type Loaders = (); {models} }}
            {query} {objects}
            impl schema::objects::mutation::Resolvers for Api {{
                async fn resolve_unused(&self, _: schema::objects::mutation::context::Unused<'_, Self>) -> gqlift::Result<Option<i32>> {{ Ok(None) }}
            }}"),
    )?;
    Ok(())
}

fn dynamic_allocations() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    for (name, count) in [("narrow", 1), ("shared", 2), ("wide", 70), ("oversized", 2)] {
        let mut schema = String::from(
            "type Query { item(label: String!): Record0! items(count: Int!): [Record0!]! unused(input: WideInput): Wide! }\ninput WideInput {\n",
        );
        let mut models = String::new();
        let mut objects = String::new();
        for index in 0..count {
            writeln!(schema, "f{index}: String")?;
            writeln!(models, "type ModelRecord{index} = i32;")?;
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
            format!("impl schema::Schema for Api {{ type Request = (); type Loaders = (); {models} }}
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

fn enum_mappings() -> Result<(), gqlift_build::Error> {
    gqlift_build::Compiler::builder()
        .schema("enums.graphql")
        .operations("enum-operations.graphql")
        .output("enums.rs")
        .runtime_dispatch(true)
        .enum_mapping("Ordering", "::std::cmp::Ordering")
        .enum_mapping(
            "Status",
            gqlift_build::EnumMapping::new("crate::DomainStatus").variant("archived", "Retired"),
        )
        .build()
        .compile()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    enum_mappings()?;
    smith()?;
    dynamic_allocations()?;
    destinations()?;
    on_error()?;
    operation_contracts()?;
    execution_limits()?;
    names()?;
    telemetry()?;
    subscriptions()?;
    introspection()?;
    query_root()?;
    gqlift_build::Compiler::builder()
        .schema("semantic-non-null.graphql")
        .operations("semantic-non-null-operations.graphql")
        .scalar("Tag", "crate::Tag")
        .runtime_dispatch(true)
        .authorize_field(true)
        .operation_contracts(true)
        .output("semantic-non-null.rs")
        .build()
        .compile()?;
    schema_directives()?;
    // Runtime-enabled fixtures differ only in their source files and scalar bindings.
    for (schema, operations, scalars) in [
        ("schema", "operations", &[] as &[(&str, &str)]),
        ("objects", "object-operations", &[]),
        ("inputs", "input-operations", &[]),
        ("json-requests", "json-request-operations", &[]),
        (
            "transport-inputs",
            "transport-input-operations",
            &[("JSON", "::gqlift::scalars::serde_json::Json")],
        ),
        ("abstracts", "abstract-operations", &[]),
        ("empty-abstracts", "empty-abstract-operations", &[]),
        ("mutations", "mutation-operations", &[]),
        ("input-objects", "input-object-operations", &[]),
        ("directives", "directive-operations", &[]),
        (
            "operation-directives",
            "operation-directive-operations",
            &[
                ("Positive", "::gqlift::scalars::NonZeroU32"),
                ("Label", "crate::Label"),
            ],
        ),
        ("resolver-contracts", "resolver-contract-operations", &[]),
        ("owning-projections", "owning-projection-operations", &[]),
        (
            "non-eq-scalars",
            "non-eq-scalar-operations",
            &[("Opaque", "crate::Opaque")],
        ),
        (
            "one-of",
            "one-of-operations",
            &[("Positive", "::gqlift::scalars::NonZeroU32")],
        ),
        (
            "custom-scalars",
            "custom-scalar-operations",
            &[
                ("PositiveU32", "::gqlift::scalars::NonZeroU32"),
                ("Percentage", "::gqlift::scalars::BoundedU32<0, 100>"),
                ("SignedRange", "::gqlift::scalars::BoundedI32<-5, 5>"),
                ("Huge", "::gqlift::scalars::BoundedU64<0, { u64::MAX }>"),
                ("Label", "crate::Label"),
                ("Unchecked", "crate::RejectNegative"),
                ("Unused", "crate::Label"),
                ("JSONObject", "crate::JsonObject"),
                ("Coordinates", "crate::Coordinates"),
            ],
        ),
    ] {
        let mut compiler = gqlift_build::Compiler::builder()
            .runtime_dispatch(true)
            .operation_contracts(matches!(
                schema,
                "operation-directives" | "transport-inputs"
            ))
            .operation_directives(schema == "operation-directives")
            .schema(format!("{schema}.graphql"))
            .operations(format!("{operations}.graphql"))
            .output(format!("{schema}.rs"));
        for &(name, codec) in scalars {
            compiler = compiler.scalar(name, codec);
        }
        compiler.build().compile()?;
    }
    guards()?;
    lookahead()?;
    field_helpers()?;
    native_inputs()?;
    probes()
}

fn on_error() -> Result<(), Box<dyn std::error::Error>> {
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
            include_str!("on-error-operations.graphql"),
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

fn resolver_groups() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let base = out.join("groups-base.graphql");
    let people = out.join("groups-people.graphql");
    let projects = out.join("groups-projects.graphql");
    let ops = out.join("groups-operations.graphql");
    gqlift_build::write_if_changed(&base, "type Query type Mutation { reset: Boolean! }")?;
    gqlift_build::write_if_changed(
        &people,
        "extend type Query { people: Int! } type Subscription { updates: Int! }",
    )?;
    gqlift_build::write_if_changed(
        &projects,
        "extend type Query { projects: Int! } extend type Mutation { archive: Boolean! }",
    )?;
    gqlift_build::write_if_changed(
        &ops,
        "query CountPeople { count: people } mutation Archive { archive } subscription Updates { updates }",
    )?;
    let compiler = || {
        gqlift_build::Compiler::builder()
            .schema(&base)
            .schema_group("People", &people)
            .schema_group("Projects", &projects)
    };
    compiler().output("groups-core.rs").build().compile()?;
    compiler()
        .output("groups-shard.rs")
        .schema_module("super::core_schema")
        .operations(&ops)
        .runtime_dispatch(true)
        .build()
        .compile()?;
    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "Compiles the core schema and sharded fixtures together."
)]
fn sharded_schema() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let schema_path = out.join("sharded-schema.graphql");
    let roots_path = out.join("sharded-roots.graphql");
    let ops_path = out.join("sharded-ops.graphql");
    let fragments_path = out.join("sharded-fragments.graphql");
    let sdl = r#"
        directive @tag(label: String!) on OBJECT | FIELD_DEFINITION
        scalar Score
        enum Role { ADMIN MEMBER }
        input Filter { min: Score, role: Role = MEMBER }
        input Choice @oneOf { byId: ID, byRole: Role }
        interface Node { id: ID! }
        union SearchResult = Item | Note
        type Item implements Node @tag(label: "item") {
            id: ID!
            title: String!
            score: Score! @tag(label: "score")
        }
        type Note implements Node {
            id: ID!
            body: String!
        }
    "#;
    let roots = r"
        type Query {
            filterSupplied(filter: Filter): Boolean!
            items(filter: Filter): [Item!]!
            pick(choice: Choice!): SearchResult!
        }
        type Mutation {
            rename(id: ID!, title: String!): Item!
        }
        type Subscription {
            ticks(min: Score): Int!
        }
    ";
    let ops = r#"
        query ListItems($filter: Filter) {
            items(filter: $filter) { ...ItemFields __typename }
        }
        query PickResult($choice: Choice!) {
            pick(choice: $choice) {
                __typename
                ...ItemFields
                ... on Note { id body }
            }
        }
        query InspectItem {
            __type(name: "Item") { name }
        }
        mutation RenameItem($id: ID!, $title: String!) {
            rename(id: $id, title: $title) { id title }
        }
        subscription WatchTicks($min: Score) {
            ticks(min: $min)
        }
    "#;
    gqlift_build::write_if_changed(&schema_path, sdl)?;
    gqlift_build::write_if_changed(&roots_path, roots)?;
    gqlift_build::write_if_changed(&ops_path, ops)?;
    gqlift_build::write_if_changed(
        &fragments_path,
        "fragment ItemFields on Item { id title score }",
    )?;
    let schemas = [&schema_path, &roots_path];

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .output("sharded-core.rs")
        .authorize_field(true)
        .lookahead("Query.items")
        .scalar("Score", "::gqlift::scalars::BoundedU32<0, 100>")
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .output("sharded-local-fields.rs")
        .fields_path("crate::local_fields")
        .schema_module("super::core_schema")
        .authorize_field(true)
        .lookahead("Query.items")
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .output("sharded-cross-crate-fields.rs")
        .schema_module("::schema_core::schema")
        .authorize_field(true)
        .lookahead("Query.items")
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .operation_files([&ops_path, &fragments_path])
        .output("sharded-shard-a.rs")
        .schema_module("super::core_schema")
        .authorize_field(true)
        .lookahead("Query.items")
        .operation_contracts(true)
        .split_files(true)
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .operation_files([&ops_path, &fragments_path])
        .output("sharded-cross-crate-shard.rs")
        .schema_module("::schema_core::schema")
        .authorize_field(true)
        .lookahead("Query.items")
        .operation_contracts(true)
        .split_files(true)
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .output("sharded-dynamic.rs")
        .schema_module("super::core_schema")
        .runtime_dispatch(true)
        .authorize_field(true)
        .lookahead("Query.items")
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .output("sharded-cross-crate-dynamic.rs")
        .schema_module("::schema_core::schema")
        .runtime_dispatch(true)
        .authorize_field(true)
        .lookahead("Query.items")
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .operation_files([&ops_path, &fragments_path])
        .output("sharded-cross-crate-mismatch.rs")
        .schema_module("::schema_core::schema")
        .authorize_field(false)
        .lookahead("Query.items")
        .build()
        .compile()?;

    Ok(())
}

fn lookahead() -> Result<(), Box<dyn std::error::Error>> {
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

fn guards() -> Result<(), Box<dyn std::error::Error>> {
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
    let introspection_query = include_str!("introspection-operations.graphql")
        .split("query Probe")
        .next()
        .unwrap();
    gqlift_build::write_if_changed(
        &guard_operations,
        format!(
            "{}\n{introspection_query}",
            include_str!("guard-operations.graphql")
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

fn schema_directives() -> Result<(), Box<dyn std::error::Error>> {
    for (schema, output) in [
        ("schema-directives.graphql", "schema-directives.rs"),
        (
            "schema-directives-invalid.graphql",
            "schema-directives-invalid.rs",
        ),
    ] {
        let compiler = gqlift_build::Compiler::builder()
            .schema(schema)
            .runtime_dispatch(true)
            .scalar("Label", "crate::Label")
            .scalar("Positive", "::gqlift::scalars::NonZeroU32")
            .output(output);
        if schema == "schema-directives.graphql" {
            compiler
                .operations("schema-directive-operations.graphql")
                .build()
                .compile()?;
        } else {
            compiler.build().compile()?;
        }
    }
    Ok(())
}

fn native_inputs() -> Result<(), Box<dyn std::error::Error>> {
    generate(
        "native-compile.rs",
        "enum Status { ACTIVE ARCHIVED } input Edit { id: ID! note: String status: Status count: Int! = 2 } type Query { echo(input: Edit!): String! }",
        "query Read($input: Edit!) { echo(input: $input) }",
    )?;
    Ok(())
}

fn probes() -> Result<(), Box<dyn std::error::Error>> {
    sharded_schema()?;
    resolver_groups()?;
    tuple_probe()?;
    argument_probe()?;
    #[cfg(feature = "depth-tests")]
    depth_probe()?;
    Ok(())
}

#[cfg(feature = "depth-tests")]
fn depth_probe() -> Result<(), Box<dyn std::error::Error>> {
    let mut operations = String::new();
    for (kind, prefix, counts) in [
        ("query", "Depth", &[1, 50, 128][..]),
        ("mutation", "MutationDepth", &[128][..]),
    ] {
        for &count in counts {
            write!(operations, "{kind} {prefix}{count} {{ root {{ ")?;
            for index in 0..count {
                operations.push_str("value ");
                if index + 1 < count {
                    operations.push_str("next { ");
                }
            }
            for _ in 0..=count {
                operations.push_str("} ");
            }
            operations.push('\n');
        }
    }
    for (name, field) in [("AbstractWidth", "link"), ("ListWidth", "roots")] {
        write!(operations, "query {name} {{ {field} {{ ")?;
        for index in 0..40 {
            write!(operations, "field{index}: value ")?;
        }
        operations.push_str(if name == "AbstractWidth" {
            "... on Node { next { value } } } }\n"
        } else {
            "next { value } } }\n"
        });
    }
    let schema = "interface Link { value: Int! } type Query { root: Node! link: Link! roots: [Node!]! } type Mutation { root: Node! } type Node implements Link { value: Int! next: Node! }";
    generate("depth-probe.rs", schema, &operations)?;
    let output = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let schema_path = output.join("interpreted-depth-schema.graphql");
    let operations_path = output.join("interpreted-depth-operations.graphql");
    gqlift_build::write_if_changed(&schema_path, schema)?;
    gqlift_build::write_if_changed(
        &operations_path,
        "query UnusedDepthFixture { root { value } }",
    )?;
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .introspection(false)
        .schema(schema_path)
        .operations(operations_path)
        .output(output.join("interpreted-depth-probe.rs"))
        .build()
        .compile()?;
    Ok(())
}

fn argument_probe() -> Result<(), Box<dyn std::error::Error>> {
    let mut operations = String::new();
    for count in [1, 50, 100] {
        writeln!(
            operations,
            "query Fields{count}($text: String! = \"value\") {{"
        )?;
        for field in 0..count {
            if field == 0 {
                writeln!(operations, "field{field}: value(text: $text)")?;
            } else {
                writeln!(operations, "field{field}: value(text: \"value{field}\")")?;
            }
        }
        operations.push_str("}\n");
    }
    operations.push_str("query Objects($include: Boolean! = true) {\n");
    for field in 0..40 {
        writeln!(
            operations,
            "object{field}: person @include(if: $include) {{ value(text: \"value{field}\") }}"
        )?;
        writeln!(
            operations,
            "scalar{field}: value(text: \"scalar{field}\") @include(if: $include)"
        )?;
    }
    operations.push_str("}\n");
    operations.push_str(
        "query ParentFields($include: Boolean! = true) { person @include(if: $include) {\n",
    );
    for field in 0..40 {
        writeln!(operations, "field{field}: value(text: \"value{field}\")")?;
    }
    operations.push_str("} }\n");
    for (name, shifted) in [("SharedNested", false), ("ShiftedSharedNested", true)] {
        writeln!(
            operations,
            "query {name}($even: Boolean!, $odd: Boolean!, $text: String! = \"value0\") {{"
        )?;
        if shifted {
            operations.push_str("prefix: value(text: \"prefix\")\n");
        }
        operations.push_str("person {\n");
        for index in 0..40 {
            let argument = if index == 0 {
                "$text".to_owned()
            } else {
                format!("\"value{index}\"")
            };
            let condition = if index % 2 == 0 { "even" } else { "odd" };
            writeln!(
                operations,
                "field{index}: argument(text: {argument}) @include(if: ${condition})"
            )?;
        }
        operations.push_str("} }\n");
    }
    generate(
        "argument-probe.rs",
        "type Query { value(text: String!): String! person: Person! } type Person { value(text: String!): String! argument(text: String!): String! }",
        &operations,
    )?;
    generate(
        "parent-construction.rs",
        "type Query { person: Person! } type Person { value: String! }",
        "query SiblingConstruction { person { first: value second: value } }",
    )?;
    let mut operations = String::from(
        "query Ordinary { person { value } node { ... on Person { value } ... on Other { value } } people { value } } query Flat { person {",
    );
    for field in 0..40 {
        write!(operations, " field{field}: value")?;
    }
    operations
        .push_str(" } node { ... on Person { value } ... on Other { value } } people { value } }");
    generate(
        "parent-cardinality.rs",
        "type Query { person: Person node: Node people: [Person!]! } union Node = Person | Other type Person { value: String! } type Other { value: String! }",
        &operations,
    )?;
    Ok(())
}

fn tuple_probe() -> Result<(), Box<dyn std::error::Error>> {
    let mut operations = String::new();
    for (kind, prefix) in [("query", "Fields"), ("mutation", "MutationFields")] {
        for count in [1, 50, 100] {
            writeln!(operations, "{kind} {prefix}{count} {{")?;
            for field in 0..count {
                writeln!(operations, "field{field}: value")?;
            }
            operations.push_str("}\n");
        }
    }
    for count in [1, 50, 100] {
        writeln!(
            operations,
            "query ConditionalFields{count}($flag: Boolean!) {{"
        )?;
        for field in 0..count {
            let condition = if field == 0 {
                " @include(if: $flag)"
            } else {
                ""
            };
            writeln!(operations, "field{field}: value{condition}")?;
        }
        operations.push_str("}\n");
    }
    generate(
        "tuple-probe.rs",
        "type Query { value: String! } type Mutation { value: String! }",
        &operations,
    )?;
    Ok(())
}

fn execution_limits() -> Result<(), Box<dyn std::error::Error>> {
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
