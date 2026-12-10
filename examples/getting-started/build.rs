//! Generate resolver contracts and runtime dispatch from the GraphQL schema.

fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .build()
        .compile_or_exit();
}
