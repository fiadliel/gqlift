# Partial responses and borrowed text

Start with the [first-query tutorial](../getting-started/README.md) for generation,
variables, and execution. This example focuses on GraphQL field errors and text
borrowed from application state.

Run from the repository root with Rust 1.100 or newer:

```sh
cargo run -p gqlift-example-errors-and-borrowing
```

The response contains:

```json
{"data":{"message":"Hello, GraphQL!","note":null,"score":42.0},"errors":[{"message":"note_unavailable","path":["note"],"extensions":{"code":"note_unavailable"}}]}
```

Read [`schema.graphql`](schema.graphql), [`operations.graphql`](operations.graphql),
then [`src/main.rs`](src/main.rs):

- `message: greeting` aliases the schema field in the response.
- `resolve_greeting` returns `Cow::Borrowed(&self.greeting)`. Encoding uses that
  borrowed string while the API and execution storage are still alive. `hello::run`
  handles encoding and returns owned bytes that can outlive those resources.
- `resolve_note` deliberately returns `ResolverError::from_code`. Because
  `note: String` is nullable, GraphQL writes `null` for this field and retains
  the successful sibling fields. The error path uses the response field name.
- `greeting: String!` is required. Set `fail_greeting: true` in `main` and rerun:
  its failure propagates to the root, returning `"data":null`.

Continue with the [People walkthrough](../people/README.md) to return models,
batch backend reads, and serve an API over HTTP.
