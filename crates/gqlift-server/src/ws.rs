//! Runtime-independent `graphql-transport-ws` messages and connection state.
//!
//! Adapters own sockets, deadlines, authentication, and operation futures. An
//! operation ID remains reserved until its terminal frame is sent or the client
//! cancels it. Cancellation must also invalidate queued frames for that operation.

use std::collections::HashSet;

use serde_json::Value;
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
    request: Yoke<Request<'static>, Box<str>>,
}

impl Operation {
    /// Validated request borrowing the operation's own payload.
    #[must_use]
    pub fn request(&self) -> &Request<'_> {
        self.request.get()
    }

    /// Original GraphQL request JSON, including application extensions.
    #[must_use]
    pub fn payload(&self) -> &str {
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
    /// Decode a protocol message, accepting query text or persisted IDs.
    ///
    /// # Errors
    /// Returns `4400` for invalid JSON, message types, or payload field types.
    pub fn decode(text: &str) -> Result<Self, Close> {
        Self::decode_with_options(text, crate::http::RequestOptions::default())
    }

    /// Decode with the route's document policy.
    ///
    /// # Errors
    /// Returns `4400` for malformed messages or disallowed document representations.
    pub fn decode_with_options(
        text: &str,
        options: crate::http::RequestOptions,
    ) -> Result<Self, Close> {
        let [kind, id, payload] = crate::variables::unique_fields(text, ["type", "id", "payload"])
            .ok_or(Close::INVALID)?;
        let crate::variables::Text(kind) =
            serde_json::from_str(kind.ok_or(Close::INVALID)?).map_err(|_| Close::INVALID)?;
        let id = id
            .filter(|&raw| raw != "null")
            .map(serde_json::from_str::<String>)
            .transpose()
            .map_err(|_| Close::INVALID)?;
        let payload = payload.filter(|&raw| raw != "null");
        if !crate::variables::valid_raw_strings_and_depth(text) {
            return Err(Close::INVALID);
        }
        let message = match kind.as_ref() {
            "complete" => Self::Complete {
                id: id.ok_or(Close::INVALID)?,
            },
            "subscribe" => {
                let payload = payload.ok_or(Close::INVALID)?;
                let request = Yoke::<Request<'static>, _>::try_attach_to_cart(
                    Box::<str>::from(payload),
                    |raw| Request::decode_subscription(raw, options),
                )
                .map_err(|()| Close::INVALID)?;
                Self::Subscribe(Operation {
                    id: id.ok_or(Close::INVALID)?,
                    request,
                })
            }
            kind => {
                let payload = match payload {
                    Some(raw) => {
                        gqlift::input::parse_json(raw.as_bytes()).map_err(|_| Close::INVALID)?
                    }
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

/// A complete JSON value ready to embed in an outgoing WebSocket frame.
#[derive(Clone, Copy, Debug)]
pub struct Payload<'a>(&'a str);

impl<'a> Payload<'a> {
    /// Borrow an encoded response without constructing a JSON tree.
    ///
    /// # Errors
    /// Returns an error if the bytes aren't UTF-8 or don't contain exactly one JSON value.
    pub fn parse(bytes: &'a [u8]) -> serde_json::Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(serde::de::Error::custom)?;
        // Generated responses can exceed the input depth budget. Check syntax
        // iteratively without imposing a request limit on execution results.
        serde_json::from_str::<serde::de::IgnoredAny>(text)?;
        Ok(Self(text.trim()))
    }

    /// Borrow the encoded JSON without surrounding whitespace.
    #[must_use]
    pub fn as_str(self) -> &'a str {
        self.0
    }
}

/// An outgoing protocol message. Encoded execution data stays raw JSON.
#[derive(Clone, Copy, Debug)]
pub enum ServerMessage<'a> {
    /// Authentication succeeded.
    ConnectionAck,
    /// Probe peer liveness.
    Ping,
    /// Answer a peer's heartbeat, preserving its optional payload.
    Pong {
        /// Echoed metadata.
        payload: Option<&'a serde_json::Map<String, Value>>,
    },
    /// A complete GraphQL execution result, including any field errors.
    Next {
        /// Operation identifier.
        id: &'a str,
        /// Already-encoded GraphQL response.
        payload: Payload<'a>,
    },
    /// Terminal operation errors. No `complete` follows this message.
    Error {
        /// Operation identifier.
        id: &'a str,
        /// GraphQL error array.
        payload: Payload<'a>,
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
        let (kind, id, payload) = match *self {
            Self::ConnectionAck => return r#"{"type":"connection_ack"}"#.into(),
            Self::Ping => return r#"{"type":"ping"}"#.into(),
            Self::Pong { payload: None } => return r#"{"type":"pong"}"#.into(),
            Self::Pong {
                payload: Some(value),
            } => {
                let json = serde_json::to_string(value).expect("JSON object");
                return format!(r#"{{"type":"pong","payload":{json}}}"#);
            }
            Self::Next { id, payload } => ("next", id, Some(payload)),
            Self::Error { id, payload } => ("error", id, Some(payload)),
            Self::Complete { id } => ("complete", id, None),
        };
        let id = serde_json::to_string(id).expect("JSON string");
        match payload {
            Some(Payload(json)) => format!(r#"{{"type":"{kind}","id":{id},"payload":{json}}}"#),
            None => format!(r#"{{"type":"{kind}","id":{id}}}"#),
        }
    }
}

/// Extract the error array from an encoded GraphQL error response.
///
/// # Errors
/// Returns a JSON error if the response has no valid `errors` member.
pub fn errors(response: &[u8]) -> serde_json::Result<Payload<'_>> {
    let text = std::str::from_utf8(response).map_err(serde::de::Error::custom)?;
    let Some([Some(raw)]) = crate::variables::unique_fields(text, ["errors"]) else {
        return Err(serde::de::Error::custom("expected a single errors field"));
    };
    if !raw.starts_with('[') {
        return Err(serde::de::Error::custom("expected an errors array"));
    }
    Ok(Payload(raw))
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
