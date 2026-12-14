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

use crate::{BufferError, RouteOptions, buffer_limited};

/// `Origin` header policy for stateless MCP HTTP requests.
///
/// MCP Streamable HTTP servers must validate the `Origin` header on incoming
/// requests and reject untrusted origins with HTTP `403 Forbidden` to prevent
/// DNS rebinding attacks. Requests without an `Origin` header (such as
/// non-browser CLI or server-to-server MCP clients) are permitted under all
/// variants.
///
/// [`Self::AllowList`] compares origins per RFC 6454 (scheme, host, and
/// effective port, normalizing default `http` `:80` and `https` `:443`),
/// supports `"null"`, and permits `:*` port wildcards (for example,
/// `"http://localhost:*"`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpOriginPolicy {
    /// Reject any request that includes an `Origin` header with `403 Forbidden`.
    ///
    /// This is the safe default for non-browser MCP clients.
    #[default]
    DenyAll,
    /// Permit `Origin` headers matching one of the configured RFC 6454 origins
    /// (supports default port normalization, `"null"`, and `:*` port wildcards).
    AllowList(Vec<String>),
    /// Permit any `Origin` header. Use only when an upstream middleware already
    /// enforces origin validation.
    AllowAny,
}

impl McpOriginPolicy {
    fn permits(&self, headers: &HeaderMap) -> bool {
        let mut origins = headers.get_all(header::ORIGIN).iter();
        let Some(origin) = origins.next() else {
            return true;
        };
        if origins.next().is_some() {
            return false;
        }
        let Ok(origin) = origin.to_str() else {
            return false;
        };
        let origin = origin.trim();
        match self {
            Self::DenyAll => false,
            Self::AllowList(allowed) => {
                let Some(parsed) = ParsedOrigin::parse(origin, false) else {
                    return false;
                };
                allowed
                    .iter()
                    .filter_map(|pattern| ParsedOrigin::parse(pattern.trim(), true))
                    .any(|pattern| pattern.matches(&parsed))
            }
            Self::AllowAny => true,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedOrigin {
    Null,
    Tuple {
        scheme: String,
        host: String,
        port: Option<u16>,
        wildcard_port: bool,
    },
}

impl ParsedOrigin {
    fn parse(input: &str, allow_wildcard_port: bool) -> Option<Self> {
        if input == "null" {
            return Some(Self::Null);
        }
        let (scheme, rest) = input.split_once("://")?;
        if scheme.is_empty() || rest.is_empty() || rest.contains(['/', '?', '#']) {
            return None;
        }
        let scheme = scheme.to_ascii_lowercase();
        let default_port = match scheme.as_str() {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        };
        let (host_part, port_part) = split_host_port(rest)?;
        if host_part.is_empty() {
            return None;
        }
        let (port, wildcard_port) = match port_part {
            None => (default_port, false),
            Some("*") if allow_wildcard_port => (None, true),
            Some(digits) => (Some(digits.parse::<u16>().ok()?), false),
        };
        Some(Self::Tuple {
            scheme,
            host: host_part.to_ascii_lowercase(),
            port,
            wildcard_port,
        })
    }

    fn matches(&self, incoming: &Self) -> bool {
        match (self, incoming) {
            (Self::Null, Self::Null) => true,
            (
                Self::Tuple {
                    scheme: a_scheme,
                    host: a_host,
                    port: a_port,
                    wildcard_port,
                },
                Self::Tuple {
                    scheme: b_scheme,
                    host: b_host,
                    port: b_port,
                    ..
                },
            ) => a_scheme == b_scheme && a_host == b_host && (*wildcard_port || a_port == b_port),
            _ => false,
        }
    }
}

fn split_host_port(authority: &str) -> Option<(&str, Option<&str>)> {
    if authority.contains('@') {
        return None;
    }
    if authority.starts_with('[') {
        let end = authority.find(']')?;
        let host = &authority[..=end];
        let rest = &authority[end + 1..];
        if rest.is_empty() {
            Some((host, None))
        } else if let Some(port) = rest.strip_prefix(':') {
            Some((host, Some(port)))
        } else {
            None
        }
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return None;
        }
        Some((host, Some(port)))
    } else {
        Some((authority, None))
    }
}

fn same_authority(left: &str, right: &str, default_port: Option<u16>) -> bool {
    let (Some((a, port_a)), Some((b, port_b))) = (split_host_port(left), split_host_port(right))
    else {
        return false;
    };
    let port = |raw: Option<&str>| raw.map(str::parse::<u16>).transpose();
    matches!((port(port_a), port(port_b)), (Ok(x), Ok(y))
        if a.eq_ignore_ascii_case(b) && x.or(default_port) == y.or(default_port))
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
    /// Entries without a port match any port; entries with `:port` require that port.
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
        let raw = match (uri.authority(), host) {
            (Some(authority), host) => {
                if let Some(host) = host {
                    let default_port = match uri.scheme_str() {
                        Some("https") => Some(443),
                        Some("http") => Some(80),
                        _ => None,
                    };
                    if !same_authority(host, authority.as_str(), default_port) {
                        return false;
                    }
                }
                authority.as_str()
            }
            (None, Some(host)) => host,
            (None, None) => return matches!(self, Self::AllowAny),
        };
        let Some((host, port)) = split_host_port(raw.trim()) else {
            return false;
        };
        if let Some(port) = port
            && port.parse::<u16>().is_err()
        {
            return false;
        }
        match self {
            Self::AllowAny => true,
            Self::LoopbackOnly => {
                host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]"
            }
            Self::AllowList(allowed) => allowed.iter().any(|entry| {
                let Some((allowed_host, allowed_port)) = split_host_port(entry.trim()) else {
                    return false;
                };
                host.eq_ignore_ascii_case(allowed_host)
                    && match allowed_port {
                        None | Some("*") => true,
                        Some(expected_port) => port == Some(expected_port),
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
/// [`RouteOptions::mcp_origins`] (defaulting to [`McpOriginPolicy::DenyAll`]),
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
        let metadata = RequestMetadata {
            require_routing_headers: true,
            protocol_version,
            method,
            name,
        };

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
