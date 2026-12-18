//! Run a gateway request in memory or serve the People source over HTTP.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The example uses in-memory data."
)]

use std::{borrow::Cow, error::Error, sync::mpsc};

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use gqlift::ResolverContext;
use gqlift_loader::{LoadError, Loaded, Loader, Source, SourceRows};
use gqlift_server::Resolver;
use serde_json::json;
use tower::ServiceExt;

mod schema {
    gqlift::include_schema!();
}

use schema::{
    inputs::values::PersonBy,
    objects::{lookups, person, query, team},
};

struct Api;

struct Person {
    id: String,
    email: String,
    name: String,
}

struct Team {
    id: String,
    name: String,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Key {
    Id(String),
    Email(String),
}

#[derive(Clone)]
struct Directory {
    batches: Option<mpsc::Sender<Vec<Key>>>,
}

impl Source for Directory {
    type Context = ();
    type Key = Key;
    type Value = Person;
    type Error = gqlift::ResolverError;

    async fn fetch(&self, (): &(), keys: &[Key]) -> SourceRows<Key, Person, Self::Error> {
        if let Some(batches) = &self.batches {
            let _ = batches.send(keys.to_vec());
        }
        // A database would query all requested IDs and emails together.
        let mut rows = Vec::new();
        for (id, email, name) in [
            ("1", "ada@example.com", "Ada"),
            ("2", "grace@example.com", "Grace"),
        ] {
            for key in [Key::Id(id.into()), Key::Email(email.into())] {
                if keys.contains(&key) {
                    let person = Person {
                        id: id.into(),
                        email: email.into(),
                        name: name.into(),
                    };
                    rows.push((key, Ok(person)));
                }
            }
        }
        #[cfg(test)]
        {
            let unavailable = Key::Id("unavailable".into());
            if keys.contains(&unavailable) {
                rows.push((
                    unavailable,
                    Err(gqlift::ResolverError::from_code("person_unavailable")),
                ));
            }
        }
        Ok(rows)
    }
}

async fn lookup(loader: &Loader<Directory>, key: Key) -> gqlift::Result<Option<Loaded<Person>>> {
    match loader.load(key).await {
        Ok(person) => Ok(Some(person)),
        Err(LoadError::MissingRecord) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = Loader<Directory>;
}

impl schema::Models for Api {
    type Person = Loaded<Person>;
    type Team = Team;
    type Lookups = ();
}

impl query::Resolvers for Api {
    async fn resolve_person_by_id(
        &self,
        cx: query::context::PersonById<'_, Self>,
    ) -> gqlift::Result<Option<Loaded<Person>>> {
        lookup(cx.loaders, Key::Id(cx.args.id.into())).await
    }

    async fn resolve_person(
        &self,
        cx: query::context::Person<'_, Self>,
    ) -> gqlift::Result<Option<Loaded<Person>>> {
        let key = match cx.args.by {
            PersonBy::Id(id) => Key::Id(id.to_string()),
            PersonBy::Email(email) => Key::Email(email.to_string()),
        };
        lookup(cx.loaders, key).await
    }

    async fn resolve_lookups(&self, _cx: query::context::Lookups<'_, Self>) -> gqlift::Result<()> {
        Ok(())
    }
}

impl lookups::Resolvers for Api {
    async fn resolve_person_by_email(
        &self,
        cx: lookups::context::PersonByEmail<'_, Self>,
    ) -> gqlift::Result<Option<Loaded<Person>>> {
        lookup(cx.loaders, Key::Email(cx.args.email.into())).await
    }
}

impl person::Resolvers for Api {
    person::fields!(id, email, name);

    async fn resolve_team(
        &self,
        _cx: person::context::Team<'_, Self>,
    ) -> gqlift::Result<Option<Team>> {
        Ok(Some(Team {
            id: "t1".into(),
            name: "Engines".into(),
        }))
    }

    async fn resolve_greeting(
        &self,
        cx: person::context::Greeting<'_, Self>,
    ) -> gqlift::Result<Cow<'_, str>> {
        // The gateway has already fetched the region and supplied it as an argument.
        Ok(format!("Hello {} from {}", cx.parent.name, cx.args.region).into())
    }
}

impl team::Resolvers for Api {
    team::fields!(id, name);
}

fn app(directory: Directory) -> Result<axum::Router, Box<dyn Error>> {
    schema::directives::metadata()?;
    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()?;
    Ok(gqlift_axum::router_with_context(
        Api,
        resolver,
        move |_, _| ResolverContext {
            request: (),
            loaders: Loader::new(directory.clone()),
        },
    ))
}

async fn run_query(
    query: &str,
    variables: serde_json::Value,
) -> Result<(String, Vec<Vec<Key>>), Box<dyn Error>> {
    let (sender, batches) = mpsc::channel();
    let router = app(Directory {
        batches: Some(sender),
    })?;
    let payload = json!({"query": query, "variables": variables});
    let request = Request::post("/graphql")
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))?;
    let response = router.oneshot(request).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), 64 * 1024).await?;
    if !status.is_success() {
        return Err(format!("{status} {}", String::from_utf8_lossy(&body)).into());
    }
    Ok((
        String::from_utf8(body.to_vec())?,
        batches.try_iter().collect(),
    ))
}

async fn run_demo() -> Result<(String, Vec<Vec<Key>>), Box<dyn Error>> {
    run_query(include_str!("../fetch.graphql"), json!({"region": "eu"})).await
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    match std::env::args().nth(1).as_deref() {
        None => {
            let (body, batches) = run_demo().await?;
            for keys in batches {
                eprintln!("Directory batch: {keys:?}");
            }
            println!("{body}");
        }
        Some("--serve") => {
            let router = app(Directory { batches: None })?;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
            println!("Listening on http://127.0.0.1:3000/graphql");
            axum::serve(listener, router).await?;
        }
        Some(_) => return Err("Usage: gqlift-example-composite-schemas [--serve]".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serves_gateway_document_in_one_directory_batch() {
        let (body, batches) = run_demo().await.unwrap();
        assert_eq!(batches.len(), 1, "{batches:?}");
        let keys = &batches[0];
        assert_eq!(keys.len(), 3, "{keys:?}");
        for key in [
            Key::Id("1".into()),
            Key::Id("9".into()),
            Key::Email("grace@example.com".into()),
        ] {
            assert!(keys.contains(&key), "missing {key:?} in {keys:?}");
        }
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            json!({"data": {
                "ada": {"__typename": "Person", "id": "1", "greeting": "Hello Ada from eu",
                        "team": {"id": "t1", "name": "Engines"}},
                "missing": null,
                "byId": {"name": "Ada"},
                "byEmail": {"name": "Grace"},
                "lookups": {"personByEmail": {"id": "2", "name": "Grace"}}
            }})
        );
    }

    #[tokio::test]
    async fn one_failed_key_preserves_sibling_lookups() {
        let query = r#"{
            ada: personById(id: "1") { name }
            failed: personById(id: "unavailable") { name }
            missing: personById(id: "9") { name }
            grace: personById(id: "2") { name }
        }"#;
        let (body, batches) = run_query(query, json!({})).await.unwrap();
        assert_eq!(batches.len(), 1, "{batches:?}");
        let response: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            response["data"],
            json!({
                "ada": {"name": "Ada"},
                "failed": null,
                "missing": null,
                "grace": {"name": "Grace"}
            })
        );
        let errors = response["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["path"], json!(["failed"]));
        assert_eq!(errors[0]["extensions"]["code"], "person_unavailable");
    }

    #[test]
    fn preserves_selection_expressions() {
        let metadata = schema::directives::metadata().unwrap();
        let keys = metadata
            .get("Person")
            .unwrap()
            .key
            .iter()
            .map(|key| key.fields.as_ref())
            .collect::<Vec<&str>>();
        assert_eq!(keys, ["id", "email"]);
        assert_eq!(
            metadata.get("Query.person(by:)").unwrap().is.unwrap().field,
            "{ id } | { email }"
        );
        assert_eq!(
            metadata
                .get("Person.greeting(region:)")
                .unwrap()
                .require
                .unwrap()
                .field,
            "region"
        );
    }
}
