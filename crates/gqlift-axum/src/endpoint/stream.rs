//! Fixed subscription transport with preflight HTTP errors and terminal stream errors.

use std::{
    convert::Infallible,
    ops::ControlFlow,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use axum::{
    http::{HeaderMap, Method},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures_channel::mpsc;
use futures_util::{SinkExt, Stream};
use gqlift::contract::{Subscribe, SubscriptionEvent};
use gqlift_openapi::{Endpoint, ExecutionError, StreamFormat};

use super::{
    EndpointConfigurationError, EndpointError, EndpointErrorKind, EndpointRequest, routing,
};
use crate::RouteOptions;

enum Message {
    Ready,
    Data(Vec<u8>),
    Error(EndpointError),
    Complete,
}

fn failure<O: gqlift::contract::OperationType>(
    endpoint: &Endpoint<O>,
    policy: &gqlift_openapi::EndpointErrorPolicy,
    error: gqlift::subscription::Error,
) -> EndpointError {
    use gqlift::subscription::Error;
    let kind = match error {
        Error::Input { source } => EndpointErrorKind::Execution(ExecutionError::Input { source }),
        Error::Request { source } => {
            EndpointErrorKind::Execution(ExecutionError::Request { source })
        }
        Error::Source { source } | Error::Stream { source } | Error::Context { source } => {
            EndpointErrorKind::Application { source }
        }
        Error::Encoding { source } => {
            EndpointErrorKind::Execution(ExecutionError::Encoding { source })
        }
        Error::Endpoint { source } => EndpointErrorKind::Execution(source),
        Error::NotSubscription => EndpointErrorKind::Configuration {
            source: EndpointConfigurationError::Operation {
                method: None,
                kind: gqlift::operation::Kind::Subscription,
            },
        },
        Error::Timeout => EndpointErrorKind::Timeout,
        _ => EndpointErrorKind::Application {
            source: gqlift::ResolverError::new("Subscription failed", "subscription_failed"),
        },
    };
    EndpointError::from_endpoint(policy, endpoint, kind)
}

impl EndpointRequest {
    /// Establish a fixed subscription before returning HTTP 200, then stream SSE.
    /// Requires `openapi,sse`. GET supports browser `EventSource`; POST supports JSON
    /// body bindings. HEAD validates inputs and returns headers without establishing a subscription.
    /// The factory supplies owned resources for setup and every event. Dropping
    /// the body cancels execution; awaiting each body item applies backpressure.
    /// Route timeout covers setup, and limits apply independently to every event.
    /// Use response shutdown for a lifetime bound. No replay or event IDs are supplied.
    /// # Errors
    /// Input and setup errors return ordinary policy-formatted HTTP errors. After
    /// setup, any failure emits one `problem` event with Problem Details and closes.
    pub async fn execute_stream<A, O, F, Fut>(
        self,
        endpoint: Arc<Endpoint<O>>,
        api: Arc<A>,
        resources: F,
    ) -> Result<EndpointStreamResponse, EndpointError>
    where
        A: Send + Sync + 'static,
        O: Subscribe<A>,
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = gqlift::Result<(O::Request, O::Loaders)>> + Send,
    {
        let options = RouteOptions::from_extensions(&self.parts.extensions);
        let policy = options.endpoint_errors.clone();
        let headers = self.prepare_stream(&endpoint, &policy)?;
        if self.parts.method == Method::HEAD {
            self.validate_head(&endpoint, &policy)?;
            return Ok(EndpointStreamResponse {
                stream: None,
                headers,
                keep_alive: KeepAlive::default(),
            });
        }
        let timeout = options.timeout;
        let (mut outgoing, incoming) = mpsc::channel(0);
        let operation = async move {
            let path: Vec<_> = self
                .path
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            let query: Vec<_> = self
                .query
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            let send = |event| {
                let mut outgoing = outgoing.clone();
                async move {
                    let message = match event {
                        SubscriptionEvent::Ready => Message::Ready,
                        SubscriptionEvent::Data(body) => Message::Data(body),
                    };
                    if outgoing.send(message).await.is_ok() {
                        ControlFlow::Continue(())
                    } else {
                        ControlFlow::Break(())
                    }
                }
            };
            let body = match self.variables(&endpoint, &options.endpoint_errors) {
                Ok(body) => body,
                Err(error) => {
                    let _ = outgoing.send(Message::Error(error)).await;
                    return;
                }
            };
            let result = endpoint
                .stream(&*api, resources, send)
                .path(&path)
                .query(&query)
                .maybe_body(body)
                .maybe_limits(options.limits)
                .maybe_timeout(options.subscription_timeout())
                .call()
                .await;
            let message = match result {
                Ok(()) => Message::Complete,
                Err(gqlift_openapi::StreamError::Subscription { source }) => {
                    Message::Error(failure(&endpoint, &options.endpoint_errors, source))
                }
                Err(gqlift_openapi::StreamError::Contract { source }) => {
                    Message::Error(EndpointError::from_policy(
                        &options.endpoint_errors,
                        EndpointErrorKind::Configuration {
                            source: EndpointConfigurationError::Response { source },
                        },
                    ))
                }
            };
            let _ = outgoing.send(message).await;
        };
        let mut stream = ResponseStream {
            operation: Some(Box::pin(operation)),
            incoming,
            shutdown: None,
            finished: false,
        };
        let first = std::future::poll_fn(|cx| stream.poll_message(cx));
        let first = if let Some(timeout) = timeout {
            tokio::time::timeout(timeout, first)
                .await
                .map_err(|_| EndpointError::from_policy(&policy, EndpointErrorKind::Timeout))?
        } else {
            first.await
        };
        match first {
            Some(Message::Ready) => Ok(EndpointStreamResponse {
                stream: Some(stream),
                headers,
                keep_alive: KeepAlive::default(),
            }),
            Some(Message::Error(error)) => Err(error),
            _ => unreachable!("subscription must report setup or a failure first"),
        }
    }

    fn prepare_stream<O: gqlift::contract::OperationType>(
        &self,
        endpoint: &Endpoint<O>,
        policy: &gqlift_openapi::EndpointErrorPolicy,
    ) -> Result<HeaderMap, EndpointError> {
        routing::validate_stream_method(&self.parts, endpoint.method())
            .map_err(|kind| EndpointError::from_policy(policy, kind))?;
        let headers = endpoint.stream_headers().map_err(|source| {
            EndpointError::from_policy(
                policy,
                EndpointErrorKind::Configuration {
                    source: EndpointConfigurationError::Response { source },
                },
            )
        })?;
        match endpoint.stream_format() {
            Some(StreamFormat::ServerSentEvents) => gqlift_server::sse::accept(&self.parts.headers)
                .map_err(|_| {
                    EndpointError::from_policy(policy, EndpointErrorKind::NotAcceptable)
                })?,
            format => {
                return Err(EndpointError::from_policy(
                    policy,
                    EndpointErrorKind::Configuration {
                        source: EndpointConfigurationError::UnsupportedStreamFormat { format },
                    },
                ));
            }
        }
        Ok(headers)
    }

    fn validate_head<O: gqlift::contract::OperationType>(
        &self,
        endpoint: &Endpoint<O>,
        policy: &gqlift_openapi::EndpointErrorPolicy,
    ) -> Result<(), EndpointError> {
        let path: Vec<_> = self
            .path
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let query: Vec<_> = self
            .query
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        endpoint
            .bind(&path, &query, self.variables(endpoint, policy)?)
            .and_then(|variables| variables.decode().map(|_| ()))
            .map_err(|source| {
                EndpointError::from_endpoint(
                    policy,
                    endpoint,
                    EndpointErrorKind::Execution(ExecutionError::Input { source }),
                )
            })
    }
}

struct ResponseStream {
    operation: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    incoming: mpsc::Receiver<Message>,
    shutdown: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    finished: bool,
}

impl ResponseStream {
    fn poll_message(&mut self, cx: &mut Context<'_>) -> Poll<Option<Message>> {
        if let Some(operation) = self.operation.as_mut()
            && operation.as_mut().poll(cx).is_ready()
        {
            self.operation = None;
        }
        Pin::new(&mut self.incoming).poll_next(cx)
    }
}

impl Stream for ResponseStream {
    type Item = Result<Event, Infallible>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.finished {
            return Poll::Ready(None);
        }
        if let Some(shutdown) = self.shutdown.as_mut()
            && shutdown.as_mut().poll(cx).is_ready()
        {
            self.operation = None;
            self.shutdown = None;
            self.finished = true;
            return Poll::Ready(Some(Ok(Event::default().event("complete").data("null"))));
        }
        match std::task::ready!(self.poll_message(cx)) {
            Some(Message::Data(body)) => Poll::Ready(Some(Ok(Event::default()
                .event("next")
                .data(String::from_utf8(body).expect("JSON is UTF-8"))))),
            Some(Message::Error(error)) => {
                if error.status().is_server_error() {
                    tracing::error!(error = %error, "subscription endpoint failed");
                }
                self.finished = true;
                self.operation = None;
                Poll::Ready(Some(Ok(Event::default()
                    .event("problem")
                    .data(error.body().to_string()))))
            }
            Some(Message::Complete) => {
                self.finished = true;
                self.operation = None;
                Poll::Ready(Some(Ok(Event::default().event("complete").data("null"))))
            }
            None => {
                self.finished = true;
                Poll::Ready(None)
            }
            Some(Message::Ready) => unreachable!("setup was consumed before response construction"),
        }
    }
}

/// A fixed subscription response whose body owns and cancels event execution.
#[must_use]
pub struct EndpointStreamResponse {
    stream: Option<ResponseStream>,
    headers: HeaderMap,
    keep_alive: KeepAlive,
}

impl EndpointStreamResponse {
    /// Cancel execution and complete the stream when the signal resolves.
    /// Sends the same `complete` event as normal source exhaustion; clients cannot
    /// distinguish shutdown or a lifetime limit from natural completion.
    pub fn with_shutdown(mut self, signal: impl Future<Output = ()> + Send + 'static) -> Self {
        if let Some(stream) = &mut self.stream {
            stream.shutdown = Some(Box::pin(signal));
        }
        self
    }
    /// Configure SSE comment heartbeats independently of event execution.
    pub fn keep_alive(mut self, keep_alive: KeepAlive) -> Self {
        self.keep_alive = keep_alive;
        self
    }
}

impl std::fmt::Debug for EndpointStreamResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EndpointStreamResponse")
            .field("headers", &self.headers)
            .field("has_stream", &self.stream.is_some())
            .finish_non_exhaustive()
    }
}

impl IntoResponse for EndpointStreamResponse {
    fn into_response(self) -> Response {
        let mut response = match self.stream {
            Some(stream) => Sse::new(stream).keep_alive(self.keep_alive).into_response(),
            None => ().into_response(),
        };
        response.headers_mut().extend(self.headers);
        response
    }
}
