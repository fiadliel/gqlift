//! Exercise the published fields together on a small directory schema.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The examples use in-memory models."
)]

use axum::{body::Body, http::Request};
use tower::ServiceExt;

mod schema {
    gqlift::include_schema!("types.rs");
}

struct Person {
    id: String,
    name: String,
    archived: bool,
}

impl Person {
    fn new(id: &str, name: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            archived: false,
        }
    }
}

struct Team {
    id: String,
    name: String,
}

fn people() -> Vec<Person> {
    let mut grace = Person::new("2", "Grace");
    grace.archived = true;
    vec![Person::new("1", "Ada"), grace]
}

struct Api;

impl Api {
    #[expect(
        clippy::unused_async,
        reason = "The mutation guide awaits this in-memory stand-in for a database call."
    )]
    async fn rename(&self, id: &str, name: &str) -> gqlift::Result<Person> {
        Ok(Person::new(id, name))
    }
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::Models for Api {
    type Person = Person;
    type Team = Team;
}

include!(concat!(env!("OUT_DIR"), "/type-resolvers.rs"));

#[tokio::test]
async fn published_operations_match_their_responses() {
    let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()
        .unwrap();
    let router = gqlift_axum::router(Api, resolver);
    let cases = include!(concat!(env!("OUT_DIR"), "/type-cases.rs"));
    for &(guide, query, expected) in cases {
        let request = Request::post("/graphql")
            .header("Content-Type", "application/json")
            .body(Body::from(serde_json::json!({"query":query}).to_string()))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            expected.trim(),
            "{guide}"
        );
    }
}
