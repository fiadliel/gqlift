//! Generate typed resolvers and directive metadata for the People source.

fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .scalar("FieldSelectionSet", "::gqlift::scalars::String")
        .scalar("FieldSelectionMap", "::gqlift::scalars::String")
        .build()
        .compile_or_exit();
}
