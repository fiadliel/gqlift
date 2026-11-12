//! Error encoding shared by streaming transports.

use http::StatusCode;

use crate::http::MediaType;

/// Encode a terminal subscription failure as a GraphQL response without data.
/// Public application extensions are preserved; private backend causes are omitted.
#[must_use]
pub fn subscription_error(error: &gqlift::subscription::Error) -> Vec<u8> {
    use gqlift::subscription::Error;
    match error {
        Error::Input { source } => MediaType::Graphql.input_error(source).body,
        Error::Request { source }
        | Error::Source { source }
        | Error::Stream { source }
        | Error::Context { source } => {
            let mut body = b"{\"errors\":[".to_vec();
            source.encode_into(&mut body);
            body.extend_from_slice(b"]}");
            body
        }
        Error::NotSubscription => {
            MediaType::Graphql
                .error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "not_subscription",
                    "The selected operation is not a subscription.",
                )
                .body
        }
        Error::Encoding { .. } | Error::Endpoint { .. } => {
            MediaType::Graphql
                .error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "encoding_failed",
                    "The response could not be encoded.",
                )
                .body
        }
        Error::Timeout => {
            MediaType::Graphql
                .error(
                    StatusCode::GATEWAY_TIMEOUT,
                    "execution_timeout",
                    "The operation timed out.",
                )
                .body
        }
        _ => {
            MediaType::Graphql
                .error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "subscription_failed",
                    "The subscription failed.",
                )
                .body
        }
    }
}
