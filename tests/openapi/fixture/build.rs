//! Compile the external conformance fixture through the public compiler API.
fn main() -> Result<(), gqlift_build::Error> {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .operation_contracts(true)
        .scalar("Score", "gqlift::scalars::BoundedU32<0, 100>")
        .scalar("UUID", "gqlift::scalars::uuid::Uuid")
        .scalar("NonNilUUID", "gqlift::scalars::uuid::NonNilUuid")
        .scalar("Date", "gqlift::scalars::jiff::Date")
        .scalar("LocalTime", "gqlift::scalars::jiff::LocalTime")
        .scalar("LocalDateTime", "gqlift::scalars::jiff::LocalDateTime")
        .scalar("Timestamp", "gqlift::scalars::jiff::Timestamp")
        .scalar("Span", "gqlift::scalars::jiff::Span")
        .scalar(
            "Label",
            "gqlift::scalars::regexp::RegularExpression<crate::scalar_samples::Label>",
        )
        .build()
        .compile()
}
