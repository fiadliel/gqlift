# Schema metadata and introspection

GraphQL clients use introspection to read schema descriptions. Rust code
can read generated directive metadata and operation contracts directly.
Disabling introspection leaves both Rust APIs available.

## Introspection settings

| Setting | Default | Effect |
| --- | --- | --- |
| `Compiler::builder().introspection(bool)` | `true` | `false` omits the introspection graph and resolvers for `__schema` and `__type`. |
| `Schema::allow_introspection(&self, request: &Self::Request) -> bool` | `true` | `false` rejects the whole operation before field guards or resolvers run. |
| `Compiler::builder().authorize_field(bool)` | `false` | `true` enables guards on reached fields, including introspection fields and `__typename`. |
| `Resolver::builder().error_disclosure(...)` | `ErrorDisclosure::Redacted` | Controls schema details in runtime validation errors independently of introspection. |

The default resolver accepts registered documents only. Enabling
introspection alone doesn't [enable runtime queries](server.md#enable-runtime-queries).

## What clients can query

| Field | Result |
| --- | --- |
| `__schema` | Schema types, including unreachable types, root operation types, and directive definitions. |
| `__type(name: ...)` | A named type, or null if the type is unknown. |
| `__typename` | The current concrete type name. Neither introspection setting disables this field. |

Introspection includes descriptions, defaults, and deprecation information.
It doesn't list custom directive applications on fields. There is no
per-caller filter for individual entries in the schema's type or field lists.

## When checks run

1. **Build.** With introspection disabled, the compiler rejects registered
   operations that select `__schema` or `__type`.
2. **Runtime preparation.** With introspection disabled, the interpreter
   rejects those selections with `Error::IntrospectionDisabled`.
3. **Execution.** With introspection enabled, Gqlift checks
   `allow_introspection` for operations that select either field. It
   checks again on each execution, even when it reuses a cached plan.
4. **Field resolution.** If enabled, `authorize_field` checks reached
   fields, including `Query.__type` and `__Type.name`. A denial produces a
   field error with the usual [null propagation](../explanation/errors-and-nulls.md).

The operation check includes aliases, selections in referenced fragments,
and selections skipped by `@skip` or `@include`. A denied introspection
operation returns HTTP 403 with `extensions.code` set to
`introspection_disabled` on the GraphQL HTTP endpoint. The message is
`Schema introspection is disabled for this request.`

See [Control schema introspection](../how-to/control-schema-introspection.md)
for a guard that works with the request check.

## Directive metadata in Rust

`schema::directives::metadata()` returns
`Result<&'static Metadata, gqlift::input::InputError>`. The first call
coerces directive arguments and caches the result, including failures.
`schema::directives::DEFINITIONS` lists directive definitions, including
built-ins and unused definitions.

| Lookup | Result |
| --- | --- |
| `metadata.coordinates()` | An iterator over indexed schema coordinates, including elements without annotations. |
| `metadata.get(coordinate)` | `Some` with the element's own applications, possibly empty. Unknown coordinates return `None`. |
| `metadata.schema()` | Applications on the schema itself, which has no coordinate. |
| `metadata.interface_fields(coordinate)` | A static slice of matching interface field coordinates. Unknown fields and fields without matches return an empty slice. |
| `applications.iter()` | Applications in declaration order, with the typed directive, source location when available, and extension information. |

A nonrepeatable directive such as `@permission` generates an optional
accessor such as `applications.permission`. Repeatable directives use
`Repeated` and preserve occurrence order. Applications on an interface,
owner type, or schema stay separate from those on a concrete field.

### Coordinate formats

| Element | Example |
| --- | --- |
| Named type | `Person` |
| Object field or interface field | `Person.id`, `Node.id` |
| Field argument | `Query.person(id:)` |
| Input field or enum value | `Filter.limit`, `Role.ADMIN` |
| Directive or directive argument | `@permission`, `@permission(action:)` |

## Compiled operation coordinates

For [generated contracts](openapi.md#contract-generation),
`Operation::coordinates()` yields `(&'static str, bool)` pairs in
depth-first order. The name uses the concrete type and original field
name. The flag is true if selection directives can omit the field or an
ancestor.

- Each concrete variant contributes its selected fields. A list contributes
  its selections once, regardless of its length.
- Different aliases can repeat a coordinate. A response projection leaves
  the contract unchanged.
- The flag doesn't predict nulls, empty lists, or runtime types.
- The walk includes selected `__typename` fields. These can have no entry
  in directive metadata.

See [Inspect schema metadata](../how-to/inspect-schema-metadata.md) for
examples and [What can clients discover about your schema?](../explanation/schema-discovery.md)
for the relationship between these APIs.
