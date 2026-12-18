# Read operation directives

Use a [registered operation](registered-operations.md) to mark a customer ID
for redaction and give one field a trace label. Gqlift exposes the annotations
as typed values. Your application decides what to log and which spans to record.

Start with an application that generates Rust bindings with `gqlift-build`.
The example uses a query field named `orderCount` and an API type named `Api`.

## Decide which annotations you can trust

| Source | What your application can rely on |
| --- | --- |
| Schema directives | Your schema defines the policy for a field or type. |
| Registered document you control | You choose the annotations and their literal arguments. |
| Arbitrary runtime document | Clients can add, change, or omit annotations. Treat them as hints. |
| Client-supplied variables | Clients control the values, even when a registered document passes them to a directive. |

If redaction depends on annotations you supply, [accept only registered operations](registered-operations.md)
and review those annotations when the documents change. On routes that accept
arbitrary queries, enforce mandatory redaction and authorization independently
of client annotations. A matching operation name doesn't establish the document's origin.

## Enable operation directives

1. In `Cargo.toml`, enable the `operation-directives` feature on the runtime or
   transport crate that your application uses. For Axum, set the feature on
   `gqlift-axum`.

   ```toml
   gqlift-axum = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["operation-directives"] }
   ```

   If you use `gqlift-server`, `gqlift-openapi`, `gqlift-mcp`, or `gqlift` directly,
   enable the feature on that crate instead. Transport crates forward the feature
   to their dependencies, so you only need one feature declaration. The Axum
   feature also enables support in the OpenAPI and MCP adapters when those
   adapters are enabled.

2. In `build.rs`, add `.operation_directives(true)` to the compiler builder
   for each schema that needs custom executable directives.

   ```rust,no_run
   gqlift_build::Compiler::builder()
       .schema("schema.graphql")
       .operations("operations.graphql")
       .operation_directives(true)
       .build()
       .compile_or_exit();
   ```

   If you use a shared schema crate, use the same compiler setting for the shared
   schema and its operation shards. Enabling this compiler setting without the
   Cargo feature produces a compile error that identifies the required feature.

Without `.operation_directives(true)`, Gqlift rejects custom executable
directives even if you enable [the operation guard](authorize-fields.md#check-the-operation-before-execution).
Schema and type directives, `@skip`, and `@include` remain available.

## Annotate a registered operation

Add the following definitions to `schema.graphql`. If you already have a
`Query` type, add the field to that type. Use `FIELD` to annotate a selection
in a document and `FIELD_DEFINITION` to annotate a field in the schema.

<!-- snippet: directive-schema -->
```graphql
directive @tag(value: String!) repeatable on QUERY
directive @sensitive on VARIABLE_DEFINITION
directive @trace(label: String!) on FIELD

type Query {
  orderCount(customer: String!): Int!
}
```

In `operations.graphql`, register this query. The trace labels are fixed
strings, so they don't contain the customer's ID.

<!-- snippet: directive-operation -->
```graphql
query CustomerOrders($customer: String! @sensitive, $extra: Boolean! = false)
  @tag(value: "orders") {
  orderCount(customer: $customer) @trace(label: "customer-orders")
  orderCount(customer: $customer) @include(if: $extra) @trace(label: "summary")
}
```

## Read variable and field annotations

Add these helpers alongside your `Api` type and generated `schema` module.
Call `redacted_variables(cx.operation)` before recording variables. Use the
returned names to omit those entries from your log. Call `trace_labels(&cx)`
in `resolve_order_count` to get the labels for the current response field.

<!-- snippet: directive-helpers -->
```rust
fn redacted_variables(operation: schema::OperationContext<'_>) -> Vec<&str> {
    operation.variables()
        .filter(|variable| variable.directives().sensitive.is_some())
        .map(schema::directives::VariableDefinition::name)
        .collect()
}

fn trace_labels(cx: &schema::objects::query::context::OrderCount<'_, Api>) -> Vec<String> {
    cx.selections()
        .filter_map(|selection| selection.directives().trace)
        .map(|trace| trace.label.to_string())
        .collect()
}
```

For a single definition, use `cx.operation.variable("customer")` without
the dollar sign. To read the operation's tags, iterate
`cx.operation.directives().tag`. The example has one tag, `"orders"`.
Use `cx.directives()?` for the field's [schema annotations](../reference/schema-metadata.md#directive-metadata-in-rust).

## Check the result

Run `CustomerOrders` with `{"customer":"c-42"}`, then with
`{"customer":"c-42","extra":true}`. Check the helper results in the resolver.

| `extra` | Variables to omit | Trace labels |
| --- | --- | --- |
| Omitted (defaults to `false`) | `["customer"]` | `["customer-orders"]` |
| `true` | `["customer"]` | `["customer-orders", "summary"]` |

Both selections have the same response name. Gqlift calls the resolver once
and exposes each active occurrence separately. See the [executable directive rules](../reference/compiler.md#executable-directives)
for argument coercion, ordering, and unsupported locations.

## Optional: Create request context from directives

If the operation's annotations affect request resources, use a context factory.
It receives a `schema::OperationContext<'_>` after input binding. For example,
read `operation.directives().tag` in the factory to label the request before
any resolver runs. Use an [operation guard](authorize-fields.md#check-the-operation-before-execution)
to reject the entire operation based on the caller's permissions.

The [context factory runs before the operation guard](../reference/compiler.md#authorization-order).
Defer expensive work and writes until a resolver needs them.

Choose the entry point that matches how you run the operation.

| Entry point | Factory behavior |
| --- | --- |
| Compiled `run_with_context` and `run_into_with_context` | Runs once after GraphQL input binding. |
| `dynamic::run_with_context` and `dynamic::run_into_with_context` | Runs once after runtime plan input binding. |
| `Resolved::run_with_context` and `Resolved::run_into_with_context` | Runs after input binding for the selected registered operation or runtime plan. |
| `GraphqlRequest::execute_with_context` | Can access HTTP metadata. Route timeouts, execution budgets, and response policies apply. |
| `Endpoint::run_with_context` | Uses the path, query, body, and execution options configured through the builder. |
| `EndpointRequest::run_with_context` and `EndpointRequest::execute_with_context` | Can access HTTP metadata. Fixed-endpoint route policies apply. |
| `McpServerBuilder::tool_with_context(tool, factory)` or `McpServer::register_with_context(tool, factory)` | Receives a borrowed base context and typed operation. The returned resources inherit the base execution options. |
| Compiled `stream_with_context` and `dynamic::stream_with_context` | Receives the operation for subscription setup and each event. Returns a future that provides fresh resources each time. |

For operations that return one response, factories run synchronously and can
return an error. Streaming factories return a future. If you retain directive
data in request resources, copy or clone it into owned values.

### Context factory errors

The entry point determines how you receive a context factory error.

- GraphQL runners encode a request error in the GraphQL response, with
  `RequestError` status and the `NoStore` cache policy.
- Fixed-endpoint, OpenAPI, and MCP entry points return `ExecutionError::Request`.
  Axum applies the endpoint error policy. MCP reports a tool execution error.
- Streaming entry points return `subscription::Error::Context`.

Field resolvers don't run when a context factory rejects a request.

## Manage execution manually

To control when your application creates request resources, bind the inputs yourself.

1. Call `decode` or `bind` to prepare the operation inputs.
2. Read the selected operation and its directives from `inputs.operation()`.
3. Create request resources from the directive values.
4. Execute the operation with those same inputs and resources.

For compiled operations without variables or directives, call `operation()`
directly to inspect the operation before execution.

For compiler options and Cargo feature flags, see the
[compiler reference](../reference/compiler.md).
