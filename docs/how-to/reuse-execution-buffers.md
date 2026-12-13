# Reuse execution buffers

Keep output and model allocations between repeated executions of a compiled
operation. Start with the `hello-api` crate from
[Compile an operation](../tutorials/compiled-operations.md).

## Reuse the JSON output buffer

Use `run_into` when you want to keep a `Vec<u8>` between requests. It appends
JSON, so clear the buffer before each response. This retains its capacity.

Create `examples/reuse.rs`:

```rust
use gqlift::{ResolverContext, operation::ExecutionStatus};
use hello_api::{Api, schema::operations::greet};
use snafu::{ResultExt, Whatever};

#[snafu::report]
fn main() -> Result<(), Whatever> {
    let context = ResolverContext::empty();
    let mut output = Vec::new();
    for name in ["Ada", "World"] {
        output.clear();
        let variables = serde_json::json!({"name": name});
        let result =
            futures::executor::block_on(greet::run_into(&Api, &context, &variables, &mut output))
                .whatever_context("Could not run query")?;
        assert_eq!(result.status, ExecutionStatus::Success);
        println!(
            "{}",
            std::str::from_utf8(&output).whatever_context("Could not decode the response")?
        );
    }
    Ok(())
}
```

From `hello-api`, run `cargo run --example reuse`. It prints a greeting for
Ada, then one for World. `run_into` creates temporary model storage each time;
only the output allocation is reused.

## Reuse model storage too

For operations returning models, keep a generated `Storage` alongside the byte
buffer. Decode each request's variables, execute with that storage, and encode
the response before releasing its inputs or context. Replace `examples/reuse.rs`
with:

```rust
use gqlift::{ResolverContext, operation::ExecutionStatus};
use hello_api::{Api, schema::operations::greet};
use snafu::{ResultExt, Whatever};

#[snafu::report]
fn main() -> Result<(), Whatever> {
    let context = ResolverContext::empty();
    let mut storage = greet::Storage::default();
    let mut output = Vec::new();
    for name in ["Ada", "World"] {
        output.clear();
        let variables = serde_json::json!({"name": name});
        let inputs = greet::decode(&variables).whatever_context("Could not decode variables")?;
        let response =
            futures::executor::block_on(greet::execute(&Api, &context, &inputs, &mut storage));
        let result = response
            .encode_into(&mut output)
            .whatever_context("Could not encode the response")?;
        assert_eq!(result.status, ExecutionStatus::Success);
        println!(
            "{}",
            std::str::from_utf8(&output).whatever_context("Could not decode the response")?
        );
    }
    Ok(())
}
```

Run the same command and expect the same two greetings. The greeting operation
has no parent models to retain; operations returning objects can reuse their
model column capacity with this pattern. Execution resets storage for each
request. Call `storage.reset()` after encoding if you want to release retained
models sooner while preserving capacity.

Both APIs append to the buffer. If serialization fails, they discard the
failed append and preserve any bytes already in the buffer. You can retry
without truncating it yourself.

Both APIs return execution status and cache policy separately from the bytes.
Resolver failures remain in the GraphQL response; a successful Rust `Result`
doesn't imply that every field succeeded. See the
[entry-point reference](../reference/compiler.md#registered-and-dynamic-entry-points)
for the dynamic APIs and execution options.
