//! Route method authorization, shared by registration, extraction, and execution.

use axum::{
    handler::Handler,
    http::{Method, request::Parts},
    routing::{MethodFilter, MethodRouter, on},
};
use gqlift::operation::Kind;
use gqlift_openapi::Method as EndpointHttpMethod;

use super::{EndpointConfigurationError, EndpointError, EndpointErrorKind};
use crate::RouteOptions;

// Route-local opt-in, installed only by the fixed-endpoint routing helpers.
#[derive(Clone, Copy)]
pub(super) struct EndpointMethod(pub(super) gqlift_openapi::Method);

/// Build a method-filtered route with a 405 fallback using the route error policy.
///
/// Use the same [`gqlift_openapi::Method`] for document registration and routing.
/// GET includes HEAD. The fallback's `Allow` header matches the registered method;
/// it does not extract or parse rejected request bodies. Override the returned
/// router's fallback for application-specific error policy.
/// The declared method also authorizes extraction and execution through
/// [`super::EndpointRequest`]; PUT/PATCH/DELETE require this explicit opt-in.
///
/// ```no_run
/// use axum::{Router, http::StatusCode};
/// use gqlift_axum::endpoint_route;
/// use gqlift_openapi::Method;
///
/// let _app: Router = Router::new().route(
///     "/fixed",
///     endpoint_route(Method::Post, || async { StatusCode::OK }),
/// );
/// ```
pub fn endpoint_route<H, T, S>(method: gqlift_openapi::Method, handler: H) -> MethodRouter<S>
where
    H: Handler<T, S>,
    T: 'static,
    S: Clone + Send + Sync + 'static,
{
    let allow = method_allow(method);
    on(method_filter(method), handler)
        .route_layer(axum::Extension(EndpointMethod(method)))
        .fallback(
            move |options: Option<axum::Extension<RouteOptions>>| async move {
                EndpointError::from_policy(
                    &options.unwrap_or_default().0.endpoint_errors,
                    EndpointErrorKind::MethodNotAllowed {
                        allow: allow.into(),
                    },
                )
            },
        )
}

pub(super) fn method_filter(method: gqlift_openapi::Method) -> MethodFilter {
    match method {
        gqlift_openapi::Method::Get => MethodFilter::GET,
        gqlift_openapi::Method::Post => MethodFilter::POST,
        gqlift_openapi::Method::Put => MethodFilter::PUT,
        gqlift_openapi::Method::Patch => MethodFilter::PATCH,
        gqlift_openapi::Method::Delete => MethodFilter::DELETE,
    }
}

pub(super) fn method_allow(method: gqlift_openapi::Method) -> &'static str {
    if method == gqlift_openapi::Method::Get {
        "GET, HEAD"
    } else {
        method.as_str()
    }
}

fn request_method(method: &Method) -> Option<gqlift_openapi::Method> {
    Some(match *method {
        Method::GET | Method::HEAD => gqlift_openapi::Method::Get,
        Method::POST => gqlift_openapi::Method::Post,
        Method::PUT => gqlift_openapi::Method::Put,
        Method::PATCH => gqlift_openapi::Method::Patch,
        Method::DELETE => gqlift_openapi::Method::Delete,
        _ => return None,
    })
}

pub(super) fn permits_method(method: &Method, extensions: &axum::http::Extensions) -> bool {
    match extensions.get::<EndpointMethod>() {
        Some(EndpointMethod(declared)) => request_method(method) == Some(*declared),
        None => matches!(*method, Method::GET | Method::HEAD | Method::POST),
    }
}

pub(super) fn validate_method(
    parts: &Parts,
    declared: Option<EndpointHttpMethod>,
    kind: Kind,
) -> Result<(), EndpointErrorKind> {
    if kind == Kind::Subscription {
        let route = parts
            .extensions
            .get::<EndpointMethod>()
            .map(|method| method.0);
        return Err(EndpointErrorKind::Configuration {
            source: EndpointConfigurationError::Operation {
                method: route,
                kind,
            },
        });
    }
    validate_method_for(parts, declared, kind, |method| {
        gqlift_openapi::method_allows(method, kind)
    })
}

#[cfg(feature = "sse")]
pub(super) fn validate_stream_method(
    parts: &Parts,
    declared: Option<EndpointHttpMethod>,
) -> Result<(), EndpointErrorKind> {
    validate_method_for(parts, declared, Kind::Subscription, |method| {
        matches!(method, EndpointHttpMethod::Get | EndpointHttpMethod::Post)
    })
}

fn validate_method_for(
    parts: &Parts,
    declared: Option<EndpointHttpMethod>,
    kind: Kind,
    allows: impl Fn(EndpointHttpMethod) -> bool,
) -> Result<(), EndpointErrorKind> {
    let route = parts
        .extensions
        .get::<EndpointMethod>()
        .map(|method| method.0);
    if route.is_some_and(|method| !allows(method)) {
        return Err(EndpointErrorKind::Configuration {
            source: EndpointConfigurationError::Operation {
                method: route,
                kind,
            },
        });
    }
    if let Some(declared) = declared.filter(|declared| match route {
        Some(route) => route != *declared,
        None => !matches!(declared, EndpointHttpMethod::Get | EndpointHttpMethod::Post),
    }) {
        return Err(EndpointErrorKind::Configuration {
            source: EndpointConfigurationError::Method { declared, route },
        });
    }
    if !permits_method(&parts.method, &parts.extensions)
        || request_method(&parts.method).is_none_or(|method| !allows(method))
        || declared.is_some_and(|method| request_method(&parts.method) != Some(method))
    {
        let allow = route.or(declared).map_or(
            {
                if matches!(kind, Kind::Query | Kind::Subscription) {
                    "GET, HEAD, POST"
                } else {
                    "POST"
                }
            },
            method_allow,
        );
        return Err(EndpointErrorKind::MethodNotAllowed {
            allow: allow.into(),
        });
    }
    Ok(())
}
