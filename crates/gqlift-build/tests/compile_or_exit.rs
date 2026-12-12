//! Build-script diagnostics and exit behavior, captured in subprocesses.

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

#[test]
fn compile_in_child() {
    let Some(directory) = std::env::var_os("GQLIFT_BUILD_REPORT_FIXTURE") else {
        return;
    };
    let directory = Path::new(&directory);
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .maybe_operation_snapshot(std::env::var_os("GQLIFT_BUILD_REPORT_SNAPSHOT"))
        .endpoints(std::env::var("GQLIFT_BUILD_REPORT_LOCATION").map_or_else(
            |_| vec![],
            |field| {
                use gqlift_build::endpoints::{Endpoint, Method, Response};
                vec![
                    Endpoint::builder()
                        .operation("AddBook")
                        .name("create")
                        .method(Method::Post)
                        .path("/books")
                        .projection("book")
                        .responses(vec![
                            Response::json(201).location(format!("/books/{{{field}}}")),
                        ])
                        .build(),
                ]
            },
        ))
        .output(directory.join("bindings.rs"))
        .build()
        .compile_or_exit();
    println!("compilation returned successfully");
}

fn command(directory: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "compile_in_child", "--nocapture"])
        .env("GQLIFT_BUILD_REPORT_FIXTURE", directory)
        .current_dir(directory);
    command
}

fn run(directory: &Path) -> Output {
    command(directory).output().unwrap()
}

#[test]
fn location_failures_print_actionable_messages_without_debug_structures() {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("schema.graphql"),
        "type Query { book: Book! } type Mutation { addBook: Book! } type Book { id: ID! isbn: ID! }").unwrap();
    fs::write(
        directory.path().join("operations.graphql"),
        "mutation AddBook { book: addBook { id } }",
    )
    .unwrap();
    let output = command(directory.path())
        .env("GQLIFT_BUILD_REPORT_LOCATION", "isbn")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("Location field \"isbn\" is not selected by AddBook's projection"),
        "{stderr}"
    );
    for debug in [
        "Endpoint {",
        "EndpointError {",
        "Contract {",
        "LocationTemplate {",
    ] {
        assert!(!stderr.contains(debug), "{stderr}");
    }
    assert!(!directory.path().join("bindings.rs").exists());
}

#[test]
fn success_returns_and_generates_bindings() {
    let directory = tempfile::tempdir().unwrap();
    fs::write(
        directory.path().join("schema.graphql"),
        "type Query { hello: String }",
    )
    .unwrap();
    fs::write(
        directory.path().join("operations.graphql"),
        "query Q { hello }",
    )
    .unwrap();

    let output = run(directory.path());
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("compilation returned successfully"));
    assert!(directory.path().join("bindings.rs").exists());
}

#[test]
fn validation_failures_print_plain_reports_and_exit() {
    for (schema, operations, filename) in [
        ("type Query {", "query Q { hello }", "schema.graphql"),
        (
            "type Query { hello: Missing }",
            "query Q { hello }",
            "schema.graphql",
        ),
        (
            "type Query { hello: String }",
            "query Q {",
            "operations.graphql",
        ),
        (
            "type Query { hello: String }",
            "query Q { missing }",
            "operations.graphql",
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("schema.graphql"), schema).unwrap();
        fs::write(directory.path().join("operations.graphql"), operations).unwrap();
        fs::write(directory.path().join("bindings.rs"), "previous output").unwrap();

        let output = run(directory.path());
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(filename), "{stderr}");
        assert!(stderr.contains("Error:"), "{stderr}");
        assert!(!stderr.contains("Validation {"), "{stderr}");
        assert!(!stderr.contains("Diagnostics("), "{stderr}");
        assert!(!stderr.contains("document_validation"), "{stderr}");
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("compilation returned successfully")
        );
        assert_eq!(
            fs::read_to_string(directory.path().join("bindings.rs")).unwrap(),
            "previous output"
        );
    }
}

#[test]
fn misspelled_names_include_correction_hints() {
    for (schema, operations, misspelled, expected) in [
        (
            "type Query { greeting: Strin! }",
            "query Q { greeting }",
            "Strin",
            "String",
        ),
        (
            "type Query { greeting: Strnig! }",
            "query Q { greeting }",
            "Strnig",
            "String",
        ),
        (
            "type Query { greeting: String! }",
            "query Q { greting }",
            "greting",
            "greeting",
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("schema.graphql"), schema).unwrap();
        fs::write(directory.path().join("operations.graphql"), operations).unwrap();
        let output = run(directory.path());
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(misspelled), "{stderr}");
        assert!(
            stderr.contains(&format!("Did you mean `{expected}`?")),
            "{stderr}"
        );
        assert!(!directory.path().join("bindings.rs").exists());
    }
}

#[test]
fn io_failures_print_the_error_chain_and_exit() {
    let directory = tempfile::tempdir().unwrap();
    let output = run(directory.path());
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(directory.path().join("schema.graphql").to_str().unwrap()),
        "{stderr}"
    );
    assert!(stderr.contains("was not found"), "{stderr}");
    assert!(!stderr.contains("file_access"), "{stderr}");
    assert!(stderr.contains("Caused by"), "{stderr}");
    assert!(!stderr.contains("File {"), "{stderr}");
    assert!(!stderr.contains("Io {"), "{stderr}");
    assert!(!directory.path().join("bindings.rs").exists());
}

#[test]
fn operation_snapshot_reports_drift_before_publishing_bindings() {
    let dir = tempfile::tempdir().unwrap();
    let schema = dir.path().join("schema.graphql");
    let bindings = dir.path().join("bindings.rs");
    fs::write(
        &schema,
        "type Query { lead: Person! } type Person { id: ID! }",
    )
    .unwrap();
    fs::write(
        dir.path().join("operations.graphql"),
        "query Read { lead { id } }",
    )
    .unwrap();
    let checked = || {
        let mut cmd = command(dir.path());
        cmd.env("GQLIFT_BUILD_REPORT_SNAPSHOT", "operations.snapshot")
            .env_remove("GQLIFT_UPDATE_SNAPSHOTS");
        cmd
    };
    assert!(run(dir.path()).status.success());
    let original = fs::read(&bindings).unwrap();
    assert!(
        checked()
            .env("GQLIFT_UPDATE_SNAPSHOTS", "1")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read(&bindings).unwrap(), original);
    let output = checked().output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("cargo:rerun-if-changed=operations.snapshot"));
    assert!(stdout.contains("cargo:rerun-if-env-changed=GQLIFT_UPDATE_SNAPSHOTS"));

    fs::write(
        schema,
        "type Query { lead: [Person!]! } type Person { id: ID! }",
    )
    .unwrap();
    let output = checked().output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("- query Read data.lead: Person!"),
        "{stderr}"
    );
    assert!(
        stderr.contains("+ query Read data.lead: [Person!]!"),
        "{stderr}"
    );
    assert!(!stderr.contains("data.lead.id"));
    assert_eq!(fs::read(bindings).unwrap(), original);
}
