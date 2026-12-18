//! Nested users/posts workload ported from the reference implementation.
//!
//! The thin `/execute` protocol, fresh rows, two yielding sources, and typed
//! diagnostics match that benchmark. `GQLIFT_USERS_POSTS_MODE` selects registered,
//! prepared (cached dynamic), or unprepared execution of the same operation.

use std::{
    borrow::Cow,
    marker::PhantomData,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use axum::{
    Router,
    body::Bytes,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use gqlift::{
    ResolverContext,
    operation::{self, Registered},
};
use gqlift_loader::{Loader, Source, SourceRows};
use gqlift_server::{OperationRequest, Resolved, Resolver};

#[path = "users_posts_fixture.rs"]
#[allow(
    dead_code,
    reason = "retain the reference fixture's reusable-data control"
)]
mod fixture;
use fixture::{Fixture, Post, Reply, Request, User};

#[cfg(feature = "async-graphql-server")]
#[path = "users_posts_async_graphql.rs"]
mod async_graphql_engine;

#[cfg(feature = "juniper-server")]
#[path = "users_posts_juniper.rs"]
mod juniper_engine;

mod schema {
    gqlift::include_schema!("users_posts_schema.rs");
}

use schema::objects::{post, query, user};

struct Posts<'env>(&'env Fixture);
struct Titles<'env>(&'env Fixture);

gqlift_loader::loaders! {
    struct Loaders<'env> {
        posts: Loader<Posts<'env>>,
        titles: Loader<Titles<'env>>,
    }
}

impl<'env> Source for Posts<'env> {
    type Error = !;
    type Context = Fixture;
    type Key = (usize, usize);
    type Value = &'env [Post];

    async fn fetch(
        &self,
        _: &Fixture,
        keys: &[Self::Key],
    ) -> SourceRows<Self::Key, Self::Value, Self::Error> {
        self.0.load_posts(keys.len()).await;
        Ok(keys
            .iter()
            .map(|&key| (key, Ok(&self.0.posts[key.0][..key.1])))
            .collect())
    }
}

impl<'env> Source for Titles<'env> {
    type Error = !;
    type Context = Fixture;
    type Key = usize;
    type Value = &'env str;

    async fn fetch(
        &self,
        _: &Fixture,
        keys: &[usize],
    ) -> SourceRows<usize, Self::Value, Self::Error> {
        self.0.load_titles(keys.len()).await;
        Ok(keys
            .iter()
            .map(|&key| (key, Ok(self.0.names[key].as_str())))
            .collect())
    }
}

struct Api<'env>(PhantomData<&'env Fixture>);

impl<'env> schema::Schema for Api<'env> {
    type Request = Fixture;
    type Loaders = Loaders<'env>;
}

impl schema::Models for Api<'_> {
    type User = User;
    type Post = Post;
}

impl query::Resolvers for Api<'_> {
    async fn resolve_users<'a>(
        &'a self,
        cx: query::context::Users<'a, Self>,
    ) -> gqlift::Result<Vec<User>> {
        Ok(cx.request.users.clone())
    }
}

impl user::Resolvers for Api<'_> {
    async fn resolve_id<'a>(
        &'a self,
        cx: user::context::Id<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Owned(cx.parent.0.to_string()))
    }

    async fn resolve_posts<'a>(
        &'a self,
        cx: user::context::Posts<'a, Self>,
    ) -> gqlift::Result<Vec<Post>> {
        let first = usize::try_from(cx.args.first).unwrap_or(0).min(3);
        let posts = cx.loaders.posts.load((cx.parent.0, first)).await?;
        Ok((*posts).to_vec())
    }
}

impl post::Resolvers for Api<'_> {
    async fn resolve_id<'a>(
        &'a self,
        cx: post::context::Id<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Owned(cx.parent.0.to_string()))
    }

    async fn resolve_score<'a>(
        &'a self,
        cx: post::context::Score<'a, Self>,
    ) -> gqlift::Result<i32> {
        Ok(i32::try_from(cx.parent.0 % 100).expect("score is below 100"))
    }

    async fn resolve_active<'a>(
        &'a self,
        cx: post::context::Active<'a, Self>,
    ) -> gqlift::Result<bool> {
        Ok(cx.parent.0.is_multiple_of(2))
    }

    async fn resolve_title<'a>(
        &'a self,
        cx: post::context::Title<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        let title = cx.loaders.titles.load(cx.parent.0).await?;
        Ok(Cow::Borrowed(*title))
    }

    async fn resolve_subtitle<'a>(
        &'a self,
        cx: post::context::Subtitle<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        let title = cx.loaders.titles.load(cx.parent.0).await?;
        Ok(Some(Cow::Borrowed(*title)))
    }
}

// An empty registry reuses the production resolver/cache without letting query
// normalization dispatch a dynamic comparison to the registered implementation.
#[derive(Clone, Copy)]
enum DynamicOnly {}

impl Registered for DynamicOnly {
    const ALL: &'static [Self] = &[];
    fn name(self) -> &'static str {
        match self {}
    }
    fn document_id(self) -> &'static str {
        self.name()
    }
    fn document(self) -> &'static str {
        match self {}
    }
    fn kind(self) -> operation::Kind {
        match self {}
    }
}

struct DynamicSchema;
impl gqlift::schema::Definition for DynamicSchema {
    type Operation = DynamicOnly;
    const RUNTIME_SCHEMA: Option<&'static gqlift::dynamic::Metadata> =
        <schema::Definition as gqlift::schema::Definition>::RUNTIME_SCHEMA;
}

#[derive(Clone, Copy)]
enum Mode {
    Registered,
    Prepared,
    Unprepared,
    #[cfg(feature = "async-graphql-server")]
    AsyncGraphql,
    #[cfg(feature = "juniper-server")]
    Juniper,
}

struct Application {
    mode: Mode,
    resolver: Resolver<DynamicSchema>,
    sequence: AtomicU64,
    #[cfg(feature = "async-graphql-server")]
    async_graphql: Option<async_graphql_engine::Engine>,
    #[cfg(feature = "juniper-server")]
    juniper: Option<juniper_engine::Engine>,
}

impl Application {
    fn new(mode: Mode) -> Result<Self, gqlift_server::Error> {
        let capacity = if matches!(mode, Mode::Unprepared) {
            0
        } else {
            1024
        };
        Ok(Self {
            mode,
            resolver: Resolver::builder()
                .capacity(capacity)
                .runtime_documents(true)
                .build()?,
            sequence: AtomicU64::new(0),
            #[cfg(feature = "async-graphql-server")]
            async_graphql: matches!(mode, Mode::AsyncGraphql).then(|| {
                async_graphql_engine::Engine::new(async_graphql_engine::Policy::Gqlift, false)
            }),
            #[cfg(feature = "juniper-server")]
            juniper: matches!(mode, Mode::Juniper)
                .then(|| juniper_engine::Engine::new(juniper_engine::Policy::Gqlift)),
        })
    }

    async fn execute(&self, request: &Request, fixture: &Arc<Fixture>) -> Reply {
        #[cfg(feature = "async-graphql-server")]
        if let Some(engine) = &self.async_graphql {
            return engine.execute(&request.query, Arc::clone(fixture)).await;
        }
        #[cfg(feature = "juniper-server")]
        if let Some(engine) = &self.juniper {
            return engine.execute(&request.query, Arc::clone(fixture)).await;
        }
        let fixture = fixture.as_ref();
        let api = Api(PhantomData);
        let loaders = Loaders {
            posts: Loader::new(Posts(fixture)),
            titles: Loader::new(Titles(fixture)),
        };
        let context = ResolverContext::borrowed(fixture, &loaders);
        let mut output = Vec::new();
        let variables = serde_json::json!({});
        if matches!(self.mode, Mode::Registered) {
            if request.operation != "nested" {
                return Reply::Rejected(format!("Unknown operation {}", request.operation));
            }
            let operation =
                schema::registered::Operation::by_name("Nested").expect("registered Nested");
            if let Err(error) = operation
                .run_into(&api, context, &variables, &mut output)
                .await
            {
                return Reply::Failed(error.to_string());
            }
        } else {
            let plan = match self.resolver.resolve(OperationRequest {
                document: gqlift_server::Document::Text(&request.query),
                operation_name: None,
            }) {
                Ok(Resolved::Dynamic(plan)) => plan,
                Ok(Resolved::Registered(impossible)) => match impossible {},
                Err(error) => return Reply::Rejected(error.to_string()),
            };
            let inputs = match schema::dynamic::decode(&plan, &variables) {
                Ok(inputs) => inputs,
                Err(error) => return Reply::Rejected(error.to_string()),
            };
            let mut storage = schema::dynamic::Storage::default();
            let result = schema::dynamic::execute(&api, context, &inputs, &mut storage).await;
            if let Err(error) = result.encode_into(&mut output) {
                return Reply::Failed(error.to_string());
            }
        }
        Reply::Ok(fixture.append_extensions(output))
    }

    async fn handle(&self, body: &[u8]) -> Reply {
        let body: serde_json::Value = match serde_json::from_slice(body) {
            Ok(body) => body,
            Err(error) => return Reply::Rejected(error.to_string()),
        };
        let request = match Request::parse(&body) {
            Ok(request) => request,
            Err(error) => return Reply::Rejected(error.to_string()),
        };
        // The reference's yield profile is [0,0]: both sources yield exactly once.
        let _index = request
            .delay_index
            .unwrap_or_else(|| self.sequence.fetch_add(1, Ordering::Relaxed));
        let fixture = Arc::new(Fixture::new(&request, [0, 0]));
        self.execute(&request, &fixture).await
    }

    fn router(self) -> Router {
        let application = Arc::new(self);
        let reset = Arc::clone(&application);
        Router::new()
            .route(
                "/execute",
                post(move |body: Bytes| {
                    let application = Arc::clone(&application);
                    async move { respond(application.handle(&body).await) }
                }),
            )
            .route(
                "/reset",
                post(move || {
                    let application = Arc::clone(&reset);
                    async move {
                        application.sequence.store(0, Ordering::Relaxed);
                        StatusCode::NO_CONTENT
                    }
                }),
            )
    }
}

fn respond(reply: Reply) -> Response {
    let (status, body) = match reply {
        Reply::Ok(body) => (StatusCode::OK, body),
        Reply::Rejected(error) => (StatusCode::BAD_REQUEST, error.into_bytes()),
        Reply::Failed(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.into_bytes()),
    };
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// Serve the current implementation of the reference-shaped nested workload.
///
/// # Errors
/// Returns configuration, schema, listener, or server I/O failures.
pub async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let mode = match std::env::var("GQLIFT_USERS_POSTS_MODE").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("registered") => Mode::Registered,
        Ok("prepared") => Mode::Prepared,
        Ok("unprepared") => Mode::Unprepared,
        #[cfg(feature = "async-graphql-server")]
        Ok("async-graphql") => Mode::AsyncGraphql,
        #[cfg(feature = "juniper-server")]
        Ok("juniper") => Mode::Juniper,
        _ => {
            return Err(
                "GQLIFT_USERS_POSTS_MODE must be registered, prepared, unprepared, async-graphql, or juniper".into(),
            );
        }
    };
    let application = Application::new(mode)?;
    #[cfg(feature = "async-graphql-server")]
    let application = {
        let mut application = application;
        if matches!(mode, Mode::AsyncGraphql) {
            let policy = match std::env::var("GQLIFT_USERS_POSTS_LOADER").as_deref() {
                Err(std::env::VarError::NotPresent) | Ok("gqlift") => {
                    async_graphql_engine::Policy::Gqlift
                }
                Ok("native") => {
                    async_graphql_engine::Policy::Native(std::time::Duration::from_micros(
                        std::env::var("ASYNC_GRAPHQL_LOADER_DELAY_US")
                            .unwrap_or_else(|_| "1000".into())
                            .parse()?,
                    ))
                }
                _ => return Err("GQLIFT_USERS_POSTS_LOADER must be gqlift or native".into()),
            };
            let parsed_cache = match std::env::var("ASYNC_GRAPHQL_DOCUMENT_CACHE").as_deref() {
                Err(std::env::VarError::NotPresent) | Ok("none") => false,
                Ok("parsed") => true,
                _ => return Err("ASYNC_GRAPHQL_DOCUMENT_CACHE must be none or parsed".into()),
            };
            application.async_graphql =
                Some(async_graphql_engine::Engine::new(policy, parsed_cache));
        }
        application
    };
    #[cfg(feature = "juniper-server")]
    let application = {
        let mut application = application;
        if matches!(mode, Mode::Juniper) {
            let policy = match std::env::var("GQLIFT_USERS_POSTS_LOADER").as_deref() {
                Err(std::env::VarError::NotPresent) | Ok("gqlift") => {
                    juniper_engine::Policy::Gqlift
                }
                Ok("dataloader") => juniper_engine::Policy::Dataloader(
                    std::env::var("JUNIPER_DATALOADER_YIELD_COUNT")
                        .unwrap_or_else(|_| "10".into())
                        .parse()?,
                ),
                _ => {
                    return Err(
                        "Juniper GQLIFT_USERS_POSTS_LOADER must be gqlift or dataloader".into(),
                    );
                }
            };
            application.juniper = Some(juniper_engine::Engine::new(policy));
        }
        application
    };
    let address = std::env::var("GQLIFT_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    println!(
        "Users/posts POST endpoint: http://{}/execute",
        listener.local_addr()?
    );
    axum::serve(listener, application.router())
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn users_posts_modes_match_reference_payload_and_two_source_batches() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../workloads/users-posts-small.json"))
                .unwrap();
        for mode in [Mode::Registered, Mode::Prepared, Mode::Unprepared] {
            let application = Application::new(mode).unwrap();
            for _ in 0..2 {
                let Reply::Ok(body) = application
                    .handle(&serde_json::to_vec(&fixture["request"]).unwrap())
                    .await
                else {
                    panic!("successful users/posts execution")
                };
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                    fixture["expected"]
                );
            }
            let stats = application.resolver.cache_stats();
            if matches!(mode, Mode::Prepared) {
                assert_eq!((stats.hits, stats.misses, stats.entries), (1, 1, 1));
            } else {
                assert_eq!((stats.hits, stats.misses, stats.entries), (0, 0, 0));
            }
        }
    }

    #[tokio::test]
    async fn users_posts_invalid_requests_and_documents_are_rejected() {
        let application = Application::new(Mode::Prepared).unwrap();
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../workloads/users-posts-small.json"))
                .unwrap();
        for patch in [
            serde_json::json!({"rows": 0}),
            serde_json::json!({"unique_keys": 11}),
            serde_json::json!({"query": "{ users { nonexistent } }"}),
        ] {
            let mut request = fixture["request"].clone();
            request
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            std::assert_matches!(
                application
                    .handle(&serde_json::to_vec(&request).unwrap())
                    .await,
                Reply::Rejected(_)
            );
        }
    }
}
