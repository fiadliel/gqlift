# Registered and runtime operations

You can compile queries you know in advance or accept query text from clients.
Both paths call the same resolvers and use the same coercion, loaders, null
propagation, and JSON encoder.

## Comparing the two paths

| Question | Registered operations | Runtime documents |
| --- | --- | --- |
| When is the query checked? | During the build. | When a new document arrives. |
| Can clients choose new selections? | Only by adding and rebuilding an operation. | Yes. |
| Does the server need a GraphQL parser? | No. | Yes, through the optional interpreter. |
| How does execution run? | Generated Rust joins. | Boxed field futures over a prepared plan. |
| Do field errors include source locations? | No. | Yes. |

### When to use registered operations only

Registered operations fit clients whose queries you control: your web app,
internal services, REST endpoints, or MCP tools. Query mistakes fail the build,
and the server can run without a runtime parser or planner.

The cost is deployment: adding a query means rebuilding the server. See
[Accept only registered operations](../how-to/registered-operations.md) for setup.

### When to enable runtime documents

Runtime documents fit query explorers and clients that need to choose their
own selections. Enable the `interpreter` Cargo feature and set
`.runtime_documents(true)` on your resolver. The feature makes parsing available
and tells the build to generate dispatch. The resolver setting explicitly
allows the server to accept runtime queries and mutations. Unregistered
subscriptions require a further `.runtime_subscriptions(true)`.

Both resolver settings default to `false`, regardless of Cargo feature
unification. One binary can expose an explorer route with runtime documents
enabled and a restricted route using the default resolver. A CLI or another
dependency enabling the interpreter doesn't change the restricted route's policy.

For the settings and defaults, see
[Enable runtime queries](../reference/server.md#enable-runtime-queries).

## Document matching and plan caching

A registered query can still arrive as query text. Exact registered text goes
straight to compiled execution. With runtime documents enabled, formatting
variants can also match after validation and normalization.

For other documents, the resolver prepares and caches a plan. The cache saves
query preparation work; it doesn't cache responses.

| Cached | Never cached here |
| --- | --- |
| Prepared plans and normalized matches to registered operations. | Variables, user identities, authorization decisions, loader outcomes, or response data. |

Variables are bound and fields are authorized on every request. Loader caches
have a different job and belong to the request's access scope.

The plan cache is local to one resolver and schema version. It has a bounded
capacity and doesn't retain failed preparations. For lookup order, keys,
normalization rules, and defaults, see
[Document matching and plan caching](../reference/server.md#document-matching-and-plan-caching).
