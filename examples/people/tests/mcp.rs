//! End-to-end MCP POC against the real compiled `people` GraphQL schema.
#![cfg(feature = "server")]

use gqlift::ResolverContext;
use gqlift_example_people::{Api, Directory, Request, schema};
use gqlift_loader::Loader;
use gqlift_mcp::{Error, JsonRpcOutcome, McpServer, Tool};
use serde_json::{Value, json};

async fn rpc(
    mcp: &McpServer<Api, Request, Loader<Directory>>,
    api: &Api,
    context: &ResolverContext<Request, Loader<Directory>>,
    mut body: Value,
) -> Value {
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    if let Value::Object(map) = &mut body {
        let params = map
            .entry("params")
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Value::Object(params_map) = params {
            params_map.entry("_meta").or_insert(meta);
        }
    }
    let JsonRpcOutcome::Response(response) = mcp
        .handle_jsonrpc(body.to_string().as_bytes(), api, context)
        .await
    else {
        panic!("expected JSON-RPC response");
    };
    response
}

fn server_builder() -> gqlift_mcp::McpServerBuilder<Api, Request, Loader<Directory>> {
    McpServer::builder("people-directory", "1.0.0")
        .tool(
            Tool::<schema::operations::people_directory::Op>::builder()
                .name("list_people")
                .project("directory")
                .build()
                .unwrap(),
        )
        .unwrap()
        .tool(
            Tool::<schema::operations::get_person::Op>::builder()
                .name("get_person")
                .project("person")
                .build()
                .unwrap(),
        )
        .unwrap()
        .tool(
            Tool::<schema::operations::rename_person::Op>::builder()
                .name("rename_person")
                .project("renamePerson")
                .destructive(false)
                .idempotent(true)
                .build()
                .unwrap(),
        )
        .unwrap()
        .tool(
            Tool::<schema::operations::update_person::Op>::builder()
                .name("update_person")
                .input_root("input")
                .project("updatePerson")
                .idempotent(true)
                .build()
                .unwrap(),
        )
        .unwrap()
}

fn build_server() -> McpServer<Api, Request, Loader<Directory>> {
    server_builder()
        .instructions("Query and update the demo people directory.")
        .build()
}

#[test]
fn registration_rejects_names_already_added_by_the_builder() {
    let mut mcp = build_server();
    let duplicate = Tool::<schema::operations::get_person::Op>::builder()
        .name("get_person")
        .build()
        .unwrap();
    assert!(matches!(
        mcp.register(duplicate),
        Err(Error::DuplicateTool { .. })
    ));
}

#[tokio::test]
async fn compiled_people_operations_work_as_mcp_tools() {
    let api = Api {
        directory: Directory::demo(),
    };
    let mcp = build_server();
    let context = ResolverContext::new(
        Request { tenant: "demo" },
        Loader::new(api.directory.clone()),
    );

    // 1. server/discover advertises 2026-07-28 and serverInfo
    let discover = rpc(
        &mcp,
        &api,
        &context,
        json!({"jsonrpc":"2.0","id":0,"method":"server/discover"}),
    )
    .await;
    assert_eq!(discover["result"]["resultType"], "complete");
    assert_eq!(
        discover["result"]["supportedVersions"],
        json!(["2026-07-28"])
    );

    // 2. tools/list exposes generated JSON Schema 2020-12 input/output schemas + annotations
    let list = rpc(
        &mcp,
        &api,
        &context,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await;
    assert_eq!(list["result"]["resultType"], "complete");
    assert_eq!(list["result"]["cacheScope"], "public");
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 4);
    let update = tools.iter().find(|t| t["name"] == "update_person").unwrap();
    assert_eq!(update["inputSchema"]["required"], json!(["id"]));
    let properties = &update["inputSchema"]["properties"];
    assert!(properties.get("note").is_some());
    assert!(properties.get("input").is_none());
    let rename = tools.iter().find(|t| t["name"] == "rename_person").unwrap();
    assert_eq!(rename["annotations"]["readOnlyHint"], false);
    assert_eq!(rename["annotations"]["idempotentHint"], true);
    assert_eq!(rename["inputSchema"]["required"], json!(["id", "name"]));
    assert_eq!(rename["outputSchema"]["type"], "object");

    // 3. Query tool executes real compiled resolvers + DataLoader batching
    let list_call = rpc(
        &mcp,
        &api,
        &context,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_people","arguments":{"first":5}}}),
    )
    .await;
    assert!(list_call["result"].get("isError").is_none());
    let nodes = list_call["result"]["structuredContent"]["nodes"]
        .as_array()
        .unwrap();
    assert_ne!(nodes.len(), 0);

    // 4. Mutation tool updates state and returns structured output
    let rename_call = rpc(
        &mcp,
        &api,
        &context,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"rename_person","arguments":{"id":"1","name":"Ada Lovelace"}}}),
    )
    .await;
    assert_eq!(
        rename_call["result"]["structuredContent"]["name"],
        "Ada Lovelace"
    );

    // 5. Subsequent query with fresh loaders observes the mutation
    let fresh_context = ResolverContext::new(
        Request { tenant: "demo" },
        Loader::new(api.directory.clone()),
    );
    let get_call = rpc(
        &mcp,
        &api,
        &fresh_context,
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"get_person","arguments":{"id":"1"}}}),
    )
    .await;
    let person: Value =
        serde_json::from_str(get_call["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(person["name"], "Ada Lovelace");

    // 6. Flat arguments preserve omitted fields and distinguish explicit null.
    let update = rpc(
        &mcp,
        &api,
        &fresh_context,
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{
            "name":"update_person","arguments":{"id":"1","note":null}
        }}),
    )
    .await;
    let updated = &update["result"]["structuredContent"];
    assert_eq!(updated["name"], "Ada Lovelace");
    assert_eq!(updated.get("note"), Some(&Value::Null));
}

#[tokio::test]
async fn private_discovery_and_tool_list_share_the_configured_ttl() {
    let mcp = server_builder()
        .instructions("Query and update the demo people directory.")
        .cache_scope(gqlift_mcp::CacheScope::Private)
        .cache_ttl(std::time::Duration::from_secs(30))
        .build();
    let api = Api {
        directory: Directory::demo(),
    };
    let context = ResolverContext::new(
        Request { tenant: "demo" },
        Loader::new(api.directory.clone()),
    );
    for method in ["server/discover", "tools/list"] {
        let reply = rpc(
            &mcp,
            &api,
            &context,
            json!({"jsonrpc":"2.0","id":1,"method":method}),
        )
        .await;
        assert_eq!(reply["result"]["cacheScope"], "private");
        assert_eq!(reply["result"]["ttlMs"], 30_000);
    }
}

#[cfg(feature = "mcp-sdk-tests")]
#[tokio::test]
#[ignore = "requires uv and a loopback listener"]
async fn python_sdk() {
    use std::sync::Arc;

    let mcp = Arc::new(build_server());
    let api = Arc::new(Api {
        directory: Directory::demo(),
    });
    let app = axum::Router::new().route(
        "/mcp",
        axum::routing::post(move |request: gqlift_axum::McpRequest| {
            let mcp = mcp.clone();
            let api = api.clone();
            async move {
                let context = ResolverContext::new(
                    Request { tenant: "demo" },
                    Loader::new(api.directory.clone()),
                );
                request.execute(&mcp, &api, &context).await
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let status = tokio::task::spawn_blocking(move || {
        std::process::Command::new("uv")
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/mcp"))
            .args(["run", "--locked", "--script", "client.py", &url])
            .status()
    })
    .await
    .unwrap()
    .expect("start uv for the Python MCP SDK test");
    server.abort();
    assert!(status.success(), "MCP client exited with {status}");
}
