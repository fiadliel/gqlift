//! Real-socket protocol, multiplexing, resource, and cancellation checks.

use std::{
    num::NonZeroUsize,
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{Router, extract::State, response::Response, routing::any};
use futures_util::{SinkExt, StreamExt};
use gqlift::{
    input::VariableValues,
    operation::{self, ExecutionResult, ExecutionStatus, Registered},
    schema::Executable,
};
use gqlift_axum::{GraphqlWebSocket, RouteOptions, WebSocketOptions};
use gqlift_server::{Resolver, ws::Close};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        protocol::{CloseFrame, frame::coding::CloseCode},
    },
};

#[derive(Clone, Copy)]
enum Saved {
    Read,
    Write,
    Watch,
}
impl Registered for Saved {
    const ALL: &'static [Self] = &[Self::Read, Self::Write, Self::Watch];
    fn name(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::Write => "Write",
            Self::Watch => "Watch",
        }
    }
    fn document_id(self) -> &'static str {
        self.name()
    }
    fn document(self) -> &'static str {
        match self {
            Self::Read => "query Read { value }",
            Self::Write => "mutation Write { value }",
            Self::Watch => "subscription Watch { value }",
        }
    }
    fn kind(self) -> operation::Kind {
        match self {
            Self::Read => operation::Kind::Query,
            Self::Write => operation::Kind::Mutation,
            Self::Watch => operation::Kind::Subscription,
        }
    }
}

struct Schema;
impl gqlift::schema::Definition for Schema {
    type Operation = Saved;
}
#[derive(Default)]
struct Api {
    live: AtomicUsize,
    resources: AtomicUsize,
    produced: AtomicUsize,
    observed_behavior: AtomicUsize,
    observed_byte_limit: AtomicUsize,
}

impl Executable<Api> for Schema {
    type Request = String;
    type Loaders = ();
    async fn run_registered_into(
        _: Saved,
        api: &Api,
        context: gqlift::BorrowedResolverContext<'_, String, ()>,
        variables: &(impl VariableValues + ?Sized),
        output: &mut Vec<u8>,
    ) -> Result<ExecutionResult, operation::Error> {
        api.observed_byte_limit.store(
            context.options.budget.map_or(
                usize::MAX,
                gqlift::execution::ExecutionBudget::max_response_bytes,
            ),
            Ordering::SeqCst,
        );
        api.observed_behavior.store(
            usize::from(context.options.on_error == gqlift::execution::ErrorBehavior::Null),
            Ordering::SeqCst,
        );
        if matches!(
            variables.get("pending"),
            Ok(gqlift::input::Input::Value(gqlift::input::Value::Boolean(
                true
            )))
        ) {
            api.live.fetch_add(1, Ordering::SeqCst);
            let _guard = std::mem::DropGuard::new(&api.live, |live| {
                live.fetch_sub(1, Ordering::SeqCst);
            });
            std::future::pending::<()>().await;
        }
        let body = if matches!(
            variables.get("partial"),
            Ok(gqlift::input::Input::Value(gqlift::input::Value::Boolean(
                true
            )))
        ) {
            json!({"data":{"value":null},"errors":[{"message":"field failure"}]})
        } else {
            json!({"data":{"value":context.request}})
        };
        serde_json::to_writer(output, &body).unwrap();
        Ok(ExecutionResult {
            status: ExecutionStatus::Success,
            cache_policy: gqlift::CachePolicy::NoStore,
            vary: gqlift::Vary::new(),
        })
    }
}
impl gqlift::subscription::Executable<Api> for Schema {
    async fn execute_subscription_with_options<F, Fut, SendResponse, SendFut>(
        _: Saved,
        api: &Api,
        variables: &(impl VariableValues + ?Sized),
        options: gqlift::subscription::Options,
        mut resources: F,
        mut send: SendResponse,
    ) -> Result<(), gqlift::subscription::Error>
    where
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = gqlift::Result<(String, ())>> + Send,
        SendResponse: FnMut(gqlift::subscription::EncodedResponse) -> SendFut + Send,
        SendFut: Future<Output = ControlFlow<()>> + Send,
    {
        api.observed_byte_limit.store(
            options
                .limits
                .map_or(usize::MAX, |limits| limits.max_response_bytes),
            Ordering::SeqCst,
        );
        api.observed_behavior.store(
            usize::from(options.on_error == gqlift::execution::ErrorBehavior::Null),
            Ordering::SeqCst,
        );
        api.live.fetch_add(1, Ordering::SeqCst);
        let _guard = std::mem::DropGuard::new(&api.live, |live| {
            live.fetch_sub(1, Ordering::SeqCst);
        });
        resources()
            .await
            .map_err(|source| gqlift::subscription::Error::Context { source })?;
        let (request, ()) = resources()
            .await
            .map_err(|source| gqlift::subscription::Error::Context { source })?;
        if matches!(
            variables.get("flood"),
            Ok(gqlift::input::Input::Value(gqlift::input::Value::Boolean(
                true
            )))
        ) {
            let body =
                serde_json::to_vec(&json!({"data":{"value":"x".repeat(1024 * 1024)}})).unwrap();
            for _ in 0..128 {
                api.produced.fetch_add(1, Ordering::SeqCst);
                if send(gqlift::subscription::EncodedResponse {
                    body: body.clone(),
                    status: ExecutionStatus::Success,
                })
                .await
                .is_break()
                {
                    return Ok(());
                }
            }
            std::future::pending::<()>().await;
        }
        if send(gqlift::subscription::EncodedResponse {
            body: serde_json::to_vec(&json!({"data":{"value":request}})).unwrap(),
            status: ExecutionStatus::Success,
        })
        .await
        .is_continue()
        {
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

#[derive(Clone)]
struct App {
    resolver: Arc<Resolver<Schema>>,
    api: Arc<Api>,
    options: WebSocketOptions,
    shutdown: tokio::sync::watch::Sender<bool>,
}

async fn handler(State(app): State<App>, request: GraphqlWebSocket) -> Response {
    let mut shutdown = app.shutdown.subscribe();
    let api = app.api.clone();
    request
        .with_options(app.options)
        .with_shutdown(async move {
            let _ = shutdown.wait_for(|value| *value).await;
        })
        .execute(
            app.resolver,
            app.api,
            |parameters| async move {
                match parameters
                    .and_then(|parameters| {
                        parameters
                            .get("token")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .as_deref()
                {
                    Some("valid") => Ok("identity".to_owned()),
                    Some("pending") => std::future::pending().await,
                    _ => Err(Close::FORBIDDEN),
                }
            },
            move |identity, operation| {
                api.resources.fetch_add(1, Ordering::SeqCst);
                std::future::ready(if operation.id == "reject" {
                    Err(gqlift::ResolverError::builder()
                        .message("Permission expired")
                        .code("expired")
                        .source(std::io::Error::other("private backend cause"))
                        .build())
                } else {
                    Ok((identity, ()))
                })
            },
        )
}

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;
struct Server {
    url: String,
    app: App,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn server(options: WebSocketOptions) -> Server {
    server_with_route(options, RouteOptions::default()).await
}

async fn server_with_route(options: WebSocketOptions, route: RouteOptions) -> Server {
    server_with_resolver(options, route, Resolver::builder().build().unwrap()).await
}

async fn server_with_resolver(
    options: WebSocketOptions,
    route: RouteOptions,
    resolver: Resolver<Schema>,
) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/graphql/ws", listener.local_addr().unwrap());
    let app = App {
        resolver: Arc::new(resolver),
        api: Arc::new(Api::default()),
        options,
        shutdown: tokio::sync::watch::channel(false).0,
    };
    let router = Router::new()
        .route("/graphql/ws", any(handler))
        .layer(axum::Extension(route))
        .with_state(app.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Server { url, app, task }
}

async fn connect(server: &Server) -> Client {
    let mut request = server.url.clone().into_client_request().unwrap();
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        "graphql-transport-ws".parse().unwrap(),
    );
    let (client, response) = connect_async(request).await.unwrap();
    assert_eq!(
        response.headers()["Sec-WebSocket-Protocol"],
        "graphql-transport-ws"
    );
    client
}
async fn send(client: &mut Client, value: Value) {
    client
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}
async fn receive(client: &mut Client) -> Message {
    tokio::time::timeout(Duration::from_secs(3), client.next())
        .await
        .expect("socket response deadline")
        .unwrap()
        .unwrap()
}
async fn json(client: &mut Client) -> Value {
    let Message::Text(text) = receive(client).await else {
        panic!("expected text");
    };
    serde_json::from_str(&text).unwrap()
}
async fn close_code(client: &mut Client) -> u16 {
    let Message::Close(Some(close)) = receive(client).await else {
        panic!("expected close");
    };
    close.code.into()
}
async fn initialize(client: &mut Client) {
    send(
        client,
        json!({"type":"connection_init","payload":{"token":"valid"}}),
    )
    .await;
    assert_eq!(json(client).await, json!({"type":"connection_ack"}));
}
async fn subscribe(client: &mut Client, id: &str, saved: Saved) {
    send(
        client,
        json!({"type":"subscribe","id":id,"payload":{"query":saved.document()}}),
    )
    .await;
}
async fn wait_live(api: &Api, expected: usize) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while api.live.load(Ordering::SeqCst) != expected {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("operation cancellation");
}

#[tokio::test]
async fn websocket_origins_are_checked_before_upgrade() {
    let options = WebSocketOptions::builder()
        .origins(gqlift_axum::OriginPolicy::AllowList(vec![
            "https://app.test".into(),
        ]))
        .build();
    let server = server(options).await;
    for (origin, allowed) in [
        ("https://app.test:443", true),
        ("https://other.test", false),
    ] {
        let mut request = server.url.clone().into_client_request().unwrap();
        request.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            "graphql-transport-ws".parse().unwrap(),
        );
        request
            .headers_mut()
            .insert("Origin", origin.parse().unwrap());
        match connect_async(request).await {
            Ok(_) => assert!(allowed),
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                assert!(!allowed);
                assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
            }
            Err(error) => panic!("{error}"),
        }
    }
    drop(connect(&server).await);
}

#[tokio::test]
async fn replies_to_peer_close_before_initialization_and_during_operations() {
    let server = server(WebSocketOptions::default()).await;
    for initialized in [false, true] {
        for frame in [
            Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "done".into(),
            }),
            None,
        ] {
            let mut client = connect(&server).await;
            if initialized {
                initialize(&mut client).await;
                subscribe(&mut client, "watch", Saved::Watch).await;
                assert_eq!(json(&mut client).await["type"], "next");
            }
            client.close(frame.clone()).await.unwrap();
            assert_eq!(receive(&mut client).await, Message::Close(frame));
            wait_live(&server.app.api, 0).await;
        }
    }
}

#[tokio::test]
async fn lazy_client_can_close_cleanly_and_reconnect_after_each_operation() {
    let server = server(WebSocketOptions::default()).await;
    for _ in 0..2 {
        let mut client = connect(&server).await;
        initialize(&mut client).await;
        subscribe(&mut client, "query", Saved::Read).await;
        assert_eq!(json(&mut client).await["type"], "next");
        assert_eq!(json(&mut client).await["type"], "complete");
        client
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "".into(),
            }))
            .await
            .unwrap();
        assert_eq!(close_code(&mut client).await, 1000);
    }
}

#[tokio::test]
async fn execution_options_reach_queries_mutations_and_subscriptions() {
    let limits = gqlift::execution::ExecutionLimits::builder()
        .max_response_bytes(512)
        .build();
    let server = server_with_route(
        WebSocketOptions::default(),
        RouteOptions::builder().limits(limits).build(),
    )
    .await;
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    for saved in [Saved::Read, Saved::Write, Saved::Watch] {
        for on_error in [Some("NULL"), Some("PROPAGATE"), None] {
            let mut payload = json!({"query": saved.document()});
            if let Some(on_error) = on_error {
                payload["onError"] = json!(on_error);
            }
            send(
                &mut client,
                json!({"type": "subscribe", "id": "mode", "payload": payload}),
            )
            .await;
            assert_eq!(json(&mut client).await["type"], "next");
            assert_eq!(
                server.app.api.observed_byte_limit.swap(0, Ordering::SeqCst),
                limits.max_response_bytes
            );
            assert_eq!(
                server.app.api.observed_behavior.load(Ordering::SeqCst),
                usize::from(on_error == Some("NULL"))
            );
            if matches!(saved, Saved::Watch) {
                send(&mut client, json!({"type": "complete", "id": "mode"})).await;
                wait_live(&server.app.api, 0).await;
            } else {
                assert_eq!(json(&mut client).await["type"], "complete");
            }
        }
    }
}

#[tokio::test]
async fn multiplexes_queries_mutations_and_subscriptions_and_cancels_by_id() {
    let server = server(WebSocketOptions::default()).await;
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    subscribe(&mut client, "watch", Saved::Watch).await;
    assert_eq!(
        json(&mut client).await,
        json!({"type":"next","id":"watch","payload":{"data":{"value":"identity"}}})
    );
    assert_eq!(server.app.api.resources.load(Ordering::SeqCst), 2);
    for saved in [Saved::Read, Saved::Write] {
        subscribe(&mut client, "single", saved).await;
        assert_eq!(json(&mut client).await["type"], "next");
        assert_eq!(
            json(&mut client).await,
            json!({"type":"complete","id":"single"})
        );
    }
    send(&mut client, json!({"type":"ping","payload":{"nonce":7}})).await;
    assert_eq!(
        json(&mut client).await,
        json!({"type":"pong","payload":{"nonce":7}})
    );
    send(&mut client, json!({"type":"complete","id":"unknown"})).await;
    send(&mut client, json!({"type":"complete","id":"watch"})).await;
    wait_live(&server.app.api, 0).await;
    subscribe(&mut client, "watch", Saved::Watch).await;
    assert_eq!(json(&mut client).await["id"], "watch");
    client.close(None).await.unwrap();
    wait_live(&server.app.api, 0).await;
}

#[tokio::test]
async fn rejects_unauthorized_duplicate_and_invalid_messages_with_protocol_codes() {
    let server = server(WebSocketOptions::default()).await;
    let mut client = connect(&server).await;
    subscribe(&mut client, "a", Saved::Read).await;
    assert_eq!(close_code(&mut client).await, 4401);
    assert_eq!(server.app.api.resources.load(Ordering::SeqCst), 0);
    for (message, expected) in [
        (json!({"type":"connection_init"}), 4429),
        (json!({"type":"bogus"}), 4400),
        (
            json!({"type":"subscribe","id":"a","payload":{"query":17}}),
            4400,
        ),
    ] {
        let mut client = connect(&server).await;
        initialize(&mut client).await;
        send(&mut client, message).await;
        assert_eq!(close_code(&mut client).await, expected);
    }
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    subscribe(&mut client, "a", Saved::Watch).await;
    json(&mut client).await;
    subscribe(&mut client, "a", Saved::Read).await;
    assert_eq!(close_code(&mut client).await, 4409);
    wait_live(&server.app.api, 0).await;
}

#[tokio::test]
async fn trusted_websocket_accepts_ids_and_rejects_text() {
    let server = server_with_route(
        WebSocketOptions::default(),
        RouteOptions::builder()
            .document_policy(gqlift_axum::DocumentPolicy::TrustedOnly)
            .build(),
    )
    .await;
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    send(
        &mut client,
        json!({"type":"subscribe","id":"read","payload":{"documentId":Saved::Read.document_id()}}),
    )
    .await;
    assert_eq!(json(&mut client).await["type"], "next");
    assert_eq!(json(&mut client).await["type"], "complete");
    subscribe(&mut client, "text", Saved::Read).await;
    assert_eq!(close_code(&mut client).await, 4400);
}

#[tokio::test]
async fn operation_selection_restricts_websocket_documents() {
    let resolver = Resolver::<Schema>::builder()
        .registered_operations([Saved::Read])
        .build()
        .unwrap();
    let server = server_with_resolver(
        WebSocketOptions::default(),
        RouteOptions::default(),
        resolver,
    )
    .await;
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    for saved in [Saved::Write, Saved::Watch] {
        subscribe(&mut client, saved.name(), saved).await;
        let error = json(&mut client).await;
        assert_eq!(error["type"], "error");
        assert_eq!(
            error["payload"][0]["extensions"]["code"],
            "documents_disabled"
        );
    }
    assert_eq!(server.app.api.resources.load(Ordering::SeqCst), 0);
    subscribe(&mut client, "read", Saved::Read).await;
    assert_eq!(json(&mut client).await["type"], "next");
    assert_eq!(json(&mut client).await["type"], "complete");
}

#[tokio::test]
async fn isolates_operation_errors_and_preserves_field_error_results() {
    let server = server(WebSocketOptions::default()).await;
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    send(
        &mut client,
        json!({"type":"subscribe","id":"bad","payload":{"query":"query Unknown { value }"}}),
    )
    .await;
    let error = json(&mut client).await;
    assert_eq!(error["type"], "error");
    assert!(error["payload"].is_array());
    subscribe(&mut client, "reject", Saved::Watch).await;
    let error = json(&mut client).await;
    assert_eq!(error["type"], "error");
    assert_eq!(error["payload"][0]["extensions"]["code"], "expired");
    assert!(!error.to_string().contains("private backend"));
    send(&mut client, json!({"type":"subscribe","id":"partial","payload":{"query":Saved::Read.document(),"variables":{"partial":true}}})).await;
    let result = json(&mut client).await;
    assert_eq!(result["type"], "next");
    assert_eq!(result["payload"]["errors"][0]["message"], "field failure");
    assert_eq!(json(&mut client).await["type"], "complete");
}

#[tokio::test]
async fn pending_work_does_not_block_reads_and_cancelled_ids_can_be_reused() {
    let server = server(WebSocketOptions::default()).await;
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    send(&mut client, json!({"type":"subscribe","id":"a","payload":{"query":Saved::Read.document(),"variables":{"pending":true}}})).await;
    wait_live(&server.app.api, 1).await;
    send(&mut client, json!({"type":"ping"})).await;
    assert_eq!(json(&mut client).await["type"], "pong");
    send(&mut client, json!({"type":"complete","id":"a"})).await;
    subscribe(&mut client, "a", Saved::Read).await;
    assert_eq!(json(&mut client).await["type"], "next");
    assert_eq!(json(&mut client).await["type"], "complete");
    wait_live(&server.app.api, 0).await;
}

#[tokio::test]
async fn bounds_initialization_authentication_concurrency_and_shutdown() {
    let server = server(
        WebSocketOptions::builder()
            .init_timeout(Duration::from_millis(50))
            .max_operations(NonZeroUsize::new(1).unwrap())
            .build(),
    )
    .await;
    let mut client = connect(&server).await;
    assert_eq!(close_code(&mut client).await, 4408);
    let mut client = connect(&server).await;
    send(
        &mut client,
        json!({"type":"connection_init","payload":{"token":"pending"}}),
    )
    .await;
    assert_eq!(close_code(&mut client).await, 4408);
    let mut client = connect(&server).await;
    send(
        &mut client,
        json!({"type":"connection_init","payload":{"token":"bad"}}),
    )
    .await;
    assert_eq!(close_code(&mut client).await, 4403);
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    subscribe(&mut client, "a", Saved::Watch).await;
    json(&mut client).await;
    subscribe(&mut client, "b", Saved::Read).await;
    assert_eq!(close_code(&mut client).await, 1013);
    wait_live(&server.app.api, 0).await;
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    subscribe(&mut client, "a", Saved::Watch).await;
    json(&mut client).await;
    server.app.shutdown.send_replace(true);
    assert_eq!(close_code(&mut client).await, 1001);
    wait_live(&server.app.api, 0).await;
}

#[tokio::test]
async fn probes_liveness_and_closes_peers_that_do_not_pong() {
    let server = server(
        WebSocketOptions::builder()
            .heartbeat(Duration::from_millis(50))
            .pong_timeout(Duration::from_millis(100))
            .build(),
    )
    .await;
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    assert_eq!(json(&mut client).await["type"], "ping");
    send(&mut client, json!({"type":"pong"})).await;
    assert_eq!(json(&mut client).await["type"], "ping");
    assert_eq!(close_code(&mut client).await, 4408);
}

#[tokio::test]
async fn heartbeats_and_peer_pings_survive_operation_backpressure() {
    let heartbeat = Duration::from_secs(3600);
    let server = server(
        WebSocketOptions::builder()
            .heartbeat(heartbeat)
            .write_timeout(heartbeat * 2)
            .build(),
    )
    .await;
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    send(
        &mut client,
        json!({"type":"subscribe","id":"flood","payload":{
            "query":Saved::Watch.document(),"variables":{"flood":true}
        }}),
    )
    .await;

    // Stop reading until the socket stalls and the 16-result queue fills.
    // This source has no await except sending: stable production means its
    // send is blocked, after at least 16 queued + one writing + one pending.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let before = server.app.api.produced.load(Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(50)).await;
            let after = server.app.api.produced.load(Ordering::SeqCst);
            if after >= 18 && before == after {
                assert!(after < 128, "source must stall before its fixture limit");
                break;
            }
        }
    })
    .await
    .expect("subscription must encounter output backpressure");

    // Fire the server heartbeat while the operation queue remains full. Move
    // only Tokio's clock, so this test does not wait an hour or depend on a
    // heartbeat racing the initial socket fill. Resume before waiting for I/O.
    tokio::time::pause();
    tokio::time::advance(heartbeat).await;
    tokio::time::resume();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(server.app.api.live.load(Ordering::SeqCst), 1);
    send(
        &mut client,
        json!({"type":"ping","payload":{"nonce":"busy"}}),
    )
    .await;
    client
        .send(Message::Ping(b"socket-probe".to_vec().into()))
        .await
        .unwrap();
    send(&mut client, json!({"type":"complete","id":"flood"})).await;
    wait_live(&server.app.api, 0).await;
    send(
        &mut client,
        json!({"type":"ping","payload":{"nonce":"barrier"}}),
    )
    .await;

    let mut saw_heartbeat = false;
    let mut saw_protocol_pong = false;
    let mut socket_pongs = 0;
    loop {
        match receive(&mut client).await {
            Message::Text(text) => {
                let message: Value = serde_json::from_str(&text).unwrap();
                match message["type"].as_str() {
                    Some("ping") => {
                        saw_heartbeat = true;
                        send(&mut client, json!({"type":"pong"})).await;
                    }
                    Some("pong") if message["payload"]["nonce"] == "busy" => {
                        saw_protocol_pong = true;
                    }
                    Some("pong") if message["payload"]["nonce"] == "barrier" => break,
                    Some("next") => {} // Already sent before cancellation.
                    _ => panic!("unexpected protocol message: {message}"),
                }
            }
            Message::Pong(payload) => {
                assert_eq!(&payload[..], b"socket-probe");
                socket_pongs += 1;
            }
            frame => panic!("unexpected frame while draining a busy connection: {frame:?}"),
        }
    }
    assert!(saw_heartbeat);
    assert!(saw_protocol_pong);
    assert_eq!(socket_pongs, 1);
    subscribe(&mut client, "still-open", Saved::Read).await;
    assert_eq!(json(&mut client).await["type"], "next");
    assert_eq!(json(&mut client).await["type"], "complete");
}

#[tokio::test]
async fn requires_subprotocol_and_enforces_message_size_after_upgrade() {
    let server = server(
        WebSocketOptions::builder()
            .max_message_bytes(NonZeroUsize::new(128).unwrap())
            .build(),
    )
    .await;
    for protocol in [None, Some("graphql-ws")] {
        let mut request = server.url.clone().into_client_request().unwrap();
        if let Some(protocol) = protocol {
            request
                .headers_mut()
                .insert("Sec-WebSocket-Protocol", protocol.parse().unwrap());
        }
        let error = connect_async(request).await.unwrap_err();
        let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
            panic!("expected HTTP rejection")
        };
        assert_eq!(response.status(), 400);
    }
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    client
        .send(Message::Text("x".repeat(129).into()))
        .await
        .unwrap();
    // An oversized frame may terminate at the socket layer without a close frame.
    let frame = tokio::time::timeout(Duration::from_secs(2), client.next())
        .await
        .unwrap();
    assert!(!matches!(frame, Some(Ok(Message::Text(_)))));
    assert_eq!(server.app.api.resources.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn completed_operations_release_capacity_for_new_ids() {
    let server = server(
        WebSocketOptions::builder()
            .max_operations(NonZeroUsize::new(1).unwrap())
            .build(),
    )
    .await;
    let mut client = connect(&server).await;
    initialize(&mut client).await;
    for id in ["a", "b", "b", "c", "d"] {
        subscribe(&mut client, id, Saved::Read).await;
        assert_eq!(json(&mut client).await["type"], "next");
        assert_eq!(json(&mut client).await, json!({"type":"complete","id":id}));
    }
}

#[tokio::test]
async fn rejects_repeated_init_and_subscribe_while_authentication_is_pending() {
    let server = server(WebSocketOptions::default()).await;
    for (message, expected) in [
        (json!({"type":"connection_init"}), 4429),
        (
            json!({"type":"subscribe","id":"a","payload":{"query":Saved::Read.document()}}),
            4401,
        ),
    ] {
        let mut client = connect(&server).await;
        send(
            &mut client,
            json!({"type":"connection_init","payload":{"token":"pending"}}),
        )
        .await;
        send(&mut client, json!({"type":"ping"})).await;
        assert_eq!(json(&mut client).await["type"], "pong");
        send(&mut client, message).await;
        assert_eq!(close_code(&mut client).await, expected);
    }
}
