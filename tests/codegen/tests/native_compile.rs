//! Check native input guarantees against the actual generated API with Cargo.

use std::{
    fs,
    path::{Path, PathBuf},
};

#[path = "support/resolver_api.rs"]
mod resolver_api;

#[path = "support/cargo.rs"]
mod cargo;

fn compile(source: &Path) -> cargo::Check {
    let name = source.file_stem().unwrap().to_str().unwrap();
    let manifest = cargo::package(&cargo::directory("native_compile", name), name, source, &[]);
    cargo::check(&manifest)
}

#[allow(
    clippy::unnecessary_debug_formatting,
    reason = "The include path must be a Rust string literal with quotes and escapes."
)]
fn write_case(out: &Path, name: &str, body: &str) -> PathBuf {
    let source = out.join(format!("{name}.rs"));
    fs::write(&source, format!(
        "#![allow(dead_code, unused_imports)]\nuse gqlift::input::Input;\nmod schema {{ include!({:?}); }}\nfn main() {{ {body} }}\n",
        Path::new(env!("OUT_DIR")).join("native-compile.rs"),
    )).unwrap();
    source
}

fn assert_compiles(source: &Path) {
    let output = compile(source);
    assert!(
        output.status.success(),
        "valid API did not compile: {}",
        output.diagnostics
    );
}

#[test]
fn ordinary_resolver_errors_point_to_result_adapters() {
    let directory = tempfile::tempdir().unwrap();
    let resolver = |adapter: &str| {
        format!(
            r"
        struct Api;
        impl schema::Schema for Api {{ type Request = (); type Loaders = (); }}
        impl schema::objects::query::Resolvers for Api {{
            async fn resolve_echo<'a>(&'a self, cx: schema::objects::query::context::Echo<'a, Self>)
                -> gqlift::Result<std::borrow::Cow<'a, str>>
            {{
                let count = cx.args.input.id.parse::<u32>(){adapter}?;
                Ok(count.to_string().into())
            }}
        }}
    "
        )
    };
    let source = write_case(directory.path(), "unmapped_resolver_parse", &resolver(""));
    let output = compile(&source);
    assert!(!output.status.success());
    assert_eq!(output.errors.len(), 1, "{}", output.diagnostics);
    assert_eq!(output.errors[0]["code"]["code"], "E0277");
    let headline = output.errors[0]["message"].as_str().unwrap();
    assert!(headline.contains("ResolverErrorConversion"), "{headline}");
    assert!(
        !headline.contains("__ResolverErrorConversion"),
        "{headline}"
    );
    let labels: Vec<_> = output.errors[0]["spans"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|span| span["label"].as_str())
        .collect();
    assert!(
        labels
            .iter()
            .any(|label| label.contains("import `gqlift::ResolverResultExt`")
                && label.contains(".resolver_err(message, code)?")
                && label.contains(".internal()?")),
        "{}",
        output.diagnostics
    );
    assert!(
        !output.diagnostics.contains("Arc<gqlift::error::Failure>"),
        "{}",
        output.diagnostics
    );
    assert!(
        !output.diagnostics.contains("InvalidVaryField"),
        "{}",
        output.diagnostics
    );
    for (name, adapter) in [
        (
            "mapped_resolver_parse",
            r#".resolver_err("Invalid count.", "invalid_count")"#,
        ),
        ("internal_resolver_parse", ".internal()"),
    ] {
        let body = format!("use gqlift::ResolverResultExt; {}", resolver(adapter));
        assert_compiles(&write_case(directory.path(), name, &body));
    }
}

#[test]
fn resolver_errors_accept_application_conversions_and_error_sources() {
    let directory = tempfile::tempdir().unwrap();
    let source = write_case(
        directory.path(),
        "application_resolver_conversion",
        r#"
        #[derive(Debug)]
        struct Backend;
        impl std::fmt::Display for Backend {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("private backend cause") }
        }
        impl std::error::Error for Backend {}
        impl From<Backend> for gqlift::ResolverError {
            fn from(error: Backend) -> Self {
                Self::builder().message("Profile unavailable.").code("unavailable").source(error).build()
            }
        }
        fn propagate() -> gqlift::Result<()> { Err::<(), _>(Backend)?; Ok(()) }
        fn vary(policy: &gqlift::ResponsePolicy) -> gqlift::Result<()> { policy.vary("Accept")?; Ok(()) }
        let error = propagate().unwrap_err();
        let _: Box<dyn std::error::Error + Send + Sync> = Box::new(error);
    "#,
    );
    assert_compiles(&source);
}

#[test]
fn missing_schema_implementation_explains_request_and_loaders() {
    let directory = tempfile::tempdir().unwrap();
    let resolver = r#"
        struct Api;
        impl schema::objects::query::Resolvers for Api {
            async fn resolve_echo<'a>(
                &'a self,
                _: schema::objects::query::context::Echo<'a, Self>,
            ) -> gqlift::Result<std::borrow::Cow<'a, str>> {
                Ok("hello".into())
            }
        }
    "#;
    let source = write_case(directory.path(), "missing_api_schema", resolver);
    let output = compile(&source);
    assert!(!output.status.success());
    assert!(!output.errors.is_empty(), "{}", output.diagnostics);
    for error in &output.errors {
        assert_eq!(error["code"]["code"], "E0277", "{}", output.diagnostics);
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("must implement the generated `Schema` trait"),
            "{}",
            output.diagnostics,
        );
    }
    for hint in [
        "missing `Schema` implementation",
        "for `Api`",
        "set associated types: `Request`, `Loaders`",
        "Use `()` for `Request` or `Loaders` when unused",
    ] {
        assert!(output.diagnostics.contains(hint), "{}", output.diagnostics);
    }
    let valid = write_case(
        directory.path(),
        "with_api_schema",
        &format!(
            "{resolver} impl schema::Schema for Api {{ type Request = (); type Loaders = (); }}"
        ),
    );
    assert_compiles(&valid);
}

#[test]
#[allow(
    clippy::unnecessary_debug_formatting,
    reason = "Include paths are Rust string literals."
)]
fn missing_models_implementation_lists_model_types() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("missing_model_schema.rs");
    fs::write(&source, format!(
        "#![allow(dead_code)]\nmod schema {{ include!({:?}); }}\nstruct Api;\nimpl schema::Schema for Api {{ type Request = (); type Loaders = (); }}\nfn require_schema<T: schema::Schema>() {{}}\nfn main() {{ require_schema::<Api>(); }}\n",
        Path::new(env!("OUT_DIR")).join("field-helpers.rs"),
    )).unwrap();
    let output = compile(&source);
    assert!(!output.status.success());
    assert!(
        output
            .diagnostics
            .contains("set associated types: `Badge`, `Child`, `Person`"),
        "{}",
        output.diagnostics,
    );
}

#[test]
fn missing_runtime_dispatch_points_to_the_build_setting() {
    let directory = tempfile::tempdir().unwrap();
    let unused = write_case(directory.path(), "unused_runtime_dispatch", "");
    let output = compile(&unused);
    assert!(output.status.success(), "{}", output.diagnostics);
    assert!(
        !output.diagnostics.contains("deprecated"),
        "{}",
        output.diagnostics
    );

    for (name, body) in [
        (
            "missing_dispatch_import",
            "use schema::dynamic; let _: &gqlift::dynamic::Metadata = &dynamic::METADATA;",
        ),
        (
            "missing_dispatch_nested_import",
            "use schema::dynamic::METADATA; let _: &gqlift::dynamic::Metadata = &METADATA;",
        ),
        (
            "missing_dispatch_qualified_call",
            "let _ = schema::dynamic::run(&(), &(), &(), &());",
        ),
    ] {
        let source = write_case(directory.path(), name, body);
        let output = compile(&source);
        assert!(!output.status.success(), "{name} compiled unexpectedly");
        for hint in [
            "Runtime dispatch was not generated",
            ".runtime_dispatch(true)",
            "build.rs",
        ] {
            assert!(
                output.diagnostics.contains(hint),
                "{name}: {}",
                output.diagnostics
            );
        }
    }
}

#[test]
fn native_builders_require_fields_without_defaults_at_compile_time() {
    let directory = tempfile::tempdir().unwrap();
    let valid = write_case(
        directory.path(),
        "valid",
        r#"
        let edit = schema::inputs::Edit::builder().id("1").note("x")
            .status(schema::enums::Status::Archived).count(3).build();
        let _ = schema::inputs::Edit::builder().id("1").note(Input::Null).build();
        let _ = schema::inputs::Edit::builder().id("1").note(Input::Missing).build();
        let _ = schema::inputs::Edit::builder().id("1").note(String::from("owned")).build();
        let _ = schema::inputs::Edit::builder().id("1").note(std::borrow::Cow::Borrowed("cow")).build();
        let _ = schema::operations::read::Variables::builder().input(edit).build();
    "#,
    );
    assert_compiles(&valid);
    let cases = [
        (
            "missing_input_field",
            "let _ = schema::inputs::Edit::builder().build();",
            "E0277",
        ),
        (
            "missing_variable",
            "let _ = schema::operations::read::Variables::builder().build();",
            "E0277",
        ),
        (
            "null_required_field",
            "let _ = schema::inputs::Edit::builder().id(Input::Null).build();",
            "E0277",
        ),
        (
            "null_required_variable",
            "let _ = schema::operations::read::Variables { input: Input::Null };",
            "E0308",
        ),
        (
            "default_required_field",
            "let _ = schema::inputs::Edit::default();",
            "E0599",
        ),
        (
            "default_required_variable",
            "let _ = schema::operations::read::Variables::default();",
            "E0599",
        ),
    ];
    for (name, body, expected_error) in cases {
        let source = write_case(directory.path(), name, body);
        let output = compile(&source);
        let diagnostics = &output.diagnostics;
        assert!(!output.status.success(), "{name} compiled unexpectedly");
        let codes = output
            .errors
            .iter()
            .filter_map(|message| message["code"]["code"].as_str())
            .collect::<Vec<_>>();
        assert!(
            !codes.is_empty() && codes.iter().all(|code| *code == expected_error),
            "{name}: {diagnostics}"
        );
        if name == "missing_variable" {
            assert!(
                diagnostics.contains("was not set, but this method requires it to be set"),
                "{diagnostics}"
            );
        }
    }
}

// The fixture is compiled as lib.rs. A generated-code span with a secondary
// expansion note at the macro call would send editors to the wrong file.
fn assert_field_span(error: &serde_json::Value, field: &str) {
    let span = error["spans"]
        .as_array()
        .unwrap()
        .iter()
        .find(|span| span["is_primary"] == true)
        .unwrap();
    assert_eq!(span["file_name"], "lib.rs", "{span}");
    let line = &span["text"][0];
    let start = usize::try_from(line["highlight_start"].as_u64().unwrap()).unwrap() - 1;
    let end = usize::try_from(line["highlight_end"].as_u64().unwrap()).unwrap() - 1;
    let highlighted: String = line["text"]
        .as_str()
        .unwrap()
        .chars()
        .skip(start)
        .take(end - start)
        .collect();
    assert_eq!(highlighted, field, "{span}");
}

#[test]
#[allow(
    clippy::unnecessary_debug_formatting,
    reason = "The include path must be a Rust string literal with quotes and escapes."
)]
fn field_typos_suggest_the_resolver_without_a_missing_method_error() {
    let directory = tempfile::tempdir().unwrap();
    for typo in ["vlaue", "vlue"] {
        let name = format!("field_typo_{typo}");
        let source = directory.path().join(format!("{name}.rs"));
        fs::write(&source, format!(
            "#![allow(dead_code, unused_imports)]\nmod schema {{ include!({:?}); }}\nstruct Api;\nstruct Person {{ value: String }}\nimpl schema::Schema for Api {{ type Request = (); type Loaders = (); }} impl schema::Models for Api {{ type Person = Person; }}\nimpl schema::objects::person::Resolvers for Api {{ schema::objects::person::fields!({typo}); }}\nfn main() {{}}\n",
            Path::new(env!("OUT_DIR")).join("parent-construction.rs"),
        )).unwrap();
        let output = compile(&source);
        assert!(!output.status.success());
        assert_eq!(output.errors.len(), 1, "{}", output.diagnostics);
        assert!(
            output.errors[0]["message"]
                .as_str()
                .unwrap()
                .contains(&format!(
                    "`fields!({typo})`: `Person` has no field `{typo}`. Did you mean `value`?"
                )),
            "{}",
            output.diagnostics,
        );
        assert_field_span(&output.errors[0], typo);
        assert!(
            !output.diagnostics.contains("E0046"),
            "{}",
            output.diagnostics
        );
    }
}

#[test]
#[allow(
    clippy::unnecessary_debug_formatting,
    reason = "The include path must be a quoted Rust string literal."
)]
fn field_evolution_reports_each_invalid_entry_once() {
    let directory = tempfile::tempdir().unwrap();
    for (name, entries) in [
        ("shorthand", "lookup, child, children, badge"),
        (
            "explicit",
            "lookup = |parent| parent.name.clone(), child = other_child, children, badge",
        ),
    ] {
        let source = directory.path().join(format!("field_evolution_{name}.rs"));
        fs::write(
            &source,
            format!(
                r"
            mod schema {{ include!({:?}); }}
            struct Api;
            impl schema::Schema for Api {{
                type Request = ();
                type Loaders = ();
            }}

            impl schema::Models for Api {{
                type Person = ();
                type Badge = ();
            }}
            impl schema::objects::person::Resolvers for Api {{
                schema::objects::person::fields!({entries});
            }}
            fn main() {{}}
        ",
                Path::new(env!("OUT_DIR")).join("field-evolution.rs")
            ),
        )
        .unwrap();
        let output = compile(&source);
        let expected = [
            "Person.lookup takes arguments. Remove `lookup` from `fields!` and implement `resolve_lookup`.",
            "Person.child requires an expression; use child = |parent| expression",
            "Person.children requires an expression; use children = |parent| expression",
            "Person.badge requires an expression; use badge = |parent| expression",
        ];
        assert_eq!(
            output.errors.len(),
            expected.len(),
            "{}",
            output.diagnostics
        );
        for (field, message) in ["lookup", "child", "children", "badge"]
            .into_iter()
            .zip(expected)
        {
            let error = output
                .errors
                .iter()
                .find(|error| error["message"].as_str().unwrap().contains(message))
                .unwrap_or_else(|| panic!("{}", output.diagnostics));
            assert_field_span(error, field);
        }
    }
}

#[allow(
    clippy::unnecessary_debug_formatting,
    reason = "The include path must be a Rust string literal with quotes and escapes."
)]
fn write_field_case(out: &Path, name: &str, entries: &str) -> PathBuf {
    let source = out.join(format!("{name}.rs"));
    fs::write(&source, format!(
        "#![allow(dead_code, unused_imports)]\nmod bindings {{ include!({:?}); }}\nstruct Api;\nstruct Person {{ id: String }}\nimpl bindings::Schema for Api {{ type Request = (); type Loaders = (); }} impl bindings::Models for Api {{ type Person = Person; type Child = (); type Badge = (); }}\nimpl Api {{ bindings::objects::person::fields!(in crate::bindings; {entries}); }}\nfn main() {{}}\n",
        Path::new(env!("OUT_DIR")).join("field-helpers.rs"),
    )).unwrap();
    source
}

#[test]
fn field_helpers_distinguish_typos_and_invalid_entries() {
    let directory = tempfile::tempdir().unwrap();
    let entries = "id = |person| std::borrow::Cow::Borrowed(&person.id)";
    let valid = write_field_case(directory.path(), "valid_fields", entries);
    assert_compiles(&valid);
    for (name, entries, expected) in [
        (
            "unknown_field",
            "disply_name = name",
            "`fields!(disply_name)`: `Person` has no field `disply_name`. Did you mean `display_name`?",
        ),
        (
            "argument_field_typo",
            "lokup = name",
            "Did you mean `lookup`?",
        ),
        (
            "graphql_field_spelling",
            "displayName = name",
            "`fields!(displayName)`: use Rust field names for `Person`. Did you mean `display_name`?",
        ),
        (
            "keyword_field_typo",
            "tyep = name",
            "Did you mean `r#type`?",
        ),
        (
            "unrelated_field_name",
            "unrelated",
            "`fields!(unrelated)`: `Person` has no field `unrelated`. Use the snake-case GraphQL field name.",
        ),
        (
            "expression_result_wrapper",
            "id = |person| Ok(std::borrow::Cow::Borrowed(&person.id))",
            "mismatched types",
        ),
        (
            "expression_future_wrapper",
            "id = |person| std::future::ready(std::borrow::Cow::Borrowed(&person.id))",
            "mismatched types",
        ),
        (
            "expression_raw_reference",
            "id = |person| &person.id",
            "mismatched types",
        ),
        (
            "removed_clone_mode",
            "child => clone",
            "Invalid fields! entry",
        ),
        (
            "removed_copy_mode",
            "child => copy",
            "Invalid fields! entry",
        ),
        (
            "removed_project_mode",
            "child => project",
            "Invalid fields! entry",
        ),
        ("malformed_entry", "id =", "Invalid fields! entry"),
        (
            "malformed_second",
            "id, child => clone",
            "Invalid fields! entry",
        ),
        (
            "projection_expression",
            "id => |p| p.id.clone()",
            "Invalid fields! entry",
        ),
    ] {
        let source = write_field_case(directory.path(), name, entries);
        let output = compile(&source);
        assert!(!output.status.success(), "{name} compiled unexpectedly");
        let diagnostics = &output.diagnostics;
        let errors = &output.errors;
        assert_eq!(errors.len(), 1, "{name}: {diagnostics}");
        if expected != "mismatched types" {
            let field = entries
                .rsplit(", ")
                .next()
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap();
            assert_field_span(&errors[0], field);
        }
        assert!(
            errors[0]["message"].as_str().unwrap().contains(expected),
            "{name}: {diagnostics}"
        );
    }
}

#[test]
#[allow(
    clippy::unnecessary_debug_formatting,
    reason = "The include path must be a quoted Rust string literal."
)]
fn field_member_mismatches_name_the_graphql_field_and_highlight_the_member() {
    let directory = tempfile::tempdir().unwrap();
    for (name, members, entry, field, hint) in [
        (
            "numeric_id",
            "id: u64",
            "id",
            "Person.id",
            "Text fields require",
        ),
        (
            "renamed_numeric_text",
            "id: u64",
            "display_name = id",
            "Person.displayName",
            "Text fields require",
        ),
        (
            "renamed_raw_identifier",
            "r#type: i32",
            "display_name = r#type",
            "Person.displayName",
            "Text fields require",
        ),
        (
            "numeric_nullable_text",
            "note: u64",
            "note",
            "Person.note",
            "Text fields require",
        ),
        (
            "wide_integer",
            "age: i64",
            "age",
            "Person.age",
            "scalar type and list shape",
        ),
        (
            "numeric_text_list",
            "labels: Vec<u64>",
            "labels",
            "Person.labels",
            "Text fields require",
        ),
        (
            "optional_required_id",
            "id: Option<String>",
            "id",
            "Person.id",
            "Text fields require",
        ),
    ] {
        let source = directory.path().join(format!("{name}.rs"));
        fs::write(&source, format!(
            "#![allow(dead_code)]\nmod bindings {{ include!({:?}); }}\nstruct Api;\nstruct Person {{ {members} }}\nimpl bindings::Schema for Api {{ type Request = (); type Loaders = (); }} impl bindings::Models for Api {{ type Person = Person; type Child = (); type Badge = (); }}\nimpl Api {{ bindings::objects::person::fields!(in crate::bindings; {entry}); }}\nfn main() {{}}\n",
            Path::new(env!("OUT_DIR")).join("field-helpers.rs"),
        )).unwrap();
        let output = compile(&source);
        assert!(!output.status.success(), "{name} compiled unexpectedly");
        assert_eq!(output.errors.len(), 1, "{}", output.diagnostics);
        assert_eq!(
            output.errors[0]["code"]["code"], "E0277",
            "{}",
            output.diagnostics
        );
        assert!(
            output.errors[0]["message"]
                .as_str()
                .unwrap()
                .contains(field),
            "{}",
            output.diagnostics,
        );
        let labels: Vec<_> = output.errors[0]["spans"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|span| span["is_primary"] == true)
            .filter_map(|span| span["label"].as_str())
            .collect();
        assert_field_span(&output.errors[0], entry.rsplit(" = ").next().unwrap());
        let expected_label = format!("incompatible member for GraphQL field `{field}`");
        assert_eq!(labels, [expected_label.as_str()], "{}", output.diagnostics);
        assert!(output.diagnostics.contains(hint), "{}", output.diagnostics);
    }
}

#[test]
fn shared_argument_diagnostics_name_both_fields_and_suggest_members() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("shared_argument_diagnostics.rs");
    fs::write(
        &source,
        r#"
        #![allow(dead_code)]
        enum DomainStatus { Active, InProgress, Retired, Err, Error }
        mod schema { gqlift::include_schema!("enums.rs"); }
        use schema::objects::query::args::{Accept, Echo};
        fn mismatch<'a>(args: Echo<'a>) -> Accept<'a> { args }
        fn typo(args: Echo<'_>) { let _ = args.valu; }
    "#,
    )
    .unwrap();
    let output = compile(&source);
    assert_eq!(output.errors.len(), 2, "{}", output.diagnostics);
    let mismatch = output
        .errors
        .iter()
        .find(|e| e["code"]["code"] == "E0308")
        .unwrap();
    assert!(
        mismatch["spans"]
            .as_array()
            .unwrap()
            .iter()
            .any(|span| span["label"]
                .as_str()
                .is_some_and(|label| label.contains("Accept") && label.contains("Echo"))),
        "{}",
        output.diagnostics
    );
    let typo = output
        .errors
        .iter()
        .find(|e| e["code"]["code"] == "E0609")
        .unwrap();
    assert!(
        typo["children"]
            .as_array()
            .unwrap()
            .iter()
            .any(|child| child["spans"]
                .as_array()
                .unwrap()
                .iter()
                .any(|span| span["suggested_replacement"] == "value")),
        "{}",
        output.diagnostics
    );
}

#[test]
fn registered_operations_execute_with_only_their_selected_resolver_traits() {
    use futures::executor::block_on;
    use resolver_api::{BareApi, ReadApi, RootOnlyApi, WriteApi, schema};
    use serde_json::{Value, json};

    let context = gqlift::ResolverContext::empty();
    macro_rules! run {
        ($operation:ident, $api:expr, $variables:expr, $expected:expr) => {{
            let mut output = Vec::new();
            block_on(schema::operations::$operation::run_into(
                &$api,
                &context,
                &$variables,
                &mut output,
            ))
            .unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&output).unwrap(), $expected);
        }};
    }
    run!(
        read,
        ReadApi,
        json!({}),
        json!({"data":{"person":{"name":"reader"}}})
    );
    run!(
        person_node,
        ReadApi,
        json!({}),
        json!({"data":{"node":{"__typename":"Person","name":"node"}}})
    );
    run!(
        person_type,
        RootOnlyApi,
        json!({}),
        json!({"data":{"person":{"__typename":"Person"}}})
    );
    run!(
        root_type,
        BareApi,
        json!({}),
        json!({"data":{"__typename":"RootQuery"}})
    );
    run!(
        introspection,
        BareApi,
        json!({}),
        json!({"data":{"__schema":{"queryType":{"name":"RootQuery"}}}})
    );
    run!(
        conditional,
        ReadApi,
        json!({}),
        json!({"data":{"person":{"name":"reader"}}})
    );
    run!(
        conditional,
        ReadApi,
        json!({"show":false}),
        json!({"data":{}})
    );
    let roots: serde_json::Map<String, Value> = (0..33)
        .map(|index| (format!("a{index}"), json!({"name":"reader"})))
        .collect();
    run!(wide_roots, ReadApi, json!({}), json!({"data":roots}));
    let fields: serde_json::Map<String, Value> = (0..33)
        .map(|index| (format!("a{index}"), json!("reader")))
        .collect();
    run!(
        wide_person,
        ReadApi,
        json!({}),
        json!({"data":{"person":fields}})
    );

    let writer = WriteApi(std::sync::Mutex::new("before".into()));
    run!(
        rename,
        writer,
        json!({"name":"after"}),
        json!({"data":{"rename":{"name":"after"}}})
    );
    assert_eq!(*writer.0.lock().unwrap(), "after");
}

#[test]
fn registered_subscriptions_execute_with_only_their_selected_resolver_traits() {
    use futures::executor::block_on;
    use resolver_api::{ListenApi, schema};
    use serde_json::{Value, json};

    let context = gqlift::ResolverContext::empty();
    block_on(async {
        let mut storage = schema::operations::changed::Storage::default();
        let response = schema::operations::changed::execute_event(
            &ListenApi,
            &context,
            Ok("event".into()),
            &mut storage,
        )
        .await;
        let mut output = Vec::new();
        response.encode_into(&mut output).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap(),
            json!({"data":{"changed":{"name":"event"}}})
        );
        let result = schema::operations::changed::run(&ListenApi, &(), &(), || {
            std::future::ready(Ok(((), ())))
        })
        .await;
        std::assert_matches!(
            result.err(),
            Some(gqlift::subscription::Error::Source { .. })
        );
        let result = schema::operations::changed::stream(
            &ListenApi,
            &json!({}),
            || std::future::ready(Ok(((), ()))),
            |_| std::future::ready(std::ops::ControlFlow::Continue(())),
        )
        .await;
        std::assert_matches!(result, Err(gqlift::subscription::Error::Source { .. }));
    });
}

#[test]
#[allow(
    clippy::unnecessary_debug_formatting,
    reason = "Rust include paths require quoted string literals."
)]
#[allow(
    clippy::too_many_lines,
    reason = "Keep the diagnostic case table alongside its assertions."
)]
fn missing_resolvers_report_the_selected_graphql_object() {
    let directory = tempfile::tempdir().unwrap();
    let write = |name: &str, body: &str| {
        let path = directory.path().join(format!("{name}.rs"));
        fs::write(&path, format!(
            "#![allow(dead_code, unused_imports, unused_variables, unused_mut)]\n#[path = {:?}] mod fixture;\nuse fixture::*;\nasync fn check() {{\nlet context = gqlift::ResolverContext {{ request: (), loaders: (), }};\nlet variables = gqlift::wiring::serde_json::json!({{}});\nlet mut output: Vec<u8> = Vec::new();\n{body}\n}}\nfn main() {{}}\n",
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/resolver_api.rs"),
        )).unwrap();
        path
    };
    let valid = write(
        "partial",
        r"
        let _ = schema::operations::read::run(&ReadApi, &context, &variables).await;
        let _ = schema::operations::person_node::run(&ReadApi, &context, &variables).await;
        let _ = schema::operations::root_type::run(&BareApi, &context, &variables).await;
        let _ = schema::operations::introspection::run(&BareApi, &context, &variables).await;
        let mut subscription = schema::operations::changed::run(&ListenApi, &(), &(), || std::future::ready(Ok(((), ())))).await.unwrap();
        let _ = subscription.next().await;
    ",
    );
    assert_compiles(&valid);
    let cases = [
        (
            "missing_person",
            "let _ = schema::operations::read::run(&RootOnlyApi, &context, &variables).await;",
            "E0277",
            "GraphQL object `Person`",
            "objects::person::Resolvers",
        ),
        (
            "missing_page",
            "let _ = schema::operations::page::run(&ReadApi, &context, &variables).await;",
            "E0277",
            "GraphQL object `PeoplePage`",
            "objects::people_page::Resolvers",
        ),
        (
            "missing_abstract_member",
            "let _ = schema::operations::node::run(&ReadApi, &context, &variables).await;",
            "E0277",
            "GraphQL object `Other`",
            "objects::other::Resolvers",
        ),
        (
            "missing_conditional_person",
            "let _ = schema::operations::conditional::run(&RootOnlyApi, &context, &variables).await;",
            "E0277",
            "GraphQL object `Person`",
            "objects::person::Resolvers",
        ),
        (
            "missing_query",
            "let api = WriteApi(std::sync::Mutex::new(String::new())); let _ = schema::operations::read::run(&api, &context, &variables).await;",
            "E0277",
            "GraphQL object `RootQuery`",
            "objects::root_query::Resolvers",
        ),
        (
            "missing_source",
            "let _ = schema::operations::changed::run(&ReadApi, &(), &(), || std::future::ready(Ok(((), ())))).await;",
            "E0277",
            "GraphQL object `RootSubscription`",
            "objects::root_subscription::Resolvers",
        ),
        (
            "missing_model",
            r"struct Broken; impl schema::Schema for Broken { type Request = (); type Loaders = (); } impl schema::Models for Broken { type Person = String; type Other = (); }",
            "E0046",
            "PeoplePage",
            "PeoplePage",
        ),
        (
            "missing_method",
            r"impl schema::objects::people_page::Resolvers for ReadApi {}",
            "E0046",
            "resolve_count",
            "resolve_count",
        ),
        (
            "incomplete_registry",
            r"fn complete<T: gqlift::schema::Executable<ReadApi>>() {} complete::<schema::Definition>();",
            "E0277",
            "GraphQL object",
            "objects::",
        ),
        (
            "incomplete_dynamic",
            r"async fn interpreted(inputs: &schema::dynamic::Inputs<'_>) { let context = gqlift::ResolverContext::empty(); let mut storage = schema::dynamic::Storage::default(); let _ = schema::dynamic::execute(&ReadApi, &context, inputs, &mut storage).await; }",
            "E0277",
            "must implement every generated resolver trait",
            "objects::other::Resolvers",
        ),
    ];
    for (name, body, code, message, hint) in cases {
        let source = write(name, body);
        let output = compile(&source);
        let diagnostics = &output.diagnostics;
        assert!(!output.status.success(), "{name} compiled unexpectedly");
        let errors = output
            .errors
            .iter()
            .filter(|diagnostic| diagnostic["code"]["code"].is_string())
            .collect::<Vec<_>>();
        assert!(!errors.is_empty(), "{name}: {diagnostics}");
        for error in &errors {
            assert_eq!(error["code"]["code"], code, "{name}: {diagnostics}");
        }
        // Dynamic execution reports the umbrella AllResolvers contract in the
        // primary message and identifies the missing object trait in its help.
        // Registered operations report their selected object traits directly.
        assert!(
            errors
                .iter()
                .any(|error| error["message"].as_str().unwrap().contains(message)),
            "{name}: {diagnostics}"
        );
        assert!(diagnostics.contains(hint), "{name}: {diagnostics}");
        assert!(
            !diagnostics.contains("internal compiler error"),
            "{name}: {diagnostics}"
        );
    }
}

#[test]
#[allow(
    clippy::unnecessary_debug_formatting,
    reason = "Include paths are Rust string literals."
)]
fn operation_contracts_require_schema_from_the_configured_codec() {
    let out = Path::new(env!("OUT_DIR"));
    let directory = tempfile::tempdir().unwrap();
    let codec = CONTRACT_CODEC;
    let write = |name: &str, generated: &str, companion: &str| {
        let path = directory.path().join(format!("{name}.rs"));
        fs::write(&path, format!(
            "#![allow(dead_code)]\n{codec}\n{companion}\nmod schema {{ include!({:?}); }}\nfn main() {{}}",
            out.join(generated),
        )).unwrap();
        path
    };
    let disabled = write("disabled", "scalar-contract-disabled.rs", "");
    assert_compiles(&disabled);
    let selected = write("selected", "scalar-contract-selected.rs", "");
    let output = compile(&selected);
    assert!(output.status.success(), "{}", output.diagnostics);
    let enabled = write("missing_schema", "scalar-contract.rs", "");
    let output = compile(&enabled);
    let diagnostics = &output.diagnostics;
    assert!(!output.status.success());
    assert!(
        diagnostics.contains("E0277") && diagnostics.contains("ScalarContract"),
        "{diagnostics}"
    );
    let valid = write(
        "with_schema",
        "scalar-contract.rs",
        r"
        impl gqlift::contract::ScalarContract for Codec {
            fn json_input() -> gqlift::wiring::serde_json::Value {
                <std::num::NonZeroU32 as gqlift::contract::ScalarContract>::json_input()
            }
            fn json_output() -> gqlift::wiring::serde_json::Value {
                <std::num::NonZeroU32 as gqlift::contract::ScalarContract>::json_output()
            }
        }
    ",
    );
    let output = compile(&valid);
    assert!(output.status.success(), "{}", output.diagnostics);
}

const CONTRACT_CODEC: &str = r"
        pub struct Codec;
        impl gqlift::scalar::Scalar for Codec {
            type Value<'a> = std::num::NonZeroU32;
            fn parse(value: gqlift::scalar::Value<'_>) -> Result<Self::Value<'_>, gqlift::scalar::Error> {
                <std::num::NonZeroU32 as gqlift::scalar::Scalar>::parse(value)
            }
            fn serialize<'a>(value: Self::Value<'a>) -> Result<gqlift::scalar::Value<'a>, gqlift::scalar::Error> {
                <std::num::NonZeroU32 as gqlift::scalar::Scalar>::serialize(value)
            }
            fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a> { *value }
        }
    ";

#[test]
#[allow(
    clippy::unnecessary_debug_formatting,
    reason = "Include paths are Rust literals."
)]
fn typed_endpoints_reject_cross_operation_wiring() {
    let directory = tempfile::tempdir().unwrap();
    let out = Path::new(env!("OUT_DIR"));
    let companion = r"
        impl gqlift::contract::ScalarContract for Codec {
            fn json_input() -> gqlift::wiring::serde_json::Value { <std::num::NonZeroU32 as gqlift::contract::ScalarContract>::json_input() }
            fn json_output() -> gqlift::wiring::serde_json::Value { Self::json_input() }
        }
        use schema::operations::{token, other_token};
        use gqlift_openapi::{Endpoint, Variables, Decoded};
    ";
    let write = |name: &str, body: &str| {
        let path = directory.path().join(format!("{name}.rs"));
        fs::write(&path, format!("#![allow(dead_code, unused_imports)]\n{CONTRACT_CODEC}\nmod schema {{ include!({:?}); }}\n{companion}\n{body}\nfn main() {{}}", out.join("scalar-contract.rs"))).unwrap();
        path
    };
    let valid_body = r"
        fn valid_request(bound: &Variables<'_, token::Op>) { let _ = bound.decode(); }
        fn valid_response(endpoint: &Endpoint<token::Op>, response: &gqlift::Response<token::Data<'_>>) { let _ = endpoint.encode(response, &mut Vec::new()); }
        fn valid_execute<'a, A: schema::Schema + schema::objects::query::Resolvers>(endpoint: &Endpoint<token::Op>, api: &'a A, context: gqlift::BorrowedResolverContext<'a, A::Request, A::Loaders>, inputs: &'a Decoded<'a, token::Op>, storage: &'a mut token::Storage<A>) where A::Request: 'a, A::Loaders: 'a {
            let _ = endpoint.execute(api, &context, inputs, storage);
        }
    ";
    let valid = write("typed_valid", valid_body);
    assert_compiles(&valid);
    let cases = [
        ("wrong_decoder", "fn bad(bound: &Variables<'_, token::Op>) { let _ = other_token::decode_endpoint(bound); }".to_owned(), "E0277"),
        ("wrong_response", valid_body.replace("Response<token::Data", "Response<other_token::Data"), "E0271"),
        ("wrong_inputs", valid_body.replace("Decoded<'a, token::Op>", "Decoded<'a, other_token::Op>"), "E0308"),
    ];
    for (name, body, code) in cases {
        let source = write(name, &body);
        let output = compile(&source);
        let diagnostics = &output.diagnostics;
        assert!(
            !output.status.success() && diagnostics.contains(code),
            "{name}: {diagnostics}"
        );
    }
}

#[test]
fn output_conversion_warns_when_the_result_is_unused() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("unused_output_conversion.rs");
    fs::write(
        &source,
        r"
        #![deny(unused_must_use)]
        fn discard<'a, T: gqlift::ToOutput<'a, i32, Mode>, Mode>(value: &'a T) {
            value.to_output();
        }
        ",
    )
    .unwrap();
    let output = compile(&source);
    assert!(
        output
            .errors
            .iter()
            .any(|error| error["code"]["code"] == "unused_must_use"),
        "{}",
        output.diagnostics
    );
}

#[test]
fn output_conversion_diagnostics_reject_implicit_bytes_and_name_the_requested_output() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("output_conversion_diagnostics.rs");
    fs::write(
        &source,
        r"
        use gqlift::prelude::*;

        fn implicit_bytes(name: &String) -> Vec<i32> { name.to_output() }
        fn implicit_str_bytes(name: &str) -> Vec<i32> { name.to_output() }
        fn nested(names: &[String]) -> Vec<Vec<i32>> { names.to_output() }
        fn unsupported(value: &i32) -> String { value.to_output() }
    ",
    )
    .unwrap();
    let output = compile(&source);
    assert!(!output.status.success());
    let messages = output
        .errors
        .iter()
        .filter_map(|error| error["message"].as_str())
        .map(|message| message.replace("std::string::String", "String"))
        .collect::<Vec<_>>();
    for message in [
        "cannot convert `String` into `Vec<i32>`",
        "cannot convert `str` into `Vec<i32>`",
        "cannot convert `[String]` into `Vec<Vec<i32>>`",
        "cannot convert `i32` into `String`",
    ] {
        assert!(
            messages.iter().any(|m| m == message),
            "{}",
            output.diagnostics
        );
    }
}

#[test]
fn enum_mapping_requires_exhaustive_unit_variants() {
    let directory = tempfile::tempdir().unwrap();
    for (name, variants, code, detail) in [
        (
            "extra_status",
            "Active, InProgress, Retired, Err, Error, Pending",
            "E0004",
            "Pending",
        ),
        (
            "missing_status",
            "Active, InProgress, Err, Error",
            "E0599",
            "Retired",
        ),
        (
            "payload_status",
            "Active(u32), InProgress, Retired, Err, Error",
            "E0532",
            "Active",
        ),
    ] {
        let source = directory.path().join(format!("{name}.rs"));
        fs::write(
            &source,
            format!(
                r#"
            #![allow(dead_code)]
            enum DomainStatus {{ {variants} }}
            mod schema {{ gqlift::include_schema!("enums.rs"); }}
        "#
            ),
        )
        .unwrap();
        let output = compile(&source);
        assert!(!output.status.success());
        assert!(
            output
                .errors
                .iter()
                .any(|e| e["code"]["code"] == code
                    && e["message"].as_str().unwrap().contains(detail)),
            "{}",
            output.diagnostics
        );
    }
}
