//! Stateless Streamable HTTP MCP (`2026-07-28`) extractor and response for Axum.

use axum::{
    body::Bytes,
    extract::{FromRequest, Request},
    http::{HeaderMap, Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use gqlift::IntoResolverContext;
use gqlift_mcp::{JsonRpcOutcome, McpServer, RequestMetadata};
use serde_json::{Value, json};

use crate::{
    BufferError, RouteOptions, buffer_limited,
    origin::{Port, default_port, split_host_port},
};

fn request_authority(raw: &str, default: Option<u16>) -> Option<(&str, Option<u16>)> {
    let (host, port) = split_host_port(raw)?;
    match port {
        Port::Implicit => Some((host, default)),
        Port::Number(port) => Some((host, Some(port))),
        Port::Any => None,
    }
}

/// Host policy for stateless MCP HTTP requests.
///
/// The request URI's authority takes precedence. If the request also
/// carries a `Host` header, the host and port must agree.
///
/// Defaults to [`Self::AllowAny`] so deployed HTTP servers behind proxies or
/// load balancers work out of the box. For local servers (where DNS rebinding
/// attacks can target clients that omit `Origin`), configure
/// [`Self::LoopbackOnly`] or [`Self::AllowList`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpHostPolicy {
    /// Permit any `Host` header (or requests without `Host`, such as unit tests).
    #[default]
    AllowAny,
    /// Permit only loopback hosts (`localhost`, `127.0.0.1`, `[::1]`) with any port.
    LoopbackOnly,
    /// Permit only `Host` values matching one of the configured hosts.
    /// Entries without a port match any port. Explicit ports match numerically,
    /// using the URI scheme's default when the request omits the port.
    AllowList(Vec<String>),
}

impl McpHostPolicy {
    fn permits(&self, headers: &HeaderMap, uri: &axum::http::Uri) -> bool {
        let mut hosts = headers.get_all(header::HOST).iter();
        let host = hosts.next();
        if hosts.next().is_some() {
            return false;
        }
        let host = match host.map(axum::http::HeaderValue::to_str).transpose() {
            Ok(value) => value.map(str::trim),
            Err(_) => return false,
        };
        let default = uri.scheme_str().and_then(default_port);
        let authority = uri.authority().map(axum::http::uri::Authority::as_str);
        let Some(raw) = authority.or(host) else {
            return matches!(self, Self::AllowAny);
        };
        let Some((name, port)) = request_authority(raw, default) else {
            return false;
        };
        if let (Some(_), Some(header)) = (authority, host) {
            let Some((other, other_port)) = request_authority(header, default) else {
                return false;
            };
            if !name.eq_ignore_ascii_case(other) || port != other_port {
                return false;
            }
        }
        match self {
            Self::AllowAny => true,
            Self::LoopbackOnly => {
                name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "[::1]"
            }
            Self::AllowList(allowed) => allowed.iter().any(|entry| {
                let Some((allowed_host, allowed_port)) = split_host_port(entry.trim()) else {
                    return false;
                };
                name.eq_ignore_ascii_case(allowed_host)
                    && match allowed_port {
                        Port::Implicit | Port::Any => true,
                        Port::Number(expected) => port == Some(expected),
                    }
            }),
        }
    }
}

/// An owned stateless MCP `2026-07-28` JSON-RPC HTTP request.
///
/// Put this body-consuming extractor last in an ordinary Axum handler alongside
/// `State`, `Extension`, or auth extractors such as `huskarl_axum`'s
/// `ValidatedToken<Claims>`. Enforces `POST`, `Origin` validation via
/// [`RouteOptions::mcp_origins`] (defaulting to [`crate::McpOriginPolicy::DenyAll`]),
/// `Host` validation via [`RouteOptions::mcp_hosts`], `MCP-Protocol-Version`,
/// `application/json`, and Axum's `DefaultBodyLimit`.
#[derive(Debug)]
pub struct McpRequest {
    parts: Parts,
    body: Bytes,
}

/// An HTTP response produced by executing an [`McpRequest`].
#[derive(Debug)]
pub struct McpResponse {
    status: StatusCode,
    allow: Option<&'static str>,
    body: Option<Vec<u8>>,
}

impl McpResponse {
    fn json(status: StatusCode, value: &Value) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_else(|_| {
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"Internal serialization error"}}"#.to_vec()
        });
        Self {
            status,
            allow: None,
            body: Some(body),
        }
    }

    fn accepted() -> Self {
        Self {
            status: StatusCode::ACCEPTED,
            allow: None,
            body: None,
        }
    }

    fn http_error(
        status: StatusCode,
        id: &Value,
        code: i64,
        message: &str,
        allow: Option<&'static str>,
    ) -> Self {
        let mut response = Self::json(
            status,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": code,
                    "message": message,
                }
            }),
        );
        response.allow = allow;
        response
    }
}

impl IntoResponse for McpResponse {
    fn into_response(self) -> Response {
        let mut builder = Response::builder()
            .status(self.status)
            .header(header::CACHE_CONTROL, "no-store");
        if let Some(allow) = self.allow {
            builder = builder.header(header::ALLOW, allow);
        }
        match self.body {
            Some(bytes) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(bytes.into())
                .expect("valid MCP JSON response"),
            None => builder
                .body(axum::body::Body::empty())
                .expect("valid empty MCP response"),
        }
    }
}

fn single_header_str<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, ()> {
    let mut values = headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(());
    }
    first.to_str().map(|s| Some(s.trim())).map_err(|_| ())
}

impl<S: Send + Sync> FromRequest<S> for McpRequest {
    type Rejection = McpResponse;

    async fn from_request(request: Request, _: &S) -> Result<Self, Self::Rejection> {
        let options = RouteOptions::from_extensions(request.extensions());
        if !options.mcp_origins.permits(request.headers()) {
            return Err(McpResponse::http_error(
                StatusCode::FORBIDDEN,
                &Value::Null,
                -32600,
                "Origin header is not allowed for MCP requests.",
                None,
            ));
        }
        if !options.mcp_hosts.permits(request.headers(), request.uri()) {
            return Err(McpResponse::http_error(
                StatusCode::FORBIDDEN,
                &Value::Null,
                -32600,
                "Host header is not allowed for MCP requests.",
                None,
            ));
        }
        if request.method() != Method::POST {
            return Err(McpResponse::http_error(
                StatusCode::METHOD_NOT_ALLOWED,
                &Value::Null,
                -32600,
                "Use POST for stateless MCP requests.",
                Some("POST"),
            ));
        }
        // Reject any explicitly supplied unsupported `MCP-Protocol-Version`
        // immediately with 400 + `-32022`. A missing header is allowed through
        // extraction so pre-2026 `initialize` probes can receive `-32022`; the
        // dispatcher enforces the required header for all other requests.
        match single_header_str(request.headers(), "mcp-protocol-version") {
            Ok(None) => {}
            Ok(Some(version)) if gqlift_mcp::SUPPORTED_PROTOCOL_VERSIONS.contains(&version) => {}
            Ok(Some(version)) => {
                return Err(McpResponse::json(
                    StatusCode::BAD_REQUEST,
                    &gqlift_mcp::unsupported_version_error_body(&Value::Null, version),
                ));
            }
            Err(()) => {
                return Err(McpResponse::http_error(
                    StatusCode::BAD_REQUEST,
                    &Value::Null,
                    gqlift_mcp::HEADER_MISMATCH_ERROR,
                    "Invalid MCP-Protocol-Version header.",
                    None,
                ));
            }
        }
        if !gqlift_server::http::is_json_content_type(request.headers()) {
            return Err(McpResponse::http_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                &Value::Null,
                -32600,
                "MCP requests require Content-Type: application/json.",
                None,
            ));
        }
        let (parts, body) = buffer_limited(request).await.map_err(|error| match error {
            BufferError::TooLarge => McpResponse::http_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                &Value::Null,
                -32600,
                "MCP request body exceeds configured limit.",
                None,
            ),
            BufferError::Read(_) => McpResponse::http_error(
                StatusCode::BAD_REQUEST,
                &Value::Null,
                -32700,
                "Failed to read MCP request body.",
                None,
            ),
        })?;
        Ok(Self { parts, body })
    }
}

impl McpRequest {
    /// Inspect HTTP headers, URI, and extensions before execution.
    #[must_use]
    pub fn parts(&self) -> &Parts {
        &self.parts
    }

    /// Execute this MCP JSON-RPC request with the route timeout. An explicit
    /// context budget overrides route limits and includes the tool reply envelope.
    pub async fn execute<'a, A, C, L>(
        &self,
        server: &McpServer<A, C, L>,
        api: &A,
        context: impl IntoResolverContext<'a, C, L>,
    ) -> McpResponse
    where
        C: Sync + 'a,
        L: Sync + 'a,
    {
        let Ok(protocol_version) = single_header_str(&self.parts.headers, "mcp-protocol-version")
        else {
            return McpResponse::http_error(
                StatusCode::BAD_REQUEST,
                &Value::Null,
                gqlift_mcp::HEADER_MISMATCH_ERROR,
                "Invalid MCP-Protocol-Version header.",
                None,
            );
        };
        let Ok(method) = single_header_str(&self.parts.headers, "mcp-method") else {
            return McpResponse::http_error(
                StatusCode::BAD_REQUEST,
                &Value::Null,
                gqlift_mcp::HEADER_MISMATCH_ERROR,
                "Invalid Mcp-Method header.",
                None,
            );
        };
        let Ok(name) = single_header_str(&self.parts.headers, "mcp-name") else {
            return McpResponse::http_error(
                StatusCode::BAD_REQUEST,
                &Value::Null,
                gqlift_mcp::HEADER_MISMATCH_ERROR,
                "Invalid Mcp-Name header.",
                None,
            );
        };
        let metadata = RequestMetadata::builder()
            .require_routing_headers(true)
            .maybe_protocol_version(protocol_version)
            .maybe_method(method)
            .maybe_name(name)
            .build();

        let options = RouteOptions::from_extensions(&self.parts.extensions);
        let mut fallback = None;
        let context = options.apply_limits(context.into_resolver_context(), &mut fallback);
        match options
            .run_with_timeout(
                server.encode_jsonrpc_with_metadata(&self.body, &metadata, api, context),
            )
            .await
        {
            Ok(JsonRpcOutcome::Response(body)) => McpResponse {
                status: StatusCode::OK,
                allow: None,
                body: Some(body),
            },
            Ok(JsonRpcOutcome::ProtocolError(value)) => {
                let status = if value
                    .get("error")
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_i64)
                    == Some(gqlift_mcp::METHOD_NOT_FOUND_ERROR)
                {
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::BAD_REQUEST
                };
                McpResponse::json(status, &value)
            }
            Ok(JsonRpcOutcome::Accepted) => McpResponse::accepted(),
            Err(_) => {
                let id = gqlift_mcp::request_id(&self.body).unwrap_or(Value::Null);
                McpResponse::http_error(
                    StatusCode::GATEWAY_TIMEOUT,
                    &id,
                    -32603,
                    "The MCP tool execution timed out.",
                    None,
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderValue, Uri};

    use super::*;
    use crate::McpOriginPolicy;

    #[test]
    fn duplicate_origin_headers_are_rejected() {
        let mut headers = HeaderMap::new();
        headers.append(header::ORIGIN, HeaderValue::from_static("https://a.test"));
        headers.append(header::ORIGIN, HeaderValue::from_static("https://b.test"));
        let policy = McpOriginPolicy::AllowList(vec!["https://a.test".into()]);
        assert!(!policy.permits(&headers));
        assert!(!McpOriginPolicy::AllowAny.permits(&headers));
    }

    #[test]
    fn host_policy_rejects_duplicate_host_and_supports_http2_authority() {
        let mut duplicate = HeaderMap::new();
        duplicate.append(header::HOST, HeaderValue::from_static("localhost:3000"));
        duplicate.append(header::HOST, HeaderValue::from_static("evil.test"));
        assert!(!McpHostPolicy::LoopbackOnly.permits(&duplicate, &Uri::default()));

        let empty = HeaderMap::new();
        let loopback: Uri = "https://localhost:3000/".parse().unwrap();
        let remote: Uri = "https://example.com:443/".parse().unwrap();
        assert!(McpHostPolicy::LoopbackOnly.permits(&empty, &loopback));
        assert!(!McpHostPolicy::LoopbackOnly.permits(&empty, &remote));
    }

    #[test]
    fn host_policies_reject_userinfo_in_uri_and_host_header() {
        let uri: Uri = "http://user@localhost:3000/mcp".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::HOST,
            HeaderValue::from_static("user@localhost:3000"),
        );
        for policy in [
            McpHostPolicy::AllowAny,
            McpHostPolicy::LoopbackOnly,
            McpHostPolicy::AllowList(vec!["localhost".into()]),
        ] {
            assert!(!policy.permits(&HeaderMap::new(), &uri));
            assert!(!policy.permits(&headers, &Uri::default()));
            assert!(!policy.permits(&headers, &uri));
        }
    }

    #[test]
    fn host_policy_checks_nonempty_hosts_and_numeric_ports() {
        let mut headers = HeaderMap::new();
        for host in ["", " ", ":8080", "[]", "[]:8080"] {
            headers.insert(header::HOST, HeaderValue::from_static(host));
            assert!(!McpHostPolicy::AllowAny.permits(&headers, &Uri::default()));
        }
        let policy = McpHostPolicy::AllowList(vec!["localhost:443".into()]);
        headers.insert(header::HOST, HeaderValue::from_static("localhost:0443"));
        assert!(policy.permits(&headers, &Uri::default()));
        headers.insert(header::HOST, HeaderValue::from_static("localhost"));
        assert!(policy.permits(&headers, &"https://localhost/".parse().unwrap()));
        assert!(!policy.permits(&headers, &"http://localhost/".parse().unwrap()));
        assert!(!policy.permits(&headers, &Uri::default()));
    }

    #[test]
    fn host_must_agree_with_the_request_authority() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("LOCALHOST:443"));
        for policy in [
            McpHostPolicy::LoopbackOnly,
            McpHostPolicy::AllowList(vec!["localhost".into()]),
            McpHostPolicy::AllowAny,
        ] {
            for (url, allowed) in [
                ("https://localhost/", true),
                ("https://localhost:443/", true),
                ("https://localhost:3000/", false),
                ("http://localhost/", false),
                ("https://example.com/", false),
            ] {
                assert_eq!(
                    policy.permits(&headers, &url.parse().unwrap()),
                    allowed,
                    "{url}"
                );
            }
        }
    }

    #[test]
    fn json_content_type_rejects_non_utf8_and_duplicates() {
        let mut ok = HeaderMap::new();
        ok.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=UTF-8"),
        );
        assert!(gqlift_server::http::is_json_content_type(&ok));

        let mut bad_charset = HeaderMap::new();
        bad_charset.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=iso-8859-1"),
        );
        assert!(!gqlift_server::http::is_json_content_type(&bad_charset));

        let mut dup = HeaderMap::new();
        dup.append(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        dup.append(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        assert!(!gqlift_server::http::is_json_content_type(&dup));
    }
}
