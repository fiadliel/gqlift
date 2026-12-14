# How Gqlift works

Your schema describes what clients can ask for. Your Rust code decides where
the answers come from. Gqlift connects the two when you build your application
and calls the right Rust methods when a query arrives.

Take this query from the [people and teams lessons](../tutorials/domain-models.md).
Ada and Grace both work on the Research team.

```graphql
query People {
  people(ids: ["1", "2"]) {
    name
    team { name }
  }
}
```

The response needs the team name twice. How many times does the server need
to look it up?

## What happens during the build

Cargo runs your `build.rs`. The Gqlift compiler reads `schema.graphql` and
generates Rust traits. Each field has a method that supplies its value.
That method is called a *resolver*.

For example, the compiler puts the fields of `Query` in the
`schema::objects::query` module. You implement `query::Resolvers` on your
`Api` type. Its `resolve_people` method receives a `query::context::People`
context with the IDs the client requested.

You decide how to fetch those people. Rust checks that your method takes
the right arguments and returns the type the schema calls for.

You choose the Rust model for each object. A `Person` can hold a `team_id`
even though the client sees a `team` object. The resolver for `Person.team`
uses that ID to find the team. The ID can stay private to your application.

## How the server chooses what to run

If you give the compiler the query in `operations.graphql`, it checks the
query against the schema and generates code to run it. The server can
recognize that exact query when a client sends it.

If the client sends a different query, a server that accepts runtime
documents can check it and plan which fields to resolve. By default, the
server accepts only registered operations.

[Both paths](operations-and-caching.md) use the same field resolvers.
Changing which queries you accept doesn't change how you fetch a person.

## How two people share one lookup

In the [nested loader example](../tutorials/nested-loaders.md), the server
creates fresh loaders for each request. A loader groups reads and remembers
the results for the rest of that request.

1. `resolve_people` asks the people loader for IDs `1` and `2`. It gets back
   Ada and Grace.
2. Gqlift resolves the selected fields for each person. In `resolve_team`,
   `cx.parent` refers to the person whose team the client asked for.
3. Both calls ask the teams loader for the same key, `research`. The loader
   fetches the team once and shares the result.

The loader saves a lookup. It doesn't change the shape of the response.
Gqlift writes the selected fields as JSON, with a team under each person.

```json
{
  "data": {
    "people": [
      {"name": "Ada", "team": {"name": "Research"}},
      {"name": "Grace", "team": {"name": "Research"}}
    ]
  }
}
```

If the client asks only for names, Gqlift skips `resolve_team` altogether.
In this example, the teams loader then has nothing to fetch.

For a closer look, see [how loaders batch reads](batching-and-mutations.md)
and [where shared and request data live](state-and-borrowing.md).
