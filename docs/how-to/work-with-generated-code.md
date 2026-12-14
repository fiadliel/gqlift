# Find and implement a generated resolver

When you add a field to your schema, use the generated trait to find the
Rust method you need. You'll need an application that runs `gqlift-build`
from `build.rs`. Run commands from the directory that contains `Cargo.toml`.

The examples use `Person.greeting` from
[Extend your GraphQL server](../tutorials/extend-http-server.md).

## 1. Generate the trait

Save your changes to `schema.graphql` and run the following command.

```sh
cargo check
```

If the compiler reports a missing `resolve_greeting` method, generation
worked. Rust has found a field that your `Api` doesn't implement yet.

If the build script reports a schema or query error, fix that first. Check
the file and line in the diagnostic, then run `cargo check` again.

## 2. Find the method signature

The lesson imports `person` from `schema::objects`. In your editor, go to the
definition of `person::Resolvers` in `impl person::Resolvers for Api`. Look for `resolve_greeting`.
The method's documentation includes an async implementation you can copy.

| GraphQL name | What to look for in Rust |
| --- | --- |
| `Person` | The trait `person::Resolvers` |
| `Person.greeting` | The method `resolve_greeting` |
| Context for `Person.greeting` | `person::context::Greeting` |
| Model behind `Person` | `type ModelPerson` in your `impl schema::Schema for Api` |

If you need to open the files directly, look in Cargo's build output
directory (`OUT_DIR`) for your application. By default, `gqlift::include_schema!()`
includes `schema.rs` there. Open `schema.rs.parts/objects.rs` and follow the
path on `mod person` to find its `Resolvers` trait. With `.split_files(false)`,
the trait is in `objects.rs` itself. Cargo can replace these files on the next build.

## 3. Implement the method in your application

In the extended server, edit `src/main.rs`. Copy the async method into the
existing `impl person::Resolvers for Api` block and replace `todo!()`
with the value you want to return.

If you use rust-analyzer, you can have it insert the method for you.

1. Place the cursor on the trait implementation and choose
   **Implement missing members**.
2. In the new method's return type, place the cursor on `impl` in
   `impl Future` and choose **Convert `impl Future` into async**.
3. Replace `todo!()` with your field logic. For `greeting`, read the
   person's name from `cx.parent.name`.

The first action alone leaves a `todo!()` body where Rust expects a future.
If you see that error, finish the conversion in step 2.

If a field reads a model member directly, you can often
[use the `fields!` macro](expose-model-fields.md) instead of writing a method.

## 4. Check your implementation

Run `cargo check` again. Once it succeeds, restart the server and query the
new field. If the field is missing, [check which schema the server uses](troubleshooting.md#the-server-doesnt-recognize-a-new-field).

For other field types, see the [resolver contracts](../reference/compiler.md#resolver-contracts)
and [generated modules](../reference/compiler.md#generated-modules-and-types).
