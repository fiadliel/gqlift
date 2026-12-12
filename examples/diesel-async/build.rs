//! Generate registered and interpreted execution with ordinary model bindings.

fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .fields_path("crate::app::schema")
        .operations("operations.graphql")
        .runtime_dispatch(true)
        .authorize_field(true)
        .lookahead("Query.people")
        .build()
        .compile_or_exit();
}
