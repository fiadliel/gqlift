# Unions and interfaces

A search can return people and teams. The question is what callers should
know about each result before they know its type.

- A **union** lists the types a field can return.
- An **interface** promises fields that every result provides.

Both let a client get different kinds of objects in a single request.

## When each type has its own fields

In the [search tutorial](../tutorials/search.md), people have names and teams
have titles. The schema describes the possible results as a union.

```graphql
union SearchResult = Person | Team
```

A client can ask for `__typename` on any result. To ask for other fields, it
uses a fragment, a group of selections that apply to a particular type.

```graphql
{
  search(text: "Ada") {
    __typename
    ... on Person { name }
    ... on Team { title }
  }
}
```

For a person, the response contains `name`. For a team, it contains `title`.
Even if both objects had a field called `name`, the union itself wouldn't
declare it. Clients would still need fragments to select it.

## When clients need a shared field

Suppose a directory shows a single list of names. The client needs a name
for every row, even if you add another kind of entry later. An interface
makes that guarantee explicit.

```graphql
interface Named { name: String! }
type Person implements Named { name: String! email: String! }
type Team implements Named { name: String! }
type Query { directory: [Named!]! }
```

A client can select `name` once and use a fragment for the extra detail
that only people have.

```graphql
{
  directory {
    name
    ... on Person { email }
  }
}
```

The Rust model for a team can still store a `title`. Its `name` resolver
can return that title. You only need to expose a shared field if it makes
sense for every object.

## Why Gqlift generates Rust enums for both

A Rust trait describes behavior. When a resolver returns a list of mixed
results, Gqlift also needs to know which concrete model each item holds.

A generated enum carries both pieces of information. For example,
`Named::Person(person)` identifies a person and holds the model Gqlift will
pass to that person's field resolvers. The resolver traits stay on `Api`.
You don't need a Rust trait object for each result.

See [the generated types](../reference/type-mappings.md#unions-and-interfaces),
[add a union](../how-to/add-union.md), or [add an interface](../how-to/add-interface.md).

## When a result describes a business outcome

A mutation might return `Person` or `NameTaken`. If the client should offer
a different name, a union lets it ask for alternatives on `NameTaken`.
Both outcomes are successful resolver values.

If the database is unavailable, the resolver can't determine either outcome.
A [field error](errors-and-nulls.md) lets the client distinguish that failure
from a name that's already in use.
