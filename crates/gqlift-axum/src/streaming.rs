//! Execution shared by streaming transports.

use gqlift::ResolverContext;
use gqlift_server::http::MediaType;

pub(crate) async fn execute_single<A, R, F, Fut>(
    operation: &gqlift_server::Resolved<R>,
    api: &A,
    variables: &gqlift_server::JsonVariables<'_>,
    limits: Option<gqlift::execution::ExecutionLimits>,
    on_error: gqlift::execution::ErrorBehavior,
    options: &crate::RouteOptions,
    mut resources: F,
) -> Result<Vec<u8>, Vec<u8>>
where
    A: Send + Sync,
    R: gqlift::schema::Executable<A>,
    R::Request: Send,
    R::Loaders: Send,
    F: FnMut() -> Fut + Send,
    Fut: Future<Output = gqlift::Result<(R::Request, R::Loaders)>> + Send,
{
    options
        .run_with_timeout(async {
            let (context, loaders) = resources().await.map_err(|source| {
                gqlift_server::streaming::subscription_error(
                    &gqlift::subscription::Error::Context { source },
                )
            })?;
            let mut body = Vec::new();
            let resources = ResolverContext::borrowed(&context, &loaders);
            let budget = limits.map(gqlift::execution::ExecutionBudget::new);
            let context = resources.with_options(gqlift::execution::ExecutionOptions {
                budget: budget.as_ref(),
                on_error,
            });
            let result = operation.run_into(api, context, variables, &mut body).await;
            result.map_err(|error| MediaType::Graphql.execution_error(&error).body)?;
            Ok(body)
        })
        .await
        .map_err(|_| {
            MediaType::Graphql
                .error(
                    axum::http::StatusCode::GATEWAY_TIMEOUT,
                    "execution_timeout",
                    "The operation timed out.",
                )
                .body
        })?
}
