# GraphQL types in Rust

Look up the types you use inside a resolver. The examples assume the generated
module is called `schema` and you import `schema::objects::{mutation, query}`.
`Self` is the API type that implements the resolver
trait. `'a` is the lifetime of the borrowed field context.

## Arguments and input objects

These examples show what a resolver reads through `cx.args`. The nullable
examples have no schema default. `Input` means `gqlift::input::Input` and
`Cow` means `std::borrow::Cow`.

| GraphQL argument | Rust type |
| --- | --- |
| `id: ID!` or `name: String!` | `&'a str` |
| `prefix: String` | `Input<&'a str>` |
| `prefix: String = "A"` | `Option<&'a str>` |
| `limit: Int!` | `i32` |
| `ratio: Float!` | `f64` |
| `enabled: Boolean!` | `bool` |
| `ids: [ID!]!` | `&'a [Cow<'a, str>]` |
| `status: Status!` | `schema::enums::Status` |
| `input: RenameInput!` in the [rename lesson](../tutorials/rename-person.md) | `&'a schema::inputs::values::RenameInput<'a>` |

Inside that `RenameInput`, `id: ID!` and `name: String!` are both
`Cow<'a, str>`. An optional `note: String` without a default would be
`Input<Cow<'a, str>>`. See [input presence](compiler.md#input-presence)
for the three variants.

When constructing variables in Rust, use the [native input builders](compiler.md#when-registered-operations-have-inputs)
in `schema::inputs`. Resolvers receive validated values from `schema::inputs::values`.

## Resolver results

The table shows the successful value inside `gqlift::Result<T>`. In these
examples `type Person = Person;` in `schema::Models` binds the GraphQL object to a Rust model.

| GraphQL field type | Rust value |
| --- | --- |
| `String!` or `ID!` | `Cow<'a, str>` |
| `Int!`, `Float!`, `Boolean!` | `i32`, `f64`, `bool` respectively |
| `Status!` | `schema::enums::Status` |
| `Person!` | `Person` |
| `Person` | `Option<Person>` |
| `[Person!]!` | `Vec<Person>` |
| `[Person]!` | `Vec<Option<Person>>` |
| `[Person!]` | `Option<Vec<Person>>` |
| `[Person]` | `Option<Vec<Option<Person>>>` |

Each list adds a `Vec`. Each nullable level adds an `Option` unless the
level uses [`@semanticNonNull`](../explanation/errors-and-nulls.md#semantic-non-nullability-semanticnonnull).
For custom scalars, see [output values](compiler.md#output-values).

## Project resolver results

Use `gqlift::project` in a handwritten resolver to convert borrowed data into
the expected Rust result. For a field of type `[Status!]!`, return
`Ok(gqlift::project(&cx.parent.history))`. The resolver signature supplies
the target type. When you need a local binding, specify the type explicitly,
as in `let values: Vec<Status> = gqlift::project(&history);`.

The table uses `Status` for the generated `schema::enums::Status` and
`AccountStatus` for its [mapped domain enum](compiler.md#domain-enum-mappings).
Each source is passed by reference.

| Source type | Example result type | Conversion |
| --- | --- | --- |
| `AccountStatus` | `Status` | Convert the mapped variant by reference. |
| `Vec<&AccountStatus>` | `Vec<Status>` | Convert borrowed elements in order. |
| `Option<&AccountStatus>` | `Option<Status>` | Preserve `None`. |
| `Vec<AccountStatus>` | `Option<Vec<Option<Status>>>` | Wrap the list and each element in `Some`. |
| `Vec<Vec<Option<AccountStatus>>>` | `Vec<Vec<Option<Status>>>` | Preserve each list and nullable element. |
| `String` | `Cow<'a, str>` | Borrow text for GraphQL `String` or `ID`. |
| `u8`, `u16`, `i8`, or `i16` | `i32` | Widen to GraphQL `Int` without losing precision. |

Gqlift also copies generated enums, `i32`, `f64`, and `bool` directly.
A nullable source requires a nullable result at the same level. Each list
source must implement `Borrow<[T]>`, as vectors, slices, and arrays do.
Each list produces a new vector. To return UTF-8 bytes as integers, pass
`text.as_bytes()` explicitly.

You can project enums from a local collection after an `.await` because
the result owns its enum values. Projected text borrows the source, which
must live as long as the returned value. For a locally created `String`,
return `Ok(Cow::Owned(text))` instead.

For a custom scalar, use a direct [`fields!` member](compiler.md#fields-macro)
or call the codec's `Scalar::borrow` method. Several codecs can share the
same Rust value type.

See [Expose model fields](../how-to/expose-model-fields.md#expose-members-and-expressions)
for a complete resolver. For a generic helper, use the bound
`T: gqlift::ProjectTo<'a, Output, Mode>` and let Rust infer `Mode` at the
call site. See the `ProjectTo` example in the local API reference generated
by `cargo doc -p gqlift --no-deps --open` from the repository root.

## Enums

For `enum Status { ACTIVE ARCHIVED }` the generated variants are
`schema::enums::Status::Active` and `schema::enums::Status::Archived`.
`as_str()` returns the GraphQL spelling. Use an unquoted enum name in a
GraphQL literal and a string in JSON variables.

See [domain enum mappings](compiler.md#domain-enum-mappings) for existing
Rust enums and variant overrides.

## Unions and interfaces

| GraphQL field | Resolver method | Successful result |
| --- | --- | --- |
| `featured: Match!` | `resolve_featured` | `schema::unions::Match<Self>` |
| `directory: [Named!]!` | `resolve_directory` | `Vec<schema::interfaces::Named<Self>>` |

For a query field, the context types are `query::context::Featured<'_, Self>`
and `query::context::Directory<'_, Self>`. The methods take `&self`
and the context. See the full [union](../how-to/add-union.md) and
[interface](../how-to/add-interface.md) signatures.

Each variant takes the model bound to its concrete object. For example,
`schema::unions::Match::Person(person)` and
`schema::interfaces::Named::Person(person)` both take `Self::Person`.

- A union lists object types. You can't use a scalar or an input object as a member.
- An object that implements an interface must supply its declared fields with
  compatible types.
- Unions and interfaces are output types. For a choice between inputs, see
  [input objects](../how-to/accept-input-object.md).

## Mutations

A field on `Mutation` uses the same argument and result mappings as a query.
For `renamePerson` the generated method is `resolve_rename_person` on
`mutation::Resolvers`. Its context is `mutation::context::RenamePerson<'_, Self>`.

Top-level mutation fields execute in order. Each field finishes its selected
children before the next top-level field runs. They share the request's
loaders. See [mutation ordering and cache freshness](../explanation/batching-and-mutations.md#serial-mutations-and-why-they-are-not-transactions).
