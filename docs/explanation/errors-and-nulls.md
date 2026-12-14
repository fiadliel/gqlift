# Errors and null propagation

A GraphQL response can contain useful data even when a field fails. What stays
in the response depends on where the error happened and which fields allow
null.

To allow missing results, [make a field nullable](../how-to/make-field-nullable.md).

## Request errors vs. field errors

A request error prevents execution: the query is invalid, an operation can't
be selected, or a variable has the wrong type. The response has `errors` and
no `data` key.

A field error happens during execution. A resolver, argument, or guard can
fail while other fields succeed. The response includes `data` and an `errors`
array with paths identifying the failed fields.

Variable validation happens before resolvers run. Field-argument errors appear
only if execution reaches that field through its parent rows.

For Rust types and HTTP statuses, see the [error reference](../reference/errors.md)
and [HTTP status codes](../reference/http.md#http-status-codes).

## Public messages vs. private backend causes

Clients need a safe message and a stable error code. Your server needs the
underlying database or network error for debugging. `ResolverError` keeps
those concerns separate:

- `message` and `extensions` are public JSON. Put a machine-readable code in
  `extensions.code`.
- `source()` is a private error chain. Gqlift never serializes it to JSON.

Cloning a resolver error shares its payload. If several fields encounter the
same cached loader failure, they share the cause but get distinct response
paths. See [Return structured errors](../how-to/handle-errors.md) for code.

## How null propagation works

Consider a response with `person { name team { name } }`. If the team's name
fails, its nullability decides how much data survives:

- If the team's `name` is nullable, only that value becomes `null`.
- If `name` is non-null but `team` is nullable, the whole team becomes `null`.
- If every ancestor is non-null, the failure reaches the root and `data`
  becomes `null`.

The error keeps the original field path, even when an ancestor becomes null.
Other fields still complete, and Gqlift collects errors in selection and list
order.

A non-null promise therefore affects more than one field. Making a value
non-null can cause a small backend failure to remove a much larger part of
the response.

## Client-selected error behavior (`onError`)

Gqlift supports the experimental `onError` choice. The default, `PROPAGATE`,
uses the rules above. `NULL` keeps the failure at its original response
position, even if the schema says that position is non-null.

That preserves more data, but clients must inspect error paths before trusting
non-null values. Request errors still prevent execution. Fixed REST endpoints
and MCP tools still reject results containing field errors.

See [error behavior settings and scope](../reference/errors.md#client-selected-error-behavior-onerror).

## Semantic non-nullability (`@semanticNonNull`)

A field can promise a value on success while remaining nullable when it fails.
`@semanticNonNull` expresses that distinction: Rust resolvers return a value
without `Option`, while the GraphQL field remains nullable on the wire.

This gives clients an error boundary without allowing a successful resolver
to return null. Successful fixed endpoints also expose those positions as
non-null in OpenAPI because they reject field errors.

See the [directive contract](../reference/errors.md#semantic-non-nullability-semanticnonnull)
for declaration syntax, list levels, and generated types.
