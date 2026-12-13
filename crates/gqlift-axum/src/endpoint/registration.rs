//! Register a typed endpoint once for routing and documentation.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use axum::{
    Router,
    body::Bytes,
    extract::Request,
    handler::Handler,
    http::{StatusCode, Uri, header},
    routing::{MethodRouter, get, on},
};
use gqlift::{
    ResolverContext,
    contract::{Execute, OperationType},
};
use gqlift_openapi::{Document, Endpoint, EndpointMetadata, Method};
use snafu::Snafu;

use super::{
    EndpointError, EndpointErrorKind, EndpointErrorPolicy, EndpointHandler,
    handler::{Erased, ErasedEndpoint},
    routing::{EndpointMethod, method_allow, method_filter},
};
use crate::RouteOptions;

/// Fixed endpoints and their `OpenAPI` document, registered together.
///
/// Build with a configured `Document` and shared `RouteOptions`. Each `route`
/// declaration supplies an endpoint, an ordinary Axum handler, and an HTTP method
/// once.
/// The operation name is the default endpoint ID; `.id(...)` overrides it.
/// Registration owns endpoint binding, policy response metadata, and method
/// filtering. `into_router()` serves the encoded document at `/openapi.json`
/// by default. The returned ordinary Axum router can be merged and given state.
///
/// Handlers extract the registered endpoint with `Extension<Arc<Endpoint<Op>>>`,
/// construct request resources, and call `request.execute(...)` as usual.
/// As with other Axum extensions, the extracted type must match the registered
/// type; a missing extension is rejected at request time.
///
/// ```no_run
/// use axum::{Router, handler::Handler};
/// use gqlift::contract::OperationType;
/// use gqlift_axum::{EndpointRegistrationError, EndpointRouter, RouteOptions};
/// use gqlift_openapi::{Document, Endpoint, Method};
/// # fn register<O: OperationType + 'static, H: Handler<T, ()>, T: 'static>(
/// #     endpoint: Endpoint<O>, handler: H, options: RouteOptions,
/// # ) -> Result<Router, EndpointRegistrationError> {
/// let mut routes = EndpointRouter::builder()
///     .document(Document::new("People API", "1"))
///     .options(options)
///     .build()?;
/// routes
///     .route(endpoint, handler)
///     .method(Method::Get)
///     .id("ListPeople")
///     .call()?;
/// let router = routes.into_router()?;
/// # Ok(router)
/// # }
/// ```
#[must_use = "Register endpoints and call into_router() or into_parts() to use the paired routes and document."]
pub struct EndpointRouter<S = ()> {
    document: Document,
    options: RouteOptions,
    groups: BTreeMap<String, MethodGroup<S>>,
    openapi_path: String,
    default_error_codes: Option<Vec<String>>,
    default_responses: serde_json::Map<String, serde_json::Value>,
}

struct MethodGroup<S> {
    router: MethodRouter<S>,
    methods: BTreeSet<Method>,
}

// Install all route-local values before any extractor runs. Delegating the
// handler's future directly avoids a separate Axum service per extension.
#[derive(Clone)]
struct Registered<H, E> {
    handler: H,
    method: EndpointMethod,
    endpoint: E,
    options: RouteOptions,
}

impl<H, E, T, S> Handler<T, S> for Registered<H, E>
where
    H: Handler<T, S>,
    E: Clone + Send + Sync + 'static,
{
    type Future = H::Future;

    fn call(self, mut request: Request, state: S) -> Self::Future {
        let extensions = request.extensions_mut();
        extensions.insert(self.options);
        extensions.insert(self.endpoint);
        extensions.insert(self.method);
        self.handler.call(request, state)
    }
}

#[bon::bon]
impl<S: Clone + Send + Sync + 'static> EndpointRouter<S> {
    /// Build an Axum router and its `OpenAPI` document from the same routes.
    ///
    /// Configure servers, security schemes and components on the document
    /// before passing it here. Leave the operations empty. Register each
    /// operation with [`Self::route`] or [`Self::route_with`] to pair it with
    /// a handler. The document defaults to `/openapi.json`. To change it,
    /// set `openapi_path` to a static, absolute path.
    ///
    /// By default, every route documents all configured resolver problems.
    /// Use `.default_error_codes(&["missing_record"])` to include only the
    /// status for that registered code alongside the transport defaults.
    /// Use `.default_error_codes(&[])` to omit all resolver codes.
    ///
    /// A route's `.error_codes(...)` replaces the default list. Include any
    /// shared codes that still apply to that route. These lists affect the
    /// documented responses and streaming problem schemas. Runtime error
    /// handling always uses the full policy.
    ///
    /// Use `default_responses` to document middleware or gateway responses on
    /// every route. For example, you can add `401`, `429`, or `default` responses
    /// that reference `#/components/responses/...`. Route metadata overrides
    /// these defaults.
    ///
    /// Each value must be a JSON object. Keys must be `"default"`, an `OpenAPI`
    /// status range (`1XX`, `3XX`, `4XX`, or `5XX`), or a three-digit HTTP status
    /// code from 100 to 599 outside the 2xx range. Range keys require uppercase
    /// `X` characters.
    ///
    /// If `options.endpoint_errors` defines a response for the same status code,
    /// the default must match it and follows the route's `error_codes` scope.
    /// If a route defines the status code through `on_null`, conditional GET
    /// (`304`), or streaming content negotiation (`406`), the router uses that
    /// route's response instead of the default.
    ///
    /// # Errors
    /// Returns an error if the document already has routes, the document path
    /// is invalid, or a default response has an invalid key, a 2xx status code,
    /// or a value that is not a JSON object. Also returns an error if default
    /// responses or document components conflict with `options.endpoint_errors`,
    /// or if a default error code is absent from that policy.
    #[builder]
    pub fn builder(
        document: Document,
        #[builder(default)] options: RouteOptions,
        #[builder(into, default = "/openapi.json".to_owned())] openapi_path: String,
        #[builder(with = |codes: &[&str]| codes.iter().copied().map(String::from).collect())]
        default_error_codes: Option<Vec<String>>,
        #[builder(default)] mut default_responses: serde_json::Map<String, serde_json::Value>,
    ) -> Result<Self, EndpointRegistrationError> {
        if document.has_routes() {
            return Err(EndpointRegistrationError::ExistingRoutes);
        }
        if !openapi_path.starts_with('/')
            || openapi_path.contains(['{', '}', '?', '#'])
            || openapi_path.parse::<Uri>().is_err()
        {
            return Err(EndpointRegistrationError::DocumentPath { path: openapi_path });
        }
        for code in default_error_codes.as_deref().unwrap_or_default() {
            if options.endpoint_errors.problem_for_code(code).is_none() {
                return Err(gqlift_openapi::Error::UnknownErrorCode { code: code.clone() }.into());
            }
        }
        if !default_responses.is_empty() {
            let mut probe = document.clone();
            let policy_responses = options.endpoint_errors.responses(&mut probe).call()?;
            for (status, response) in &default_responses {
                if !response.is_object() {
                    return Err(EndpointRegistrationError::InvalidDefaultResponse {
                        status: status.clone(),
                        reason: "Default responses must be JSON objects",
                    });
                }
                if status.eq_ignore_ascii_case("2XX")
                    || status
                        .parse::<u16>()
                        .is_ok_and(|code| (200..300).contains(&code))
                {
                    return Err(EndpointRegistrationError::InvalidDefaultResponse {
                        status: status.clone(),
                        reason: "Use a status code outside the 2xx range for default responses",
                    });
                }
                if !is_valid_response_key(status) {
                    return Err(EndpointRegistrationError::InvalidDefaultResponse {
                        status: status.clone(),
                        reason: "Default response keys must be \"default\", 1XX, 3XX, 4XX, 5XX, or a three-digit HTTP status code from 100 to 599",
                    });
                }
                if policy_responses
                    .get(status)
                    .is_some_and(|policy| policy != response)
                {
                    return Err(EndpointRegistrationError::ErrorResponse {
                        status: status.clone(),
                    });
                }
            }
            // Policy responses follow each route's error code scope.
            default_responses.retain(|status, _| !policy_responses.contains_key(status));
        }
        Ok(Self {
            document,
            options,
            groups: BTreeMap::new(),
            openapi_path,
            default_error_codes,
            default_responses,
        })
    }

    fn register_document<O: OperationType>(
        &mut self,
        endpoint: &Endpoint<O>,
        method: Option<Method>,
        id: Option<&str>,
        error_codes: Option<&[&str]>,
        mut metadata: EndpointMetadata,
    ) -> Result<(Method, String), EndpointRegistrationError> {
        let method = method
            .or(endpoint.method())
            .ok_or(EndpointRegistrationError::MissingMethod)?;
        if endpoint.path() == self.openapi_path {
            return Err(EndpointRegistrationError::DocumentPath {
                path: endpoint.path().into(),
            });
        }
        let mut document = self.document.clone();
        let mut default_statuses = vec![
            StatusCode::BAD_REQUEST,
            StatusCode::UNPROCESSABLE_ENTITY,
            StatusCode::INTERNAL_SERVER_ERROR,
        ];
        if O::CONTRACT.request_policy {
            default_statuses.push(StatusCode::FORBIDDEN);
        }
        if endpoint.has_body() {
            default_statuses.extend([
                StatusCode::PAYLOAD_TOO_LARGE,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ]);
        }
        if self.options.timeout.is_some() {
            default_statuses.push(StatusCode::GATEWAY_TIMEOUT);
        }
        let inherited;
        let error_codes = match (error_codes, &self.default_error_codes) {
            (None, Some(codes)) => {
                inherited = codes.iter().map(String::as_str).collect::<Vec<_>>();
                Some(inherited.as_slice())
            }
            _ => error_codes,
        };
        let mut errors = self
            .options
            .endpoint_errors
            .responses(&mut document)
            .default_statuses(&default_statuses)
            .maybe_codes(error_codes)
            .call()?;
        let endpoint_id = id.unwrap_or(O::CONTRACT.name);
        let stream_problem_schema = if endpoint.stream_format().is_some() {
            self.options
                .endpoint_errors
                .include_not_acceptable(&mut document, &mut errors)?;
            Some(match error_codes {
                Some(codes) => self.options.endpoint_errors.stream_problem_schema_for(
                    &mut document,
                    &format!("{endpoint_id}.StreamProblem"),
                    codes.iter().copied(),
                )?,
                None => self
                    .options
                    .endpoint_errors
                    .stream_problem_schema(&mut document)?,
            })
        } else {
            None
        };
        for (status, response) in &self.default_responses {
            if !endpoint.reserves_response_status(status) && !errors.contains_key(status) {
                metadata
                    .responses
                    .entry(status.clone())
                    .or_insert_with(|| response.clone());
            }
        }
        for (status, response) in errors {
            if metadata
                .responses
                .get(&status)
                .is_some_and(|custom| custom != &response)
            {
                return Err(EndpointRegistrationError::ErrorResponse { status });
            }
            metadata.responses.insert(status, response);
        }
        if let Some(stream_problem_schema) = stream_problem_schema {
            document.route_stream(
                method,
                endpoint_id,
                endpoint,
                &stream_problem_schema,
                metadata,
            )?;
        } else {
            document.route(method, endpoint_id, endpoint, metadata)?;
        }
        self.document = document;
        Ok((method, endpoint.path().to_owned()))
    }

    fn mount_route<H, T, E>(&mut self, path: String, method: Method, handler: H, endpoint: E)
    where
        H: Handler<T, S>,
        T: 'static,
        E: Clone + Send + Sync + 'static,
    {
        let route = on(
            method_filter(method),
            Registered {
                handler,
                method: EndpointMethod(method),
                endpoint,
                options: self.options.clone(),
            },
        );
        let group = self.groups.entry(path).or_insert_with(|| MethodGroup {
            router: MethodRouter::new(),
            methods: BTreeSet::new(),
        });
        group.router = std::mem::take(&mut group.router).merge(route);
        group.methods.insert(method);
    }

    /// Register routing and documentation from one typed declaration, then `.call()`.
    ///
    /// Use metadata to add responses for application middleware. If the error
    /// policy defines a response for the same status code, the metadata must
    /// match it. GET registration includes HEAD. Methods on the same path share
    /// a `405` fallback with an `Allow` header. This fallback uses the configured
    /// error policy at runtime. `OpenAPI` operation responses omit it because
    /// each operation describes a supported method.
    /// Handler extractors and return types follow Axum's normal response contracts.
    /// The endpoint declaration supplies the method. `.method(...)` is required
    /// only for an endpoint without one; it cannot change a declared method.
    /// Transport defaults reflect body bindings, generated request policies,
    /// and the configured timeout. Pass `.error_codes(&[...])` to document only
    /// these defaults plus the statuses reachable from those registered policy
    /// codes. Omit it to inherit `default_error_codes` from the router, which
    /// includes all configured problems unless explicitly set.
    /// These settings scope `OpenAPI` documentation only. Runtime error mapping uses the shared
    /// [`EndpointErrorPolicy`], so handlers and resolvers on the route should only
    /// produce codes included in `error_codes`.
    ///
    /// # Errors
    /// Rejects invalid/duplicate document registrations, unknown `error_codes`,
    /// attempts to override policy responses, and endpoints occupying the document
    /// path. Failures do not register a route or operation. A method is required
    /// on the endpoint or registration.
    #[builder]
    pub fn route<O, H, T>(
        &mut self,
        #[builder(start_fn)] endpoint: Endpoint<O>,
        #[builder(start_fn)] handler: H,
        method: Option<Method>,
        id: Option<&str>,
        error_codes: Option<&[&str]>,
        #[builder(default)] metadata: EndpointMetadata,
    ) -> Result<(), EndpointRegistrationError>
    where
        O: OperationType + 'static,
        H: Handler<T, S>,
        T: 'static,
    {
        let (method, path) =
            self.register_document(&endpoint, method, id, error_codes, metadata)?;
        self.mount_route(path, method, handler, Arc::new(endpoint));
        Ok(())
    }

    /// Register an operation using shared API access and request setup.
    ///
    /// The operation type comes from `endpoint`; the handler needs no operation
    /// type arguments. Method, ID, error codes, and metadata follow [`Self::route`]. Context
    /// rejections pass through unchanged by `IntoResponse`. Return an
    /// `EndpointError` from the configured policy to use its problem format;
    /// document other application responses through endpoint metadata.
    ///
    /// # Errors
    /// Returns the same registration failures as [`Self::route`].
    #[builder]
    pub fn route_with<O, A, GetApi, Context, Rejection>(
        &mut self,
        #[builder(start_fn)] endpoint: Endpoint<O>,
        #[builder(start_fn)] handler: &EndpointHandler<GetApi, Context>,
        method: Option<Method>,
        id: Option<&str>,
        error_codes: Option<&[&str]>,
        #[builder(default)] metadata: EndpointMetadata,
    ) -> Result<(), EndpointRegistrationError>
    where
        O: Execute<A>,
        A: Sync + 'static,
        O::Request: Send + 'static,
        O::Loaders: Send + 'static,
        GetApi: for<'a> Fn(&'a S) -> &'a A + Clone + Send + Sync + 'static,
        Context: Fn(
                &S,
                &axum::http::request::Parts,
            ) -> Result<ResolverContext<O::Request, O::Loaders>, Rejection>
            + Clone
            + Send
            + Sync
            + 'static,
        Rejection: axum::response::IntoResponse + Send + 'static,
    {
        if !endpoint.has_automatic_response() {
            return Err(EndpointRegistrationError::ResponseHandler);
        }
        let (method, path) =
            self.register_document(&endpoint, method, id, error_codes, metadata)?;
        let erased = Arc::new(ErasedEndpoint::new(endpoint));
        self.mount_route::<_, (Erased<A, O::Request, O::Loaders>,), _>(
            path,
            method,
            handler.clone(),
            erased,
        );
        Ok(())
    }

    /// Finish registration and serve the document at the configured path.
    /// All fixed routes retain the options used to generate their metadata,
    /// including when an outer router attaches different `RouteOptions`.
    ///
    /// # Errors
    /// Returns document-reference validation or document-encoding errors.
    pub fn into_router(self) -> Result<Router<S>, EndpointRegistrationError> {
        let path = self.openapi_path.clone();
        let (router, document) = self.into_parts();
        let bytes = Bytes::from(serde_json::to_vec(&document.into_json()?)?);
        Ok(router.route(
            &path,
            get(move || {
                let bytes = bytes.clone();
                async move { ([(header::CONTENT_TYPE, "application/json")], bytes) }
            }),
        ))
    }

    /// Take the paired routes and document for application-owned export or hosting.
    /// Call `Document::into_json()` to validate references when exporting it.
    pub fn into_parts(self) -> (Router<S>, Document) {
        // Endpoint templates use `{name}` captures. Legacy colon/star segments
        // accepted by Endpoint are literal path text, not v0.7 captures.
        let mut router = Router::new().without_v07_checks();
        for (path, group) in self.groups {
            let allow = group
                .methods
                .into_iter()
                .map(method_allow)
                .collect::<Vec<_>>()
                .join(", ");
            let policy: EndpointErrorPolicy = self.options.endpoint_errors.clone();
            let route = group.router.fallback(move || {
                let policy = policy.clone();
                let allow = allow.clone().into();
                async move {
                    EndpointError::from_policy(
                        &policy,
                        EndpointErrorKind::MethodNotAllowed { allow },
                    )
                }
            });
            router = router.route(&path, route);
        }
        (router, self.document)
    }
}

/// A fixed-endpoint registration or document-export failure.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum EndpointRegistrationError {
    /// Outcomes without an automatic selection need an explicit response handler.
    #[snafu(display(
        "EndpointHandler requires an automatic response without required application headers; use route with a custom handler"
    ))]
    ResponseHandler,
    /// Neither the endpoint declaration nor registration supplied an HTTP method.
    #[snafu(display("endpoint_method_missing"))]
    MissingMethod,
    /// The supplied document already contains operations without paired handlers.
    #[snafu(display("EndpointRouter requires a document with no registered routes"))]
    ExistingRoutes,
    /// Invalid operation, bindings, metadata, or document references.
    #[snafu(display("{source}"))]
    Document {
        /// Typed document registration failure.
        source: gqlift_openapi::Error,
    },
    /// Invalid document path, or an endpoint occupies that reserved path.
    #[snafu(display("Invalid or reserved OpenAPI document path: {path}"))]
    DocumentPath {
        /// Rejected document path.
        path: String,
    },
    /// Endpoint metadata or router defaults conflict with the error policy.
    #[snafu(display(
        "Endpoint metadata conflicts with the configured error response for HTTP {status}"
    ))]
    ErrorResponse {
        /// Status owned by the configured error policy.
        status: String,
    },
    /// A default response has an invalid key, a 2xx status code, or a value that
    /// is not a JSON object.
    #[snafu(display("Invalid default response for {status:?}: {reason}"))]
    InvalidDefaultResponse {
        /// Response key that failed validation.
        status: String,
        /// Reason the entry failed validation.
        reason: &'static str,
    },
    /// JSON encoding failed for the `OpenAPI` document.
    #[snafu(display("OpenAPI document encoding failed: {source}"))]
    Encoding {
        /// Underlying JSON encoding error.
        source: serde_json::Error,
    },
}

fn is_valid_response_key(status: &str) -> bool {
    status == "default"
        || matches!(status.as_bytes(), [b'1' | b'3' | b'4' | b'5', b'X', b'X'])
        || (status.len() == 3
            && status.bytes().all(|byte| byte.is_ascii_digit())
            && status
                .parse::<u16>()
                .is_ok_and(|code| (100..600).contains(&code)))
}

impl From<gqlift_openapi::Error> for EndpointRegistrationError {
    fn from(source: gqlift_openapi::Error) -> Self {
        Self::Document { source }
    }
}

impl From<serde_json::Error> for EndpointRegistrationError {
    fn from(source: serde_json::Error) -> Self {
        Self::Encoding { source }
    }
}
