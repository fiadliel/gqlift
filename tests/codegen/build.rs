//! Generates resolver contracts and registered query wiring for generated-code integration tests.

use std::fmt::Write;

#[path = "build/contracts.rs"]
mod contracts;
#[path = "build/execution.rs"]
mod execution;
#[path = "build/probes.rs"]
mod probes;
#[path = "build/schema.rs"]
mod schema;
#[path = "smith/generator.rs"]
mod smith_generator;

fn smith() -> Result<(), Box<dyn std::error::Error>> {
    use apollo_compiler::{ExecutableDocument, Name};
    use proptest::{
        strategy::{Strategy, ValueTree},
        test_runner::{Config, RngAlgorithm, TestCaseError, TestRng, TestRunner},
    };

    // Explicit RNG bytes keep the compiled corpus independent of runtime
    // PROPTEST_* settings. The input and field bounds cap Rust compilation work.
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[1; 32]);
    let mut runner = TestRunner::new_with_rng(Config::default(), rng);
    let strategy = smith_generator::operations();
    let mut operations = String::from(smith_generator::CASES);
    let mut count = 0;
    for _ in 0..1024 {
        let generated = strategy
            .new_tree(&mut runner)
            .map_err(|error| std::io::Error::other(error.to_string()))?
            .current();
        let text = match generated {
            Ok(text) => text,
            Err(TestCaseError::Reject(_)) => continue,
            Err(error) => return Err(std::io::Error::other(error.to_string()).into()),
        };
        if text.len() > 4096 {
            continue;
        }
        let document = ExecutableDocument::parse_and_validate(
            &smith_generator::APOLLO,
            &text,
            "smith-generated.graphql",
        )
        .map_err(|error| std::io::Error::other(error.to_string()))?;
        let operation = document
            .operations
            .get(None)
            .map_err(|error| std::io::Error::other(error.message().to_string()))?;
        if operation.root_fields(&document).count() > 32
            || operation.all_fields(&document).count() > 64
        {
            continue;
        }
        let name = Name::new(&format!("Smith{count}"))?;
        let registered = smith_generator::registered_document(&text, &name)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        writeln!(operations, "{registered}")?;
        count += 1;
        if count == smith_generator::REGISTERED_CASES {
            break;
        }
    }
    if count != smith_generator::REGISTERED_CASES {
        return Err(std::io::Error::other(format!(
            "Smith generated only {count} registered operations within 1024 attempts"
        ))
        .into());
    }
    let path = std::path::PathBuf::from(std::env::var("OUT_DIR")?).join("smith-operations.graphql");
    gqlift_build::write_if_changed(&path, operations)?;
    gqlift_build::Compiler::builder()
        .schema("smith.graphql")
        .operations(path)
        .runtime_dispatch(true)
        .output("smith.rs")
        .build()
        .compile()?;
    Ok(())
}

fn generate(
    output: &str,
    schema: &str,
    operations: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    gqlift_build::write_if_changed(
        std::path::PathBuf::from(std::env::var("OUT_DIR")?).join(output),
        gqlift_build::generate(schema, operations)?,
    )?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    schema::enum_mappings()?;
    smith()?;
    execution::dynamic_allocations()?;
    execution::destinations()?;
    execution::on_error()?;
    contracts::operation_contracts()?;
    execution::execution_limits()?;
    schema::names()?;
    execution::telemetry()?;
    execution::subscriptions()?;
    schema::introspection()?;
    schema::query_root()?;
    gqlift_build::Compiler::builder()
        .schema("semantic-non-null.graphql")
        .operations("semantic-non-null-operations.graphql")
        .scalar("Tag", "crate::Tag")
        .runtime_dispatch(true)
        .authorize_field(true)
        .operation_contracts(true)
        .output("semantic-non-null.rs")
        .build()
        .compile()?;
    schema::schema_directives()?;
    // Runtime-enabled fixtures differ only in their source files and scalar bindings.
    for (schema, operations, scalars) in [
        ("schema", "operations", &[] as &[(&str, &str)]),
        ("objects", "object-operations", &[]),
        ("inputs", "input-operations", &[]),
        ("json-requests", "json-request-operations", &[]),
        (
            "transport-inputs",
            "transport-input-operations",
            &[("JSON", "::gqlift::scalars::serde_json::Json")],
        ),
        ("abstracts", "abstract-operations", &[]),
        ("empty-abstracts", "empty-abstract-operations", &[]),
        ("mutations", "mutation-operations", &[]),
        ("input-objects", "input-object-operations", &[]),
        ("directives", "directive-operations", &[]),
        (
            "operation-directives",
            "operation-directive-operations",
            &[
                ("Positive", "::gqlift::scalars::NonZeroU32"),
                ("Label", "crate::Label"),
            ],
        ),
        ("resolver-contracts", "resolver-contract-operations", &[]),
        ("owning-projections", "owning-projection-operations", &[]),
        (
            "non-eq-scalars",
            "non-eq-scalar-operations",
            &[("Opaque", "crate::Opaque")],
        ),
        (
            "one-of",
            "one-of-operations",
            &[("Positive", "::gqlift::scalars::NonZeroU32")],
        ),
        (
            "custom-scalars",
            "custom-scalar-operations",
            &[
                ("PositiveU32", "::gqlift::scalars::NonZeroU32"),
                ("Percentage", "::gqlift::scalars::BoundedU32<0, 100>"),
                ("SignedRange", "::gqlift::scalars::BoundedI32<-5, 5>"),
                ("Huge", "::gqlift::scalars::BoundedU64<0, { u64::MAX }>"),
                ("Label", "crate::Label"),
                ("Unchecked", "crate::RejectNegative"),
                ("Unused", "crate::Label"),
                ("JSONObject", "crate::JsonObject"),
                ("Coordinates", "crate::Coordinates"),
            ],
        ),
    ] {
        let mut compiler = gqlift_build::Compiler::builder()
            .runtime_dispatch(true)
            .operation_contracts(matches!(
                schema,
                "operation-directives" | "transport-inputs"
            ))
            .operation_directives(schema == "operation-directives")
            .schema(format!("{schema}.graphql"))
            .operations(format!("{operations}.graphql"))
            .output(format!("{schema}.rs"));
        for &(name, codec) in scalars {
            compiler = compiler.scalar(name, codec);
        }
        compiler.build().compile()?;
    }
    execution::guards()?;
    execution::lookahead()?;
    schema::field_helpers()?;
    schema::native_inputs()?;
    probes::generate_all()
}
