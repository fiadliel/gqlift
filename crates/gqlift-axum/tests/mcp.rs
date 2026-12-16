//! Stateless Streamable HTTP MCP extraction, execution, and error-redaction tests.
#![cfg(feature = "mcp")]

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, State},
    http::{Request, StatusCode, header},
    routing::any,
};
use gqlift::{
    CachePolicy, ResolverContext, ResolverError,
    contract::{
        Documentation, EncodedEndpoint, EndpointInput, Execute, ExecutionError, Field, Operation,
        OperationType, ResponseFields, Type, Variant,
    },
    input::{InputError, InputErrorKind},
    operation::Kind,
    wiring::input::{Expr, Scalar as InputScalar, Type as InputType, Variable},
};
use gqlift_axum::{McpHostPolicy, McpOriginPolicy, McpRequest, McpResponse, RouteOptions};
use gqlift_mcp::{McpServer, Tool};
use serde_json::{Value, json};
use tower::ServiceExt;

#[derive(Default)]
struct TestApi {
    delay: Duration,
    calls: AtomicUsize,
    dropped: AtomicUsize,
}

#[derive(Default)]
struct TestRequest {
    tenant: String,
}

struct GreetOp;
struct GreetData;

static GREET_VARS: [Variable; 1] = [Variable {
    name: "name",
    ty: InputType::Scalar(InputScalar::String),
    default: Expr::Missing,
}];

static GREET_RESULT_FIELDS: [Field; 2] = [
    Field {
        description: Some("Personalized greeting"),
        ..Field::new("greeting", "Greeting.greeting", Type::Scalar("String"))
    },
    Field {
        description: Some("Caller tenant from auth context"),
        ..Field::new("tenant", "Greeting.tenant", Type::Scalar("String"))
    },
];

static GREET_VARIANT: Variant = Variant {
    name: "Greeting",
    fragment: None,
    fields: &GREET_RESULT_FIELDS,
};

static GREET_ROOT_FIELDS: [Field; 1] = [Field::new(
    "greet",
    "Query.greet",
    Type::Object(&GREET_VARIANT),
)];

static GREET_CONTRACT: Operation = Operation {
    name: "Greet",
    description: Some("Greet a caller within their authenticated tenant."),
    kind: Kind::Query,
    request_policy: false,
    variables: &GREET_VARS,
    documentation: Documentation::EMPTY,
    scalars: &[],
    fields: &GREET_ROOT_FIELDS,
};

impl OperationType for GreetOp {
    const CONTRACT: &'static Operation = &GREET_CONTRACT;
    type Inputs<'a> = String;

    fn decode(variables: &(impl EndpointInput + ?Sized)) -> Result<Self::Inputs<'_>, InputError> {
        variables.validate_for(Self::CONTRACT.variables)?;
        match variables.get_at(0, "name")? {
            gqlift::input::Input::Value(gqlift::input::Value::Text(text)) => Ok(text.into_owned()),
            gqlift::input::Input::Missing => Err(InputError::new(InputErrorKind::Required)),
            _ => Err(InputError::new(InputErrorKind::Type)),
        }
    }
}

impl ResponseFields for GreetData {
    type Op = GreetOp;
    const CONTRACT: &'static Operation = &GREET_CONTRACT;

    fn encode_field(
        &self,
        _: &str,
        _: &mut gqlift::wiring::output::Buffer<'_>,
    ) -> Option<Result<(), gqlift::wiring::output::Aborted>> {
        None
    }
}

impl gqlift::execution::Completed<'_> for GreetData {
    fn encode_data(
        &self,
        output: &mut gqlift::wiring::output::Buffer<'_>,
    ) -> Result<(), gqlift::wiring::output::Aborted> {
        output.extend_from_slice(b"null")
    }

    fn take_errors(
        &mut self,
        _: &mut Vec<gqlift::FieldError>,
        _on_error: gqlift::execution::ErrorBehavior,
    ) -> gqlift::wiring::output::CompletionStatus {
        gqlift::wiring::output::CompletionStatus::Complete
    }
}

impl Execute<TestApi> for GreetOp {
    type Request = TestRequest;
    type Loaders = ();
    type Storage = ();
    type Data<'a> = GreetData;

    async fn run_into<'a>(
        api: &'a TestApi,
        context: gqlift::BorrowedResolverContext<'a, Self::Request, Self::Loaders>,
        variables: &'a (impl EndpointInput + ?Sized),
        encoding: gqlift::contract::EndpointEncoding<'a>,
    ) -> Result<EncodedEndpoint, ExecutionError>
    where
        TestApi: 'a,
    {
        let gqlift::contract::EndpointEncoding {
            output, projection, ..
        } = encoding;
        api.calls.fetch_add(1, Ordering::Relaxed);
        let name = Self::decode(variables)?;
        if !api.delay.is_zero() {
            let guard = std::mem::DropGuard::new(&api.dropped, |count| {
                count.fetch_add(1, Ordering::Relaxed);
            });
            tokio::time::sleep(api.delay).await;
            let _ = std::mem::DropGuard::dismiss(guard);
        }
        if name == "forbidden" {
            return Err(ExecutionError::Request {
                source: ResolverError::builder()
                    .message("Access denied")
                    .code("forbidden")
                    .source(std::io::Error::other("secret internal database detail"))
                    .build(),
            });
        }
        let payload = if projection.is_some() {
            json!({
                "greeting": format!("Hello, {name}!"),
                "tenant": context.request.tenant,
            })
        } else {
            json!({
                "greet": {
                    "greeting": format!("Hello, {name}!"),
                    "tenant": context.request.tenant,
                }
            })
        };
        serde_json::to_writer(output, &payload)
            .map_err(|source| ExecutionError::Encoding { source })?;
        Ok(EncodedEndpoint {
            cache_policy: CachePolicy::PrivateOnly,
            vary: gqlift::Vary::new(),
            typename: None,
            is_null: false,
        })
    }

    fn execute<'a>(
        _: &'a TestApi,
        _: gqlift::BorrowedResolverContext<'a, Self::Request, Self::Loaders>,
        _: &'a Self::Inputs<'a>,
        (): &'a mut Self::Storage,
    ) -> impl std::future::Future<Output = gqlift::Response<'a, Self::Data<'a>>> + Send + 'a
    where
        TestApi: 'a,
    {
        std::future::pending()
    }
}

#[derive(Clone)]
struct AppState {
    api: Arc<TestApi>,
    mcp: Arc<McpServer<TestApi, TestRequest, ()>>,
}

async fn mcp_handler(State(state): State<AppState>, request: McpRequest) -> McpResponse {
    let tenant = request
        .parts()
        .headers
        .get("x-test-tenant")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("anonymous")
        .to_owned();
    let context = ResolverContext::new(TestRequest { tenant }, ());
    execute_borrowed(&state.mcp, &*state.api, &context, &request).await
}

// Keep the adapter generic so these calls also check the public bounds for
// request-scoped types that are Sync without being Send or 'static.
async fn execute_borrowed<A: Sync, C: Sync, L: Sync>(
    server: &McpServer<A, C, L>,
    api: &A,
    context: &ResolverContext<C, L>,
    request: &McpRequest,
) -> McpResponse {
    if let Some(budget) = request
        .parts()
        .extensions
        .get::<Arc<gqlift::execution::ExecutionBudget>>()
    {
        request
            .execute(server, api, context.with_budget(budget))
            .await
    } else {
        request.execute(server, api, context).await
    }
}

fn test_server() -> McpServer<TestApi, TestRequest, ()> {
    fn register<A: Sync, O: Execute<A>>(
        server: &mut McpServer<A, O::Request, O::Loaders>,
        tool: Tool<O>,
    ) {
        server.register(tool).unwrap();
    }

    let mut mcp = McpServer::new("test-mcp", "0.1.0")
        .with_instructions("Use greet to say hello.")
        .with_cache_ttl(Duration::from_secs(60));
    register(
        &mut mcp,
        Tool::<GreetOp>::new()
            .name("greet")
            .project("greet")
            .unwrap(),
    );
    register(
        &mut mcp,
        Tool::<GreetOp>::new()
            .name("café")
            .project("greet")
            .unwrap(),
    );
    mcp
}

fn build_app_with_api(delay: Duration, options: RouteOptions) -> (Router, Arc<TestApi>) {
    build_app_with_server(test_server(), delay, options)
}

fn build_app_with_server(
    mcp: McpServer<TestApi, TestRequest, ()>,
    delay: Duration,
    options: RouteOptions,
) -> (Router, Arc<TestApi>) {
    let api = Arc::new(TestApi {
        delay,
        calls: AtomicUsize::new(0),
        dropped: AtomicUsize::new(0),
    });
    let state = AppState {
        api: Arc::clone(&api),
        mcp: Arc::new(mcp),
    };
    let router = Router::new()
        .route("/mcp", any(mcp_handler))
        .layer(Extension(options))
        .layer(DefaultBodyLimit::max(4096))
        .with_state(state);
    (router, api)
}

fn build_app(delay: Duration, options: RouteOptions) -> Router {
    build_app_with_api(delay, options).0
}

fn meta_2026() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

async fn post_mcp(app: Router, body: Value) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header("mcp-protocol-version", "2026-07-28")
        .header("x-test-tenant", "acme");
    if let Some(method) = body.get("method").and_then(Value::as_str) {
        builder = builder.header("mcp-method", method);
        if method == "tools/call"
            && let Some(name) = body
                .get("params")
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
        {
            builder = builder.header("mcp-name", name);
        }
    }
    let request = builder.body(Body::from(body.to_string())).unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, json)
}

#[tokio::test]
async fn visibility_filters_listings_and_blocks_calls_before_input_binding() {
    let mcp = test_server()
        .with_instructions("Say hello.")
        .with_tool_visibility(|request, tool| match request.tenant.as_str() {
            "acme" => tool.name == "café",
            "staff" => true,
            _ => false,
        })
        .with_cache_scope(gqlift_mcp::CacheScope::Public);
    assert_eq!(mcp.tools().count(), 2);
    let context = |tenant: &str| {
        ResolverContext::new(
            TestRequest {
                tenant: tenant.to_owned(),
            },
            (),
        )
    };
    let staff = context("staff");
    let guest = context("guest");
    assert_eq!(mcp.tools_for(&staff.request).count(), 2);
    assert_eq!(mcp.tools_for(&guest.request).count(), 0);

    let api = TestApi::default();
    let args = json!({"name":"Ada"});
    mcp.call_tool("greet", &args, &api, &staff).await.unwrap();
    assert!(matches!(
        mcp.call_tool("greet", &args, &api, &guest).await,
        Err(gqlift_mcp::CallError::UnknownTool { .. })
    ));
    assert_eq!(api.calls.load(Ordering::Relaxed), 1);

    let (app, api) = build_app_with_server(mcp, Duration::ZERO, RouteOptions::default());
    for method in ["server/discover", "tools/list"] {
        let (status, reply) = post_mcp(
            app.clone(),
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":{"_meta":meta_2026()}}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let result = &reply["result"];
        assert_eq!(result["cacheScope"], "private");
        assert_eq!(result["ttlMs"], 60_000);
        if method == "tools/list" {
            let tools = result["tools"].as_array().unwrap();
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0]["name"], "café");
        }
    }

    for name in ["greet", "absent"] {
        let (status, reply) = post_mcp(
            app.clone(),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
                "params":{"_meta":meta_2026(),"name":name,"arguments":{}}}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            reply["error"],
            json!({"code":-32602,"message":format!("Unknown tool: {name}")})
        );
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn lifecycle_tools_list_and_call_work_over_axum() {
    let app = build_app(Duration::ZERO, RouteOptions::default());

    let (status, discover) = post_mcp(
        app.clone(),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "server/discover",
            "params": { "_meta": meta_2026() }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(discover["result"]["resultType"], "complete");
    assert_eq!(
        discover["result"]["supportedVersions"],
        json!(["2026-07-28"])
    );
    assert_eq!(
        discover["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "test-mcp"
    );
    assert_eq!(
        discover["result"]["instructions"],
        "Use greet to say hello."
    );
    assert_eq!(discover["result"]["cacheScope"], "public");
    assert_eq!(discover["result"]["ttlMs"], 60_000);

    let (status, notif) = post_mcp(
        app.clone(),
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled" }),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(notif.is_null());

    let (status, list) = post_mcp(
        app.clone(),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": { "_meta": meta_2026() }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["result"]["resultType"], "complete");
    assert_eq!(list["result"]["cacheScope"], "public");
    assert_eq!(list["result"]["ttlMs"], 60_000);
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    let greet = tools.iter().find(|t| t["name"] == "greet").unwrap();
    assert_eq!(greet["annotations"]["readOnlyHint"], true);
    assert_eq!(greet["inputSchema"]["required"], json!(["name"]));
    assert_eq!(greet["outputSchema"]["type"], "object");

    let (status, call) = post_mcp(
        app.clone(),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "greet",
                "arguments": { "name": "Ada" },
                "_meta": meta_2026()
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(call["result"]["resultType"], "complete");
    assert_eq!(
        call["result"]["structuredContent"],
        json!({ "greeting": "Hello, Ada!", "tenant": "acme" })
    );
    assert!(call["result"].get("isError").is_none());
}

#[tokio::test]
async fn decodes_base64_mcp_name_and_ignores_unrelated_param_headers() {
    let app = build_app(Duration::ZERO, RouteOptions::default());

    // Non-ASCII tool name (`café`) with RFC 4648 base64 sentinel in `Mcp-Name`
    let encoded_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "tools/call")
                .header("mcp-name", "=?base64?Y2Fmw6k=?=")
                .header("mcp-param-unrelated", "ignored")
                .header("x-test-tenant", "acme")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 4,
                        "method": "tools/call",
                        "params": {
                            "name": "café",
                            "arguments": { "name": "Ada" },
                            "_meta": meta_2026()
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(encoded_resp.status(), StatusCode::OK);
    let encoded_body: Value = serde_json::from_slice(
        &to_bytes(encoded_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        encoded_body["result"]["structuredContent"]["greeting"],
        "Hello, Ada!"
    );
}

#[tokio::test]
async fn errors_are_sanitized_and_http_guards_apply() {
    let app = build_app(Duration::ZERO, RouteOptions::default());

    // Strict input error -> tool-level isError: true
    let (status, bad_input) = post_mcp(
        app.clone(),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "greet", "arguments": { "extra": 1 }, "_meta": meta_2026() }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bad_input["result"]["isError"], true);

    // Request error -> public message/code kept, private source redacted
    let (status, denied) = post_mcp(
        app.clone(),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "greet", "arguments": { "name": "forbidden" }, "_meta": meta_2026() }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(denied["result"]["isError"], true);
    let text = denied["result"]["content"][0]["text"].as_str().unwrap();
    let diagnostic: Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        diagnostic,
        json!({"error":"request_rejected", "errors":[
            {"message":"Access denied", "extensions":{"code":"forbidden"}}
        ]})
    );
    assert!(!text.contains("secret internal database detail"));

    // Unknown tool -> HTTP 200 + JSON-RPC -32602 (in-protocol error so the model can self-correct)
    let (status, unknown) = post_mcp(
        app.clone(),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "does_not_exist", "arguments": {}, "_meta": meta_2026() }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unknown["error"]["code"], -32602);

    // Unknown RPC method -> HTTP 404 + JSON-RPC -32601
    let (status, missing_method) = post_mcp(
        app.clone(),
        json!({
            "jsonrpc": "2.0",
            "id": 30,
            "method": "unknown/method",
            "params": { "_meta": meta_2026() }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing_method["error"]["code"], -32601);

    // GET rejected with 405 + Allow: POST
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/mcp")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers().get(header::ALLOW).unwrap(), "POST");

    // Missing Content-Type -> 415
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("mcp-protocol-version", "2026-07-28")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn caller_budget_overrides_route_limits_for_the_entire_tool_reply() {
    use gqlift::execution::{ExecutionBudget, ExecutionLimits};
    let limits = |bytes| ExecutionLimits::builder().max_response_bytes(bytes).build();
    for (route, caller) in [(1, 4096), (4096, 64)] {
        let budget = Arc::new(ExecutionBudget::new(limits(caller)));
        let app = build_app(
            Duration::ZERO,
            RouteOptions::builder().limits(limits(route)).build(),
        )
        .layer(Extension(Arc::clone(&budget)));
        let (status, reply) = post_mcp(
            app,
            json!({
                "jsonrpc": "2.0", "id": "request-1", "method": "tools/call",
                "params": { "name": "greet", "arguments": { "name": "Ada" }, "_meta": meta_2026() }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reply["id"], "request-1");
        if caller == 64 {
            assert_eq!(reply["result"]["isError"], true);
            let error: Value =
                serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap())
                    .unwrap();
            assert_eq!(
                error["errors"][0]["extensions"]["resource"],
                "response_bytes"
            );
            assert!(budget.stats().stopped);
        } else {
            let output = &reply["result"]["structuredContent"];
            assert_eq!(output["greeting"], "Hello, Ada!");
            assert!(output.to_string().len() <= 64);
            assert_eq!(budget.stats().response_bytes, reply.to_string().len());
        }
    }
}

#[tokio::test]
async fn tool_failures_obey_the_response_budget() {
    let limits = gqlift::execution::ExecutionLimits::builder()
        .max_response_bytes(64)
        .build();
    let app = build_app(
        Duration::ZERO,
        RouteOptions::builder().limits(limits).build(),
    );
    let (status, reply) = post_mcp(app, json!({
        "jsonrpc": "2.0",
        "id": "request-1",
        "method": "tools/call",
        "params": { "name": "greet", "arguments": { "name": "forbidden" }, "_meta": meta_2026() }
    })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply["id"], "request-1");
    assert_eq!(reply["result"]["isError"], true);
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let error: Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        error["errors"][0]["extensions"]["resource"],
        "response_bytes"
    );
    assert!(!text.contains("Access denied"));
    assert!(!text.contains("secret internal database detail"));
}

#[tokio::test]
async fn timeout_preserves_request_correlation_id() {
    // RouteOptions::timeout -> 504 with preserved request correlation ID
    let (slow_app, api) = build_app_with_api(
        Duration::from_millis(100),
        RouteOptions::builder()
            .timeout(Duration::from_millis(15))
            .build(),
    );
    let (status, timed_out) = post_mcp(
        slow_app.clone(),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "greet", "arguments": { "name": "Ada" }, "_meta": meta_2026() }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(timed_out["id"], 4);
    assert_eq!(timed_out["error"]["code"], -32603);

    let (status, timed_out_str) = post_mcp(
        slow_app,
        json!({
            "jsonrpc": "2.0",
            "id": "req-timeout",
            "method": "tools/call",
            "params": { "name": "greet", "arguments": { "name": "Ada" }, "_meta": meta_2026() }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(timed_out_str["id"], "req-timeout");
    assert_eq!(api.calls.load(Ordering::Relaxed), 2);
    assert_eq!(api.dropped.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn validates_protocol_version_meta_and_sep2243_headers() {
    let (app, api) = build_app_with_api(Duration::ZERO, RouteOptions::default());

    // Unsupported MCP-Protocol-Version header -> HTTP 400 with -32022 + data.requested/supported.
    let bad_hdr = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .header("mcp-protocol-version", "2025-11-25")
                .header("mcp-method", "tools/call")
                .header("mcp-name", "greet")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": { "name": "greet", "arguments": { "name": "Ada" }, "_meta": meta_2026() }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_hdr.status(), StatusCode::BAD_REQUEST);
    let bad_hdr_body: Value =
        serde_json::from_slice(&to_bytes(bad_hdr.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(bad_hdr_body["error"]["code"], -32022);
    assert_eq!(bad_hdr_body["error"]["data"]["requested"], "2025-11-25");
    assert_eq!(
        bad_hdr_body["error"]["data"]["supported"],
        json!(["2026-07-28"])
    );

    // Missing MCP-Protocol-Version header (even on server/discover) -> HTTP 400 + -32020.
    let missing_hdr = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .header("mcp-method", "server/discover")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 8,
                        "method": "server/discover",
                        "params": { "_meta": meta_2026() }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_hdr.status(), StatusCode::BAD_REQUEST);
    let missing_hdr_body: Value =
        serde_json::from_slice(&to_bytes(missing_hdr.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(missing_hdr_body["error"]["code"], -32020);

    // Pre-2026 `initialize` (sent WITHOUT `MCP-Protocol-Version`) gets HTTP 400 + -32022.
    let legacy = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":9,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(legacy.status(), StatusCode::BAD_REQUEST);
    let legacy_body: Value =
        serde_json::from_slice(&to_bytes(legacy.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(legacy_body["error"]["code"], -32022);
    assert_eq!(legacy_body["error"]["data"]["requested"], "2025-11-25");
    assert_eq!(
        legacy_body["error"]["data"]["supported"],
        json!(["2026-07-28"])
    );
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn requires_meta_and_sep2243_routing_headers() {
    let (app, api) = build_app_with_api(Duration::ZERO, RouteOptions::default());

    // Missing `_meta` or missing `clientCapabilities` -> HTTP 400 + -32602 before execution.
    for bad_params in [
        json!({ "name": "greet", "arguments": { "name": "Ada" } }),
        json!({ "name": "greet", "arguments": { "name": "Ada" }, "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28" } }),
    ] {
        let (status, resp) = post_mcp(
            app.clone(),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": bad_params }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(resp["error"]["code"], -32602);
    }

    // Missing or mismatched SEP-2243 routing headers (including on notifications) -> 400 + -32020.
    let call_body = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "greet", "arguments": { "name": "Ada" }, "_meta": meta_2026() }
    })
    .to_string();
    for req in [
        // Missing Mcp-Method
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-name", "greet")
            .body(Body::from(call_body.clone()))
            .unwrap(),
        // Missing Mcp-Name on tools/call
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/call")
            .body(Body::from(call_body.clone()))
            .unwrap(),
        // Mismatched Mcp-Name
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/call")
            .header("mcp-name", "wrong")
            .body(Body::from(call_body))
            .unwrap(),
        // A notification has no named call, even if its method is tools/call.
        Request::post("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/call")
            .header("mcp-name", "greet")
            .body(Body::from(r#"{"jsonrpc":"2.0","method":"tools/call"}"#))
            .unwrap(),
        // Mismatched Mcp-Method on a notification
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "ping")
            .body(Body::from(
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#,
            ))
            .unwrap(),
    ] {
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let body: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(body["error"]["code"], -32020);
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn raw_calls_preserve_duplicate_keys_and_error_precedence() {
    let (app, api) = build_app_with_api(Duration::ZERO, RouteOptions::default());
    let send = |body: String| {
        let request = Request::post("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/call")
            .header("mcp-name", "greet")
            .header("x-test-tenant", "acme")
            .body(Body::from(body))
            .unwrap();
        app.clone().oneshot(request)
    };
    let meta = meta_2026();
    let params = format!(r#"{{"name":"greet","arguments":{{"name":"Ada"}},"_meta":{meta}}}"#);
    let prefix = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":"#;
    // Exercise duplicate params independently of duplicate envelope fields.
    for body in [
        format!(
            r#"{{"id":null,"method":"ping","params":[],"jsonrpc":"2.0","i\u0064":7,"method":"tools/call","params":{params}}}"#
        ),
        format!(
            r#"{prefix}{{"name":null,"name":"greet","_meta":[],"_meta":{meta},"arguments":false,"argumen\u0074s":{{"name":"Ada"}}}}}}"#
        ),
    ] {
        let response = send(body).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["id"], 7);
        assert_eq!(
            reply["result"]["structuredContent"]["greeting"],
            "Hello, Ada!"
        );
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 2);

    let bad = StatusCode::BAD_REQUEST;
    for (body, status, code, id) in [
        (
            format!(r#"["2.0",7,"tools/call",{params}]"#),
            bad,
            -32600,
            Value::Null,
        ),
        (
            format!(r#"{prefix}[{meta},null,"greet",{{"name":"Ada"}}]}}"#),
            bad,
            -32602,
            json!(7),
        ),
        (
            format!(r#"{prefix}{{"name":"greet","arguments":[],"_meta":{meta}}}}}"#),
            StatusCode::OK,
            -32602,
            json!(7),
        ),
        (
            format!(r#"{prefix}{{"name":"greet","arguments":null,"_meta":{meta}}}}}"#),
            StatusCode::OK,
            -32602,
            json!(7),
        ),
        (
            format!(r#"{prefix}{{"name":"wrong","arguments":[],"_meta":{meta}}}}}"#),
            bad,
            -32020,
            json!(7),
        ),
        (
            format!(r#"{prefix}{{"unused":"\uD800"}},"params":{params}}}"#),
            bad,
            -32700,
            Value::Null,
        ),
        (
            format!(r#"{prefix}{params},"unused":"\uDC00"}}"#),
            bad,
            -32700,
            Value::Null,
        ),
    ] {
        let response = send(body).await.unwrap();
        assert_eq!(response.status(), status);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["id"], id);
        assert_eq!(reply["error"]["code"], code);
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn client_responses_require_a_version_and_have_no_routing_fields() {
    let (app, api) = build_app_with_api(Duration::ZERO, RouteOptions::default());
    let version = "mcp-protocol-version";
    for (headers, code) in [
        (vec![], -32020),
        (vec![(version, "2025-11-25")], -32022),
        (
            vec![(version, "2026-07-28"), ("mcp-method", "ping")],
            -32020,
        ),
        (vec![(version, "2026-07-28"), ("mcp-name", "greet")], -32020),
    ] {
        let mut request = Request::post("/mcp").header(header::CONTENT_TYPE, "application/json");
        for (key, value) in headers {
            request = request.header(key, value);
        }
        let request = request
            .body(Body::from(r#"{"jsonrpc":"2.0","id":7,"result":{}}"#))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["code"], code);
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn rejects_invalid_ids_and_junk_envelopes() {
    let (app, api) = build_app_with_api(Duration::ZERO, RouteOptions::default());

    // Notifications (jsonrpc 2.0 + string method, no id) and client JSON-RPC responses
    // (including error responses with `"id": null`) return 202 Accepted with no body.
    for accepted_body in [
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled" }),
        json!({ "jsonrpc": "2.0", "id": 7, "result": {} }),
        json!({ "jsonrpc": "2.0", "id": "c-1", "error": { "code": -1, "message": "client err" } }),
        json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse err" } }),
    ] {
        let (status, body) = post_mcp(app.clone(), accepted_body).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(body.is_null());
    }

    // Junk objects without id/method or jsonrpc 2.0 are rejected with 400 + -32600.
    for junk in [
        json!({}),
        json!({ "foo": 1 }),
        json!({ "jsonrpc": "2.0", "foo": 1 }),
    ] {
        let (status, resp) = post_mcp(app.clone(), junk).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(resp["id"], Value::Null);
        assert_eq!(resp["error"]["code"], -32600);
    }

    // Invalid IDs (including explicit null, bool, float, array, object) are rejected
    // before execution with 400 + -32600, never treated as notifications or dispatched.
    for bad_id in [json!(null), json!(true), json!(1.5), json!([]), json!({})] {
        let (status, resp) = post_mcp(
            app.clone(),
            json!({
                "jsonrpc": "2.0",
                "id": bad_id,
                "method": "tools/call",
                "params": { "name": "greet", "arguments": { "name": "Ada" } }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(resp["id"], Value::Null);
        assert_eq!(resp["error"]["code"], -32600);
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn enforces_origin_and_host_policies() {
    let app = build_app(Duration::ZERO, RouteOptions::default());

    // Default McpOriginPolicy::DenyAll rejects any Origin header with 403 Forbidden.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, "https://evil.example")
                .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // Explicit AllowList normalizes default ports (RFC 6454), supports `:*`
    // port wildcards, and supports `"null"` origins.
    let allowed_app = build_app(
        Duration::ZERO,
        RouteOptions::builder()
            .mcp_origins(McpOriginPolicy::AllowList(vec![
                "https://app.example.com".into(),
                "http://localhost:*".into(),
                "null".into(),
            ]))
            .mcp_hosts(McpHostPolicy::LoopbackOnly)
            .build(),
    );
    for (origin, host, expected) in [
        (
            "HTTPS://APP.EXAMPLE.COM:443",
            "localhost:3000",
            StatusCode::OK,
        ),
        ("http://localhost:5173", "127.0.0.1:8080", StatusCode::OK),
        ("null", "[::1]:3000", StatusCode::OK),
        (
            "https://other.example.com",
            "localhost:3000",
            StatusCode::FORBIDDEN,
        ),
        (
            "https://app.example.com",
            "evil.example",
            StatusCode::FORBIDDEN,
        ),
    ] {
        let resp = allowed_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("mcp-protocol-version", "2026-07-28")
                    .header("mcp-method", "ping")
                    .header(header::ORIGIN, origin)
                    .header(header::HOST, host)
                    .body(Body::from(
                        json!({
                            "jsonrpc": "2.0",
                            "id": 1,
                            "method": "ping",
                            "params": { "_meta": meta_2026() }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), expected, "origin={origin}, host={host}");
    }
}
