# Return structured errors

Give clients a useful message and error code while keeping backend causes
private. Use this in any resolver or field guard that returns `gqlift::Result`.

## Return a structured `ResolverError`

Use `ResolverError::builder()` to attach a public message, a machine-readable
`code` (stored at `extensions.code`), additional structured extensions, and a
private backend cause:

```rust
use gqlift::ResolverError;

fn lookup_profile() -> gqlift::Result<String> {
    let io_err = std::io::Error::other("upstream connection reset");
    Err(ResolverError::builder()
        .message("Profile is temporarily unavailable")
        .code("profile_unavailable")
        .extension("retryable", true)
        .source(io_err)
        .build())
}

let err = lookup_profile().unwrap_err();
assert_eq!(err.code(), Some("profile_unavailable"));
```

For simple errors with only a message and code, use `ResolverError::new`:

```rust
let err = gqlift::ResolverError::new("Access denied", "forbidden");
assert_eq!(err.code(), Some("forbidden"));
```

Gqlift encodes `message` and `extensions` in the GraphQL `errors` array and
never serializes `source()` to JSON. Inspect `field_error.source()` on the
server side for logging.

## Verify with the example

Run the repository's `errors-and-borrowing` example to see borrowed text,
nullable field errors, and non-null propagation in action:

```sh
cargo run -p gqlift-example-errors-and-borrowing
```

## Related guides

- Understand request vs. field errors and null bubbling in
  [Errors and null propagation](../explanation/errors-and-nulls.md).
- Look up built-in error codes in [Error types and codes](../reference/errors.md).
