//! Shared browser origin checks and authority parsing.

use axum::http::{HeaderMap, header};

/// Browser origin policy for HTTP requests and WebSocket upgrades.
/// Requests without an Origin header are permitted under all variants.
///
/// [`Self::AllowList`] compares origins per RFC 6454 (scheme, host, and
/// effective port, normalizing default `http` `:80` and `https` `:443`),
/// supports `"null"`, and permits `:*` port wildcards (for example,
/// `"http://localhost:*"`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum OriginPolicy {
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

impl OriginPolicy {
    pub(crate) fn permits(&self, headers: &HeaderMap) -> bool {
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
        let (host_part, port_part) = split_host_port(rest)?;
        let (port, wildcard_port) = match port_part {
            Port::Implicit => (default_port(&scheme), false),
            Port::Any if allow_wildcard_port => (None, true),
            Port::Any => return None,
            Port::Number(port) => (Some(port), false),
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

pub(crate) fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

pub(crate) enum Port {
    Implicit,
    Any,
    Number(u16),
}

pub(crate) fn split_host_port(authority: &str) -> Option<(&str, Port)> {
    if authority.is_empty() || authority.starts_with(':') || authority.contains('@') {
        return None;
    }
    let (host, raw) = if authority.starts_with('[') {
        let (host, rest) = authority.split_at(authority.find(']')? + 1);
        if host == "[]" {
            return None;
        }
        if rest.is_empty() {
            return Some((host, Port::Implicit));
        }
        (host, rest.strip_prefix(':')?)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return None;
        }
        (host, port)
    } else {
        return Some((authority, Port::Implicit));
    };
    let port = match raw {
        "*" => Port::Any,
        digits => Port::Number(digits.parse().ok()?),
    };
    Some((host, port))
}
