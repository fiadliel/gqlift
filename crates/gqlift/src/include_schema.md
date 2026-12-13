
The default filename is `schema.rs`. For multiple schemas, give each compiler
a distinct output filename and include each in its own module:

```rust
mod schema {
    gqlift::include_schema!();
}
mod projects {
    gqlift::include_schema!("projects.rs");
}
```
