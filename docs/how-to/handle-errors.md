# Return structured errors and borrow strings

Return safe, structured GraphQL errors from resolvers without leaking internal
causes, and borrow strings from `&self`, `cx.parent`, or `cx.request` to avoid
unnecessary allocations.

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

## Borrow strings with `Cow<'a, str>`

String and `ID` resolvers return `Cow<'a, str>` (or `Option<Cow<'a, str>>` for
nullable fields; `@semanticNonNull` levels drop the `Option<...>`). Borrow
directly whenever the string already lives in `&self`, `cx.parent`, `cx.args`,
or `cx.request`:

```rust,ignore
use std::borrow::Cow;

async fn resolve_name<'a>(
    &'a self,
    cx: schema::objects::person::Name<'a, Self>,
) -> gqlift::Result<Cow<'a, str>> {
    Ok(Cow::Borrowed(&cx.parent.name))
}
```

For argument-free fields backed by model members, follow
[Expose model fields](expose-model-fields.md) to generate these resolvers with
`fields!`.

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
