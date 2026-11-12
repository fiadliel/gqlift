# Read operation directives

Use custom directives on `QUERY`, `MUTATION`, or `SUBSCRIPTION` to pass execution
options to your resolvers. Compiled and interpreted operations expose the same
typed values after variable and directive argument coercion.

Start with an application that already generates a schema with `gqlift-build`.
The examples use a `people` field that returns objects with `id` and `name` fields.

## Enable operation directives

Operation directives are disabled by default. To enable them, follow these steps:

1. In `Cargo.toml`, enable the `operation-directives` feature on the runtime or
   transport crate that your application uses. For example, if you use Axum,
   enable it on `gqlift-axum`:

   ```toml
   gqlift-axum = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["operation-directives"] }
   ```

   If you use `gqlift-server`, `gqlift-openapi`, `gqlift-mcp`, or `gqlift` directly,
   enable the feature on that crate instead. Transport crates forward the feature
   to their dependencies, so you only need one feature declaration. The Axum
   feature also enables support in the OpenAPI and MCP adapters when those
   adapters are enabled.

2. In `build.rs`, enable operation directives for each generated schema that
   needs them:

   ```rust,ignore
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

The compiler setting applies to each schema independently. With the default
setting, generated schemas omit operation context fields, directive storage, and
context factory APIs. They reject custom operation directives in registered and
runtime queries. Schema directives, type directives, `@skip`, and `@include` remain
available without this feature.

## Declare and read directives

To make directive values available to your resolvers, follow these steps:

1. In `schema.graphql`, declare the directives and their allowed locations:

   ```graphql
   enum Consistency { EVENTUAL STRONG }
   directive @consistency(level: Consistency! = EVENTUAL) on QUERY
   directive @tag(value: String!) repeatable on QUERY | MUTATION | SUBSCRIPTION
   ```

2. In `operations.graphql`, apply the directives to an operation:

   ```graphql
   query People($level: Consistency! = STRONG)
     @consistency(level: $level)
     @tag(value: "people") {
     people { id name }
   }
   ```

3. In a field resolver, read the typed values from `cx.operation.directives()`:

   ```rust,ignore
   let directives = cx.operation.directives();
   if let Some(consistency) = directives.consistency {
       // Choose the appropriate backend read policy.
       let level = consistency.level;
   }
   for tag in directives.tag {
       record_tag(&tag.value);
   }
   ```

With the default variable value, `directives.consistency.unwrap().level` is
`schema::enums::Consistency::Strong`, and `directives.tag` contains one tag with
the value `"people"`.

Every field resolver, including subscription source and event resolvers, receives
`cx.operation`. Use its `name()` and `kind()` methods to identify the selected
operation.

For a directive that isn't repeatable, the generated field has type
`Option<&details::DirectiveName>`. For a repeatable directive, iterate over the
field to read each application. Use `directives.iter()` to read all directive
kinds in the order they appear in the operation.

Directive arguments follow the input coercion rules for defaults, enums, lists,
input objects, and registered custom scalar codecs. An omitted optional argument
remains distinct from an argument explicitly set to null. Invalid directive
arguments cause the request to fail before context factories or resolvers run.

`cx.directives()` returns cached schema annotations on the field. Operation
directive values are specific to each request and don't inherit schema annotations.
Custom field, fragment, and variable-definition directives remain unsupported.

## Optional: Create request context from directives

If directives affect request resources or loader configuration, use a context
factory. The factory receives a `schema::OperationContext<'_>` after input
coercion and returns owned request resources:

```rust,ignore
request.execute_with_context(&resolver, &api, |operation| {
    let level = operation.directives().consistency.map(|value| value.level);
    let tenant = tenant_from_parts(request.parts())?;
    Ok(gqlift::ResolverContext::new(
        Request { tenant, level },
        make_loaders(&api),
    ))
}).await
```

The following entry points accept context factories:

| Entry point | Factory behavior |
| --- | --- |
| Compiled `run_with_context` and `run_into_with_context` | Runs once after GraphQL input binding. |
| `dynamic::run_with_context` and `dynamic::run_into_with_context` | Runs once after runtime plan input binding. |
| `GraphqlRequest::execute_with_context` | Can access HTTP metadata. Route timeouts, execution budgets, and response policies apply. |
| `Endpoint::run_with_context` | Uses the path, query, body, and execution budget configured through the builder. |
| `EndpointRequest::run_with_context` and `EndpointRequest::execute_with_context` | Can access HTTP metadata. Fixed-endpoint route policies apply. |
| `McpServer::register_with_context(tool, factory)` | Receives the base transport context and typed operation, then returns resources for the tool call. |
| Compiled `stream_with_context` and `dynamic::subscribe_with_context` | Receives the operation for subscription setup and each event. Returns a future that provides fresh resources each time. |

For operations that return one response, factories run synchronously and can
return an error. Streaming factories return a future. If you retain directive
data in request resources, copy or clone it into owned values.

### Context factory errors

If a context factory rejects a request, the entry point determines how you receive
the error:

- GraphQL runners encode a request error in the GraphQL response, with
  `RequestError` status and the `NoStore` cache policy.
- Fixed-endpoint, OpenAPI, and MCP entry points return `ExecutionError::Request`.
  Axum applies the endpoint error policy. MCP reports a tool execution error.
- Streaming entry points return `subscription::Error::Context`.

Field resolvers don't run when a context factory rejects a request.

## Manage execution manually

To control when your application creates request resources, follow these steps:

1. Call `decode` or `bind` to prepare the operation inputs.
2. Read the selected operation and its directives from `inputs.operation()`.
3. Create request resources from the directive values.
4. Execute the operation with those same inputs and resources.

For compiled operations without variables or directives, call `operation()`
directly to inspect the operation before execution.

For compiler options and Cargo feature flags, see the
[compiler reference](../reference/compiler.md).
