# Borrow strings in resolvers

Return text that already lives in your models, request data, or arguments
without allocating a new string.

Start with a generated resolver for a `String` or `ID` field. The example uses
a `Person` model with a `name: String` member.

## Return borrowed text with `Cow<'a, str>`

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

## Return computed text

When you create a new string, return `Cow::Owned`:

```rust
use std::borrow::Cow;

fn greeting(name: &str) -> Cow<'static, str> {
    Cow::Owned(format!("Hello, {name}!"))
}

assert_eq!(greeting("Ada"), "Hello, Ada!");
```

Keep borrowed data alive until response encoding finishes. See
[Application state, models, and borrowing](../explanation/state-and-borrowing.md)
for how Gqlift holds parent models through execution.

## Try it

From the repository root, run:

```sh
cargo run -p gqlift-example-errors-and-borrowing
```

The [example guide](../../examples/errors-and-borrowing/README.md) identifies
which fields borrow their values and which queries produce errors.
