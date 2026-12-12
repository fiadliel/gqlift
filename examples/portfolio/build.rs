//! Compose domain schemas and register the operations shipped with this app.

fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operation_snapshot("operations.snapshot")
        .fields_path("crate::schema")
        .schema_group("People", "src/people/schema.graphql")
        .schema_group("Teams", "src/teams/schema.graphql")
        .schema_group("Projects", "src/projects/schema.graphql")
        .operation_files([
            "src/people/operations.graphql",
            "src/teams/operations.graphql",
            "src/projects/operations.graphql",
        ])
        .build()
        .compile_or_exit();
}
