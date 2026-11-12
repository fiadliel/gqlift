//! Optional Axum endpoint with application-owned identity and execution deadlines.

use std::{sync::Arc, time::Duration};

use axum::{
    Extension, Router,
    extract::{DefaultBodyLimit, State},
    routing::post,
};
use gqlift::ResolverContext;
use gqlift_axum::{GraphqlRequest, GraphqlResponse, RouteOptions};
use gqlift_loader::Loader;
use gqlift_server::Resolver;
use huskarl_axum::{extractors::ValidatedToken, layers::ValidatorLayer};

use crate::{
    app::{Api, Request, schema},
    auth::{self, Claims, Validator},
};

#[derive(Clone)]
struct Application {
    api: Arc<Api>,
    resolver: Arc<Resolver<schema::Definition>>,
}
pub(crate) fn router(
    api: Arc<Api>,
    validator: Validator,
    timeout: Duration,
) -> Result<Router, gqlift_server::Error> {
    let application = Application {
        api,
        resolver: Arc::new(
            Resolver::builder()
                .capacity(64)
                .runtime_documents(true)
                .build()?,
        ),
    };
    let auth = ValidatorLayer::builder().validator(validator).build();
    let options = RouteOptions::builder()
        .allow_registered_names(true)
        .timeout(timeout)
        .build();
    Ok(Router::new()
        .route("/graphql", post(graphql))
        .layer(Extension(options))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(application)
        .layer(auth.authenticated()))
}

async fn graphql(
    State(app): State<Application>,
    token: ValidatedToken<Claims>,
    request: GraphqlRequest,
) -> GraphqlResponse {
    let context = ResolverContext::new(
        Request {
            tenant_id: token.claims.extra_claims.tenant_id,
            scopes: token
                .claims
                .scope
                .as_deref()
                .unwrap_or("")
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect(),
        },
        Loader::new(app.api.database.clone()),
    );
    Box::pin(request.execute(&app.resolver, &*app.api, &context)).await
}

pub(crate) async fn serve(api: Api) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let validator = auth::from_env().await?;
    let address = std::env::var("GQLIFT_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    println!(
        "GraphQL POST endpoint: http://{}/graphql",
        listener.local_addr()?
    );
    axum::serve(
        listener,
        router(Arc::new(api), validator, Duration::from_secs(10))?,
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}
