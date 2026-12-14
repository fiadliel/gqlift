# Inspect schema metadata

Use the generated Rust bindings to check annotations at startup or report
which fields a compiled operation selects. You can do this even when
clients can't run introspection queries.

The examples use the [people schema and `ListPeople` operation](document-endpoint-security.md#describe-the-permission).
Generate them with `.operation_contracts(true)` in `build.rs`. Put the
functions below alongside your generated `schema` module.

## Find fields with a directive

Start with `DEFINITIONS` to check how a directive is declared. Then read
its applications to see where the schema uses it. A *coordinate* is the
schema name of an element, such as `Person.email`.

<!-- snippet: inspect-permissions -->
```rust
fn permission_fields() -> Result<Vec<&'static str>, gqlift::input::InputError> {
    let metadata = schema::directives::metadata()?;
    let fields = metadata.coordinates()
        .filter(|key| metadata.get(key).is_some_and(|d| d.permission.is_some()))
        .collect();
    Ok(fields)
}
```

Call `permission_fields()?` during startup. The first call to `metadata()`
checks directive arguments using your scalar codecs. Gqlift caches the
result, including any error.

In this schema, the result includes `Node.id`, `Person.id`, `Person.email`,
and `Query.people`. To inspect a particular application, read its typed
arguments. Check the definition's name without the `@` prefix.

<!-- snippet: inspect-definition -->
```rust
fn check_permission() -> Result<(), gqlift::input::InputError> {
    let definitions = schema::directives::DEFINITIONS;
    let definition = definitions.iter().find(|d| d.name == "permission").unwrap();
    assert_eq!(definition.locations, ["FIELD_DEFINITION"]);

    let metadata = schema::directives::metadata()?;
    let email = metadata.get("Person.email").unwrap().permission.unwrap();
    assert_eq!(email.resource, "email");
    assert_eq!(email.action, "read");
    assert_eq!(metadata.interface_fields("Person.id"), ["Node.id"]);
    Ok(())
}
```

Run `check_permission()` in a test. It checks the example schema, so change
the assertions if your fields or directives have different names.

## Find fields a route can reach

Use the operation contract to narrow the report to one operation. For a
REST endpoint, pass `endpoint.contract()` to this function.

<!-- snippet: inspect-selection -->
```rust
fn conditional_fields(contract: &gqlift::contract::Operation) -> Vec<&'static str> {
    contract.coordinates()
        .filter_map(|(coordinate, conditional)| conditional.then_some(coordinate))
        .collect()
}
```

Call `conditional_fields(&schema::operations::list_people::CONTRACT)`.
Expect `["Person.email"]`. The query calls the field `contact`, but the
coordinate uses the original field name.

For a startup cache that combines permissions from concrete and interface
fields, see [Share the scope rule](document-endpoint-security.md#share-the-scope-rule).
For coordinate formats and return values, see
[Schema metadata and introspection](../reference/schema-metadata.md).
