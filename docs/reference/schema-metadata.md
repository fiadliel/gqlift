# Schema metadata and introspection

GraphQL clients use introspection to read schema descriptions. Rust code
can read generated directive metadata and operation contracts directly.
Disabling introspection leaves both Rust APIs available.

## Introspection settings

| Setting | Default | Effect |
| --- | --- | --- |
| `Compiler::builder().introspection(bool)` | `true` | `false` omits the introspection graph and resolvers for `__schema` and `__type`. |
| `Schema::allow_introspection(&self, request: &Self::Request) -> bool` | `true` | `false` rejects the whole operation before field guards or resolvers run. |
| `Compiler::builder().introspection_visibility(bool)` | `false` | `true` requires introspection and a [visibility hook](#object-visibility) on `Schema`. |
| `Compiler::builder().authorize_operation(bool)` | `false` | Checks the operation after `allow_introspection` and before object visibility. |
| `Compiler::builder().authorize_field(bool)` | `false` | `true` enables guards on reached fields, including introspection fields and `__typename`. |
| `Resolver::builder().error_disclosure(...)` | `ErrorDisclosure::Redacted` | Controls schema details in runtime validation errors independently of introspection. |

The default resolver accepts registered documents only. Enabling
introspection alone doesn't [enable runtime queries](server.md#enable-runtime-queries).

## What clients can query

| Field | Result |
| --- | --- |
| `__schema` | Schema types, root operation types, and directive definitions. By default, this includes unreachable types. |
| `__type(name: ...)` | A named type, or null if the type is unknown or hidden. |
| `__typename` | The current concrete type name. Introspection settings leave this field available. |

Introspection includes descriptions, defaults, and deprecation information.
It doesn't list custom directive applications on fields.

## Object visibility

With `.introspection_visibility(true)`, implement this method on `schema::Schema`.

```rust,ignore
fn visible_in_introspection(
    &self,
    request: &Self::Request,
    ty: &'static schema::TypeInfo,
) -> gqlift::Result<bool>;
```

`ty.name` is the GraphQL name of the object being described. Its `kind`
is `schema::TypeKind::Object`. Use `ty.directives()?` to read annotations
on the object itself. The methods `is_query_root()`, `is_mutation_root()`,
and `is_subscription_root()` work with custom root names.

Returning `Ok(false)` hides the object for this execution.

| Selection | Result for a hidden object |
| --- | --- |
| `__type(name: ...)` | Returns null. |
| `__schema.types` and `possibleTypes` | Omit the object. |
| `fields` | Omits fields whose declared return type is the hidden object, including list and non-null wrappers. |
| `mutationType` and `subscriptionType` | Return null for a hidden root. |
| Any introspection operation | If the query root is hidden, Gqlift rejects the whole operation with `introspection_disabled`. |

### Which types remain visible

Gqlift removes objects and interfaces with no fields left, unions with
no members left, and fields that return any of those types. It repeats
this until no more types disappear. If the query root loses its last
field, Gqlift rejects introspection with `introspection_disabled`.

An object can lose a field that its interface still requires. In that
case, Gqlift removes the interface from the object's `interfaces` list and
the object from the interface's `possibleTypes` list. An interface with
visible fields can have an empty `possibleTypes` list.

Gqlift then walks the schema once per introspection execution. It starts
from visible operation roots, directive definitions, and introspection
types. It follows visible fields and their arguments, input fields,
implemented interfaces, and possible types.

Enabling `.introspection_visibility(true)` hides unused types from
`__schema.types` and `__type` even if the hook returns `Ok(true)` for
every object. With the default settings, unused types remain visible.
Descriptions and other text on visible elements stay unchanged.

Visibility doesn't change validation, field authorization, Rust metadata,
or generated OpenAPI and MCP contracts. See
[Hide selected objects from introspection](../how-to/control-schema-introspection.md#hide-selected-objects-from-introspection).

## When checks run

1. **Build.** With introspection disabled, the compiler rejects registered
   operations that select `__schema` or `__type`.
2. **Runtime preparation.** With introspection disabled, the interpreter
   rejects those selections with `Error::IntrospectionDisabled`.
3. **Execution.** With introspection enabled, Gqlift checks
   `allow_introspection` for operations that select either field. It
   checks again on each execution, even when it reuses a cached plan.
4. **Object visibility.** If the request passes the introspection check
   and visibility is enabled, Gqlift sets `no-store` and calls
   `visible_in_introspection` once per application object. A hook error or
   a hidden query root stops the operation. Ordinary queries skip this step.
5. **Field resolution.** If enabled, `authorize_field` checks reached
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
