# Test documentation changes

Check that readers can follow the docs and get the results they expect. Run
commands from the repository root unless a step says otherwise.

## Choose the checks

Use the smallest check that covers what changed:

| Change | Check |
| --- | --- |
| Links or headings | Check local paths and destination anchors. |
| Rust snippets | Run the documentation doctests. |
| Tutorial files or resolver wiring | Run the relevant integration test below. |
| Cargo dependencies or feature flags | Assemble and run the isolated tutorial application. |
| Shell commands or HTTP examples | Follow the procedure from its stated directory and compare results. |

Documentation changes don't need the full workspace suite. State any checks
you couldn't run in the change description.

## Compile and run Rust snippets

```sh
mise run test:docs
# Or use Cargo directly
cargo test -p gqlift-docs-tests --doc --locked
```

The harness includes Markdown directly and generates schemas from tagged
snippets. Keep examples in the docs instead of maintaining separate copies.
`no_run` blocks compile without starting listeners or running build scripts.
Don't use `ignore` to hide a broken example.

## Run behavior checks

| Test target | Verifies |
| --- | --- |
| `getting_started` | Greeting CLIs, HTTP responses, query and execution limits, and HTTP routing alongside WebSockets. |
| `context_ownership` | Owned and borrowed request contexts preserve resource lifetimes through execution and cancellation. |
| `loading_tutorial` | Direct reads, one loader, and nested loaders produce the same data through CLI and HTTP. |
| `rest` | Published build configuration, routing, reads, mutation readback, input errors, SSE, and OpenAPI. |
| `subscriptions` | Subscription setup, event delivery, errors, and cancellation. |

Select the affected target, for example:

```sh
cargo test -p gqlift-docs-tests --test getting_started
```

For all documentation integration tests, compile first, then run:

```sh
cargo test -p gqlift-docs-tests --tests --no-run
cargo test -p gqlift-docs-tests --tests
```

The build script assembles each tutorial checkpoint from the same blocks
readers add or replace. These checks complement doctests: they don't rely on
rustdoc's hidden-line processing or automatic `main` wrapper.

## Check the tutorial's own dependencies

The shared test package enables several features. To catch missing features
in the tutorial's manifest, assemble it as a separate application:

```sh
python3 tests/documentation/prepare_tutorial.py
```

The preparer replaces Git origins with local workspace paths while preserving
features. It copies the repository lockfile and dev profile, then writes the
application under `target/documentation/first-query`.

Run it with the existing target cache:

```sh
cargo run --offline --manifest-path target/documentation/first-query/Cargo.toml --target-dir target -p hello-api --example cli
```

Expect `{"data":{"greeting":"Hello, Ada!"}}` on standard output and exit status 0.
This separate manifest intentionally checks a different dependency feature set.

For the [HTTP quickstart](../tutorials/http-quickstart.md), prepare and run
its standalone binary with the same cache.

```sh
python3 tests/documentation/prepare_tutorial.py --http
cargo run --offline --manifest-path target/documentation/http-quickstart/Cargo.toml --target-dir target -p people-api
```

In another terminal, run the quickstart's `curl` command and compare the JSON.
Stop the server with **Ctrl+C**.

For [Extend your GraphQL server](../tutorials/extend-http-server.md), use
the same manifest and build script with the new schema and server.

```sh
python3 tests/documentation/prepare_tutorial.py --extend-http
cargo run --offline --manifest-path target/documentation/extend-http-server/Cargo.toml --target-dir target -p people-api
```

In another terminal, try both queries from the lesson. Compare the responses
with the expected JSON, then stop the server with **Ctrl+C**.

## Check commands and responses

Doctests don't validate TOML, shell commands, or sample HTTP responses. When
those change, follow the instructions as a reader would. For server guides,
check startup, requests, write readback, and shutdown. Keep generated schema
and resolver changes together.
