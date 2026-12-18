//! Operation contracts, HTTP bindings, and response metadata.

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

pub(super) fn operation_contracts() -> Result<(), Box<dyn std::error::Error>> {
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
