//! Generate ordinary resolver contracts from the connection SDL.

fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .build()
        .compile_or_exit();
}
