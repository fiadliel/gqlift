//! Fixed JSON endpoints: registration, request extraction, and HTTP execution.

mod error;
mod execution;
mod handler;
mod registration;
mod request;
mod routing;
#[cfg(feature = "sse")]
mod stream;
#[cfg(feature = "sse")]
pub use stream::EndpointStreamResponse;

pub use error::{
    EndpointConfigurationError, EndpointError, EndpointErrorKind, EndpointErrorPolicyExt,
};
pub use execution::EndpointResponse;
pub use gqlift_openapi::{
    EndpointErrorDetails, EndpointErrorFormat, EndpointErrorPolicy, EndpointPolicyError,
    EndpointProblem,
};
pub use handler::EndpointHandler;
pub use registration::{EndpointRegistrationError, EndpointRouter};
pub use request::EndpointRequest;
pub use routing::endpoint_route;
