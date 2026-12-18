use std::time::Duration;

use axum::http::{StatusCode, request::Parts};
use gqlift::{
    BorrowedResolverContext,
    execution::{ExecutionBudget, ExecutionLimits},
};
use gqlift_server::http::MediaType;

use crate::GraphqlResponse;

/// HTTP route policy for GraphQL JSON, fixed endpoints, and SSE.
///
/// Build once with [`Self::builder`] and attach one `Extension(options)` to a
/// route or router. Defaults require query documents, contribute no cache floor,
/// enforce [`ExecutionLimits::default`] (10,000 resolver calls, 100,000 list
/// items, 16 MiB response bytes), and apply a 30-second execution timeout.
/// Because the default timeout uses Tokio timers, routes require a Tokio runtime
/// with its time driver enabled unless `timeout` is cleared or
/// [`Self::without_limits_and_timeout`] is attached.
/// More local extensions replace the complete configuration.
///
/// Each `with_*` method changes one setting and preserves all other policies.
/// Clone the options first to keep the original configuration for other routes.
///
/// ```
/// use std::time::Duration;
///
/// use gqlift_axum::RouteOptions;
///
/// let options = RouteOptions::builder()
///     .document_policy(gqlift_axum::DocumentPolicy::TrustedOnly)
///     .build();
/// let faster = options.clone().with_timeout(Duration::from_secs(2));
/// assert_eq!(
///     faster.document_policy,
///     gqlift_axum::DocumentPolicy::TrustedOnly
/// );
/// // Attach `faster` to the route that needs the shorter timeout.
/// ```
///
/// SSE reads the document policy, execution limits, and timeout (for
/// queries, mutations, subscription setup, and per-event execution). Unlike
/// per-event limit exhaustion (which emits an event error and continues), a
/// subscription setup or per-event timeout terminates the stream. Idle time
/// awaiting source events and overall stream lifetime are not timed; use
/// shutdown handling for stream lifetime. Cache grants do not apply to streams.
#[derive(Clone, Debug, bon::Builder)]
#[non_exhaustive]
pub struct RouteOptions {
    /// Async deadline for resolution, variable binding, execution, and encoding.
    /// Defaults to 30 seconds (`Some(Duration::from_secs(30))`).
    /// Body buffering and application resource construction happen beforehand for
    /// JSON and fixed endpoints. Expiration drops pending execution and returns
    /// HTTP 504 (`execution_timeout` for GraphQL, configured format for fixed
    /// endpoints). For SSE, the deadline applies to queries/mutations, subscription
    /// setup, and each event's execution (not idle waits or overall stream lifetime);
    /// a subscription setup or per-event timeout terminates the stream.
    /// It cannot preempt synchronous work or undo completed writes.
    /// Configuring a timeout requires a Tokio runtime with its time driver enabled.
    #[builder(required, default = Some(RouteOptions::DEFAULT_TIMEOUT), into)]
    pub timeout: Option<Duration>,
    /// Resolver-call, returned-list-item, and response-byte maxima.
    /// Defaults to `Some(ExecutionLimits::default())`.
    /// GraphQL JSON, fixed endpoints, and MCP get a fresh budget per request.
    /// SSE subscriptions get a fresh budget per event and retry. An explicit
    /// request budget or `GraphqlSseRequest::with_limits` overrides this setting.
    #[builder(required, default = Some(ExecutionLimits::default()), into)]
    pub limits: Option<ExecutionLimits>,
    /// Document representations accepted for HTTP, SSE and WebSocket requests.
    #[builder(default)]
    pub document_policy: crate::DocumentPolicy,
    /// Route-wide cache floor joined with completed execution policy.
    /// Fields cannot relax it. By default, an `Authorization` or `Cookie` header restricts
    /// storage to private caches without granting a lifetime. Streams use no-store.
    #[builder(default)]
    pub cache_policy: gqlift::CachePolicy,
    /// Replace the default cookie check for GraphQL JSON and fixed REST endpoints.
    ///
    /// Return `true` to restrict storage to private caches without granting a
    /// lifetime. Return `false` to keep the route and execution policies.
    /// An `Authorization` header always restricts storage to private caches
    /// and skips the check. This setting only affects caching.
    ///
    /// Use a function or noncapturing closure. Ensure the extension is present
    /// whenever the response depends on a signed-in caller.
    ///
    /// ```
    /// use gqlift_axum::RouteOptions;
    ///
    /// struct VerifiedClaims;
    /// let options = RouteOptions::builder()
    ///     .private_cache_when(|parts| parts.extensions.get::<VerifiedClaims>().is_some())
    ///     .build();
    /// ```
    pub private_cache_when: Option<fn(&Parts) -> bool>,
    /// Problem definitions, full-batch matching, and response format for fixed
    /// endpoint errors. `EndpointRouter` selects applicable responses from this
    /// policy for `OpenAPI` metadata. GraphQL JSON and SSE keep their error contracts.
    /// A more local `RouteOptions` replaces this policy too; clone the existing
    /// options before changing another field to retain document agreement.
    #[cfg(feature = "openapi")]
    #[builder(default)]
    pub endpoint_errors: crate::EndpointErrorPolicy,
    /// `Origin` header validation policy for stateless MCP HTTP requests.
    ///
    /// Defaults to [`crate::McpOriginPolicy::DenyAll`], rejecting any request
    /// carrying an `Origin` header with HTTP `403 Forbidden` to prevent DNS
    /// rebinding attacks. Configure [`crate::McpOriginPolicy::AllowList`] for
    /// browser-based MCP clients, or [`crate::McpOriginPolicy::AllowAny`] only
    /// when an upstream middleware enforces origin checks.
    #[cfg(feature = "mcp")]
    #[builder(default)]
    pub mcp_origins: crate::McpOriginPolicy,
    /// `Host` header validation policy for stateless MCP HTTP requests.
    ///
    /// Defaults to [`crate::McpHostPolicy::AllowAny`] so deployed servers behind
    /// proxies and load balancers work without extra configuration. Use
    /// [`crate::McpHostPolicy::LoopbackOnly`] for local development servers or
    /// [`crate::McpHostPolicy::AllowList`] to harden against DNS rebinding from
    /// non-browser clients that omit `Origin`.
    #[cfg(feature = "mcp")]
    #[builder(default)]
    pub mcp_hosts: crate::McpHostPolicy,
}

impl Default for RouteOptions {
    fn default() -> Self {
        Self::builder().build()
    }
}

impl RouteOptions {
    /// Keep a caller's budget, or borrow a fresh route budget for this request.
    pub(crate) fn apply_limits<'a, C, L>(
        &self,
        mut context: BorrowedResolverContext<'a, C, L>,
        fallback: &'a mut Option<ExecutionBudget>,
    ) -> BorrowedResolverContext<'a, C, L> {
        if context.options.budget.is_none() {
            *fallback = self.limits.map(ExecutionBudget::new);
            context.options.budget = fallback.as_ref();
        }
        context
    }

    /// Default execution timeout applied when no explicit timeout is configured.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

    /// Start with default policies except for the route execution limits and timeout.
    /// Caller-supplied budgets and request body limits still apply.
    #[must_use]
    pub fn without_limits_and_timeout() -> Self {
        Self::builder().timeout(None).limits(None).build()
    }

    /// Set the execution timeout or pass `None` to disable it.
    #[must_use]
    pub fn with_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.timeout = timeout.into();
        self
    }

    /// Set route execution limits or pass `None` to disable them.
    #[must_use]
    pub fn with_limits(mut self, limits: impl Into<Option<ExecutionLimits>>) -> Self {
        self.limits = limits.into();
        self
    }

    /// Choose which document representations the route accepts.
    #[must_use]
    pub fn with_document_policy(mut self, document_policy: crate::DocumentPolicy) -> Self {
        self.document_policy = document_policy;
        self
    }

    /// Set the route-wide cache floor.
    #[must_use]
    pub fn with_cache_policy(mut self, cache_policy: gqlift::CachePolicy) -> Self {
        self.cache_policy = cache_policy;
        self
    }

    /// Replace the cookie check for private caching. Pass `None` to restore it.
    #[must_use]
    pub fn with_private_cache_when(mut self, predicate: Option<fn(&Parts) -> bool>) -> Self {
        self.private_cache_when = predicate;
        self
    }

    /// Set the fixed endpoint error policy.
    #[cfg(feature = "openapi")]
    #[must_use]
    pub fn with_endpoint_errors(mut self, endpoint_errors: crate::EndpointErrorPolicy) -> Self {
        self.endpoint_errors = endpoint_errors;
        self
    }

    /// Set the MCP origin policy.
    #[cfg(feature = "mcp")]
    #[must_use]
    pub fn with_mcp_origins(mut self, mcp_origins: crate::McpOriginPolicy) -> Self {
        self.mcp_origins = mcp_origins;
        self
    }

    /// Set the MCP host policy.
    #[cfg(feature = "mcp")]
    #[must_use]
    pub fn with_mcp_hosts(mut self, mcp_hosts: crate::McpHostPolicy) -> Self {
        self.mcp_hosts = mcp_hosts;
        self
    }

    pub(crate) fn from_extensions(extensions: &axum::http::Extensions) -> Self {
        extensions.get::<Self>().cloned().unwrap_or_default()
    }

    pub(crate) fn http_options(&self) -> gqlift_server::http::RequestOptions {
        gqlift_server::http::RequestOptions {
            document_policy: self.document_policy,
            cache_policy: self.cache_policy,
        }
    }

    pub(crate) fn constrain_response(
        &self,
        parts: &Parts,
        result: &mut gqlift::operation::ExecutionResult,
    ) {
        let options = self.http_options();
        if let Some(predicate) = self.private_cache_when {
            options.constrain_response_with(&parts.headers, result, || predicate(parts));
        } else {
            options.constrain_response(&parts.headers, result);
        }
    }

    pub(crate) async fn run(
        &self,
        media: MediaType,
        work: impl Future<Output = GraphqlResponse>,
    ) -> GraphqlResponse {
        self.run_with_timeout(work).await.unwrap_or_else(|_| {
            media
                .error(
                    StatusCode::GATEWAY_TIMEOUT,
                    "execution_timeout",
                    "The operation timed out.",
                )
                .into()
        })
    }

    pub(crate) async fn run_with_timeout<T>(
        &self,
        work: impl Future<Output = T>,
    ) -> Result<T, tokio::time::error::Elapsed> {
        match self.timeout {
            Some(timeout) => tokio::time::timeout(timeout, work).await,
            None => Ok(work.await),
        }
    }

    #[cfg(any(feature = "sse", feature = "ws"))]
    pub(crate) fn subscription_timeout(&self) -> Option<gqlift::subscription::Timeout> {
        self.timeout.map(|timeout| {
            // Poll the deadline outside Tokio's cooperative budget so work that
            // repeatedly exhausts the coop budget cannot starve an expired timer.
            gqlift::subscription::Timeout::new(move || {
                tokio::task::unconstrained(tokio::time::sleep(timeout))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gqlift::execution::ExecutionLimits;

    use super::RouteOptions;

    #[test]
    fn default_and_builder_enable_limits_and_timeout() {
        let default = RouteOptions::default();
        let built = RouteOptions::builder().build();
        assert_eq!(default.timeout, Some(RouteOptions::DEFAULT_TIMEOUT));
        assert_eq!(built.timeout, Some(RouteOptions::DEFAULT_TIMEOUT));
        assert!(default.limits.is_some());
        assert!(built.limits.is_some());

        let uncapped = RouteOptions::without_limits_and_timeout();
        assert_eq!(uncapped.timeout, None);
        assert!(uncapped.limits.is_none());
        assert_eq!(uncapped.document_policy, crate::DocumentPolicy::Standard);
        assert_eq!(uncapped.cache_policy, default.cache_policy);

        let custom = RouteOptions::builder()
            .timeout(Duration::from_secs(5))
            .limits(ExecutionLimits::builder().max_list_items(10).build())
            .build();
        assert_eq!(custom.timeout, Some(Duration::from_secs(5)));
        assert_eq!(custom.limits.unwrap().max_list_items, 10);

        let cleared = RouteOptions::builder().timeout(None).limits(None).build();
        assert_eq!(cleared.timeout, None);
        assert!(cleared.limits.is_none());
    }

    #[test]
    fn local_overrides_preserve_other_policies_and_the_original() {
        let base = RouteOptions::default()
            .with_document_policy(crate::DocumentPolicy::TrustedOnly)
            .with_cache_policy(gqlift::CachePolicy::NoStore)
            .with_limits(ExecutionLimits::builder().max_list_items(10).build());
        let local = base.clone().with_timeout(Duration::from_secs(2));
        assert_eq!(base.timeout, Some(RouteOptions::DEFAULT_TIMEOUT));
        assert_eq!(local.timeout, Some(Duration::from_secs(2)));
        assert_eq!(local.limits.unwrap().max_list_items, 10);
        let cleared = local.with_limits(None).with_timeout(None);
        assert!(cleared.limits.is_none());
        assert!(cleared.timeout.is_none());
        assert_eq!(cleared.document_policy, crate::DocumentPolicy::TrustedOnly);
        assert_eq!(cleared.cache_policy, gqlift::CachePolicy::NoStore);
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn mcp_overrides_survive_timeout_changes() {
        use crate::{McpHostPolicy, McpOriginPolicy};

        let options = RouteOptions::default()
            .with_mcp_hosts(McpHostPolicy::LoopbackOnly)
            .with_mcp_origins(McpOriginPolicy::AllowAny)
            .with_timeout(None);
        assert!(matches!(options.mcp_hosts, McpHostPolicy::LoopbackOnly));
        assert!(matches!(options.mcp_origins, McpOriginPolicy::AllowAny));
    }

    #[cfg(feature = "sse")]
    #[tokio::test(start_paused = true)]
    async fn subscription_timeout_is_not_starved_by_cooperative_budget_exhaustion() {
        let options = RouteOptions::builder()
            .timeout(Duration::from_millis(10))
            .build();
        for timeout in [
            options.subscription_timeout().unwrap(),
            // Also verify a plain sleep (without `unconstrained`) is not starved.
            gqlift::subscription::Timeout::new(|| tokio::time::sleep(Duration::from_millis(10))),
        ] {
            let mut deadline = Some(timeout.start());
            tokio::time::advance(Duration::from_millis(20)).await;

            let result = gqlift::wiring::subscription::with_deadline(&mut deadline, async {
                for _ in 0..200 {
                    tokio::task::consume_budget().await;
                }
            })
            .await;
            assert!(matches!(result, Err(gqlift::subscription::Error::Timeout)));
        }
    }
}
