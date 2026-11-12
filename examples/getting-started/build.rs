//! Compile the SDL and registered operation whenever either GraphQL file changes.

fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .build()
        .compile_or_exit();
}
