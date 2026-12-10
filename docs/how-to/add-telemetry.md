# Add OpenTelemetry or Fastrace tracing

Trace operations, query preparation, and selected resolvers with OpenTelemetry,
Fastrace, or both. Start with an existing Gqlift application and a configured
tracing provider.

## 1. Enable coverage and backend features

In `Cargo.toml`, choose what to trace and where to send the spans. This example
enables all three coverage features and the OpenTelemetry backend:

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

If you enabled `telemetry-resolvers`, select fields by their `Object.field`
name in `build.rs`. Leave fields out when you don't need spans for them:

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

## Check the result

Send a request that reaches an instrumented field and inspect your tracing
backend. You should see an operation span and selected resolver spans, up to
`max_resolver_spans`. If Fastrace emits nothing, check that the request has an
active parent span.

## Related guides

- Look up all `gqlift` Cargo features in
  [Build compiler and generated API](../reference/compiler.md).
