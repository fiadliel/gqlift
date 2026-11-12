# Add OpenTelemetry or Fastrace tracing

Instrument Gqlift operations, preparation phases, and selected resolvers using
OpenTelemetry, Fastrace, or both—with zero overhead on unselected resolvers.

## 1. Enable coverage and backend features

In `Cargo.toml`, combine the **coverage** features you want with one or both
**backend** features on `gqlift`:

```toml
[dependencies]
gqlift = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = [
    "telemetry-operations",
    "telemetry-phases",
    "telemetry-resolvers",
    "opentelemetry",
] }
```

| Feature | Purpose |
| --- | --- |
| `telemetry-operations` | Spans for GraphQL and fixed-endpoint executions. |
| `telemetry-phases` | Spans for runtime parsing, validation, planning, and variable coercion. |
| `telemetry-resolvers` | Spans for resolvers allowlisted in `build.rs`. |
| `opentelemetry` | Emit spans to your configured OpenTelemetry tracer provider. |
| `fastrace` | Emit spans under the active Fastrace parent span. |

## 2. Allowlist instrumented resolvers in `build.rs`

Resolver instrumentation is opt-in per concrete `Object.field` coordinate so
trivial scalar fields pay no tracing overhead:

```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .instrument_resolver("Query.people")
        .instrument_resolver("Person.team")
        .build()
        .compile_or_exit();
}
```

Subscription sources and built-in introspection fields cannot be selected.

## 3. Scope telemetry per request with `telemetry::with_options`

Instrumentation stays inactive until you wrap request execution in
`gqlift::telemetry::with_options`:

```rust
use gqlift::telemetry::{self, Options};

# async fn run_request() {
let options = Options {
    operations: true,
    phases: true,
    resolvers: true,
    max_resolver_spans: 128,
};

telemetry::with_options(options, async {
    // Resolve operation, bind variables, and execute here.
})
.await;
# }
```

- Wrap the entire request (including `Resolver::resolve`) so dynamic cache
  misses record preparation-phase spans.
- Set `max_resolver_spans` to bound span volume on large lists.
- For **OpenTelemetry**, configure your global/contextual tracer provider and
  parent context before calling `with_options`.
- For **Fastrace**, wrap the request in your root Fastrace span using
  `fastrace::future::FutureExt::in_span`; without an active Fastrace parent,
  the Fastrace backend emits no spans.

## Related guides

- Look up all `gqlift` Cargo features in
  [Build compiler and generated API](../reference/compiler.md).
