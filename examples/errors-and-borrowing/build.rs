//! Generate the resolver contracts and registered query for this example.

fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .build()
        .compile_or_exit();
}
