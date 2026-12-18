//! Schema names, field helpers, introspection, and input mappings.

use super::generate;

pub(super) fn field_helpers() -> Result<(), Box<dyn std::error::Error>> {
    generate(
        "field-evolution.rs",
        "type Query { person: Person! }
         type Person { lookup(prefix: String!): String child: Person children: [Person!]! badge: Badge! }
         type Badge { rank: Int! }",
        "",
    )?;
    generate(
        "field-helpers.rs",
        r"enum Status { ACTIVE ARCHIVED }
        type Query { person: Person! }
        type Person {
            id: ID! displayName: String! coercedName: String! note: String
            age: Int active: Boolean! rating: Float! type: String!
            labels: [String]
            matrix: [[Int]] statuses: [Status!]! child: Child children: [Child!]!
            badge: Badge!
            lookup(prefix: String!): String
        }
        type Child { id: ID! }
        type Badge { rank: Int! }",
        "query Fields { person { id displayName coercedName note age active rating type labels matrix statuses child { id } children { id } badge { rank } } }",
    )?;
    Ok(())
}

pub(super) fn names() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_build::Compiler::builder()
        .schema("names.graphql")
        .operations("name-operations.graphql")
        .runtime_dispatch(true)
        .scalar("_1Scalar", "::gqlift::scalars::NonZeroU32")
        .output("names.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .schema("runtime-only.graphql")
        .runtime_dispatch(true)
        .output("runtime-only.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .schema("names.graphql")
        .operations("subscription-only-name-operations.graphql")
        .scalar("_1Scalar", "::gqlift::scalars::NonZeroU32")
        .output("names-subscription-only.rs")
        .build()
        .compile()?;
    Ok(())
}

pub(super) fn introspection() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .introspection_visibility(true)
        .authorize_field(true)
        .schema("introspection-visibility.graphql")
        .operations("introspection-visibility-operations.graphql")
        .output("introspection-visibility.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .introspection(false)
        .split_files(false) // The test checks the entry file for introspection metadata.
        .schema("introspection.graphql")
        .operations("introspection-disabled-operations.graphql")
        .output("introspection-disabled.rs")
        .build()
        .compile()?;
    for (file, runtime_dispatch) in [
        ("introspection.rs", true),
        ("introspection-registered.rs", false),
    ] {
        gqlift_build::Compiler::builder()
            .runtime_dispatch(runtime_dispatch)
            .schema("introspection.graphql")
            .operations("introspection-operations.graphql")
            .output(file)
            .build()
            .compile()?;
    }
    Ok(())
}

pub(super) fn query_root() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let combined = out.join("query-root-all-operations.graphql");
    let registered = out.join("query-root-registered-operations.graphql");
    let common = include_str!("../query-root-operations.graphql");
    let introspection = include_str!("../query-root-introspection-operations.graphql");
    gqlift_build::write_if_changed(
        &combined,
        format!(
            "{common}\n{}\n{introspection}",
            include_str!("../query-root-task-operations.graphql")
        ),
    )?;
    gqlift_build::write_if_changed(&registered, format!("{common}\n{introspection}"))?;
    for (file, runtime_dispatch, introspection, operations) in [
        ("query-root.rs", true, true, combined.as_path()),
        (
            "query-root-disabled.rs",
            true,
            false,
            std::path::Path::new("query-root-operations.graphql"),
        ),
        (
            "query-root-registered.rs",
            false,
            true,
            registered.as_path(),
        ),
    ] {
        gqlift_build::Compiler::builder()
            .schema("query-root.graphql")
            .operations(operations)
            .runtime_dispatch(runtime_dispatch)
            .introspection(introspection)
            .output(file)
            .build()
            .compile()?;
    }
    Ok(())
}

pub(super) fn enum_mappings() -> Result<(), gqlift_build::Error> {
    gqlift_build::Compiler::builder()
        .schema("enums.graphql")
        .operations("enum-operations.graphql")
        .output("enums.rs")
        .runtime_dispatch(true)
        .enum_mapping("Ordering", "::std::cmp::Ordering")
        .enum_mapping(
            "Status",
            gqlift_build::EnumMapping::new("crate::DomainStatus").variant("archived", "Retired"),
        )
        .build()
        .compile()
}

pub(super) fn schema_directives() -> Result<(), Box<dyn std::error::Error>> {
    for (schema, output) in [
        ("schema-directives.graphql", "schema-directives.rs"),
        (
            "schema-directives-invalid.graphql",
            "schema-directives-invalid.rs",
        ),
    ] {
        let compiler = gqlift_build::Compiler::builder()
            .schema(schema)
            .runtime_dispatch(true)
            .scalar("Label", "crate::Label")
            .scalar("Positive", "::gqlift::scalars::NonZeroU32")
            .output(output);
        if schema == "schema-directives.graphql" {
            compiler
                .operations("schema-directive-operations.graphql")
                .build()
                .compile()?;
        } else {
            compiler.build().compile()?;
        }
    }
    Ok(())
}

pub(super) fn native_inputs() -> Result<(), Box<dyn std::error::Error>> {
    generate(
        "native-compile.rs",
        "enum Status { ACTIVE ARCHIVED } input Edit { id: ID! note: String status: Status count: Int! = 2 } type Query { echo(input: Edit!): String! }",
        "query Read($input: Edit!) { echo(input: $input) }",
    )?;
    Ok(())
}
