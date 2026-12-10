# Return structured errors

Give clients a useful message and error code while keeping backend causes
private. Use this in any resolver or field guard that returns `gqlift::Result`.

## Convert ordinary errors and use `?`

Import `ResolverResultExt` and call `.resolver_err(message, code)` before `?`.
Choose a message that is safe to send to clients; the original error stays in
the private source chain:

```rust
use gqlift::ResolverResultExt;

fn parse_count(value: &str) -> gqlift::Result<u32> {
    let count = value.parse::<u32>()
        .resolver_err("Count must be an unsigned integer.", "invalid_count")?;
    Ok(count)
}

assert_eq!(parse_count("42").unwrap(), 42);
let error = parse_count("many").unwrap_err();
assert_eq!(error.code(), Some("invalid_count"));
```

Use the same pattern inside a resolver, for example on
`cx.args.name.parse::<u32>()`. Successful results pass through unchanged.
An ordinary error followed directly by `?` cannot choose a public message or
code. Its compiler diagnostic points to these adapters; it doesn't require you
to implement another error trait.

Generated enums are an exception to the explicit adapter requirement:
`Ok(text.parse()?)` works directly when the resolver returns a generated enum.
`EnumParseError` converts to code `enum_value`, naming the enum in the public
message and retaining the rejected value in the private source. Use
`.resolver_err(...)` instead when you need a field-specific message or code.

## Use a generic message for backend failures

Call `.internal()` when clients should receive a generic error. It uses
`Internal server error.` as the message and `internal_error` as the code,
while retaining the original cause for server-side reporting:

```rust,no_run
use std::path::Path;
use gqlift::ResolverResultExt;

fn read_profile(path: &Path) -> gqlift::Result<String> {
    let profile = std::fs::read_to_string(path).internal()?;
    Ok(profile)
}
```

Both adapters accept errors convertible to an owned
`Box<dyn std::error::Error + Send + Sync>`, including standard-library errors
and boxed error sources. Gqlift serializes the public message and extensions;
it never serializes the source chain.

## Return a structured `ResolverError`

Use `ResolverError::builder()` when you also need extensions such as
`retryable`. Attach a public message, a machine-readable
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

Inspect `field_error.source()` on the server side for logging.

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
