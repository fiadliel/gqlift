//! Tool discovery, input validation, and error responses.

use super::*;

#[test]
fn mcp_builder_registers_tools_immediately_and_preserves_overrides() {
    use gqlift_mcp::{CacheScope, Error, McpServer, Tool};
    use schema::operations::{failed, find};
    type Server = McpServer<Api, AtomicUsize, ()>;

    let defaults = Server::new("contracts", "1");
    assert_eq!(defaults.cache_scope(), CacheScope::Public);
    assert_eq!(defaults.cache_ttl_ms(), 3_600_000);
    assert!(matches!(
        Tool::<find::Op>::builder().name(" ").build(),
        Err(Error::EmptyName)
    ));
    assert!(matches!(
        Tool::<find::Op>::builder().project("unknown").build(),
        Err(Error::Projection { .. })
    ));
    let find = Tool::<find::Op>::builder()
        .name("lookup")
        .title("Find")
        .description("Look up a record")
        .on_null("Missing")
        .project("missing")
        .read_only(false)
        .destructive(true)
        .idempotent(false)
        .open_world(true)
        .build()
        .unwrap();
    let server = Server::builder("contracts", "1")
        .tool(find)
        .unwrap()
        .cache_scope(CacheScope::Public)
        .tool_visibility(|_, _| true)
        .cache_ttl(std::time::Duration::ZERO)
        .tool(Tool::<failed::Op>::new())
        .unwrap()
        .build();
    assert_eq!(server.cache_scope(), CacheScope::Private);
    assert_eq!(server.cache_ttl_ms(), 0);
    assert_eq!(server.tools().count(), 2);
    let lookup = server.tools().find(|t| t.name == "lookup").unwrap();
    assert_eq!(lookup.title.as_deref(), Some("Find"));
    assert_eq!(lookup.annotations.title, lookup.title);
    assert_eq!(lookup.description.as_deref(), Some("Look up a record"));
    assert_eq!(lookup.annotations.read_only_hint, Some(false));
    assert_eq!(lookup.annotations.destructive_hint, Some(true));
    assert_eq!(lookup.annotations.idempotent_hint, Some(false));
    assert_eq!(lookup.annotations.open_world_hint, Some(true));
    let duplicate = Server::builder("contracts", "1")
        .tool(Tool::<find::Op>::new())
        .unwrap()
        .tool(Tool::<find::Op>::builder().build().unwrap());
    assert!(matches!(duplicate, Err(Error::DuplicateTool { .. })));
}

fn mcp_rpc(
    server: &gqlift_mcp::McpServer<Api, AtomicUsize, ()>,
) -> impl Fn(&str, serde_json::Value) -> serde_json::Value + '_ {
    use gqlift_mcp::JsonRpcOutcome;
    use serde_json::Value;
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    move |method: &str, mut params: Value| {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": gqlift_mcp::PROTOCOL_VERSION,
            "io.modelcontextprotocol/clientCapabilities": {}
        });
        let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        let JsonRpcOutcome::Response(mut response) =
            block_on(server.handle_jsonrpc(body.to_string().as_bytes(), &Api, &context))
        else {
            panic!("expected JSON-RPC response");
        };
        response["result"].take()
    }
}

struct McpErrorReply {
    bytes: Vec<u8>,
    limited: bool,
    allocated: usize,
}

fn mcp_error_call(
    missing: &str,
    name: &str,
    arguments: &serde_json::Value,
) -> impl Fn(bool, usize) -> McpErrorReply + use<> {
    use gqlift::execution::{ExecutionBudget, ExecutionLimits};
    use gqlift_mcp::{JsonRpcOutcome, McpServer, Tool};
    use schema::operations::{failed, find};

    let mut server = McpServer::new("contracts", "1");
    server
        .register(
            Tool::<find::Op>::builder()
                .project("missing")
                .name("find")
                .on_null(missing)
                .build()
                .unwrap(),
        )
        .unwrap();
    server
        .register(Tool::<failed::Op>::builder().name("fail").build().unwrap())
        .unwrap();
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    let id = "a\n\"\\🦀";
    let body = serde_json::to_vec(&json!({
        "jsonrpc":"2.0", "id":id, "method":"tools/call",
        "params":{"name":name, "arguments":arguments, "_meta":{
            "io.modelcontextprotocol/protocolVersion":gqlift_mcp::PROTOCOL_VERSION,
            "io.modelcontextprotocol/clientCapabilities":{}
        }}
    }))
    .unwrap();
    move |direct, cap| {
        let budget =
            ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(cap).build());
        let region = stats_alloc::Region::new(ALLOCATOR);
        let bytes = if direct {
            let JsonRpcOutcome::Response(bytes) = block_on(server.encode_jsonrpc_with_metadata(
                &body,
                &gqlift_mcp::RequestMetadata::default(),
                &Api,
                context.with_budget(&budget),
            )) else {
                panic!("expected encoded tool error")
            };
            bytes
        } else {
            let JsonRpcOutcome::Response(value) =
                block_on(server.handle_jsonrpc(&body, &Api, context.with_budget(&budget)))
            else {
                panic!("expected tool error")
            };
            serde_json::to_vec(&value).unwrap()
        };
        let allocated = region.change().bytes_allocated;
        let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["isError"], true);
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        let payload: serde_json::Value = serde_json::from_str(text).unwrap();
        let limited = payload["errors"][0]["extensions"]["resource"] == "response_bytes";
        assert_eq!(budget.stats().stopped, limited);
        assert_eq!(
            budget.stats().response_bytes,
            if limited { 0 } else { bytes.len() }
        );
        McpErrorReply {
            bytes,
            limited,
            allocated,
        }
    }
}

#[test]
fn mcp_error_budget_counts_escaped_text_and_id() {
    for call in [
        mcp_error_call("\0\"\\🌱", "find", &json!({"state":"ACTIVE"})),
        mcp_error_call("", "find", &json!({"unexpected\n":"BAD"})),
        mcp_error_call("", "fail", &json!({})),
    ] {
        for direct in [true, false] {
            let baseline = call(direct, usize::MAX);
            assert!(!baseline.limited);
            let size = baseline.bytes.len();
            assert_eq!(call(direct, size).bytes, baseline.bytes);
            assert!(call(direct, size - 1).limited);
            assert!(call(direct, 0).limited);
        }
    }
}

#[test]
#[ignore = "Run alone: allocation counters are process-wide"]
fn mcp_error_budget_bounds_diagnostic_allocations() {
    let large = "\0".repeat(65536);
    let missing = mcp_error_call(&large, "find", &json!({"state":"ACTIVE"}));
    let unknown = mcp_error_call("", "find", &json!({(large): 1}));
    for direct in [true, false] {
        let reply = missing(direct, 128);
        assert!(reply.limited);
        let allocated = reply.allocated;
        assert!(allocated < 32768, "not found allocated {allocated} bytes");
        // Parsing and retaining the unknown key still costs input-sized storage.
        let reply = unknown(direct, 128);
        assert!(reply.limited);
        let allocated = reply.allocated;
        assert!(
            allocated < 1024 * 1024,
            "unknown argument allocated {allocated} bytes"
        );
    }
}

#[test]
fn mcp_input_root_matches_discovery_execution_and_diagnostics() {
    use gqlift_mcp::{McpServer, Tool};
    use schema::operations::{find, people, search_by_title};
    use serde_json::Value;

    let mut server = McpServer::new("contracts", "1");
    assert!(
        Tool::<find::Op>::builder()
            .input_root("state")
            .build()
            .is_err()
    );
    assert!(
        Tool::<people::Op>::builder()
            .input_root("filter")
            .build()
            .is_err()
    );
    let search = || Tool::<search_by_title::Op>::builder().name("search");
    assert!(search().input_root("wrong").build().is_err());
    server
        .register(search().input_root("input").build().unwrap())
        .unwrap();

    let rpc = mcp_rpc(&server);
    let list = rpc("tools/list", json!({}));
    let flat = &list["tools"][0]["inputSchema"];
    assert_eq!(flat["type"], "object");
    assert_eq!(flat["required"], json!(["title"]));
    assert_eq!(flat["properties"]["title"]["description"], "Display title.");
    assert!(flat["properties"].get("input").is_none());
    assert_eq!(
        flat["$defs"]["Lookup"]["properties"]["next"],
        flat["properties"]["next"]
    );
    assert!(
        flat["properties"]["next"]
            .to_string()
            .contains("#/$defs/Lookup")
    );
    let call = |arguments: Value| rpc("tools/call", json!({"name":"search","arguments":arguments}));
    assert!(call(json!({"title":"Ada"}))["structuredContent"]["people"].is_array());
    for (arguments, field, message) in [
        (
            json!({"input":{"title":"Ada"}}),
            "input",
            r#"Argument "input" is not allowed."#,
        ),
        (json!({}), "title", r#"Argument "title" is required."#),
        (
            json!({"title":"Ada","status":"INVALID"}),
            "status",
            r#"Argument "status" must be one of "ACTIVE", "ARCHIVED"."#,
        ),
    ] {
        let response = call(arguments);
        assert_eq!(response["isError"], true);
        let payload: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["errors"][0]["message"], message);
        assert_eq!(
            payload["errors"][0]["extensions"]["inputPath"],
            json!([field])
        );
    }
}

#[test]
fn mcp_argument_descriptions_diagnostics_and_nullable_results() {
    use gqlift_mcp::{McpServer, Tool};
    use schema::operations::{find, people};
    use serde_json::Value;

    let mut server = McpServer::new("contracts", "1");
    assert!(
        Tool::<find::Op>::builder()
            .on_null("Missing")
            .build()
            .is_err()
    );
    assert!(
        Tool::<people::Op>::builder()
            .project("count")
            .on_null("Missing")
            .build()
            .is_err()
    );
    let tool = || Tool::<find::Op>::builder().project("missing");
    server
        .register(tool().name("find").on_null("No match.").build().unwrap())
        .unwrap();
    server
        .register(tool().name("optional").build().unwrap())
        .unwrap();
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    assert!(matches!(
        block_on(server.call_tool("find", &json!({"state":"ACTIVE"}), &Api, &context)),
        Err(gqlift_mcp::CallError::NotFound { message }) if message == "No match."
    ));
    let rpc = mcp_rpc(&server);
    let list = rpc("tools/list", json!({}));
    let tools = &list["tools"];
    assert_eq!(
        tools[0]["inputSchema"]["properties"]["state"]["description"],
        "Status to find."
    );
    assert_eq!(tools[0]["outputSchema"]["type"], "string");
    assert_eq!(tools[1]["outputSchema"]["type"], json!(["string", "null"]));

    let error = |arguments: Value| {
        let result = rpc("tools/call", json!({"name":"find","arguments":arguments}));
        assert_eq!(result["isError"], true);
        assert!(result.get("structuredContent").is_none());
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let invalid = error(json!({"state":"BAD"}));
    assert_eq!(invalid["error"], "invalid_input");
    assert_eq!(
        invalid["errors"][0],
        json!({
            "message": r#"Argument "state" must be one of "ACTIVE", "ARCHIVED"."#,
            "extensions":{"code":"input_enum_value","inputPath":["state"]}
        })
    );
    let missing = error(json!({"state":"ACTIVE"}));
    assert_eq!(missing["error"], "not_found");
    assert_eq!(missing["errors"][0]["message"], "No match.");
    let optional = rpc("tools/call", json!({"name":"optional","arguments":{}}));
    assert_eq!(optional.get("structuredContent"), Some(&Value::Null));
    assert_ne!(optional["isError"], true);
}

#[test]
fn body_root_reports_unknown_wrapper_before_missing_required_fields() {
    use gqlift_openapi::{Binding, Endpoint};
    let endpoint = Endpoint::<schema::operations::search_by_title::Op>::new(
        "/",
        &[Binding::BodyRoot { variable: "input" }],
    )
    .unwrap();
    let body = json!({"input":{"title":"Ada"}});
    let error = endpoint
        .bind(&[], &[], Some(&body))
        .unwrap()
        .decode()
        .unwrap_err();
    let diagnostic = endpoint.input_diagnostic(&error);
    assert_eq!(diagnostic.code, "input_unknown_field");
    assert_eq!(diagnostic.detail, r#"Body field "input" is not allowed."#);
    assert_eq!(json!(diagnostic.path), json!(["body", "input"]));
}

#[test]
fn flat_tool_schema_preserves_one_of_descriptions_and_named_definitions() {
    use gqlift_mcp::{McpServer, Tool};
    use schema::operations::pick_person;
    let mut server: McpServer<Api, AtomicUsize, ()> = McpServer::new("contracts", "1");
    server
        .register(
            Tool::<pick_person::Op>::builder()
                .input_root("input")
                .build()
                .unwrap(),
        )
        .unwrap();
    let schema = &server.tools().next().unwrap().input_schema;
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["description"], "How to find a person.");
    assert_eq!(
        schema["$defs"]["Choice"]["description"],
        "Choose one lookup key."
    );
    assert_eq!(schema["oneOf"].as_array().unwrap().len(), 3);
    assert_eq!(schema["oneOf"], schema["$defs"]["Choice"]["oneOf"]);
}

#[test]
fn flat_tool_schema_rejects_a_foreign_descriptor_with_matching_names() {
    use gqlift::wiring::input::{Expr, Object, Type, Variable};
    use gqlift_openapi::ObjectInput;
    use schema::operations::search_by_title;

    static FOREIGN: Variable = Variable {
        name: "input",
        ty: Type::Object(|| &Object {
            name: "Lookup",
            fields: &[],
            one_of: false,
        }),
        default: Expr::Missing,
    };
    let root = ObjectInput::new(&FOREIGN).unwrap();
    let result = OperationSchema::builder(&search_by_title::CONTRACT)
        .input_root(root)
        .build();
    assert!(
        matches!(result, Err(error) if error.to_string().contains("Input root does not match"))
    );
}
