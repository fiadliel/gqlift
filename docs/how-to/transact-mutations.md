# Transact compound mutations

Make several mutation roots commit or roll back together. Open the transaction
in your Axum handler and pass its handle through request context.

This guide uses a fixed-operation endpoint and application-defined transaction
methods. Start with [REST endpoint routing](expose-rest-endpoints.md).

Gqlift runs mutation roots in order, but it doesn't start a transaction. The
handler must wrap `request.execute(...)` and commit only after execution
succeeds. See [mutation ordering](../explanation/batching-and-mutations.md#serial-mutations-and-why-they-are-not-transactions)
for the distinction.

## 1. Define a compound mutation

```graphql
mutation RenameAndSetStatus($id: ID!, $name: String!, $statusId: ID!, $status: PersonStatus!) {
  renamed: renamePerson(id: $id, name: $name) { id name status }
  updated: setPersonStatus(id: $statusId, status: $status) { id name status }
}
```

## 2. Wrap execution in a custom Axum handler

Register the endpoint with `EndpointRouter::route` (instead of `route_with`)
and follow this sequence inside the handler:

1. Begin a transaction and construct `ResolverContext` with the transaction (or
   a staged loader source) and fresh loaders.
2. Call `let response = request.execute(&endpoint, &api, &context).await?;`.
3. Drop `context` so any borrowed handles are released, then commit the
   transaction.
4. Publish any external events (such as subscription notifications) only after
   commit succeeds, then return `Ok(response)`.

If any root fails—even outside a projected field—`request.execute` returns
`Err`, skipping commit and letting the transaction roll back on drop.

## 3. Map commit errors through `EndpointErrorPolicy`

Convert transaction setup or commit failures into a `ResolverError` with a
public code and map them through the route's configured `EndpointErrorPolicy`:

```rust,ignore
transaction.commit().map_err(|source| {
    options.endpoint_errors.error(EndpointErrorKind::Application {
        source: source.into(),
    })
})?;
```

Mapped codes return your documented RFC 9457 Problem Details response; unmapped
errors return a generic `500` with internal causes hidden.

## Try the runnable example

From the repository root, start the People server and leave it running:

```sh
cargo run -p gqlift-example-people --features server --example server
```

In another terminal, send a request whose second root fails because person `3`
belongs to another tenant:

```sh
curl --include --silent --show-error http://127.0.0.1:3000/people/1/rename-and-set-status \
  -H 'Content-Type: application/json' \
  --data '{"name":"Augusta","statusId":"3","status":"ARCHIVED"}'
```

The endpoint returns HTTP `404` (`application/problem+json`) and rolls back the
rename on person `1`. See
[examples/people/src/server/transactions.rs](../../examples/people/src/server/transactions.rs)
for the complete implementation. Read person `1` again with
`GET http://127.0.0.1:3000/people/1` and confirm its name is still `Ada`.
Press **Ctrl+C** in the server terminal when you finish.

## Related guides

- [Cooperative batching, mutations, and cache freshness](../explanation/batching-and-mutations.md)
- [Expose compiled operations as REST endpoints](expose-rest-endpoints.md)
