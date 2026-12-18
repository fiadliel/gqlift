//! Compile probes for schema sharding, arguments, depth, and tuple width.

use std::fmt::Write;

use super::generate;

fn resolver_groups() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let base = out.join("groups-base.graphql");
    let people = out.join("groups-people.graphql");
    let projects = out.join("groups-projects.graphql");
    let ops = out.join("groups-operations.graphql");
    gqlift_build::write_if_changed(&base, "type Query type Mutation { reset: Boolean! }")?;
    gqlift_build::write_if_changed(
        &people,
        "extend type Query { people: Int! } type Subscription { updates: Int! }",
    )?;
    gqlift_build::write_if_changed(
        &projects,
        "extend type Query { projects: Int! } extend type Mutation { archive: Boolean! }",
    )?;
    gqlift_build::write_if_changed(
        &ops,
        "query CountPeople { count: people } mutation Archive { archive } subscription Updates { updates }",
    )?;
    let compiler = || {
        gqlift_build::Compiler::builder()
            .schema(&base)
            .schema_group("People", &people)
            .schema_group("Projects", &projects)
    };
    compiler().output("groups-core.rs").build().compile()?;
    compiler()
        .output("groups-shard.rs")
        .schema_module("super::core_schema")
        .operations(&ops)
        .runtime_dispatch(true)
        .build()
        .compile()?;
    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "Compiles the core schema and sharded fixtures together."
)]
fn sharded_schema() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let schema_path = out.join("sharded-schema.graphql");
    let roots_path = out.join("sharded-roots.graphql");
    let ops_path = out.join("sharded-ops.graphql");
    let fragments_path = out.join("sharded-fragments.graphql");
    let sdl = r#"
        directive @tag(label: String!) on OBJECT | FIELD_DEFINITION
        scalar Score
        enum Role { ADMIN MEMBER }
        input Filter { min: Score, role: Role = MEMBER }
        input Choice @oneOf { byId: ID, byRole: Role }
        interface Node { id: ID! }
        union SearchResult = Item | Note
        type Item implements Node @tag(label: "item") {
            id: ID!
            title: String!
            score: Score! @tag(label: "score")
        }
        type Note implements Node {
            id: ID!
            body: String!
        }
    "#;
    let roots = r"
        type Query {
            filterSupplied(filter: Filter): Boolean!
            items(filter: Filter): [Item!]!
            pick(choice: Choice!): SearchResult!
        }
        type Mutation {
            rename(id: ID!, title: String!): Item!
        }
        type Subscription {
            ticks(min: Score): Int!
        }
    ";
    let ops = r#"
        query ListItems($filter: Filter) {
            items(filter: $filter) { ...ItemFields __typename }
        }
        query PickResult($choice: Choice!) {
            pick(choice: $choice) {
                __typename
                ...ItemFields
                ... on Note { id body }
            }
        }
        query InspectItem {
            __type(name: "Item") { name }
        }
        mutation RenameItem($id: ID!, $title: String!) {
            rename(id: $id, title: $title) { id title }
        }
        subscription WatchTicks($min: Score) {
            ticks(min: $min)
        }
    "#;
    gqlift_build::write_if_changed(&schema_path, sdl)?;
    gqlift_build::write_if_changed(&roots_path, roots)?;
    gqlift_build::write_if_changed(&ops_path, ops)?;
    gqlift_build::write_if_changed(
        &fragments_path,
        "fragment ItemFields on Item { id title score }",
    )?;
    let schemas = [&schema_path, &roots_path];

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .output("sharded-core.rs")
        .authorize_field(true)
        .lookahead("Query.items")
        .scalar("Score", "::gqlift::scalars::BoundedU32<0, 100>")
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .output("sharded-local-fields.rs")
        .fields_path("crate::local_fields")
        .schema_module("super::core_schema")
        .authorize_field(true)
        .lookahead("Query.items")
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .output("sharded-cross-crate-fields.rs")
        .schema_module("::schema_core::schema")
        .authorize_field(true)
        .lookahead("Query.items")
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .operation_files([&ops_path, &fragments_path])
        .output("sharded-shard-a.rs")
        .schema_module("super::core_schema")
        .authorize_field(true)
        .lookahead("Query.items")
        .operation_contracts(true)
        .split_files(true)
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .operation_files([&ops_path, &fragments_path])
        .output("sharded-cross-crate-shard.rs")
        .schema_module("::schema_core::schema")
        .authorize_field(true)
        .lookahead("Query.items")
        .operation_contracts(true)
        .split_files(true)
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .output("sharded-dynamic.rs")
        .schema_module("super::core_schema")
        .runtime_dispatch(true)
        .authorize_field(true)
        .lookahead("Query.items")
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .output("sharded-cross-crate-dynamic.rs")
        .schema_module("::schema_core::schema")
        .runtime_dispatch(true)
        .authorize_field(true)
        .lookahead("Query.items")
        .build()
        .compile()?;

    gqlift_build::Compiler::builder()
        .schemas(schemas)
        .operation_files([&ops_path, &fragments_path])
        .output("sharded-cross-crate-mismatch.rs")
        .schema_module("::schema_core::schema")
        .authorize_field(false)
        .lookahead("Query.items")
        .build()
        .compile()?;

    Ok(())
}

pub(super) fn generate_all() -> Result<(), Box<dyn std::error::Error>> {
    sharded_schema()?;
    resolver_groups()?;
    tuple_probe()?;
    argument_probe()?;
    #[cfg(feature = "depth-tests")]
    depth_probe()?;
    Ok(())
}

#[cfg(feature = "depth-tests")]
fn depth_probe() -> Result<(), Box<dyn std::error::Error>> {
    let mut operations = String::new();
    for (kind, prefix, counts) in [
        ("query", "Depth", &[1, 50, 128][..]),
        ("mutation", "MutationDepth", &[128][..]),
    ] {
        for &count in counts {
            write!(operations, "{kind} {prefix}{count} {{ root {{ ")?;
            for index in 0..count {
                operations.push_str("value ");
                if index + 1 < count {
                    operations.push_str("next { ");
                }
            }
            for _ in 0..=count {
                operations.push_str("} ");
            }
            operations.push('\n');
        }
    }
    for (name, field) in [("AbstractWidth", "link"), ("ListWidth", "roots")] {
        write!(operations, "query {name} {{ {field} {{ ")?;
        for index in 0..40 {
            write!(operations, "field{index}: value ")?;
        }
        operations.push_str(if name == "AbstractWidth" {
            "... on Node { next { value } } } }\n"
        } else {
            "next { value } } }\n"
        });
    }
    let schema = "interface Link { value: Int! } type Query { root: Node! link: Link! roots: [Node!]! } type Mutation { root: Node! } type Node implements Link { value: Int! next: Node! }";
    generate("depth-probe.rs", schema, &operations)?;
    let output = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let schema_path = output.join("interpreted-depth-schema.graphql");
    let operations_path = output.join("interpreted-depth-operations.graphql");
    gqlift_build::write_if_changed(&schema_path, schema)?;
    gqlift_build::write_if_changed(
        &operations_path,
        "query UnusedDepthFixture { root { value } }",
    )?;
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .introspection(false)
        .schema(schema_path)
        .operations(operations_path)
        .output(output.join("interpreted-depth-probe.rs"))
        .build()
        .compile()?;
    Ok(())
}

fn argument_probe() -> Result<(), Box<dyn std::error::Error>> {
    let mut operations = String::new();
    for count in [1, 50, 100] {
        writeln!(
            operations,
            "query Fields{count}($text: String! = \"value\") {{"
        )?;
        for field in 0..count {
            if field == 0 {
                writeln!(operations, "field{field}: value(text: $text)")?;
            } else {
                writeln!(operations, "field{field}: value(text: \"value{field}\")")?;
            }
        }
        operations.push_str("}\n");
    }
    operations.push_str("query Objects($include: Boolean! = true) {\n");
    for field in 0..40 {
        writeln!(
            operations,
            "object{field}: person @include(if: $include) {{ value(text: \"value{field}\") }}"
        )?;
        writeln!(
            operations,
            "scalar{field}: value(text: \"scalar{field}\") @include(if: $include)"
        )?;
    }
    operations.push_str("}\n");
    operations.push_str(
        "query ParentFields($include: Boolean! = true) { person @include(if: $include) {\n",
    );
    for field in 0..40 {
        writeln!(operations, "field{field}: value(text: \"value{field}\")")?;
    }
    operations.push_str("} }\n");
    for (name, shifted) in [("SharedNested", false), ("ShiftedSharedNested", true)] {
        writeln!(
            operations,
            "query {name}($even: Boolean!, $odd: Boolean!, $text: String! = \"value0\") {{"
        )?;
        if shifted {
            operations.push_str("prefix: value(text: \"prefix\")\n");
        }
        operations.push_str("person {\n");
        for index in 0..40 {
            let argument = if index == 0 {
                "$text".to_owned()
            } else {
                format!("\"value{index}\"")
            };
            let condition = if index % 2 == 0 { "even" } else { "odd" };
            writeln!(
                operations,
                "field{index}: argument(text: {argument}) @include(if: ${condition})"
            )?;
        }
        operations.push_str("} }\n");
    }
    generate(
        "argument-probe.rs",
        "type Query { value(text: String!): String! person: Person! } type Person { value(text: String!): String! argument(text: String!): String! }",
        &operations,
    )?;
    generate(
        "parent-construction.rs",
        "type Query { person: Person! } type Person { value: String! }",
        "query SiblingConstruction { person { first: value second: value } }",
    )?;
    let mut operations = String::from(
        "query Ordinary { person { value } node { ... on Person { value } ... on Other { value } } people { value } } query Flat { person {",
    );
    for field in 0..40 {
        write!(operations, " field{field}: value")?;
    }
    operations
        .push_str(" } node { ... on Person { value } ... on Other { value } } people { value } }");
    generate(
        "parent-cardinality.rs",
        "type Query { person: Person node: Node people: [Person!]! } union Node = Person | Other type Person { value: String! } type Other { value: String! }",
        &operations,
    )?;
    Ok(())
}

fn tuple_probe() -> Result<(), Box<dyn std::error::Error>> {
    let mut operations = String::new();
    for (kind, prefix) in [("query", "Fields"), ("mutation", "MutationFields")] {
        for count in [1, 50, 100] {
            writeln!(operations, "{kind} {prefix}{count} {{")?;
            for field in 0..count {
                writeln!(operations, "field{field}: value")?;
            }
            operations.push_str("}\n");
        }
    }
    for count in [1, 50, 100] {
        writeln!(
            operations,
            "query ConditionalFields{count}($flag: Boolean!) {{"
        )?;
        for field in 0..count {
            let condition = if field == 0 {
                " @include(if: $flag)"
            } else {
                ""
            };
            writeln!(operations, "field{field}: value{condition}")?;
        }
        operations.push_str("}\n");
    }
    generate(
        "tuple-probe.rs",
        "type Query { value: String! } type Mutation { value: String! }",
        &operations,
    )?;
    Ok(())
}
