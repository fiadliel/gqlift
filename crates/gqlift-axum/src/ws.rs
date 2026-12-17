//! Multiplexed GraphQL over WebSocket; one connection owns and cancels all its work.

use std::{
    collections::HashMap,
    num::NonZeroUsize,
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    extract::{
        FromRequestParts, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use futures_util::{
    SinkExt, StreamExt,
    future::{AbortHandle, Abortable, BoxFuture},
    stream::FuturesUnordered,
};
use gqlift::{operation::Kind, subscription::Executable};
use gqlift_server::{
    Resolver,
    http::MediaType,
    ws::{self, ClientMessage, Close, Operation, ServerMessage},
};
use tokio::{
    sync::{mpsc, oneshot},
    time::Instant,
};

use crate::{RouteOptions, streaming::execute_single};

/// Connection policy, separate from per-operation [`RouteOptions`].
#[derive(Clone, Debug, bon::Builder)]
#[non_exhaustive]
pub struct WebSocketOptions {
    /// Browser origins allowed before upgrade. Defaults to allowing any origin
    /// for compatibility. Configure an explicit allowlist for cookie-based auth.
    #[builder(default = crate::OriginPolicy::AllowAny)]
    pub origins: crate::OriginPolicy,
    /// Maximum concurrently active operations; defaults to 32.
    #[builder(default = NonZeroUsize::new(32).unwrap())]
    pub max_operations: NonZeroUsize,
    /// Maximum incoming message/frame bytes; defaults to 64 KiB.
    /// HTTP body limits do not apply after a WebSocket upgrade.
    #[builder(default = NonZeroUsize::new(64 * 1024).unwrap())]
    pub max_message_bytes: NonZeroUsize,
    /// Deadline from upgrade through initialization/authentication; defaults to 10s.
    #[builder(default = Duration::from_secs(10))]
    pub init_timeout: Duration,
    /// Maximum time sending any frame, including close frames; defaults to 10s.
    #[builder(default = Duration::from_secs(10))]
    pub write_timeout: Duration,
    /// Protocol ping interval; defaults to 15s. `None` disables server probes.
    #[builder(required, default = Some(Duration::from_secs(15)), into)]
    pub heartbeat: Option<Duration>,
    /// Maximum wait for a protocol pong after the ping is flushed; defaults to 30s.
    #[builder(default = Duration::from_secs(30))]
    pub pong_timeout: Duration,
}

impl Default for WebSocketOptions {
    fn default() -> Self {
        Self::builder().build()
    }
}

/// An Axum WebSocket upgrade requiring the `graphql-transport-ws` subprotocol.
///
/// Authenticate HTTP metadata with ordinary extractors or [`Self::parts`].
/// [`Self::execute`] also authenticates the `connection_init` payload before any
/// operation runs. Configure [`WebSocketOptions::origins`] via [`Self::with_options`]
/// to restrict browser origins before upgrading, especially with cookie authentication.
pub struct GraphqlWebSocket {
    upgrade: WebSocketUpgrade,
    parts: Parts,
    options: WebSocketOptions,
    shutdown: BoxFuture<'static, ()>,
}

impl<S: Send + Sync> FromRequestParts<S> for GraphqlWebSocket {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        gqlift_server::http::validate_host(&parts.headers)
            .map_err(|error| crate::GraphqlResponse(error).into_response())?;
        let upgrade = WebSocketUpgrade::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?
            .protocols([ws::PROTOCOL]);
        if upgrade.selected_protocol().is_none() {
            return Err((
                StatusCode::BAD_REQUEST,
                "Require graphql-transport-ws subprotocol",
            )
                .into_response());
        }
        Ok(Self {
            upgrade,
            parts: parts.clone(),
            options: WebSocketOptions::default(),
            shutdown: Box::pin(std::future::pending()),
        })
    }
}

impl GraphqlWebSocket {
    /// Handshake metadata after preceding extractors.
    #[must_use]
    pub fn parts(&self) -> &Parts {
        &self.parts
    }

    /// Override connection limits and heartbeat policy.
    #[must_use]
    pub fn with_options(mut self, options: WebSocketOptions) -> Self {
        self.options = options;
        self
    }

    /// Cancel all operations, discard queued frames, and close with `1001`
    /// when this signal completes.
    #[must_use]
    pub fn with_shutdown(mut self, signal: impl Future<Output = ()> + Send + 'static) -> Self {
        self.shutdown = Box::pin(signal);
        self
    }

    /// Upgrade, authenticate initialization parameters, and multiplex operations.
    ///
    /// `authenticate` runs once and returns application-owned connection state,
    /// or a public close rejection. `resources` receives a clone of that state and
    /// the operation envelope, once per query/mutation, subscription setup, and
    /// subscription event. Return fresh loaders and refresh authorization there.
    /// Standard query documents are required, even when the HTTP registered-name
    /// extension is enabled. Registered document matching and runtime policy still
    /// come from the shared resolver.
    ///
    /// A connection owns its operation futures without spawning per-operation
    /// tasks. Operation output has a fixed 16-message queue, one sending frame,
    /// and at most one pending result per operation. A separate eight-message
    /// queue gives protocol controls priority between writes. Slow output
    /// backpressures execution; reads, cancellation, shutdown, and deadlines
    /// continue independently. Shutdown discards queued frames before closing.
    pub fn execute<A, R, C, Auth, AuthFut, F, Fut>(
        self,
        resolver: Arc<Resolver<R>>,
        api: Arc<A>,
        authenticate: Auth,
        resources: F,
    ) -> Response
    where
        A: Send + Sync + 'static,
        R: Executable<A> + 'static,
        R::Request: Send,
        R::Loaders: Send,
        C: Clone + Send + Sync + 'static,
        Auth:
            FnOnce(Option<serde_json::Map<String, serde_json::Value>>) -> AuthFut + Send + 'static,
        AuthFut: Future<Output = Result<C, Close>> + Send + 'static,
        F: Fn(C, Arc<Operation>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = gqlift::Result<(R::Request, R::Loaders)>> + Send + 'static,
    {
        if !self.options.origins.permits(&self.parts.headers) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let route = RouteOptions::from_extensions(&self.parts.extensions);
        let options = self.options;
        self.upgrade
            .max_message_size(options.max_message_bytes.get())
            .max_frame_size(options.max_message_bytes.get())
            .on_upgrade(move |socket| {
                serve(
                    socket,
                    resolver,
                    api,
                    route,
                    options,
                    authenticate,
                    resources,
                    self.shutdown,
                )
            })
    }
}

#[derive(Default)]
struct OperationState {
    cancelled: AtomicBool,
    finished: AtomicBool,
}

struct Active {
    abort: AbortHandle,
    state: Arc<OperationState>,
}

struct Outgoing {
    frame: Message,
    operation: Option<(String, Arc<OperationState>)>,
    terminal: bool,
    ping_flushed: Option<oneshot::Sender<Instant>>,
}

impl Outgoing {
    fn control(message: ServerMessage<'_>) -> Self {
        Self {
            frame: Message::Text(message.encode().into()),
            operation: None,
            terminal: false,
            ping_flushed: None,
        }
    }
}

// Keep at most one probe outstanding, including time spent waiting for the
// writer. The write timeout covers flushing. Only then can a pong be due.
enum Probe {
    Idle,
    Queued(oneshot::Receiver<Instant>),
    AwaitingPong(Instant),
}

impl Probe {
    fn queue(&mut self, controls: &mpsc::Sender<Outgoing>) -> Result<(), Close> {
        if matches!(self, Self::Idle) {
            let (tx, rx) = oneshot::channel();
            let mut ping = Outgoing::control(ServerMessage::Ping);
            ping.ping_flushed = Some(tx);
            controls.try_send(ping).map_err(|_| Close::OVERLOADED)?;
            *self = Self::Queued(rx);
        }
        Ok(())
    }

    fn pong(&mut self) {
        // Input can win select! after the writer flushed but before expired()
        // consumed the receipt. Ignore unsolicited pongs before the flush.
        if let Self::Queued(rx) = self
            && rx.try_recv().is_err()
        {
            return;
        }
        *self = Self::Idle;
    }

    async fn expired(&mut self, timeout: Duration) {
        if let Self::Queued(rx) = self {
            let Ok(flushed) = rx.await else {
                // A failed write terminates the connection through the writer.
                return std::future::pending().await;
            };
            *self = Self::AwaitingPong(flushed + timeout);
        }
        match self {
            Self::AwaitingPong(deadline) => tokio::time::sleep_until(*deadline).await,
            _ => std::future::pending().await,
        }
    }
}

// The writer never holds up the read loop. Terminal receipts keep IDs reserved
// until their last frame is flushed; cancellation tokens suppress queued frames,
// including frames belonging to an earlier use of a now-reused ID.
async fn write_messages(
    sink: &mut (impl futures_util::Sink<Message> + Unpin),
    mut incoming: mpsc::Receiver<Outgoing>,
    mut controls: mpsc::Receiver<Outgoing>,
    finished: mpsc::Sender<(String, Arc<OperationState>)>,
    timeout: Duration,
) {
    loop {
        // Operation backpressure must never consume space reserved for controls.
        // A frame already being written still finishes under its write deadline.
        let message = tokio::select! {
            biased;
            Some(message) = controls.recv() => message,
            Some(message) = incoming.recv() => message,
            else => return,
        };
        if message
            .operation
            .as_ref()
            .is_some_and(|(_, token)| token.cancelled.load(Ordering::Relaxed))
        {
            continue;
        }
        if !matches!(
            tokio::time::timeout(timeout, sink.send(message.frame)).await,
            Ok(Ok(()))
        ) {
            return;
        }
        if let Some(flushed) = message.ping_flushed {
            let _ = flushed.send(Instant::now());
        }
        if message.terminal
            && let Some(operation) = message.operation
        {
            operation.1.finished.store(true, Ordering::Relaxed);
            if finished.send(operation).await.is_err() {
                return;
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "Keep connection state and the select loop together so cancellation drops every future."
)]
async fn serve<A, R, C, Auth, AuthFut, F, Fut>(
    socket: WebSocket,
    resolver: Arc<Resolver<R>>,
    api: Arc<A>,
    route: RouteOptions,
    options: WebSocketOptions,
    authenticate: Auth,
    resources: F,
    mut shutdown: BoxFuture<'static, ()>,
) where
    A: Send + Sync + 'static,
    R: Executable<A> + 'static,
    R::Request: Send,
    R::Loaders: Send,
    C: Clone + Send + Sync + 'static,
    Auth: FnOnce(Option<serde_json::Map<String, serde_json::Value>>) -> AuthFut + Send + 'static,
    AuthFut: Future<Output = Result<C, Close>> + Send + 'static,
    F: Fn(C, Arc<Operation>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = gqlift::Result<(R::Request, R::Loaders)>> + Send + 'static,
{
    let (mut sink, mut input) = socket.split();
    let (outgoing, incoming) = mpsc::channel(16);
    let (controls_tx, controls_rx) = mpsc::channel(8);
    let (finished_tx, mut finished_rx) = mpsc::channel(1);
    let mut connection = ws::Connection::default();
    let mut active: HashMap<String, Active> = HashMap::new();
    let mut operations: FuturesUnordered<BoxFuture<'static, ()>> = FuturesUnordered::new();
    let resources = Arc::new(resources);
    let mut authenticate = Some(authenticate);
    let mut authentication: Option<BoxFuture<'static, Result<C, Close>>> = None;
    let mut identity = None;
    let init_deadline = tokio::time::sleep(options.init_timeout);
    tokio::pin!(init_deadline);
    let heartbeat = options.heartbeat.filter(|duration| !duration.is_zero());
    let mut next_ping = None;
    let mut probe = Probe::Idle;
    let close = {
        let writer = write_messages(
            &mut sink,
            incoming,
            controls_rx,
            finished_tx,
            options.write_timeout,
        );
        tokio::pin!(writer);
        loop {
            tokio::select! {
                () = &mut shutdown => break Some(Close::SHUTDOWN),
                () = &mut init_deadline, if identity.is_none() => break Some(Close::INIT_TIMEOUT),
                // A failed writer cannot flush a close frame. Drop the socket
                // and all in-flight work without starting another write deadline.
                () = &mut writer => return,
                Some(()) = operations.next(), if !operations.is_empty() => {},
                Some((id, token)) = finished_rx.recv() => {
                    if active.get(&id).is_some_and(|operation| Arc::ptr_eq(&operation.state, &token)) {
                        active.remove(&id);
                        connection.complete(&id);
                    }
                }
                result = async { authentication.as_mut().unwrap().await }, if authentication.is_some() => {
                    authentication = None;
                    match result {
                        Ok(context) => {
                            identity = Some(context);
                            next_ping = heartbeat
                                .map(|duration| tokio::time::Instant::now() + duration);
                            connection.acknowledge();
                            if controls_tx.try_send(Outgoing::control(ServerMessage::ConnectionAck)).is_err() {
                                break Some(Close::OVERLOADED);
                            }
                        }
                        Err(close) => break Some(close),
                    }
                }
                () = probe.expired(options.pong_timeout) => break Some(Close::PONG_TIMEOUT),
                () = wait_until(next_ping), if next_ping.is_some() && identity.is_some() => {
                    let now = tokio::time::Instant::now();
                    next_ping = heartbeat.map(|duration| now + duration);
                    if let Err(close) = probe.queue(&controls_tx) {
                        break Some(close);
                    }
                }
                frame = input.next() => {
                    let Some(Ok(frame)) = frame else { break None; };
                    let message = match frame {
                        Message::Text(text) => match ClientMessage::decode(text.as_str()) {
                            Ok(message) => message,
                            Err(close) => break Some(close),
                        },
                        Message::Close(_) => break None,
                        // Tungstenite queues a pong itself and flushes it on the
                        // next socket read/write/flush. A manual pong can duplicate it.
                        Message::Ping(_) | Message::Pong(_) => continue,
                        Message::Binary(_) => break Some(Close::INVALID),
                    };
                    match message {
                        ClientMessage::ConnectionInit { payload } => {
                            if let Err(close) = connection.initialize() { break Some(close); }
                            authentication = Some(Box::pin(authenticate.take().unwrap()(payload)));
                        }
                        ClientMessage::Ping { payload } => {
                            if controls_tx.try_send(Outgoing::control(ServerMessage::Pong { payload: payload.as_ref() })).is_err() {
                                break Some(Close::OVERLOADED);
                            }
                        }
                        ClientMessage::Pong { .. } => probe.pong(),
                        ClientMessage::Complete { id } => {
                            if let Some(operation) = active.remove(&id) {
                                operation.state.cancelled.store(true, Ordering::Relaxed);
                                operation.abort.abort();
                                connection.complete(&id);
                            }
                        }
                        ClientMessage::Subscribe(operation) => {
                            // A peer can receive completion and start another operation
                            // before this task consumes the writer's terminal receipt.
                            active.retain(|id, entry| {
                                if entry.state.finished.load(Ordering::Relaxed) {
                                    connection.complete(id);
                                    false
                                } else {
                                    true
                                }
                            });
                            if let Err(close) = connection.subscribe(&operation.id) { break Some(close); }
                            if active.len() >= options.max_operations.get() { break Some(Close::OVERLOADED); }
                            let operation = Arc::new(operation);
                            let cancelled = Arc::new(OperationState::default());
                            let (abort, registration) = AbortHandle::new_pair();
                            active.insert(operation.id.clone(), Active { abort, state: cancelled.clone() });
                            let work = run_operation(operation, resolver.clone(), api.clone(), route.clone(), identity.as_ref().unwrap().clone(), resources.clone(), outgoing.clone(), cancelled);
                            operations.push(Box::pin(async move { let _ = Abortable::new(work, registration).await; }));
                        }
                    }
                }
            }
        }
    };
    for operation in active.values() {
        operation.state.cancelled.store(true, Ordering::Relaxed);
    }
    drop(operations);
    drop(authentication);
    let closing = async {
        match close {
            Some(close) => {
                let frame = CloseFrame {
                    code: close.code,
                    reason: close.reason.into(),
                };
                sink.send(Message::Close(Some(frame))).await
            }
            // Tungstenite queues the reply when the peer closes first. Sending
            // another close frame would fail before flushing that reply.
            None => sink.close().await,
        }
    };
    let _ = tokio::time::timeout(options.write_timeout, closing).await;
}

async fn wait_until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_operation<A, R, C, F, Fut>(
    operation: Arc<Operation>,
    resolver: Arc<Resolver<R>>,
    api: Arc<A>,
    route: RouteOptions,
    identity: C,
    resources: Arc<F>,
    outgoing: mpsc::Sender<Outgoing>,
    state: Arc<OperationState>,
) where
    A: Send + Sync + 'static,
    R: Executable<A>,
    R::Request: Send,
    R::Loaders: Send,
    C: Clone + Send + Sync,
    F: Fn(C, Arc<Operation>) -> Fut + Send + Sync,
    Fut: Future<Output = gqlift::Result<(R::Request, R::Loaders)>> + Send + 'static,
{
    let send = |message: ServerMessage<'_>, terminal| {
        let message = Outgoing {
            frame: Message::Text(message.encode().into()),
            operation: Some((operation.id.clone(), state.clone())),
            terminal,
            ping_flushed: None,
        };
        let outgoing = outgoing.clone();
        async move { outgoing.send(message).await.is_ok() }
    };
    let result = async {
        let request = operation.request();
        let selected = request
            .operation()
            .map_err(|message| MediaType::Graphql.invalid_request(message).body)?;
        let selected_operation = resolver
            .resolve(selected)
            .map_err(|error| MediaType::Graphql.resolution_error(&error).body)?;
        let factory = || resources(identity.clone(), operation.clone());
        if selected_operation.kind() == Kind::Subscription {
            selected_operation
                .subscribe_with_options(
                    &*api,
                    &request.variables,
                    gqlift::subscription::Options::builder()
                        .on_error(request.on_error)
                        .maybe_limits(route.limits)
                        .maybe_timeout(route.subscription_timeout())
                        .build(),
                    factory,
                    |response| {
                        let body =
                            serde_json::from_slice::<&serde_json::value::RawValue>(&response.body)
                                .expect("encoded GraphQL JSON");
                        let delivery = send(
                            ServerMessage::Next {
                                id: &operation.id,
                                payload: body,
                            },
                            false,
                        );
                        async move {
                            if delivery.await {
                                ControlFlow::Continue(())
                            } else {
                                ControlFlow::Break(())
                            }
                        }
                    },
                )
                .await
                .map_err(|error| gqlift_server::streaming::subscription_error(&error))?;
        } else {
            let body = execute_single(
                &selected_operation,
                &*api,
                &request.variables,
                route.limits,
                request.on_error,
                &route,
                factory,
            )
            .await?;
            let body = serde_json::from_slice::<&serde_json::value::RawValue>(&body)
                .expect("encoded GraphQL JSON");
            send(
                ServerMessage::Next {
                    id: &operation.id,
                    payload: body,
                },
                false,
            )
            .await;
        }
        Ok::<(), Vec<u8>>(())
    }
    .await;
    match result {
        Ok(()) => {
            send(ServerMessage::Complete { id: &operation.id }, true).await;
        }
        Err(body) => {
            let errors = ws::errors(&body).expect("encoded GraphQL errors");
            send(
                ServerMessage::Error {
                    id: &operation.id,
                    payload: errors,
                },
                true,
            )
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        convert::Infallible,
        pin::Pin,
        task::{Context, Poll},
    };

    use futures_util::{Sink, poll};

    use super::*;

    #[derive(Default)]
    struct TestSink {
        frames: Vec<Message>,
        blocked: bool,
        flush_after: Option<Instant>,
    }

    impl Sink<Message> for TestSink {
        type Error = Infallible;
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            if self.blocked {
                Poll::Pending
            } else {
                Poll::Ready(Ok(()))
            }
        }
        fn start_send(mut self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
            self.frames.push(item);
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            if self.flush_after.is_some_and(|at| Instant::now() < at) {
                return Poll::Pending;
            }
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn queued_results_from_a_cancelled_id_do_not_reach_its_replacement() {
        let old = Arc::new(OperationState::default());
        let new = Arc::new(OperationState::default());
        let (outgoing, incoming) = mpsc::channel(2);
        let (finished, mut receipts) = mpsc::channel(1);
        for state in [&old, &new] {
            outgoing
                .send(Outgoing {
                    frame: Message::Text(ServerMessage::Complete { id: "same" }.encode().into()),
                    operation: Some(("same".to_owned(), state.clone())),
                    terminal: true,
                    ping_flushed: None,
                })
                .await
                .unwrap();
        }
        old.cancelled.store(true, Ordering::Relaxed);
        drop(outgoing);
        let mut sink = TestSink::default();
        let (controls_tx, controls_rx) = mpsc::channel(1);
        drop(controls_tx);
        write_messages(
            &mut sink,
            incoming,
            controls_rx,
            finished,
            Duration::from_secs(1),
        )
        .await;
        assert_eq!(sink.frames.len(), 1);
        let (id, state) = receipts.recv().await.unwrap();
        assert_eq!(id, "same");
        assert!(Arc::ptr_eq(&state, &new));
        assert!(new.finished.load(Ordering::Relaxed));
        assert!(!old.finished.load(Ordering::Relaxed));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_writer_backpressures_the_queue_and_expires() {
        let (outgoing, incoming) = mpsc::channel(1);
        let (finished, _) = mpsc::channel(1);
        outgoing
            .send(Outgoing::control(ServerMessage::Ping))
            .await
            .unwrap();
        let mut sink = TestSink {
            blocked: true,
            ..TestSink::default()
        };
        let (controls_tx, controls_rx) = mpsc::channel(1);
        drop(controls_tx);
        let mut writer = Box::pin(write_messages(
            &mut sink,
            incoming,
            controls_rx,
            finished,
            Duration::from_secs(1),
        ));
        assert!(poll!(&mut writer).is_pending());
        outgoing
            .send(Outgoing::control(ServerMessage::Ping))
            .await
            .unwrap();
        assert!(matches!(
            outgoing.try_send(Outgoing::control(ServerMessage::Ping)),
            Err(mpsc::error::TrySendError::Full(_))
        ));
        tokio::time::advance(Duration::from_secs(1)).await;
        writer.await;
        assert!(outgoing.is_closed());
        assert_eq!(sink.frames.len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn pong_timeout_starts_at_flush_even_when_the_receipt_is_read_late() {
        let timeout = Duration::from_secs(5);
        let mut sink = TestSink {
            flush_after: Some(Instant::now() + timeout * 3),
            ..TestSink::default()
        };
        let (_outgoing, incoming) = mpsc::channel(1);
        let (controls, control_rx) = mpsc::channel(1);
        let (finished, _) = mpsc::channel(1);
        let mut writer = Box::pin(write_messages(
            &mut sink,
            incoming,
            control_rx,
            finished,
            timeout * 4,
        ));
        let mut probe = Probe::Idle;
        probe.queue(&controls).unwrap();
        tokio::time::advance(timeout * 2).await;
        assert!(poll!(Box::pin(probe.expired(timeout))).is_pending());
        probe.pong();
        probe.queue(&controls).unwrap();
        assert!(poll!(&mut writer).is_pending());
        tokio::time::advance(timeout).await;
        assert!(poll!(Box::pin(probe.expired(timeout))).is_pending());
        assert!(poll!(&mut writer).is_pending());
        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(poll!(Box::pin(probe.expired(timeout))).is_pending());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(poll!(Box::pin(probe.expired(timeout))).is_ready());
        drop(writer);
        assert_eq!(sink.frames.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn pong_can_arrive_before_the_reader_observes_the_flush() {
        let (controls, mut rx) = mpsc::channel(1);
        let mut probe = Probe::Idle;
        probe.queue(&controls).unwrap();
        rx.try_recv()
            .unwrap()
            .ping_flushed
            .unwrap()
            .send(Instant::now())
            .unwrap();
        probe.pong();
        assert!(matches!(probe, Probe::Idle));
        probe.queue(&controls).unwrap();
        assert!(rx.try_recv().is_ok());
    }

    #[tokio::test]
    async fn controls_take_priority_over_a_full_operation_queue() {
        let (outgoing, incoming) = mpsc::channel(16);
        for _ in 0..16 {
            outgoing
                .send(Outgoing::control(ServerMessage::Complete { id: "data" }))
                .await
                .unwrap();
        }
        assert_eq!(outgoing.capacity(), 0);
        let (controls_tx, controls_rx) = mpsc::channel(8);
        controls_tx
            .try_send(Outgoing::control(ServerMessage::Ping))
            .unwrap();
        controls_tx
            .try_send(Outgoing::control(ServerMessage::Pong { payload: None }))
            .unwrap();
        drop(outgoing);
        drop(controls_tx);
        let (finished, _) = mpsc::channel(1);
        let mut sink = TestSink::default();
        write_messages(
            &mut sink,
            incoming,
            controls_rx,
            finished,
            Duration::from_secs(1),
        )
        .await;
        let types: Vec<_> = sink
            .frames
            .iter()
            .map(|message| {
                let Message::Text(text) = message else {
                    panic!("expected protocol text")
                };
                serde_json::from_str::<serde_json::Value>(text).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(&types[..2], ["ping", "pong"]);
        assert_eq!(types.len(), 18);
    }
}
