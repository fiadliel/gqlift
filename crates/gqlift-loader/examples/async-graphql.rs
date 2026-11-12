//! Run async-graphql using only the standalone loader and an ordinary executor.

use std::{collections::HashMap, sync::Arc};

use async_graphql::{Context, EmptyMutation, EmptySubscription, Object, Schema};
use gqlift_loader::{LoadError, Loaded, Loader, Source, SourceRows, drive};

struct Directory(HashMap<u64, String>);

impl Source for Directory {
    type Context = ();
    type Key = u64;
    type Value = String;
    type Error = std::io::Error;

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "Real backends await I/O here."
    )]
    async fn fetch(&self, (): &(), keys: &[u64]) -> SourceRows<u64, String, Self::Error> {
        Ok(keys
            .iter()
            .filter_map(|key| self.0.get(key).map(|name| (*key, Ok(name.clone()))))
            .collect())
    }
}

struct Person(Loaded<String>);

#[Object]
impl Person {
    async fn name(&self) -> &str {
        &self.0
    }
}

struct Query;

#[Object]
impl Query {
    async fn person(&self, cx: &Context<'_>, id: u64) -> async_graphql::Result<Option<Person>> {
        let loader = cx.data_unchecked::<Arc<Loader<Directory>>>();
        match loader.load(id).await {
            Ok(name) => Ok(Some(Person(name))),
            Err(LoadError::MissingRecord) => Ok(None),
            Err(LoadError::Backend(_)) => Err("The directory is unavailable.".into()),
            Err(_) => Err("The request could not complete.".into()),
        }
    }
}

fn main() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish();
    let loader = Arc::new(Loader::new(Directory(HashMap::from([
        (1, "Ada".into()),
        (2, "Grace".into()),
    ]))));
    let request = async_graphql::Request::new(
        "{ first: person(id: 1) { name } again: person(id: 1) { name } missing: person(id: 3) { name } }",
    )
    .data(Arc::clone(&loader));
    let response =
        futures::executor::block_on(drive(schema.execute(request), loader.as_ref(), &()));
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    println!("{}", response.data);
}
