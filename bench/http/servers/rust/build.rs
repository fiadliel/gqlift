//! Generate the schema's resolver contracts and registered operation API.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema("schema.graphql")
        .operations("operations.graphql")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema("users-posts/schema.graphql")
        .operations("users-posts/nested.graphql")
        .output("users_posts_schema.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .schema("rest/schema.graphql")
        .operations("rest/operations.graphql")
        .output("rest_schema.rs")
        .endpoints(if std::env::var_os("CARGO_FEATURE_SERVER").is_some() {
            rest_endpoints()
        } else {
            vec![]
        })
        .build()
        .compile()?;
    Ok(())
}

fn rest_endpoints() -> Vec<gqlift_build::endpoints::Endpoint> {
    use gqlift_build::endpoints::{Binding, Endpoint, Method, Source};
    [
        ("get", Method::Get, Source::Query),
        ("post", Method::Post, Source::Body),
    ]
    .into_iter()
    .map(|(name, method, source)| {
        Endpoint::builder()
            .operation("GetPerson")
            .name(name)
            .method(method)
            .path("/people/{id}")
            .projection("person")
            .bindings(vec![
                Binding::builder()
                    .variable("id")
                    .name("id")
                    .source(Source::Path)
                    .build(),
                Binding::builder()
                    .variable("prefix")
                    .name("prefix")
                    .source(source)
                    .build(),
            ])
            .build()
    })
    .collect()
}
