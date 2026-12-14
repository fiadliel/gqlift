# Explanation

Understand the choices behind Gqlift and what they mean for your application.
Read whichever topic matches your question.

- [How does Gqlift work?](how-gqlift-works.md) Follow one query from the
  schema to the JSON response.
- [What can clients discover about your schema?](schema-discovery.md) How discovery, validation, and field permissions interact.
- [Union or interface?](unions-and-interfaces.md) When clients can select
  a field across different types.
- [What if a client leaves out a field?](input-values.md) How missing values,
  nulls, and defaults affect an update.
- [Where should state live?](state-and-borrowing.md) Shared services, request
  data, models, and borrowing.
- [Should you compile queries or accept query text?](operations-and-caching.md)
  The two execution paths and what the plan cache stores.
- [How does batching work?](batching-and-mutations.md) Concurrent reads,
  request-local caches, and freshness after writes.
- [Why did a field error turn its parent into null?](errors-and-nulls.md)
  Request errors, partial results, and null propagation.
- [How can GraphQL and REST share an API?](graphql-and-rest.md) Fixed
  operations, response shapes, and transport-specific contracts.

For code you can follow, choose a [tutorial](../tutorials/README.md) or
[how-to guide](../how-to/README.md). For exact API behavior, use the
[reference](../reference/README.md).
