# Register custom scalars

Bind GraphQL `scalar` declarations to built-in Gqlift codecs (`jiff`, `uuid`,
`regex`, `serde_json`) or your own `gqlift::scalar::Scalar` implementation.

## 1. Declare the scalar in `schema.graphql`

```graphql
scalar Timestamp
scalar Uuid

type Query {
  now: Timestamp!
  item(id: Uuid!): String
}
```

## 2. Enable optional codec features in `Cargo.toml`

If you use one of Gqlift's feature-gated codecs, enable its feature on `gqlift`:

```toml
[dependencies]
gqlift = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["jiff", "uuid"] }
```

Available optional features: `jiff`, `uuid`, and `regexp`. Standard-library and
`serde_json` codecs require no extra feature flag.

## 3. Bind each scalar in `build.rs`

Call `.scalar(graphql_name, rust_codec_path)` on `Compiler::builder()`:

```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .scalar("Timestamp", "::gqlift::scalars::jiff::Timestamp")
        .scalar("Uuid", "::gqlift::scalars::uuid::Uuid")
        .build()
        .compile_or_exit();
}
```

Codec paths are resolved inside the generated `schema::scalars` module, so use
fully qualified paths starting with `crate::` or `::`.

### Set string length bounds

To validate string length on input and output, use one of these codecs. No
feature flag is required.

| Codec | Accepted length, inclusive |
| --- | --- |
| `gqlift::scalars::BoundedString<3, 32>` | Between 3 and 32 characters. |
| `gqlift::scalars::MinLengthString<1>` | At least 1 character. |
| `gqlift::scalars::MaxLengthString<100>` | At most 100 characters. |

For example, to require usernames with 3 to 32 characters, declare
`scalar Username` in your schema and add this registration to the compiler
builder:

```rust,ignore
.scalar("Username", "::gqlift::scalars::BoundedString<3, 32>")
```

The codecs use `Cow<'a, str>` for resolver values and preserve borrowed input.
Length counts Unicode scalar values. For example, `é` counts as one character;
`e` followed by a combining accent counts as two. If `MIN > MAX`, parsing,
serializing, or generating an OpenAPI schema fails compilation.

OpenAPI includes the same `minLength` and `maxLength` constraints for JSON
values, path parameters, and query parameters. The scalar schema omits
`maxLength` if `MAX` is `usize::MAX`, and `minLength` if `MIN` is zero. Path
parameters also require at least one character.

In `[Username!]!`, the codec validates each username independently. It does not
limit the number of items in the list.

## 4. Implement a custom codec (when needed)

For domain-specific scalars (such as validated email addresses or bounded
identifiers), implement `gqlift::scalar::Scalar` on a marker type in your
crate:

- `Value<'a>` defines the Rust type used in resolver arguments and return
  values, borrowing from `'a` when possible.
- Parsing validates wire values (`gqlift::scalar::Value`) once during variable
  binding; Gqlift caches the parsed Rust value in a typed column for argument
  reuse.
- Output normalization validates the value before direct JSON formatting.
- If the scalar is exposed through a fixed REST/OpenAPI endpoint, also
  implement `gqlift::contract::ScalarContract` so `gqlift-openapi` can emit
  its JSON Schema type, numeric bounds, or I-Regexp pattern.

## Related guides

- Look up compiler builder options in
  [Build compiler and generated API](../reference/compiler.md).
- See fixed-endpoint scalar schema rules in
  [Fixed-operation contracts and OpenAPI](../reference/openapi.md).
