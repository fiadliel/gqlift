//! Runtime-independent `graphql-transport-ws` messages and connection state.
//!
//! Adapters own sockets, deadlines, authentication, and operation futures. An
//! operation ID remains reserved until its terminal frame is sent or the client
//! cancels it. Cancellation must also invalidate queued frames for that operation.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use yoke::Yoke;

use crate::http::Request;

/// The supported WebSocket subprotocol.
pub const PROTOCOL: &str = "graphql-transport-ws";

/// A socket-level rejection. Reasons are static and fit WebSocket close frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Close {
    /// WebSocket close code.
    pub code: u16,
    /// Public close reason.
    pub reason: &'static str,
}

impl Close {
    /// Invalid message type, JSON, or message shape.
    pub const INVALID: Self = Self {
        code: 4400,
        reason: "Invalid message",
    };
    /// An operation arrived before connection acknowledgement.
    pub const UNAUTHORIZED: Self = Self {
        code: 4401,
        reason: "Unauthorized",
    };
    /// Application authentication rejected the connection.
    pub const FORBIDDEN: Self = Self {
        code: 4403,
        reason: "Forbidden",
    };
    /// Initialization did not finish within the configured deadline.
    pub const INIT_TIMEOUT: Self = Self {
        code: 4408,
        reason: "Connection initialisation timeout",
    };
    /// An operation reused an active ID.
    pub const DUPLICATE_ID: Self = Self {
        code: 4409,
        reason: "Subscriber already exists",
    };
    /// The client sent initialization more than once.
    pub const TOO_MANY_INIT: Self = Self {
        code: 4429,
        reason: "Too many initialisation requests",
    };
    /// The connection exceeded its concurrency or output capacity.
    pub const OVERLOADED: Self = Self {
        code: 1013,
        reason: "Connection capacity exceeded",
    };
    /// The peer did not answer a heartbeat.
    pub const PONG_TIMEOUT: Self = Self {
        code: 4408,
        reason: "Pong timeout",
    };
    /// The application is shutting down.
    pub const SHUTDOWN: Self = Self {
        code: 1001,
        reason: "Server shutting down",
    };
}

/// An owned operation envelope, retained while its variables borrow from it.
#[derive(Debug)]
pub struct Operation {
    /// Client-selected operation identifier.
    pub id: String,
    request: Yoke<Request<'static>, Box<RawValue>>,
}

impl Operation {
    /// Validated request borrowing the operation's own payload.
    #[must_use]
    pub fn request(&self) -> &Request<'_> {
        self.request.get()
    }

    /// Original GraphQL request JSON, including application extensions.
    #[must_use]
    pub fn payload(&self) -> &RawValue {
        self.request.backing_cart()
    }
}

/// A validated client message. Server-only message types are rejected.
#[derive(Debug)]
pub enum ClientMessage {
    /// Start application authentication; only one initialization is allowed.
    ConnectionInit {
        /// Application-defined connection parameters.
        payload: Option<serde_json::Map<String, Value>>,
    },
    /// Application heartbeat request.
    Ping {
        /// Optional object echoed by the receiving peer.
        payload: Option<serde_json::Map<String, Value>>,
    },
    /// Application heartbeat response.
    Pong {
        /// Optional application metadata.
        payload: Option<serde_json::Map<String, Value>>,
    },
    /// Start a query, mutation, or subscription.
    Subscribe(Operation),
    /// Cancel an operation; unknown IDs are ignored.
    Complete {
        /// Operation to cancel.
        id: String,
    },
}

impl ClientMessage {
    /// Decode a protocol message, requiring standard query-document envelopes.
    ///
    /// # Errors
    /// Returns `4400` for invalid JSON, message types, or payload field types.
    pub fn decode(text: &str) -> Result<Self, Close> {
        #[derive(Deserialize)]
        struct Envelope<T> {
            #[serde(rename = "type")]
            kind: String,
            id: Option<String>,
            payload: Option<T>,
        }
        if !text.trim_start().starts_with('{') {
            return Err(Close::INVALID);
        }
        let envelope = match serde_json::from_str::<Envelope<&RawValue>>(text) {
            Ok(envelope) => envelope,
            // RawValue rejects nested objects that start with Serde's raw
            // marker. For control messages, validate the envelope separately
            // so duplicate fields still fail, then decode the JSON as data.
            Err(error) if error.is_data() => {
                let envelope: Envelope<serde::de::IgnoredAny> =
                    serde_json::from_str(text).map_err(|_| Close::INVALID)?;
                let mut value =
                    gqlift::input::parse_json(text.as_bytes()).map_err(|_| Close::INVALID)?;
                return Self::control(&envelope.kind, value["payload"].take());
            }
            Err(_) => return Err(Close::INVALID),
        };
        if !crate::variables::valid_raw_strings_and_depth(text) {
            return Err(Close::INVALID);
        }
        let message = match envelope.kind.as_str() {
            "complete" => Self::Complete {
                id: envelope.id.ok_or(Close::INVALID)?,
            },
            "subscribe" => {
                let payload = envelope.payload.ok_or(Close::INVALID)?;
                let request =
                    Yoke::<Request<'static>, _>::try_attach_to_cart(payload.to_owned(), |raw| {
                        Request::decode_subscription(raw)
                    })
                    .map_err(|()| Close::INVALID)?;
                Self::Subscribe(Operation {
                    id: envelope.id.ok_or(Close::INVALID)?,
                    request,
                })
            }
            kind => {
                let payload = match envelope.payload {
                    Some(raw) => gqlift::input::parse_json(raw.get().as_bytes())
                        .map_err(|_| Close::INVALID)?,
                    None => Value::Null,
                };
                return Self::control(kind, payload);
            }
        };
        if matches!(&message, Self::Subscribe(operation) if operation.id.is_empty())
            || matches!(&message, Self::Complete { id } if id.is_empty())
        {
            return Err(Close::INVALID);
        }
        Ok(message)
    }

    fn control(kind: &str, value: Value) -> Result<Self, Close> {
        let payload = match value {
            Value::Null => None,
            Value::Object(map) => Some(map),
            _ => return Err(Close::INVALID),
        };
        match kind {
            "connection_init" => Ok(Self::ConnectionInit { payload }),
            "ping" => Ok(Self::Ping { payload }),
            "pong" => Ok(Self::Pong { payload }),
            _ => Err(Close::INVALID),
        }
    }
}

/// An outgoing protocol message. Encoded execution data stays raw JSON.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage<'a> {
    /// Authentication succeeded.
    ConnectionAck,
    /// Probe peer liveness.
    Ping,
    /// Answer a peer's heartbeat, preserving its optional payload.
    Pong {
        /// Echoed metadata.
        #[serde(skip_serializing_if = "Option::is_none")]
        payload: Option<&'a serde_json::Map<String, Value>>,
    },
    /// A complete GraphQL execution result, including any field errors.
    Next {
        /// Operation identifier.
        id: &'a str,
        /// Already-encoded GraphQL response.
        payload: &'a RawValue,
    },
    /// Terminal operation errors. No `complete` follows this message.
    Error {
        /// Operation identifier.
        id: &'a str,
        /// GraphQL error array.
        payload: &'a RawValue,
    },
    /// Normal operation completion.
    Complete {
        /// Operation identifier.
        id: &'a str,
    },
}

impl ServerMessage<'_> {
    /// Encode without decoding the generated execution response into a JSON DOM.
    #[must_use]
    #[allow(
        clippy::missing_panics_doc,
        reason = "Strings and validated raw JSON serialize infallibly into a String."
    )]
    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("protocol message JSON encoding")
    }
}

/// Extract the error array from an encoded GraphQL error response.
///
/// # Errors
/// Returns a JSON error if the response has no valid `errors` member.
pub fn errors(response: &[u8]) -> Result<&RawValue, serde_json::Error> {
    #[derive(Deserialize)]
    struct Errors<'a> {
        #[serde(borrow)]
        errors: &'a RawValue,
    }
    serde_json::from_slice::<Errors<'_>>(response).map(|response| response.errors)
}

/// Connection initialization and active operation IDs, without a server runtime.
#[derive(Debug, Default)]
pub struct Connection {
    initialized: bool,
    acknowledged: bool,
    operations: HashSet<String>,
}

impl Connection {
    /// Begin authentication, rejecting repeated initialization.
    /// # Errors
    /// Returns `4429` after the first initialization.
    pub fn initialize(&mut self) -> Result<(), Close> {
        if self.initialized {
            return Err(Close::TOO_MANY_INIT);
        }
        self.initialized = true;
        Ok(())
    }

    /// Mark successful authentication before queueing `connection_ack`.
    pub fn acknowledge(&mut self) {
        self.acknowledged = self.initialized;
    }

    /// Reserve an operation ID after authentication.
    /// # Errors
    /// Returns `4401` before acknowledgement or `4409` for an active ID.
    pub fn subscribe(&mut self, id: &str) -> Result<(), Close> {
        if !self.acknowledged {
            return Err(Close::UNAUTHORIZED);
        }
        if !self.operations.insert(id.to_owned()) {
            return Err(Close::DUPLICATE_ID);
        }
        Ok(())
    }

    /// Release an ID after cancellation or sending its terminal message.
    pub fn complete(&mut self, id: &str) {
        self.operations.remove(id);
    }
}
