//! Operation identity, encoded execution responses, and errors.

use snafu::Snafu;

use crate::input::InputError;

/// Root execution policy shared by registered and interpreted operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Query roots may execute concurrently.
    Query,
    /// Mutation roots execute and complete serially.
    Mutation,
    /// A registered source produces separately executed event responses.
    Subscription,
}

/// Outcome of an encoded execution response, independent of HTTP policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionStatus {
    /// Data was encoded without field errors.
    Success,
    /// Data and field errors were encoded, including when data is null.
    FieldErrors,
    /// Request policy rejected the operation before any resolvers ran.
    RequestError,
}

/// Status and immutable response policy produced by one encoded execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionResult {
    /// Whether execution succeeded, had field errors, or was rejected.
    pub status: ExecutionStatus,
    /// Final cache constraints. Failures, mutations, and subscriptions use no-store.
    pub cache_policy: crate::CachePolicy,
    /// Request header dependencies captured from the completed execution.
    pub vary: crate::Vary,
}

impl ExecutionResult {
    /// Pair this execution's metadata with its encoded GraphQL body.
    #[must_use]
    pub fn with_body(self, body: Vec<u8>) -> EncodedResponse {
        EncodedResponse {
            body,
            status: self.status,
            cache_policy: self.cache_policy,
            vary: self.vary,
        }
    }
}

/// An owned GraphQL JSON response, independent of execution resources.
#[derive(Clone)]
pub struct EncodedResponse {
    /// Complete JSON response bytes, including the data envelope and field errors.
    pub body: Vec<u8>,
    /// Whether execution succeeded, had field errors, or was rejected.
    pub status: ExecutionStatus,
    /// Final cache constraints. Failures, mutations, and subscriptions use no-store.
    pub cache_policy: crate::CachePolicy,
    /// Request header dependencies captured from the completed execution.
    pub vary: crate::Vary,
}

impl EncodedResponse {
    /// Borrow the encoded JSON body as UTF-8 text without copying it.
    ///
    /// # Errors
    /// Returns an error if the public [`Self::body`] bytes contain invalid UTF-8.
    /// Responses produced by Gqlift's JSON encoder contain valid UTF-8.
    pub fn body_str(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.body)
    }
}

impl std::fmt::Debug for EncodedResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncodedResponse")
            .field("body", &String::from_utf8_lossy(&self.body))
            .field("status", &self.status)
            .field("cache_policy", &self.cache_policy)
            .field("vary", &self.vary)
            .finish()
    }
}

/// Metadata for an actual compiled operation, represented by the generated
/// `schema::registered::Operation` in the application's schema module.
pub trait Registered: Copy + Send + Sync + 'static {
    /// Every operation compiled into this schema.
    const ALL: &'static [Self];
    /// Exact, case-sensitive GraphQL operation name.
    fn name(self) -> &'static str;
    /// Unique persisted document identifier assigned at build time.
    fn document_id(self) -> &'static str;
    /// Canonical selected operation and its reachable fragment definitions.
    fn document(self) -> &'static str;
    /// Root execution policy.
    fn kind(self) -> Kind;
}

/// A failure binding, dispatching, or encoding an operation.
#[derive(Debug, Snafu)]
pub enum Error {
    /// A subscription was passed to the single-response execution bridge.
    #[snafu(display("Use the subscription's run entry point with a streaming transport."))]
    SubscriptionRequiresStream,
    /// A runtime plan was passed to a schema without generated runtime dispatch.
    #[snafu(display(
        "The schema was generated without runtime dispatch. Enable the `interpreter` Cargo feature on `gqlift` and rebuild."
    ))]
    DynamicDisabled,
    /// Invalid variables; no resolver has run.
    #[snafu(display("Invalid operation variables."))]
    #[snafu(context(false))]
    Input {
        /// Retained coercion diagnostic.
        source: InputError,
    },
    /// The completed response could not be encoded.
    #[snafu(display("The response could not be encoded."))]
    Encoding {
        /// Retained encoder failure.
        source: serde_json::Error,
    },
}
