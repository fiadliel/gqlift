# Application state, models, and borrowing

Gqlift separates your GraphQL schema from your Rust domain types and HTTP
framework. Understanding where state lives and how values are borrowed helps you
design clean, low-allocation resolvers.

## Why domain models implement no GraphQL traits

In code-first GraphQL libraries, you annotate domain structs with derive macros
and trait implementations. That couples your database or domain layer to your
API schema and makes it harder to expose the same domain model through multiple
schemas or views.

In Gqlift, `schema::Schema` maps each GraphQL object to an ordinary Rust type
(such as `type ModelPerson = Person`). Generated traits under
`schema::objects` live on your `Api` type, not on the model. Your domain types
stay plain Rust structs without GraphQL dependencies.

## Three places for application state

Every resolver receives an explicit, copyable field context (`cx`) that
separates state by lifetime:

| Location | Lifetime and role | Examples |
| --- | --- | --- |
| `&self` (API value) | Process-wide shared services. | Database pools, HTTP clients, configuration. |
| `cx.request` (`Schema::Request`) | Per-request state. | Authenticated user, tenant, deadline, transaction, optional request allocator. |
| `cx.loaders` (`Schema::Loaders`) | Per-request batched reads and cache. | Fresh `Loader<S>` instances scoped to this request's identity. |

For why loaders participate in execution separately from request data, see
[Why loaders have a dedicated API slot](batching-and-mutations.md#why-loaders-have-a-dedicated-api-slot).
For their cache lifetime and identity rules, see
[Cache freshness after writes](batching-and-mutations.md#cache-freshness-after-writes).

### Owning vs. reference-valued `ResolverContext`

`ResolverContext<C, L>` bundles `request` and `loaders` into one value that you
pass by reference (`&context`) to execution:

```rust
use gqlift::ResolverContext;

let request = String::from("demo");
let loaders = ();
let context = ResolverContext { request, loaders };
```

If `request` and `loaders` already have separate owners, construct a
reference-valued context instead:

```rust
use gqlift::ResolverContext;

let request = String::from("demo");
let loaders = ();
let context = ResolverContext {
    request: &request,
    loaders: &loaders,
};
```

In both forms, pass `&context` to execution and keep it alive until response
encoding finishes. Execution never clones your request state or loader caches,
and `ResolverContext::default()` is available whenever both `C` and `L`
implement `Default`.

`ResolverContext` holds application resources only. Per-execution response
cache policy (`cx.response`) lives in generated execution storage and resets on
every run, so reusing a context can never leak cache headers from an earlier
response.

## Borrowing data through execution and encoding

GraphQL responses often contain many strings that already exist in loaded
models, request context, or variables. Copying every string into owned `String`
values wastes allocations.

Gqlift stores resolved models in reusable per-field `Vec<Model>` columns and
freezes each column into `&[Model]` before descendant resolvers run. Because
the frozen slice stays alive until JSON encoding finishes, scalar resolvers
returning `Cow<'a, str>` can return `Cow::Borrowed(&cx.parent.name)` without
copying. When a resolver computes a new string, it returns `Cow::Owned(...)`.

The same lifetime rule applies when you use the low-level `execute` API with
reusable `Storage`: keep `Inputs`, `&api`, `&context`, and `Storage` alive
until `Response::encode_into` finishes, then drop the response. Storage retains
its allocated model-vector capacity for the next execution and clears old
models when the next execution begins (or when you explicitly reset it).

## Projections and independent child ownership

An object field must return the model type selected by your `schema::Schema`
binding. An embedded `Address` and an `Arc<Address>` therefore need different
ownership choices, even if they expose the same GraphQL fields.

An owning projection keeps a parent handle and selects a reference to data
inside it. This lets an embedded, non-`Clone` address stay available after other
owners are dropped, without copying its data. The retained storage depends on
the handle: `gqlift_loader::Projected` keeps the entire loaded batch alive,
including rows and members unrelated to the selected child.

If the parent already stores an `Arc<Team>`, cloning that member gives the child
resolver its own shared team handle. This increments the reference count without
cloning the `Team`, and lets the child outlive its parent without retaining the
parent's unrelated data. Other owners, including execution storage, may still
retain the parent until they release it.

Cloning a projection has different behavior: it retains the projection's owner
again. It does not detach the child. Cloning a plain struct or a `Vec` can copy
data and allocate, depending on the type's `Clone` implementation. Copying a
small `Copy` object can be cheaper than retaining a parent through another
handle. Projection costs also depend on the handle implementation; avoiding a
model clone does not guarantee an allocation-free conversion.

The parent type also affects reuse. `Projected<Person, Address>` and
`Projected<Company, Address>` are different Rust types, even when both expose
the same GraphQL object. One model binding must accommodate both origins, for
example through an application wrapper or enum. An independently shared
`Arc<Address>` has the same type regardless of its parent.

The practical choice depends on where the child is stored and how long you
need its owner. See [Expose model fields](../how-to/expose-model-fields.md) for
the implementation steps.
