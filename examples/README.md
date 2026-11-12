# Gqlift examples

Use Rust 1.100 or newer and run commands from the repository root. The examples
use local workspace dependencies, so start from a checkout of this repository.

To build an API from scratch, follow the
[tutorial sequence](../docs/README.md#tutorials). The
[documentation index](../docs/README.md) links the full learning path and guides
for creating your own application.

| Example | What it demonstrates | Run |
| --- | --- | --- |
| [First query](getting-started/README.md) | SDL, code generation, resolver context, variables, execution, JSON encoding | `cargo run -p gqlift-example-getting-started` |
| [People](people/README.md) | Models, batched loaders, tenant context, mutations, and GraphQL/fixed Axum endpoints | `cargo run -p gqlift-example-people` |
| [Errors and borrowing](errors-and-borrowing/README.md) | Partial responses, nullable failures, and borrowed strings | `cargo run -p gqlift-example-errors-and-borrowing` |
| [Cursor Connections](cursor-connections/README.md) | Standard connection SDL, model bindings, cursors, and page metadata | `cargo run -p gqlift-example-cursor-connections` |
| [Diesel async](diesel-async/README.md) | PostgreSQL, pooled async queries, batching, transactional writes, and optional Axum HTTP | `cargo run -p gqlift-example-diesel-async` after database setup |
| [Standalone loader](../crates/gqlift-loader/README.md) | Batching and caching, including integration with async-graphql | See the crate's examples |

Run the first-query example before inspecting People. The Errors and borrowing
example explores field errors and borrowing in a small application.
