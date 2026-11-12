//! Juniper resolvers over interchangeable request-local loaders and shared sources.

use std::{
    collections::HashMap,
    future::{Future, poll_fn},
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

use gqlift_loader::{Loader, Source, SourceRows, drive};
use juniper::{EmptyMutation, EmptySubscription, RootNode, graphql_object};

use super::fixture::{Fixture, Reply};

struct Posts(Arc<Fixture>);
struct Titles(Arc<Fixture>);

impl Source for Posts {
    type Error = !;
    type Context = ();
    type Key = usize;
    type Value = Vec<usize>;

    async fn fetch(&self, (): &(), keys: &[usize]) -> SourceRows<usize, Self::Value, Self::Error> {
        self.0.load_posts(keys.len()).await;
        Ok(keys
            .iter()
            .map(|&key| {
                (
                    key,
                    Ok(self.0.posts[key].iter().map(|post| post.0).collect()),
                )
            })
            .collect())
    }
}

impl Source for Titles {
    type Error = !;
    type Context = ();
    type Key = usize;
    type Value = String;

    async fn fetch(&self, (): &(), keys: &[usize]) -> SourceRows<usize, String, Self::Error> {
        self.0.load_titles(keys.len()).await;
        Ok(keys
            .iter()
            .map(|&key| (key, Ok(self.0.names[key].clone())))
            .collect())
    }
}

impl dataloader::BatchFn<usize, Vec<usize>> for Posts {
    async fn load(&mut self, keys: &[usize]) -> HashMap<usize, Vec<usize>> {
        Source::fetch(self, &(), keys)
            .await
            .expect("infallible fixture source")
            .into_iter()
            .map(|(key, value)| (key, value.expect("infallible fixture row")))
            .collect()
    }
}

impl dataloader::BatchFn<usize, String> for Titles {
    async fn load(&mut self, keys: &[usize]) -> HashMap<usize, String> {
        Source::fetch(self, &(), keys)
            .await
            .expect("infallible fixture source")
            .into_iter()
            .map(|(key, value)| (key, value.expect("infallible fixture row")))
            .collect()
    }
}

type GqliftLoaders = (Loader<Posts>, Loader<Titles>);

#[derive(Clone, Copy)]
pub(super) enum Policy {
    Gqlift,
    Dataloader(usize),
}

enum RequestLoaders {
    Gqlift(Arc<GqliftLoaders>),
    Dataloader {
        posts: dataloader::cached::Loader<usize, Vec<usize>, Posts>,
        titles: dataloader::cached::Loader<usize, String, Titles>,
    },
}

impl RequestLoaders {
    async fn posts(&self, key: usize, first: i32) -> Vec<Post> {
        let count = usize::try_from(first).unwrap_or(0);
        match self {
            Self::Gqlift(loaders) => loaders
                .0
                .load(key)
                .await
                .expect("infallible fixture source")
                .iter()
                .copied()
                .take(count)
                .map(Post)
                .collect(),
            Self::Dataloader { posts, .. } => posts
                .load(key)
                .await
                .into_iter()
                .take(count)
                .map(Post)
                .collect(),
        }
    }

    async fn title(&self, key: usize) -> String {
        match self {
            Self::Gqlift(loaders) => loaders
                .1
                .load(key)
                .await
                .expect("infallible fixture source")
                .to_string(),
            Self::Dataloader { titles, .. } => titles.load(key).await,
        }
    }
}

struct RequestContext {
    fixture: Arc<Fixture>,
    loaders: RequestLoaders,
}

impl juniper::Context for RequestContext {}

struct Query;
struct User(usize);
struct Post(usize);

#[graphql_object(context = RequestContext)]
impl Query {
    fn users(context: &RequestContext) -> Vec<User> {
        context
            .fixture
            .users
            .iter()
            .map(|user| User(user.0))
            .collect()
    }
}

#[graphql_object(context = RequestContext)]
impl User {
    fn id(&self) -> juniper::ID {
        self.0.to_string().into()
    }

    async fn posts(&self, context: &RequestContext, first: i32) -> Vec<Post> {
        context.loaders.posts(self.0, first).await
    }
}

#[graphql_object(context = RequestContext)]
impl Post {
    fn id(&self) -> juniper::ID {
        self.0.to_string().into()
    }

    fn score(&self) -> i32 {
        i32::try_from(self.0 % 100).expect("score is below 100")
    }

    fn active(&self) -> bool {
        self.0.is_multiple_of(2)
    }

    async fn title(&self, context: &RequestContext) -> String {
        context.loaders.title(self.0).await
    }

    async fn subtitle(&self, context: &RequestContext) -> Option<String> {
        Some(self.title(context).await)
    }
}

type Schema = RootNode<Query, EmptyMutation<RequestContext>, EmptySubscription<RequestContext>>;

// FuturesOrdered yields after a bounded number of ready items. Drain those
// self-wakes before the shared driver flushes loads, so a scheduling budget
// does not split a single dependency wave into several source batches.
async fn drain_self_wakes<F: Future>(operation: F) -> F::Output {
    struct OperationWake {
        pending: AtomicBool,
        parent: Waker,
    }
    impl Wake for OperationWake {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.pending.store(true, Ordering::Relaxed);
            self.parent.wake_by_ref();
        }
    }
    let mut operation = pin!(operation);
    poll_fn(|cx| {
        let signal = Arc::new(OperationWake {
            pending: AtomicBool::new(false),
            parent: cx.waker().clone(),
        });
        let waker = Waker::from(Arc::clone(&signal));
        let mut inner = Context::from_waker(&waker);
        loop {
            signal.pending.store(false, Ordering::Relaxed);
            if let Poll::Ready(value) = operation.as_mut().poll(&mut inner) {
                return Poll::Ready(value);
            }
            if !signal.pending.load(Ordering::Relaxed) {
                return Poll::Pending;
            }
        }
    })
    .await
}

pub(super) struct Engine {
    schema: Schema,
    policy: Policy,
}

impl Engine {
    pub(super) fn new(policy: Policy) -> Self {
        Self {
            policy,
            schema: Schema::new(Query, EmptyMutation::new(), EmptySubscription::new()),
        }
    }

    pub(super) async fn execute(&self, query: &str, fixture: Arc<Fixture>) -> Reply {
        let loaders = match self.policy {
            Policy::Gqlift => RequestLoaders::Gqlift(Arc::new((
                Loader::new(Posts(Arc::clone(&fixture))),
                Loader::new(Titles(Arc::clone(&fixture))),
            ))),
            Policy::Dataloader(yield_count) => RequestLoaders::Dataloader {
                posts: dataloader::cached::Loader::new(Posts(Arc::clone(&fixture)))
                    .with_yield_count(yield_count),
                titles: dataloader::cached::Loader::new(Titles(Arc::clone(&fixture)))
                    .with_yield_count(yield_count),
            },
        };
        let context = RequestContext {
            loaders,
            fixture: Arc::clone(&fixture),
        };
        let variables = juniper::Variables::new();
        let operation = juniper::execute(query, None, &self.schema, &variables, &context);
        let result = match &context.loaders {
            RequestLoaders::Gqlift(loaders) => {
                Box::pin(drive(drain_self_wakes(operation), loaders.as_ref(), &())).await
            }
            // The recommended DataLoader runs its own batching and caching.
            // Use Juniper's ordinary executor without the Gqlift driver adapter.
            RequestLoaders::Dataloader { .. } => operation.await,
        };
        match result {
            Ok((data, errors)) if errors.is_empty() => {
                #[derive(serde::Serialize)]
                struct Response {
                    data: juniper::Value<juniper::DefaultScalarValue>,
                }
                match serde_json::to_vec(&Response { data }) {
                    Ok(body) => Reply::Ok(fixture.append_extensions(body)),
                    Err(error) => Reply::Failed(error.to_string()),
                }
            }
            Ok((_, errors)) => Reply::Rejected(format!("{errors:?}")),
            Err(error) => Reply::Rejected(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixture::Request as FixtureRequest;
    use super::*;

    #[tokio::test]
    async fn juniper_matches_the_nested_payload_and_two_yielding_batches() {
        let workload: serde_json::Value =
            serde_json::from_str(include_str!("../../../workloads/users-posts-small.json"))
                .unwrap();
        let request = FixtureRequest::parse(&workload["request"]).unwrap();
        for policy in [
            Policy::Gqlift,
            Policy::Dataloader(10),
            Policy::Dataloader(100),
        ] {
            let engine = Engine::new(policy);
            for _ in 0..2 {
                let fixture = Arc::new(Fixture::new(&request, [0, 0]));
                let Reply::Ok(body) = engine.execute(&request.query, fixture).await else {
                    panic!("successful users/posts execution")
                };
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                    workload["expected"]
                );
            }
        }
    }

    #[tokio::test]
    async fn fresh_state_and_large_lists_keep_request_local_batches() {
        let workload: serde_json::Value =
            serde_json::from_str(include_str!("../../../workloads/users-posts-small.json"))
                .unwrap();
        let mut request = FixtureRequest::parse(&workload["request"]).unwrap();
        for policy in [
            Policy::Gqlift,
            Policy::Dataloader(10),
            Policy::Dataloader(100),
        ] {
            let engine = Engine::new(policy);
            for (rows, pattern) in [(100, "z"), (1000, "🌍é")] {
                request.rows = rows;
                request.pattern = pattern.into();
                let fixture = Arc::new(Fixture::new(&request, [0, 0]));
                let Reply::Ok(body) = engine.execute(&request.query, fixture).await else {
                    panic!("successful execution")
                };
                let response: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(response["data"]["people"].as_array().unwrap().len(), rows);
                let title = format!(
                    "00000000{}",
                    pattern.chars().cycle().take(8).collect::<String>()
                );
                assert_eq!(response["data"]["people"][0]["entries"][0]["title"], title);
                assert_eq!(response["extensions"], workload["expected"]["extensions"]);
            }
            let fixture = Arc::new(Fixture::new(&request, [0, 0]));
            let Reply::Ok(body) = engine.execute("{ users { id } }", fixture).await else {
                panic!("successful execution")
            };
            let response: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(response["extensions"]["loads"], 0);
            let fixture = Arc::new(Fixture::new(&request, [0, 0]));
            assert!(matches!(
                engine.execute("{ users { missing } }", fixture).await,
                Reply::Rejected(_)
            ));
        }
    }
}
