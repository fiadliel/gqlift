# Return structured errors

If your resolver or field guard returns `gqlift::Result`, you can choose
what clients see when a field fails. Gqlift keeps the original error
on the server for debugging.

- [Use `.resolver_err()`](#convert-an-error-at-the-point-of-failure) to choose a message for one call.
- [Derive `ResolverError`](#give-an-application-error-a-public-code) to reuse a message across resolvers.
- [Use `.internal()`](#use-a-generic-message-for-backend-failures) to send a generic message.
- [Use the builder](#add-public-extensions-to-an-error) to include extra details.

## Convert an error at the point of failure

Import `gqlift::prelude::*` and call `.resolver_err(message, code)`
before `?`. Choose a message and code you can share with clients.

```rust
use gqlift::prelude::*;

fn parse_count(value: Option<&str>) -> gqlift::Result<u32> {
    let text = value.resolver_err("Count is required.", "missing_count")?;
    text.parse::<u32>()
        .resolver_err("Count must be an unsigned integer.", "invalid_count")
}

assert_eq!(parse_count(Some("42")).unwrap(), 42);
assert_eq!(parse_count(None).unwrap_err().code(), Some("missing_count"));
let error = parse_count(Some("many")).unwrap_err();
assert_eq!(error.code(), Some("invalid_count"));
```

For `None`, the error has no underlying cause. For a failed parse, Gqlift
keeps the parse error private.

If you parse a generated GraphQL enum, you can use `text.parse()?` directly.
Gqlift sends the code `enum_value` and names the enum in the message.
The rejected value stays private.

## Give an application error a public code

If you own the error type, derive `gqlift::ResolverError` on it. Put
`#[gqlift(code = "...")]` on the struct or on each enum variant. Add
`message` to give clients a readable explanation. If you omit it, clients
see the code as the message.

If you already have a manual `From` implementation, keep it or replace it
with the derive. Rust won't accept both for the same conversion.

This example uses Snafu to include the ID in the server's diagnostic message.
The resolver uses `?` to return the public error.

```rust
use std::error::Error;
use snafu::Snafu;

#[derive(Debug, Snafu, gqlift::ResolverError)]
enum CreatePersonError {
    #[snafu(display("Person {id} already exists"))]
    #[gqlift(code = "person_exists", message = "This ID is already in use.")]
    Exists { id: String },
}

fn check_id(id: &str, existing: &[&str]) -> Result<(), CreatePersonError> {
    snafu::ensure!(!existing.contains(&id), ExistsSnafu { id });
    Ok(())
}

fn create_person(id: &str, existing: &[&str]) -> gqlift::Result<()> {
    check_id(id, existing)?;
    Ok(())
}

let error = create_person("42", &["42"]).unwrap_err();
assert_eq!(error.code(), Some("person_exists"));
assert_eq!(error.message(), "This ID is already in use.");
assert_eq!(error.source().unwrap().to_string(), "Person 42 already exists");
```

For type requirements and renamed dependencies, see the
[derive attributes](../reference/errors.md#resolvererror-derive).

## Use a generic message for backend failures

If clients don't need to know why a backend request failed, call
`.internal()?`. Clients receive the message `Internal server error.` and
the code `internal_error`. You can still inspect the cause on the server.

```rust,no_run
use std::path::Path;
use gqlift::ResolverResultExt;

fn read_profile(path: &Path) -> gqlift::Result<String> {
    let profile = std::fs::read_to_string(path).internal()?;
    Ok(profile)
}
```

## Add public extensions to an error

Use `ResolverError::builder()` to give clients extra information, such as
whether they can retry a request. Gqlift sends the message and extensions
to clients and keeps the error you pass to `.source()` private.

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

If you only need a message and code, use `ResolverError::new`.

```rust
let err = gqlift::ResolverError::new("Access denied", "forbidden");
assert_eq!(err.code(), Some("forbidden"));
```

## Verify with the example

From the repository root, run the example to see what clients receive
when a nullable field fails.

```sh
cargo run -p gqlift-example-errors-and-borrowing
```

Check that `data.note` is `null` and `errors[0].extensions.code` is
`note_unavailable`. The response still includes `data.message` and `data.score`.

## Related guides

- [Choose what to tell the client](authorize-fields.md#choose-what-to-tell-the-client) when a field guard denies access.
- Learn which fields can still return data in
  [Errors and null propagation](../explanation/errors-and-nulls.md).
- Look up built-in error codes in [Error types and codes](../reference/errors.md).
