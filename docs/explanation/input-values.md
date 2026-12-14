# Input values and missing fields

An input object describes what a client can send. An output object describes
what it can ask for. They often differ. A client might send a person's new
name and ask for the updated name, ID, and team.

In the [rename lesson](../tutorials/rename-person.md), `RenameInput` contains
two required fields. Gqlift checks that the client supplied an ID and a string.
Your resolver still decides whether the name is acceptable and the ID exists.

## Why a missing field can matter

Imagine a form that lets someone edit their name and a short note.
A change to the name alone shouldn't erase the note.

```graphql
input UpdatePersonInput {
  id: ID!
  name: String
  note: String
}
```

The client can express three different intentions. Here's one way your
application can interpret them.

| Input | Rust value for `note` | Effect |
| --- | --- | --- |
| `{id: "1"}` | `Input::Missing` | Keep the current note. |
| `{id: "1", note: null}` | `Input::Null` | Clear the note. |
| `{id: "1", note: "On leave"}` | `Input::Value(...)` | Replace the note. |

The schema allows all three inputs. Your application decides what they mean.
The [People example](../../examples/people/src/lib.rs) lets clients clear a
note but rejects a request to clear a person's name.

## When two states are enough

For a search filter, leaving out a prefix and sending `null` might both mean
“match every name.” Calling `into_option()` maps both cases to `None`.
Once you've done that, you can't tell which one the client sent.

A schema default also changes what reaches the resolver. For example, with
`prefix: String = "A"`, omitting the argument selects names starting with A.
An explicit `null` still means no filter if that's how your resolver treats it.

## Why the same string has different Rust types

Gqlift lets the resolver borrow a string argument as `&str`. An input
object can hold a `Cow<'a, str>`, which can borrow text or own a string.
You can read either through a shared reference. If you keep the name after
the request ends, store an owned copy.

See [argument and input types](../reference/type-mappings.md#arguments-and-input-objects)
or [accept an input object](../how-to/accept-input-object.md).
