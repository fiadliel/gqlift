//! Generate the schema's resolver contracts and registered operation API.

fn main() {
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema("schema.graphql")
        .operations("operations.graphql")
        .export_document_manifest("documents.json")
        .contract_operations(["UpdatePerson"])
        .endpoints(endpoints())
        .build()
        .compile_or_exit();
}

fn endpoints() -> Vec<gqlift_build::endpoints::Endpoint> {
    use gqlift_build::endpoints::{Binding, Endpoint, Method};
    vec![
        Endpoint::builder()
            .operation("PeopleDirectory")
            .name("list")
            .method(Method::Get)
            .path("/people")
            .projection("directory")
            .bindings(["first", "after", "search", "status"].map(Binding::query))
            .build(),
        Endpoint::builder()
            .operation("GetPerson")
            .name("by_id")
            .method(Method::Get)
            .path("/people/{id}")
            .projection("person")
            .build(),
        Endpoint::builder()
            .operation("CreatePerson")
            .name("create")
            .method(Method::Post)
            .responses([gqlift_build::endpoints::Response::json(201).location("/people/{id}")])
            .path("/people")
            .projection("createPerson")
            .build(),
        Endpoint::builder()
            .operation("PatchPerson")
            .name("patch")
            .method(Method::Patch)
            .path("/people/{id}")
            .projection("updatePerson")
            .build(),
        Endpoint::builder()
            .operation("RenameAndSetStatus")
            .name("transactional")
            .method(Method::Post)
            .path("/people/{id}/rename-and-set-status")
            .build(),
        Endpoint::builder()
            .operation("RenamePerson")
            .name("rename")
            .method(Method::Post)
            .path("/people/{id}/rename")
            .projection("renamePerson")
            .build(),
    ]
}
