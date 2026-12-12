//! HTTP input extraction and request metadata for fixed endpoints.

use axum::{
    extract::{FromRequest, FromRequestParts, Path, Request},
    http::{header, request::Parts},
};
use compact_str::CompactString;
use gqlift::input::VariableValues;
use gqlift_server::IndexedJson;

use super::{EndpointError, EndpointErrorKind, routing::permits_method};
use crate::{BufferError, RouteOptions, buffer_limited};

/// URL-decoded path/query pairs and an optional validated JSON body.
///
/// Put this body-consuming extractor last in a handler. It preserves repeated
/// query keys and honors Axum's `DefaultBodyLimit`. Empty bodies are absent;
/// nonempty bodies require `application/json`. Call [`Self::execute`] with the
/// endpoint shared by the handler and its `OpenAPI` document. By default only
/// GET, HEAD, and POST are extracted. [`super::endpoint_route`] and [`super::EndpointRouter`]
/// explicitly authorize their declared method, including PUT/PATCH/DELETE.
/// Without a helper, the endpoint's declared method is checked later by
/// [`Self::execute`]; extraction failures can precede its method rejection.
/// Other methods retain only HTTP metadata: extraction skips the body and
/// parameters, and execution rejects them with the operation's correct `Allow`.
/// For these methods, [`Self::path`] and [`Self::query`] are empty slices and
/// [`Self::body`] is `None`; handlers bypassing execution must enforce method policy.
#[derive(Debug)]
pub struct EndpointRequest {
    pub(super) parts: Parts,
    pub(super) path: Vec<(CompactString, CompactString)>,
    pub(super) query: Vec<(CompactString, CompactString)>,
    body: Option<IndexedJson>,
}

impl<S: Send + Sync> FromRequest<S> for EndpointRequest {
    type Rejection = EndpointError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let policy = RouteOptions::from_extensions(request.extensions()).endpoint_errors;
        Self::extract(request, state)
            .await
            .map_err(|kind| EndpointError::from_policy(&policy, kind))
    }
}

impl EndpointRequest {
    async fn extract<S: Send + Sync>(
        request: Request,
        state: &S,
    ) -> Result<Self, EndpointErrorKind> {
        if !permits_method(request.method(), request.extensions()) {
            let (parts, _body) = request.into_parts();
            return Ok(Self {
                parts,
                path: Vec::new(),
                query: Vec::new(),
                body: None,
            });
        }
        if !valid_percent_escapes(request.uri().path()) {
            return Err(EndpointErrorKind::PathEncoding);
        }
        let (mut parts, body) = request.into_parts();
        let Path(path) =
            Path::<Vec<(CompactString, CompactString)>>::from_request_parts(&mut parts, state)
                .await
                .map_err(EndpointErrorKind::Path)?;
        let (parts, bytes) = buffer_limited(Request::from_parts(parts, body))
            .await
            .map_err(|error| match error {
                BufferError::TooLarge => EndpointErrorKind::BodyTooLarge,
                BufferError::Read(source) => EndpointErrorKind::BodyRead(source),
            })?;
        let body = if bytes.is_empty() {
            None
        } else {
            if parts
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_none_or(|value| {
                    !value
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("application/json")
                })
            {
                return Err(EndpointErrorKind::UnsupportedMediaType);
            }
            Some(IndexedJson::parse(bytes).map_err(EndpointErrorKind::Json)?)
        };
        let query = decode_query(parts.uri.query().unwrap_or(""))?;
        Ok(Self {
            parts,
            path,
            query,
            body,
        })
    }
}

fn valid_percent_escapes(value: &str) -> bool {
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%'
            && !(bytes.next().is_some_and(|byte| byte.is_ascii_hexdigit())
                && bytes.next().is_some_and(|byte| byte.is_ascii_hexdigit()))
        {
            return false;
        }
    }
    true
}

fn decode_query(query: &str) -> Result<Vec<(CompactString, CompactString)>, EndpointErrorKind> {
    fn hex(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    fn decode(component: &str) -> Result<CompactString, EndpointErrorKind> {
        if !component.contains(['%', '+']) {
            return Ok(component.into());
        }
        let mut bytes = component.bytes();
        let mut decoded = Vec::with_capacity(component.len());
        while let Some(byte) = bytes.next() {
            decoded.push(match byte {
                b'+' => b' ',
                b'%' => {
                    let high = bytes
                        .next()
                        .and_then(hex)
                        .ok_or(EndpointErrorKind::QueryEncoding)?;
                    let low = bytes
                        .next()
                        .and_then(hex)
                        .ok_or(EndpointErrorKind::QueryEncoding)?;
                    high * 16 + low
                }
                byte => byte,
            });
        }
        String::from_utf8(decoded)
            .map(CompactString::from)
            .map_err(|_| EndpointErrorKind::QueryEncoding)
    }
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            Ok((decode(key)?, decode(value)?))
        })
        .collect()
}

impl EndpointRequest {
    /// HTTP metadata and extensions, available for application resource construction.
    #[must_use]
    pub fn parts(&self) -> &Parts {
        &self.parts
    }

    /// URL-decoded path values, retained for custom execution pipelines.
    #[must_use]
    pub fn path(&self) -> &[(CompactString, CompactString)] {
        &self.path
    }

    /// URL-decoded query values, preserving repeated keys and order.
    #[must_use]
    pub fn query(&self) -> &[(CompactString, CompactString)] {
        &self.query
    }

    /// Validated JSON bytes, or absence for an empty request body.
    #[must_use]
    pub fn body(&self) -> Option<&[u8]> {
        self.body.as_ref().map(IndexedJson::as_bytes)
    }

    // Borrow after extraction so the request can move into a subscription.
    // Syntax was checked during extraction. A non-object is a binding error.
    pub(super) fn variables(&self) -> Option<&dyn VariableValues> {
        self.body.as_ref().map(|body| body as &dyn VariableValues)
    }
}
