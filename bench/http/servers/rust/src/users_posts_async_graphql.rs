//! Ordinary async-graphql resolvers over interchangeable request-local loaders.
//! Both policies call the same sources and clone the same cached row types.

use gqlift_loader::{Loader, Source, SourceRows, drive};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_graphql::{
    Context, EmptyMutation, EmptySubscription, Object, Schema,
    dataloader::{DataLoader, HashMapCache, Loader as NativeLoader},
    parser::types::ExecutableDocument,
};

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

impl NativeLoader<usize> for Posts {
    type Value = Vec<usize>;
    type Error = !;

    async fn load(&self, keys: &[usize]) -> Result<HashMap<usize, Self::Value>, Self::Error> {
        Source::fetch(self, &(), keys)
            .await?
            .into_iter()
            .map(|(key, value)| value.map(|value| (key, value)))
            .collect()
    }
}

impl NativeLoader<usize> for Titles {
    type Value = String;
    type Error = !;

    async fn load(&self, keys: &[usize]) -> Result<HashMap<usize, String>, Self::Error> {
        Source::fetch(self, &(), keys)
            .await?
            .into_iter()
            .map(|(key, value)| value.map(|value| (key, value)))
            .collect()
    }
}

type GqliftLoaders = (Loader<Posts>, Loader<Titles>);

enum RequestLoaders {
    Gqlift(Arc<GqliftLoaders>),
    Native {
        posts: DataLoader<Posts, HashMapCache>,
        titles: DataLoader<Titles, HashMapCache>,
    },
}

impl RequestLoaders {
    async fn posts(&self, key: usize) -> async_graphql::Result<Vec<usize>> {
        Ok(match self {
            Self::Gqlift(loaders) => loaders.0.load(key).await?.to_vec(),
            Self::Native { posts, .. } => posts.load_one(key).await?.unwrap_or_default(),
        })
    }

    async fn title(&self, key: usize) -> async_graphql::Result<String> {
        Ok(match self {
            Self::Gqlift(loaders) => loaders.1.load(key).await?.to_string(),
            Self::Native { titles, .. } => titles.load_one(key).await?.unwrap_or_default(),
        })
    }
}

struct Query;
struct User(usize);
struct Post(usize);

#[Object(name = "Query")]
impl Query {
    async fn users(&self, cx: &Context<'_>) -> Vec<User> {
        cx.data_unchecked::<Arc<Fixture>>()
            .users
            .iter()
            .map(|user| User(user.0))
            .collect()
    }
}

#[Object(name = "User")]
impl User {
    async fn id(&self) -> async_graphql::ID {
        self.0.to_string().into()
    }

    async fn posts(&self, cx: &Context<'_>, first: i32) -> async_graphql::Result<Vec<Post>> {
        Ok(cx
            .data_unchecked::<RequestLoaders>()
            .posts(self.0)
            .await?
            .into_iter()
            .take(usize::try_from(first).unwrap_or(0))
            .map(Post)
            .collect())
    }
}

#[Object(name = "Post")]
impl Post {
    async fn id(&self) -> async_graphql::ID {
        self.0.to_string().into()
    }

    async fn score(&self) -> i32 {
        i32::try_from(self.0 % 100).expect("score is below 100")
    }

    async fn active(&self) -> bool {
        self.0.is_multiple_of(2)
    }

    async fn title(&self, cx: &Context<'_>) -> async_graphql::Result<String> {
        cx.data_unchecked::<RequestLoaders>().title(self.0).await
    }

    async fn subtitle(&self, cx: &Context<'_>) -> async_graphql::Result<Option<String>> {
        cx.data_unchecked::<RequestLoaders>()
            .title(self.0)
            .await
            .map(Some)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Policy {
    Gqlift,
    Native(Duration),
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

pub(super) struct Engine {
    schema: Schema<Query, EmptyMutation, EmptySubscription>,
    policy: Policy,
    parsed_cache: Option<Mutex<ParsedCache>>,
}

impl Engine {
    pub(super) fn new(policy: Policy, parsed_cache: bool) -> Self {
        Self {
            schema: Schema::build(Query, EmptyMutation, EmptySubscription).finish(),
            policy,
            parsed_cache: parsed_cache.then(|| Mutex::new(ParsedCache::new(1024))),
        }
    }

    pub(super) async fn execute(&self, query: &str, fixture: Arc<Fixture>) -> Reply {
        let mut request = async_graphql::Request::new(query).data(Arc::clone(&fixture));
        if let Some(cache) = &self.parsed_cache
            && let Err(error) = cache
                .lock()
                .expect("parsed document cache mutex poisoned")
                .prepare(&mut request)
        {
            return Reply::Rejected(error.message);
        }
        let result = match self.policy {
            Policy::Gqlift => {
                let loaders = Arc::new((
                    Loader::new(Posts(Arc::clone(&fixture))),
                    Loader::new(Titles(Arc::clone(&fixture))),
                ));
                drive(
                    self.schema
                        .execute(request.data(RequestLoaders::Gqlift(Arc::clone(&loaders)))),
                    loaders.as_ref(),
                    &(),
                )
                .await
            }
            Policy::Native(delay) => {
                let loaders = RequestLoaders::Native {
                    posts: DataLoader::with_cache(
                        Posts(Arc::clone(&fixture)),
                        tokio::spawn,
                        HashMapCache::default(),
                    )
                    .max_batch_size(usize::MAX)
                    .delay(delay),
                    titles: DataLoader::with_cache(
                        Titles(Arc::clone(&fixture)),
                        tokio::spawn,
                        HashMapCache::default(),
                    )
                    .max_batch_size(usize::MAX)
                    .delay(delay),
                };
                self.schema.execute(request.data(loaders)).await
            }
        };
        if let Some(error) = result.errors.first() {
            return Reply::Rejected(error.message.clone());
        }
        match serde_json::to_vec(&result.data) {
            Ok(data) => {
                let mut output = Vec::from(b"{\"data\":".as_slice());
                output.extend_from_slice(&data);
                output.push(b'}');
                Reply::Ok(fixture.append_extensions(output))
            }
            Err(error) => Reply::Failed(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixture::Request;
    use super::*;

    #[tokio::test]
    async fn both_loaders_match_the_nested_payload_and_two_yielding_batches() {
        let workload: serde_json::Value =
            serde_json::from_str(include_str!("../../../workloads/users-posts-small.json"))
                .unwrap();
        let request = Request::parse(&workload["request"]).unwrap();
        for (policy, parsed_cache) in [
            (Policy::Gqlift, false),
            (Policy::Gqlift, true),
            (Policy::Native(Duration::from_millis(1)), false),
            (Policy::Native(Duration::from_millis(1)), true),
            (Policy::Native(Duration::ZERO), false),
        ] {
            let engine = Engine::new(policy, parsed_cache);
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
}
