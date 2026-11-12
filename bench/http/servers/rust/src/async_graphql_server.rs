//! async-graphql comparison using selectable loaders over the same backend.
//!
//! `ASYNC_GRAPHQL_DOCUMENT_CACHE=parsed` enables a bounded parsed-document cache.
//! Validation still runs on every request. The default `none` uses the ordinary
//! async-graphql parse/validate/execute path.

use gqlift_loader::{self as loading, Loaded, Loader, Source};
use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    ops::Deref,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_graphql::{
    Context, EmptySubscription, Enum, ErrorExtensions, ID, InputObject, MaybeUndefined, Object,
    Schema,
    dataloader::{DataLoader, HashMapCache},
    parser::types::ExecutableDocument,
};
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::post,
};
use gqlift::{ResolverError, input::Input};
use gqlift_server::http::MediaType;

use crate::{
    BatchStats, Directory, Person, Request,
    server::{audit_stats, response, with_stats},
};

type PeopleSchema = Schema<Query, Mutation, EmptySubscription>;
type NativeLoader = DataLoader<NativeSource, HashMapCache>;

struct NativeSource(Directory);

impl async_graphql::dataloader::Loader<String> for NativeSource {
    type Value = gqlift::Result<Arc<Person>>;
    type Error = ResolverError;

    async fn load(&self, keys: &[String]) -> Result<HashMap<String, Self::Value>, Self::Error> {
        Ok(self
            .0
            .fetch(&Request { tenant: "demo" }, keys)
            .await?
            .into_iter()
            .map(|(key, value)| (key, value.map(Arc::new)))
            .collect())
    }
}

enum RequestLoader {
    Gqlift(Arc<Loader<Directory>>),
    Native(Arc<NativeLoader>),
}

impl RequestLoader {
    fn directory(&self) -> &Directory {
        match self {
            Self::Gqlift(loader) => &loader.source,
            Self::Native(loader) => &loader.loader().0,
        }
    }

    async fn load(&self, id: String) -> async_graphql::Result<PersonObject> {
        match self {
            Self::Gqlift(loader) => loader
                .load(id)
                .await
                .map(|person| PersonObject(PersonHandle::Gqlift(person)))
                .map_err(ResolverError::from)
                .map_err(|error| resolver_error(&error)),
            Self::Native(loader) => loader
                .load_one(id)
                .await
                .map_err(|error| resolver_error(&error))?
                .ok_or_else(|| {
                    field_error("The requested record was not found.", "missing_record")
                })?
                .map(|person| PersonObject(PersonHandle::Native(person)))
                .map_err(|error| resolver_error(&error)),
        }
    }

    fn invalidate(&self, id: &String) {
        match self {
            Self::Gqlift(loader) => {
                loader.invalidate(id);
            }
            Self::Native(loader) => loader.clear::<String>(),
        }
    }
}

enum PersonHandle {
    Gqlift(Loaded<Person>),
    Native(Arc<Person>),
}

impl Deref for PersonHandle {
    type Target = Person;

    fn deref(&self) -> &Person {
        match self {
            Self::Gqlift(person) => person,
            Self::Native(person) => person,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum LoaderMode {
    Gqlift,
    Native(Duration),
}

fn resolver_error(error: &ResolverError) -> async_graphql::Error {
    async_graphql::Error::new(error.message()).extend_with(|_, extensions| {
        if let Some(code) = error.code() {
            extensions.set("code", code);
        }
    })
}

fn field_error(message: &str, code: &str) -> async_graphql::Error {
    async_graphql::Error::new(message).extend_with(|_, extensions| extensions.set("code", code))
}

struct Query;

#[Object]
impl Query {
    async fn people(
        &self,
        cx: &Context<'_>,
        ids: Vec<ID>,
    ) -> async_graphql::Result<Vec<PersonObject>> {
        let loaders = cx.data_unchecked::<RequestLoader>();
        loading::try_rows(ids.into_iter().map(|id| loaders.load(id.0))).await
    }
}

struct PersonObject(PersonHandle);

#[Object(name = "Person")]
impl PersonObject {
    async fn id(&self) -> ID {
        ID(self.0.id.clone())
    }

    async fn name(
        &self,
        #[graphql(default_with = "Some(String::new())")] prefix: Option<String>,
    ) -> Cow<'_, str> {
        match prefix.as_deref() {
            Some("") | None => Cow::Borrowed(&self.0.name),
            Some(prefix) => Cow::Owned(format!("{prefix}{}", self.0.name)),
        }
    }

    #[allow(
        clippy::unused_async,
        reason = "async-graphql requires async field resolvers."
    )]
    async fn status(&self) -> async_graphql::Result<PersonStatus> {
        match self.0.status.as_str() {
            "ACTIVE" => Ok(PersonStatus::Active),
            "ARCHIVED" => Ok(PersonStatus::Archived),
            _ => Err(field_error(
                "The person has an unsupported status.",
                "status_unavailable",
            )),
        }
    }

    async fn note(&self) -> Option<&str> {
        self.0.note.as_deref()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Enum)]
enum PersonStatus {
    Active,
    Archived,
}

impl PersonStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Archived => "ARCHIVED",
        }
    }
}

#[derive(InputObject)]
struct UpdatePersonInput {
    id: ID,
    name: MaybeUndefined<String>,
    status: MaybeUndefined<PersonStatus>,
    note: MaybeUndefined<String>,
}

struct Mutation;

async fn reload(loaders: &RequestLoader, id: String) -> async_graphql::Result<PersonObject> {
    loaders.invalidate(&id);
    loaders.load(id).await
}

#[Object]
impl Mutation {
    async fn rename_person(
        &self,
        cx: &Context<'_>,
        id: ID,
        name: String,
    ) -> async_graphql::Result<PersonObject> {
        let loaders = cx.data_unchecked::<RequestLoader>();
        loaders
            .directory()
            .rename("demo", &id.0, &name)
            .map_err(|error| resolver_error(&error))?;
        reload(loaders, id.0).await
    }

    async fn set_person_status(
        &self,
        cx: &Context<'_>,
        id: ID,
        status: PersonStatus,
    ) -> async_graphql::Result<PersonObject> {
        let loaders = cx.data_unchecked::<RequestLoader>();
        loaders
            .directory()
            .set_status("demo", &id.0, status.as_str())
            .map_err(|error| resolver_error(&error))?;
        reload(loaders, id.0).await
    }

    async fn update_person(
        &self,
        cx: &Context<'_>,
        input: UpdatePersonInput,
    ) -> async_graphql::Result<PersonObject> {
        let name = match &input.name {
            MaybeUndefined::Undefined => None,
            MaybeUndefined::Value(name) => Some(name.as_str()),
            MaybeUndefined::Null => {
                return Err(field_error(
                    "A person's name cannot be cleared.",
                    "person_name_required",
                ));
            }
        };
        let status = match input.status {
            MaybeUndefined::Undefined => None,
            MaybeUndefined::Value(status) => Some(status.as_str()),
            MaybeUndefined::Null => {
                return Err(field_error(
                    "A person's status cannot be cleared.",
                    "person_status_required",
                ));
            }
        };
        let note = match &input.note {
            MaybeUndefined::Undefined => Input::Missing,
            MaybeUndefined::Null => Input::Null,
            MaybeUndefined::Value(note) => Input::Value(note.as_str()),
        };
        let loaders = cx.data_unchecked::<RequestLoader>();
        loaders
            .directory()
            .update("demo", &input.id.0, name, status, note)
            .map_err(|error| resolver_error(&error))?;
        reload(loaders, input.id.0).await
    }
}

struct ParsedCache {
    capacity: usize,
    documents: HashMap<String, ExecutableDocument>,
    order: VecDeque<String>,
}

impl ParsedCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            documents: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn prepare(
        &mut self,
        request: &mut async_graphql::Request,
    ) -> Result<(), async_graphql::ServerError> {
        if let Some(document) = self.documents.get(&request.query) {
            request.set_parsed_query(document.clone());
        } else {
            let document = request.parsed_query()?.clone();
            if self.documents.len() == self.capacity
                && let Some(oldest) = self.order.pop_front()
            {
                self.documents.remove(&oldest);
            }
            self.order.push_back(request.query.clone());
            self.documents.insert(request.query.clone(), document);
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Application {
    schema: PeopleSchema,
    directory: Directory,
    parsed_cache: Option<Arc<Mutex<ParsedCache>>>,
    loader: LoaderMode,
}

impl Application {
    fn new(cache: bool) -> Self {
        Self {
            schema: Schema::build(Query, Mutation, EmptySubscription).finish(),
            directory: Directory::demo(),
            parsed_cache: cache.then(|| Arc::new(Mutex::new(ParsedCache::new(1024)))),
            loader: LoaderMode::Gqlift,
        }
    }

    fn router(self) -> Router {
        Router::new()
            .route("/graphql", post(graphql))
            .layer(DefaultBodyLimit::max(64 * 1024))
            .with_state(self)
    }

    async fn execute(
        &self,
        mut request: async_graphql::Request,
        stats: Option<Arc<Mutex<BatchStats>>>,
    ) -> async_graphql::Response {
        if let Some(cache) = &self.parsed_cache
            && let Err(error) = cache.lock().unwrap().prepare(&mut request)
        {
            return async_graphql::Response::from_errors(vec![error]);
        }
        let context = Request { tenant: "demo" };
        let directory = self.directory.with_stats(stats);
        match self.loader {
            LoaderMode::Gqlift => {
                let loaders = Arc::new(Loader::new(directory));
                loading::drive(
                    self.schema
                        .execute(request.data(RequestLoader::Gqlift(Arc::clone(&loaders)))),
                    loaders.as_ref(),
                    &context,
                )
                .await
            }
            LoaderMode::Native(delay) => {
                let loaders = DataLoader::with_cache(
                    NativeSource(directory),
                    tokio::spawn,
                    HashMapCache::default(),
                )
                .delay(delay);
                self.schema
                    .execute(request.data(RequestLoader::Native(Arc::new(loaders))))
                    .await
            }
        }
    }
}

async fn graphql(
    State(application): State<Application>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let stats = audit_stats(&headers);
    let media = match MediaType::for_post(&headers) {
        Ok(media) => media,
        Err(error) => return response(error),
    };
    let request: async_graphql::Request = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(_) => {
            return response(media.error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Expected a GraphQL JSON request.",
            ));
        }
    };
    let Ok(result) = tokio::time::timeout(
        Duration::from_secs(10),
        application.execute(request, stats.clone()),
    )
    .await
    else {
        return response(media.error(
            StatusCode::GATEWAY_TIMEOUT,
            "execution_timeout",
            "The operation timed out.",
        ));
    };
    let execution_error = result.errors.iter().any(|error| !error.path.is_empty());
    let http_status = if result.is_ok() || execution_error || media == MediaType::Json {
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    };
    match serde_json::to_vec(&result) {
        Ok(body) => response(with_stats(
            gqlift_server::http::Response {
                status: http_status,
                execution_status: if result.is_ok() {
                    gqlift::operation::ExecutionStatus::Success
                } else if execution_error {
                    gqlift::operation::ExecutionStatus::FieldErrors
                } else {
                    gqlift::operation::ExecutionStatus::RequestError
                },
                media,
                body,
                cache_policy: gqlift::CachePolicy::NoStore,
                vary: gqlift::Vary::new(),
                allow: None,
            },
            stats,
        )),
        Err(_) => response(media.error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "encoding_failed",
            "The response could not be encoded.",
        )),
    }
}

/// Serve the async-graphql People comparison until interrupted with Ctrl-C.
///
/// # Errors
/// Returns configuration, listener, or server I/O failures.
pub async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let cache = match std::env::var("ASYNC_GRAPHQL_DOCUMENT_CACHE").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("none") => false,
        Ok("parsed") => true,
        _ => return Err("ASYNC_GRAPHQL_DOCUMENT_CACHE must be none or parsed".into()),
    };
    let loader = match std::env::var("ASYNC_GRAPHQL_LOADER").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("gqlift") => LoaderMode::Gqlift,
        Ok("native") => LoaderMode::Native(Duration::from_micros(
            std::env::var("ASYNC_GRAPHQL_LOADER_DELAY_US")
                .unwrap_or_else(|_| "1000".into())
                .parse()?,
        )),
        _ => return Err("ASYNC_GRAPHQL_LOADER must be gqlift or native".into()),
    };
    let address = std::env::var("GQLIFT_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_owned());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    println!(
        "async-graphql POST endpoint: http://{}/graphql; parsed cache: {cache}; loader: {loader:?}",
        listener.local_addr()?
    );
    let mut application = Application::new(cache);
    application.loader = loader;
    application.directory = Directory::for_server()?;
    axum::serve(listener, application.router())
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::{Request as HttpRequest, header},
    };
    use tower::ServiceExt;

    use super::*;

    async fn send(router: &Router, request: serde_json::Value) -> (StatusCode, serde_json::Value) {
        send_request(router, request, false).await
    }

    async fn send_request(
        router: &Router,
        request: serde_json::Value,
        audit: bool,
    ) -> (StatusCode, serde_json::Value) {
        let result = router
            .clone()
            .oneshot(
                HttpRequest::post("/graphql")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ACCEPT, "application/graphql-response+json")
                    .header("x-benchmark-loader-stats", if audit { "1" } else { "0" })
                    .body(Body::from(request.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            result.headers()[header::CONTENT_TYPE],
            "application/graphql-response+json; charset=utf-8"
        );
        let status = result.status();
        (
            status,
            serde_json::from_slice(&to_bytes(result.into_body(), usize::MAX).await.unwrap())
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn benchmark_documents_match_expected_json_with_and_without_parse_cache() {
        for mode in [
            LoaderMode::Gqlift,
            LoaderMode::Native(Duration::ZERO),
            LoaderMode::Native(Duration::from_millis(1)),
        ] {
            for cache in [false, true] {
                let mut application = Application::new(cache);
                application.loader = mode;
                let router = application.clone().router();
                for fixture in [
                    include_str!("../../../workloads/document.json"),
                    include_str!("../../../workloads/dynamic.json"),
                ] {
                    let fixture: serde_json::Value = serde_json::from_str(fixture).unwrap();
                    for _ in 0..2 {
                        let (status, actual) = send(&router, fixture["request"].clone()).await;
                        assert_eq!(status, StatusCode::OK);
                        assert_eq!(actual, fixture["expected"]);
                    }
                }
                if let Some(cache) = application.parsed_cache {
                    assert_eq!(cache.lock().unwrap().documents.len(), 2);
                }
            }
        }
    }

    #[tokio::test]
    async fn cached_documents_still_validate_inputs_and_reexecute_resolvers() {
        for mode in [
            LoaderMode::Gqlift,
            LoaderMode::Native(Duration::ZERO),
            LoaderMode::Native(Duration::from_millis(1)),
        ] {
            let mut application = Application::new(true);
            application.loader = mode;
            let router = application.clone().router();
            let query = "query Read($ids: [ID!]!) { people(ids: $ids) { id name status note } }";
            let (_, first) = send(
                &router,
                serde_json::json!({"query": query, "variables": {"ids": ["1", "1"]}}),
            )
            .await;
            assert_eq!(first["data"]["people"][0], first["data"]["people"][1]);
            let (_, changed) = send(&router, serde_json::json!({"query": "mutation { updatePerson(input: {id: \"1\", name: \"Augusta\", status: ARCHIVED, note: null}) { name status note } }"})).await;
            assert_eq!(
                changed["data"]["updatePerson"],
                serde_json::json!({"name": "Augusta", "status": "ARCHIVED", "note": null})
            );
            let (_, later) = send(
                &router,
                serde_json::json!({"query": query, "variables": {"ids": ["1"]}}),
            )
            .await;
            assert_eq!(later["data"]["people"][0]["name"], "Augusta");
            let (status, invalid) = send(
                &router,
                serde_json::json!({"query": query, "variables": {"ids": null}}),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(invalid.get("errors").is_some());
            let (status, forbidden) = send(
                &router,
                serde_json::json!({"query": query, "variables": {"ids": ["3"]}}),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(forbidden["data"], serde_json::Value::Null);
            assert!(forbidden.get("errors").is_some());
            let cache = application.parsed_cache.unwrap();
            assert_eq!(cache.lock().unwrap().documents.len(), 2);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loader_audits_cover_overlapping_requests_without_assuming_zero_delay_batches() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../workloads/loader-fanout.json")).unwrap();
        for mode in [
            LoaderMode::Gqlift,
            LoaderMode::Native(Duration::ZERO),
            LoaderMode::Native(Duration::from_millis(1)),
        ] {
            let mut application = Application::new(true);
            application.loader = mode;
            application.directory = Directory::benchmark(64);
            let router = application.router();
            let (_, mut audited) = send_request(&router, fixture["request"].clone(), true).await;
            let stats = audited
                .as_object_mut()
                .unwrap()
                .remove("extensions")
                .unwrap();
            assert_eq!(audited, fixture["expected"]);
            let stats = &stats["benchmarkLoader"];
            assert_eq!(stats["unique_keys"], 64);
            // Zero delay may fragment batches or fetch keys again while earlier
            // batches are still in flight; batching is diagnostic, not assumed.
            assert!(stats["calls"].as_u64().unwrap() >= 1);
            assert!(stats["keys"].as_u64().unwrap() >= 64);
            let (_, normal) = send(&router, fixture["request"].clone()).await;
            assert_eq!(normal, fixture["expected"]);
        }
    }

    #[test]
    fn parsed_cache_evicts_and_does_not_retain_parse_failures() {
        let mut cache = ParsedCache::new(1);
        cache
            .prepare(&mut async_graphql::Request::new("{ __typename }"))
            .unwrap();
        cache
            .prepare(&mut async_graphql::Request::new(
                "{ __schema { queryType { name } } }",
            ))
            .unwrap();
        assert_eq!(cache.documents.len(), 1);
        assert!(!cache.documents.contains_key("{ __typename }"));
        assert!(
            cache
                .prepare(&mut async_graphql::Request::new("{"))
                .is_err()
        );
        assert_eq!(cache.documents.len(), 1);
    }
}
