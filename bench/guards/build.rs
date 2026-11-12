fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .runtime_dispatch(true)
        .introspection(false)
        .authorize_field(cfg!(feature = "guard"))
        .build()
        .compile()
        .unwrap();
}
