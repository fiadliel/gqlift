use std::{
    convert::Infallible,
    ops::ControlFlow,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};

use axum::{
    extract::{FromRequest, Request},
    http::{Method, StatusCode, header, request::Parts},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures_channel::mpsc;
use futures_util::{SinkExt, Stream};
use gqlift::{
    operation::Kind,
    subscription::{EncodedResponse, Executable},
};
use gqlift_server::{
    Resolver,
    http::{MediaType, Request as HttpRequest},
    sse,
};

use crate::{GraphqlRequest, GraphqlResponse, buffer_request, streaming::execute_single};

/// A JSON POST request for GraphQL-over-SSE distinct-connections mode.
///
/// Enable the `sse` feature and place this extractor last in a POST handler.
/// Negotiation and body limits run before execution. GraphQL request errors use
/// SSE `next` results followed by `complete`, as do terminal source failures.
#[derive(Debug)]
pub struct GraphqlSseRequest {
    request: GraphqlRequest,
    limits: Option<gqlift::execution::ExecutionLimits>,
}

impl<S: Send + Sync> FromRequest<S> for GraphqlSseRequest {
    type Rejection = GraphqlResponse;

    async fn from_request(request: Request, _: &S) -> Result<Self, Self::Rejection> {
        if request.method() != Method::POST {
            let mut response = MediaType::Graphql.error(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Use POST for GraphQL over SSE.",
            );
            response.allow = Some("POST");
            return Err(response.into());
        }
        sse::for_post(request.headers())?;
        let (parts, body) = buffer_request(request, MediaType::Graphql).await?;
        Ok(Self {
            request: GraphqlRequest {
                parts,
                body,
                media: MediaType::Graphql,
            },
            limits: None,
        })
    }
}

impl GraphqlSseRequest {
    /// HTTP metadata after preceding extractors, for application authentication.
    #[must_use]
    pub fn parts(&self) -> &Parts {
        self.request.parts()
    }

    /// Apply resolver-call, list-item, and response-byte limits to this operation.
    /// Queries and mutations get one budget; subscriptions get a fresh budget per event.
    /// Overrides `RouteOptions::limits` for this request. This does not limit
    /// source setup, polling, or the lifetime of the stream.
    #[must_use]
    pub fn with_limits(mut self, limits: gqlift::execution::ExecutionLimits) -> Self {
        self.limits = Some(limits);
        self
    }

    /// Stream one operation using shared application state and fresh resources.
    ///
    /// The factory runs once for subscription setup, then once per event. Queries
    /// and mutations use it once and produce a single result. The response owns
    /// execution, including the request body and bound inputs. Dropping its body
    /// cancels all work. No task is spawned, and at most one result waits for the
    /// body consumer; a stalled consumer prevents further event execution.
    ///
    /// The default keep-alive interval is 15 seconds. Use the response's
    /// [`GraphqlSseResponse::keep_alive`] method to configure it.
    pub fn execute<A, R, F, Fut>(
        self,
        resolver: Arc<Resolver<R>>,
        api: Arc<A>,
        resources: F,
    ) -> GraphqlSseResponse
    where
        A: Send + Sync + 'static,
        R: Executable<A> + gqlift::schema::BudgetedExecutable<A>,
        R::Request: Send,
        R::Loaders: Send,
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = gqlift::Result<(R::Request, R::Loaders)>> + Send,
    {
        // Zero shared capacity plus one sender slot: send().await waits for the
        // body to consume each result before execution can request another event.
        let (mut outgoing, incoming) = mpsc::channel(0);
        let operation = async move {
            let request = self.request;
            let options = request.options();
            let limits = self.limits.or(options.limits);
            let result = async {
                let envelope = HttpRequest::decode_with_options(
                    &request.body,
                    MediaType::Graphql,
                    options.http_options(),
                )
                .map_err(|error| error.body)?;
                let selected = envelope
                    .operation()
                    .map_err(|message| MediaType::Graphql.invalid_request(message).body)?;
                let operation = resolver
                    .resolve(selected)
                    .map_err(|error| MediaType::Graphql.resolution_error(&error).body)?;
                if operation.kind() == Kind::Subscription {
                    let send = |response: EncodedResponse| {
                        let mut outgoing = outgoing.clone();
                        async move {
                            if outgoing
                                .send(Message::Next(next(response.body)))
                                .await
                                .is_ok()
                            {
                                ControlFlow::Continue(())
                            } else {
                                ControlFlow::Break(())
                            }
                        }
                    };
                    let subscription_options = gqlift::subscription::Options::builder()
                        .on_error(envelope.on_error)
                        .maybe_limits(limits)
                        .maybe_timeout(options.subscription_timeout())
                        .build();
                    operation
                        .subscribe_with_options(
                            &*api,
                            &envelope.variables,
                            subscription_options,
                            resources,
                            send,
                        )
                        .await
                        .map_err(|error| sse::subscription_error(&error))?;
                } else {
                    let body = execute_single(
                        &operation,
                        &*api,
                        &envelope.variables,
                        limits,
                        envelope.on_error,
                        &options,
                        resources,
                    )
                    .await?;
                    let _ = outgoing.send(Message::Next(next(body))).await;
                }
                Ok::<(), Vec<u8>>(())
            }
            .await;
            if let Err(body) = result {
                let _ = outgoing.send(Message::Next(next(body))).await;
            }
            // Axum omits data(""). JSON null dispatches in EventSource and is
            // accepted by graphql-sse's JSON parser for completion payloads.
            let _ = outgoing.send(Message::Complete).await;
        };
        GraphqlSseResponse {
            stream: ResponseStream {
                operation: Some(Box::pin(operation)),
                incoming,
                shutdown: None,
                finished: false,
            },
            keep_alive: KeepAlive::default(),
        }
    }
}

fn next(body: Vec<u8>) -> Event {
    Event::default()
        .event("next")
        .data(String::from_utf8(body).expect("GraphQL JSON is UTF-8"))
}

fn complete() -> Event {
    Event::default().event("complete").data("null")
}

enum Message {
    Next(Event),
    Complete,
}

struct ResponseStream {
    operation: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    incoming: mpsc::Receiver<Message>,
    shutdown: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    finished: bool,
}

impl ResponseStream {
    fn finish(&mut self) {
        self.operation = None;
        self.shutdown = None;
        self.incoming.close();
        self.finished = true;
    }
}

impl Stream for ResponseStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.finished {
            return Poll::Ready(None);
        }
        // Preserve queued results and natural completion before cancelling work.
        let message = match Pin::new(&mut self.incoming).poll_next(cx) {
            Poll::Ready(message) => message,
            Poll::Pending => {
                if self.operation.is_some()
                    && let Some(shutdown) = &mut self.shutdown
                    && shutdown.as_mut().poll(cx).is_ready()
                {
                    self.finish();
                    return Poll::Ready(Some(Ok(complete())));
                }
                if let Some(operation) = &mut self.operation
                    && operation.as_mut().poll(cx).is_ready()
                {
                    self.operation = None;
                    self.shutdown = None;
                }
                ready!(Pin::new(&mut self.incoming).poll_next(cx))
            }
        };
        match message {
            Some(Message::Next(event)) => Poll::Ready(Some(Ok(event))),
            Some(Message::Complete) => {
                self.finish();
                Poll::Ready(Some(Ok(complete())))
            }
            None => {
                self.finish();
                Poll::Ready(None)
            }
        }
    }
}

/// A response whose body owns and cancels GraphQL streaming execution.
#[must_use]
pub struct GraphqlSseResponse {
    stream: ResponseStream,
    keep_alive: KeepAlive,
}

impl GraphqlSseResponse {
    /// Complete the stream and cancel setup or execution when `signal` resolves.
    /// Use for server shutdown or an application-defined maximum stream lifetime.
    pub fn with_shutdown(mut self, signal: impl Future<Output = ()> + Send + 'static) -> Self {
        self.stream.shutdown = Some(Box::pin(signal));
        self
    }

    /// Configure SSE comment heartbeats, independently of operation progress.
    pub fn keep_alive(mut self, keep_alive: KeepAlive) -> Self {
        self.keep_alive = keep_alive;
        self
    }
}

impl IntoResponse for GraphqlSseResponse {
    fn into_response(self) -> Response {
        (
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::VARY, "accept"),
                (header::HeaderName::from_static("x-accel-buffering"), "no"),
            ],
            Sse::new(self.stream).keep_alive(self.keep_alive),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use std::task::Waker;

    use axum::body::Body;
    use futures_channel::oneshot;
    use futures_util::StreamExt;
    use http_body_util::BodyExt;

    use super::*;

    #[tokio::test]
    async fn sse_requires_post_even_on_a_method_agnostic_route() {
        for method in [Method::GET, Method::HEAD, Method::PUT, Method::POST] {
            let request = Request::builder()
                .method(method.clone())
                .header(header::ACCEPT, "text/event-stream")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"query":"mutation { update }"}"#))
                .unwrap();
            let result = GraphqlSseRequest::from_request(request, &()).await;
            if method == Method::POST {
                assert!(result.is_ok());
            } else {
                let response = result.unwrap_err().into_response();
                assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
                assert_eq!(response.headers()[header::ALLOW], "POST");
            }
        }
    }

    fn stream() -> (ResponseStream, oneshot::Sender<()>) {
        let (mut outgoing, incoming) = mpsc::channel(0);
        let (shutdown, signal) = oneshot::channel();
        let operation = async move {
            outgoing
                .send(Message::Next(next(b"{\"data\":null}".to_vec())))
                .await
                .unwrap();
            outgoing.send(Message::Complete).await.unwrap();
        };
        (
            ResponseStream {
                operation: Some(Box::pin(operation)),
                incoming,
                shutdown: Some(Box::pin(async {
                    let _ = signal.await;
                })),
                finished: false,
            },
            shutdown,
        )
    }

    // Advance the producer without draining its queued result, so shutdown can
    // race with an already committed next/complete message deterministically.
    fn queue_message(stream: &mut ResponseStream) {
        let mut cx = Context::from_waker(Waker::noop());
        assert!(
            stream
                .operation
                .as_mut()
                .unwrap()
                .as_mut()
                .poll(&mut cx)
                .is_pending()
        );
    }

    async fn frame(body: &mut Body) -> String {
        String::from_utf8(
            body.frame()
                .await
                .unwrap()
                .unwrap()
                .into_data()
                .unwrap()
                .to_vec(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn shutdown_after_natural_completion_does_not_complete_twice() {
        let (stream, shutdown) = stream();
        let response = GraphqlSseResponse {
            stream,
            keep_alive: KeepAlive::default(),
        }
        .into_response();
        assert_eq!(response.headers()[header::VARY], "accept");
        let mut body = response.into_body();
        assert_eq!(
            frame(&mut body).await,
            "event: next\ndata: {\"data\":null}\n\n"
        );
        assert_eq!(frame(&mut body).await, "event: complete\ndata: null\n\n");
        let _ = shutdown.send(());
        assert!(body.frame().await.is_none());
        assert!(body.frame().await.is_none());
    }

    #[tokio::test]
    async fn shutdown_preserves_a_buffered_next_result() {
        let (mut stream, shutdown) = stream();
        queue_message(&mut stream);
        shutdown.send(()).unwrap();
        let mut body = Sse::new(stream).into_response().into_body();
        assert_eq!(
            frame(&mut body).await,
            "event: next\ndata: {\"data\":null}\n\n"
        );
        assert_eq!(frame(&mut body).await, "event: complete\ndata: null\n\n");
        assert!(body.frame().await.is_none());
    }

    #[tokio::test]
    async fn shutdown_preserves_buffered_natural_completion() {
        let (mut stream, shutdown) = stream();
        queue_message(&mut stream);
        let _ = stream.next().await.unwrap().unwrap();
        queue_message(&mut stream);
        shutdown.send(()).unwrap();
        let mut body = Sse::new(stream).into_response().into_body();
        assert_eq!(frame(&mut body).await, "event: complete\ndata: null\n\n");
        assert!(body.frame().await.is_none());
    }
}
