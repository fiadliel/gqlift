# What can clients discover about your schema?

Imagine a directory where everyone can read a person's name and only
payroll staff can read their salary. Should everyone know that the API
has a `salary` field?

The answer depends on your audience. A developer building a payroll client
might need the field's type and description long before they have access
to anyone's salary. A public directory might have no reason to mention
payroll at all.

## Discovering a field and reading its value

GraphQL tools use *introspection* to ask the server about its schema.
For example, a tool can look up `Person` and list its fields without
loading a single person. It can show `salary` even if the caller can't
read that field on any record.

Gqlift checks whether the caller can inspect the schema before running
an operation that asks for it. A field guard answers a separate question
when execution reaches `Person.salary`. The guard can deny access to the
value. It doesn't remove `salary` from the list of fields on `Person`.

You can [hide objects from introspection](../how-to/control-schema-introspection.md#hide-selected-objects-from-introspection)
for some callers. For example, hiding `Payroll` also removes
`Person.payroll: Payroll` from the field list. A scalar field like
`Person.salary: Int` stays visible as long as `Person` does.

Clients who know the field names can still query them. If you also need
validation to reject payroll fields, a separate public schema gives
clients the same set of fields for discovery and validation.

## What a type name tells a client

A client that receives a search result may need to know whether it's a
`Person` or a `Team`. It can ask for `__typename` alongside the result.
That tells the client which concrete type it received. It doesn't list
the fields on that type.

This is why turning off schema introspection leaves `__typename` available.
A field guard can still deny it. Because its value is non-null, an error
can also [clear other data in the response](errors-and-nulls.md).

## What the server knows

Your application can read schema metadata directly in Rust, even with
introspection disabled. For example, a guard can read the arguments of
`@permission` on `Person.salary`. GraphQL introspection can describe
the `@permission` directive and its arguments. It doesn't enumerate the
places where you've applied that custom directive.

A compiled operation gives you a narrower view. Its contract lists the
fields that operation can select. You can use those fields to prepare a
permission report, but the report can't tell you which rows a particular
caller may read.

## Other ways clients learn about the API

- **Query validation.** A detailed error can mention a field or expected
  type. Gqlift redacts schema-dependent validation details by default.
- **Registered operations.** A client can run a registered introspection
  operation if the schema policy allows it. Restricting which documents
  the server accepts also limits which questions clients can ask.
- **OpenAPI and MCP.** An OpenAPI document describes the routes you
  register. MCP tool listings describe the registered tools
  [visible to the caller](../how-to/expose-mcp-tools.md#limit-tools-by-caller). Both can
  reveal names, descriptions, and data shapes independently of GraphQL
  introspection.

If you serve several audiences, consider which of those descriptions each
one can read. See [Control schema introspection](../how-to/control-schema-introspection.md)
and [Inspect schema metadata](../how-to/inspect-schema-metadata.md).
