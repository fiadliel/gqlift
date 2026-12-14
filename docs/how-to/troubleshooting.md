# Troubleshoot a Gqlift application

Start with the compiler message or the first entry in the GraphQL response's
`errors` array. For an HTTP request, check `extensions.code` on that entry.
It can tell you why a request failed even when the message is brief.

## Rust reports a missing resolver

If you added a field, look for the missing method name in the compiler
message. Open the generated trait and [implement the method](work-with-generated-code.md)
in your application. For a field that reads a model member directly, check
whether you need to add the member to `fields!`.

Run `cargo check` from your application directory. The missing method error
should disappear.

## The server doesn't recognize a new field

1. Check that `build.rs` reads the schema file you edited. Look for the
   `.schema(...)` call.
2. From the application directory, run `cargo check`. Find the field in
   [the generated trait](work-with-generated-code.md#2-find-the-method-signature).
3. Restart the server you queried. Check the host and port, then send the
   query again.

If the new field appears in the trait but your query returns
`documents_disabled`, check the operation itself.

## The server returns `documents_disabled`

The resolver didn't match a registered document and won't accept new query
text. Choose the behavior you want for this endpoint.

- **Registered operations only.** Send the exact compiled document. Even a
  change in whitespace can prevent a match. If you need a new selection,
  [register the updated operation](registered-operations.md) and rebuild.
- **Client-defined queries.** Enable the `interpreter` feature on `gqlift`
  and set `.runtime_documents(true)` on the resolver builder. Restart the
  server and send the query again.

For subscriptions, see [runtime operation settings](../explanation/operations-and-caching.md#when-to-enable-runtime-documents).

## The validation message gives too little detail

On a local development server, [enable detailed validation messages](../reference/http.md#validation-error-disclosure).
Restart the server and repeat the request. Look for a field name or expected
type. Keep the default redaction on public endpoints to avoid exposing schema
details.

## The response contains `data: null`

Check the first error's `path`. If it points to a nested field, follow the
field back toward the root in your schema. An error in a non-null field can
make the nearest nullable parent null. If every parent is non-null, the
error reaches `data`.

Fix the failing resolver and repeat the query. For lists and partial results,
see [how nulls propagate](../explanation/errors-and-nulls.md).

## The backend receives repeated lookups

Log the keys passed to `Source::fetch` for one request. A field resolver can
run once per parent even when a loader fetches a shared key only once.

If you see a separate fetch for each key, check for an `await` inside a loop.
[Queue independent reads together](batch-reads.md) and compare the logged
batches. If the same key appears repeatedly, check that the resolvers use
the same loader instance within the request.

## A read returns old data after a write

If a later field in the same mutation sees the old value,
[invalidate the key after the write succeeds](batch-reads.md#5-invalidate-keys-after-writes).
Repeat the mutation and check that the next read fetches the updated row.

If a new request still sees the old value, check that you create
[fresh loaders for each request](../explanation/batching-and-mutations.md#cache-freshness-after-writes).
