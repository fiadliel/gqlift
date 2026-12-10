//! CLI output and error reports as readers see them.

use std::process::Command;

#[test]
fn greeting_cli_reports_context_and_causes() {
    let executable = env!("CARGO_BIN_EXE_gqlift-example-getting-started");
    for (variables, context, cause) in [
        (
            "",
            "Could not parse variables as JSON",
            "EOF while parsing a value",
        ),
        (
            r#"{"name":42}"#,
            "Could not run query",
            "Variable $name of type String! has an invalid value.",
        ),
        (
            r#"{"name":null}"#,
            "Could not run query",
            "Variable $name of type String! must not be null.",
        ),
    ] {
        let output = Command::new(executable).arg(variables).output().unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(context), "{stderr}");
        assert!(stderr.contains("Caused by"), "{stderr}");
        assert!(stderr.contains(cause), "{stderr}");
        assert!(!stderr.contains("input_type"), "{stderr}");
        assert!(
            !stderr.contains("A non-null input cannot accept null."),
            "{stderr}"
        );
    }
    let output = Command::new(executable)
        .arg(r#"{"name":"Ada"}"#)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stderr, b"");
    assert_eq!(
        output.stdout,
        b"{\"data\":{\"greeting\":\"Hello, Ada!\"}}\n"
    );
    let output = Command::new(executable).output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stderr, b"");
    assert_eq!(
        output.stdout,
        b"{\"data\":{\"greeting\":\"Hello, World!\"}}\n"
    );
}
