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
| `operation_directives` | Registered variable redaction and trace labels on merged field selections. |
| `authentication` | Verified request identity, field guards, schema introspection access, and public errors for missing scopes or authentication requirements. |
| `getting_started` | Greeting CLIs, HTTP lessons including search and rename, request limits, and HTTP routing alongside WebSockets. |
| `types` | Schema fragments, resolver methods and responses from the type and mutation guides. |
| `context_ownership` | Owned and borrowed request contexts preserve resource lifetimes through execution and cancellation. |
| `loading_tutorial` | Direct reads, one loader, and nested loaders produce the same data through CLI and HTTP. |
| `rest` | REST quickstart, published build configuration, routing, reads, mutation readback, input errors, SSE, schema metadata lookups, and OpenAPI security requirements. |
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

### Check the REST quickstart

From the repository root, assemble the [REST project](../tutorials/rest-quickstart.md)
with its own dependency features and start it.

```sh
python3 tests/documentation/prepare_tutorial.py --rest
cargo run --offline --manifest-path target/documentation/people-rest/Cargo.toml --target-dir target -p people-rest
```

In another terminal, follow the tutorial's HTTP checks. Verify the record,
the empty `404` response, and the documented path and responses. Stop the
server with **Ctrl+C**.

### Check an HTTP lesson

Choose one lesson. Each uses the quickstart's manifest and build script.
The preparer replaces the schema and server in `target/documentation/people-api`
so Cargo sees changes when you switch lessons.

| Lesson | Value for `lesson` |
| --- | --- |
| [Start a server](../tutorials/http-quickstart.md) | `http-quickstart` |
| [Extend the server](../tutorials/extend-http-server.md) | `extend-http-server` |
| [Search for people and teams](../tutorials/search.md) | `search` |
| [Rename a person](../tutorials/rename-person.md) | `rename-person` |

From the repository root, set `lesson` and start the server.

```sh
lesson=search
python3 tests/documentation/prepare_tutorial.py --http "$lesson"
cargo run --offline --manifest-path target/documentation/people-api/Cargo.toml --target-dir target -p people-api
```

In another terminal, run the lesson's requests in order. Compare the responses
with the expected JSON. Stop the server with **Ctrl+C** before switching lessons.

## Check commands and responses

Doctests don't validate TOML, shell commands, or sample HTTP responses. When
those change, follow the instructions as a reader would. For server guides,
check startup, requests, write readback, and shutdown. Keep generated schema
and resolver changes together.
