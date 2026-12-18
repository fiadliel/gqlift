# Search for people and teams

Build one search field that can return a person and a team in the same list.
You'll use a union to tell clients which kinds of results to expect.

Start with the [Axum quickstart](http-quickstart.md). Stop the server with
**Ctrl+C**. In `people-api`, keep `Cargo.toml` and `build.rs` unchanged.
This lesson replaces the quickstart's schema and server. If you've already
extended them, save your changes first.

## 1. Describe a search result

Replace `schema.graphql` with this schema.

<!-- snippet: schema -->
```graphql
type Query {
  people: [Person!]!
  search(text: String!): [SearchResult!]!
}

type Person { id: ID! name: String! }
type Team { title: String! }
union SearchResult = Person | Team
```

Each item in the list can be either a `Person` or a `Team`. A person has a
`name`, while a team has a `title`. You'll ask for each field separately.

## 2. Match names and titles

Replace `src/main.rs` with this file. Look for `SearchResult::Person` and
`SearchResult::Team` in `resolve_search`. Each variant holds the matching
Rust model so Gqlift knows which fields it can resolve.

<!-- snippet: http-main -->
```rust,no_run
use gqlift_axum::Resolver;
use schema::objects::{person, query, team};

mod schema {
    gqlift::include_schema!();
}

struct Api;

struct Person {
    id: String,
    name: String,
}

struct Team {
    title: String,
}

fn people() -> Vec<Person> {
    vec![
        Person { id: "1".into(), name: "Ada".into() },
        Person { id: "2".into(), name: "Grace".into() },
    ]
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::Models for Api {
    type Person = Person;
    type Team = Team;
}

impl query::Resolvers for Api {
    async fn resolve_people(
        &self,
        _cx: query::context::People<'_, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        Ok(people())
    }

    async fn resolve_search(
        &self,
        cx: query::context::Search<'_, Self>,
    ) -> gqlift::Result<Vec<schema::unions::SearchResult<Self>>> {
        use schema::unions::SearchResult;

        let mut results = Vec::new();
        for person in people() {
            if person.name.contains(cx.args.text) {
                results.push(SearchResult::Person(person));
            }
        }
        let team = Team { title: "Ada Lab".into() };
        if team.title.contains(cx.args.text) {
            results.push(SearchResult::Team(team));
        }
        Ok(results)
    }
}

impl person::Resolvers for Api {
    person::fields!(id, name);
}

impl team::Resolvers for Api {
    team::fields!(title);
}

fn app() -> Result<axum::Router, gqlift_axum::ServerError> {
    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()?;
    Ok(gqlift_axum::router(Api, resolver))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let router = app()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    println!("Listening on http://127.0.0.1:3000/graphql");
    axum::serve(listener, router).await?;
    Ok(())
}
```

## 3. Ask for fields that belong to each type

From `people-api`, start the server and leave this terminal open.

```sh
cargo run
```

When the server prints the URL, run this command in a second terminal.

<!-- snippet: http-query -->
```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"query":"{ search(text: \"Ada\") { __typename ... on Person { name } ... on Team { title } } }"}'
```

The search matches both Ada and Ada Lab.

<!-- snippet: http-response -->
```json
{"data":{"search":[{"__typename":"Person","name":"Ada"},{"__typename":"Team","title":"Ada Lab"}]}}
```

`__typename` tells you which type matched. Each block that starts with
`... on` is an *inline fragment*. Gqlift applies it only to items of that
type. That's why Ada has no `title` key in the response.

## 4. Narrow the search

In the second terminal, repeat the command with `Lab` in place of `Ada`.
Only the team matches.

```json
{"data":{"search":[{"__typename":"Team","title":"Ada Lab"}]}}
```

Stop the server with **Ctrl+C**. If you want one label for every result,
see [when to use an interface](../explanation/unions-and-interfaces.md).
