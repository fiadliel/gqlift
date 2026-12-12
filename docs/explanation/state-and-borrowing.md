# Application state, models, and borrowing

Your API needs shared services, request data, and values to return. Gqlift
keeps those roles separate so you can change your GraphQL schema without
changing your domain models.

## Why domain models implement no GraphQL traits

The generated `schema::Schema` trait maps a GraphQL object to a Rust type:
`type ModelPerson = Person`. Field resolver traits live on your `Api` type.
`Person` can stay a plain struct that your database and other APIs also use.

This also lets two GraphQL objects expose different views of the same model.
The schema defines the public fields; the model doesn't have to mirror them.

## Three places for application state

A resolver's field context, usually called `cx`, gives you access to state:

| Location | Put this here | Typical lifetime |
| --- | --- | --- |
| `&self` | Database pools, HTTP clients, configuration. | Shared across requests. |
| `cx.request` | User identity, tenant, deadline, transaction. | One request. |
| `cx.loaders` | Batched reads and cached outcomes. | One request and access scope. |

Loaders have their own slot because execution must drive their queues while
resolvers wait. A loader stored only in request data won't be registered with
that driver. See [why loaders have a dedicated slot](batching-and-mutations.md#why-loaders-have-a-dedicated-api-slot).

### Owning and borrowing request resources

`ResolverContext` bundles request data and loaders. It can own them:

```rust
use gqlift::ResolverContext;

let request = String::from("demo");
let loaders = ();
let context = ResolverContext { request, loaders };
```

Or it can borrow values that already have owners:

```rust
use gqlift::ResolverContext;

let request = String::from("demo");
let loaders = ();
let context = ResolverContext::borrowed(&request, &loaders);
```

Pass an owning context as `&context`. Pass a borrowed view by value. Keep the
resources alive until response encoding finishes. Copying a view shares the
same request and loader caches. Use `context.as_borrowed()` to obtain a view
from an owner. Both forms support `.with_budget(&budget)` and
`.with_on_error(behavior)` in either order. The original context stays unchanged.

Response cache policy lives in execution storage and resets on each run.
Reusing a context doesn't carry response headers into the next execution.

## Borrowing data through execution and encoding

A person's name often already exists in a loaded model. Returning
`Cow::Borrowed(&cx.parent.name)` lets the encoder read it there; you don't
need to allocate another string. A newly computed greeting uses `Cow::Owned`.

This works because Gqlift keeps resolved models alive while child fields run
and the response is encoded. It stores models in per-field vectors, then
freezes them into slices for child resolvers to borrow.

With the low-level `execute` API, you own that lifetime: keep inputs, the API,
context, and `Storage` alive through `Response::encode_into`. Drop the response
before reusing storage. Storage retains vector capacity for the next run.

For resolver code, see [Borrow strings](../how-to/borrow-strings.md).

## Projections and independent child ownership

An object resolver returns the model type you chose in `schema::Schema`.
For nested objects, that choice determines what stays alive:

| Choice | What it keeps alive | Tradeoff |
| --- | --- | --- |
| Copy or clone the child | The returned child value. | Simple, but cloning can copy data and allocate. |
| Clone an `Arc<Child>` | The shared child. | Increments a reference count without copying the child. |
| Project from an owning parent handle | The parent owner and its selected child. | Avoids copying the child, but can retain unrelated parent data. |

For example, `gqlift_loader::Projected` retains the entire loaded batch.
Cloning that projection retains the same owner again; it doesn't detach the
child or guarantee an allocation-free conversion.

Parent types also affect reuse: `Projected<Person, Address>` and
`Projected<Company, Address>` are different Rust types. One GraphQL model
binding needs a common wrapper for them. An `Arc<Address>` has the same type
regardless of where the address came from.

Choose based on your data's ownership and how long you need it. See
[Expose model fields](../how-to/expose-model-fields.md) for implementation options.
