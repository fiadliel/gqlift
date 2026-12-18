use super::*;

#[test]
fn list_setters_preserve_iterator_order_and_endpoint_defaults() {
    use endpoints::{Binding, Endpoint, Method};

    let compiler = Compiler::builder()
        .schema("schema.graphql")
        .contract_operations(["Search", "Read"])
        .endpoints(["search", "lookup"].into_iter().map(|name| {
            Endpoint::builder()
                .operation("Search")
                .name(name)
                .method(Method::Get)
                .path(format!("/{name}"))
                .bindings(["first", "after"].map(Binding::query))
                .vary(["Accept-Language"])
                .build()
        }))
        .build();

    assert_eq!(compiler.contract_operations, ["Search", "Read"]);
    assert_eq!(compiler.endpoints[0].name, "search");
    let endpoint = &compiler.endpoints[1];
    assert_eq!(endpoint.name, "lookup");
    assert_eq!(endpoint.bindings[0].variable, "first");
    assert_eq!(endpoint.bindings[1].variable, "after");
    assert_eq!(endpoint.vary, ["Accept-Language"]);
    assert_eq!(endpoint.responses[0].status, 200);
}

#[test]
fn empty_registration_lists_accept_graphql_ignored_tokens_only() {
    let schema = "type Query { _: Int! }";
    for runtime_dispatch in [false, true] {
        let generate = |operations: &str| {
            Options::builder()
                .runtime_dispatch(runtime_dispatch)
                .build()
                .generate_text(schema, operations)
        };
        let empty = generate("").unwrap();
        for operations in [
            " \t\r\n",
            "# runtime-only queries\n",
            "\u{feff}, # comment\r,\t# another comment\n",
        ] {
            assert_eq!(generate(operations).unwrap(), empty);
        }
        for operations in ["query", "{", "\u{000b}", "# comment\rquery"] {
            assert_matches!(generate(operations), Err(Error::Validation { .. }));
        }
    }
}

#[test]
fn compiler_can_omit_the_operations_file() {
    let directory = tempfile::tempdir().unwrap();
    let schema = directory.path().join("schema.graphql");
    let output = directory.path().join("schema.rs");
    fs::write(&schema, "type Query { _: Int! }").unwrap();
    Compiler::builder()
        .schema(schema)
        .output(&output)
        .runtime_dispatch(true)
        .build()
        .compile()
        .unwrap();
    let entry = fs::read_to_string(&output).unwrap();
    let objects = fs::read_to_string(directory.path().join("schema.rs.parts/objects.rs")).unwrap();
    let operations = directory.path().join("operations.graphql");
    fs::write(&operations, "").unwrap();
    Compiler::builder()
        .schema(directory.path().join("schema.graphql"))
        .operations(operations)
        .output(&output)
        .runtime_dispatch(true)
        .build()
        .compile()
        .unwrap();
    assert_eq!(entry, fs::read_to_string(output).unwrap());
    assert_eq!(
        objects,
        fs::read_to_string(directory.path().join("schema.rs.parts/objects.rs")).unwrap()
    );
}

#[test]
fn escaped_names_still_reject_normalization_and_builder_collisions() {
    for schema in [
        "type Query { _1Field: Int _1_field: Int }",
        "type Query { a: _1Object b: _1_Object } type _1Object { _: Int } type _1_Object { _: Int }",
        "enum _1Enum { _1Value _1_value } type Query { _: _1Enum }",
        "input _1Choice @oneOf { _1Value: Int _1_value: Int } type Query { _(choice: _1Choice): Int }",
        "input _1Input { _1: Int field_1: Int } type Query { _(input: _1Input): Int }",
        "input _1Input { _: Int field: Int } type Query { _(input: _1Input): Int }",
    ] {
        assert_matches!(
            generate(schema, ""),
            Err(Error::Codegen {
                source: CodegenError::NameCollision { .. }
            })
        );
    }
    assert_matches!(
        generate("type Query { _: Int }", "query _ { _ } query __ { _ }"),
        Err(Error::Codegen {
            source: CodegenError::NameCollision { namespace, rust_name, first, second }
        })
            if namespace == "operations" && rust_name == "__"
                && first == "operation _" && second == "operation __"
    );
}

#[test]
fn in_memory_generation_matches_file_defaults_without_runtime_dispatch() {
    let compiler = Compiler::builder()
        .schema("schema.graphql")
        .runtime_dispatch(false)
        .build();
    let schema = "type Query { value: Int }";
    let operation = "query Read { value }";
    let generated = generate(schema, operation).unwrap();
    // Both modes emit the module so a disabled dispatcher can explain how to enable it.
    assert!(!generated.contains("pub static METADATA:"));
    assert_eq!(
        generated,
        compiler.options().generate_text(schema, operation).unwrap()
    );
}

#[test]
fn compiler_resolves_default_and_named_outputs_inside_out_dir() {
    let directory = tempfile::tempdir().unwrap();
    let out_dir = Some(directory.path().as_os_str().to_owned());
    let compiler = Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .build();
    assert_eq!(
        output_path(&compiler.output, out_dir.clone()).unwrap(),
        directory.path().join("schema.rs")
    );
    for name in ["people.rs", "users_posts.rs"] {
        let compiler = Compiler::builder()
            .schema("schema.graphql")
            .operations("operations.graphql")
            .output(name)
            .build();
        assert_eq!(
            output_path(&compiler.output, out_dir.clone()).unwrap(),
            directory.path().join(name)
        );
    }
    assert_matches!(
        output_path(Path::new("schema.rs"), None),
        Err(Error::Config {
            source: ConfigError::MissingOutDir
        })
    );
    let absolute = directory.path().join("explicit.rs");
    assert_eq!(output_path(&absolute, None).unwrap(), absolute);
}

#[test]
fn compile_preserves_paths_and_unchanged_output() {
    use std::time::{Duration, SystemTime};

    let directory = tempfile::tempdir().unwrap();
    let inputs = directory.path().join("nested inputs");
    fs::create_dir(&inputs).unwrap();
    let schema = inputs.join("api.graphqls");
    let operations = inputs.join("registered.gql");
    let output = directory.path().join("bindings.rs");
    let compiler = Compiler::builder()
        .schema(&schema)
        .operations(&operations)
        .output(&output)
        .split_files(false) // Inspect the operation module in the entry file below.
        .build();
    fs::write(&schema, "type Query { hello: Missing }").unwrap();
    fs::write(&operations, "query Q { hello }").unwrap();
    fs::write(&output, "previous output").unwrap();

    let error = compiler.compile().unwrap_err();
    let cause = std::error::Error::source(&error).unwrap().to_string();
    assert!(cause.contains(schema.to_str().unwrap()), "{cause}");
    assert_eq!(error.code(), "document_validation");
    assert_eq!(error.to_string(), "Invalid GraphQL document.");
    assert_eq!(fs::read_to_string(&output).unwrap(), "previous output");

    fs::write(&schema, "type Query { hello: String! }").unwrap();
    fs::write(&operations, "query Q { missing }").unwrap();
    let error = compiler.compile().unwrap_err();
    let cause = std::error::Error::source(&error).unwrap().to_string();
    assert!(cause.contains(operations.to_str().unwrap()), "{cause}");
    assert_eq!(fs::read_to_string(&output).unwrap(), "previous output");

    fs::write(&operations, "query Q { hello }").unwrap();
    compiler.compile().unwrap();
    let content = fs::read(&output).unwrap();
    // A fixed old timestamp detects writes without relying on sleeps or the
    // filesystem's timestamp resolution.
    let old_time = SystemTime::UNIX_EPOCH + Duration::from_secs(60);
    fs::File::options()
        .write(true)
        .open(&output)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(old_time))
        .unwrap();
    let modified = fs::metadata(&output).unwrap().modified().unwrap();
    compiler.compile().unwrap();
    assert_eq!(fs::metadata(&output).unwrap().modified().unwrap(), modified);
    assert_eq!(fs::read(&output).unwrap(), content);

    fs::write(&operations, "query Renamed { greeting: hello }").unwrap();
    compiler.compile().unwrap();
    assert_ne!(fs::read(&output).unwrap(), content);
    assert!(
        fs::read_to_string(&output)
            .unwrap()
            .contains("pub mod renamed")
    );
}

#[test]
fn schema_module_validates_configuration_and_emits_shard_reexports() {
    let schema = r"
        scalar Score
        enum Role { ADMIN MEMBER }
        input Filter { min: Score, role: Role = MEMBER }
        interface Node { id: ID! }
        type Item implements Node { id: ID! title: String! }
        type Query { items(filter: Filter): [Item!]! node: Node }
    ";
    let operations = "query ListItems($f: Filter) { items(filter: $f) { id title } node { id } }";

    assert_matches!(
        Options::builder()
            .schema_module("not a valid path::")
            .build()
            .generate_text(schema, operations),
        Err(Error::Config {
            source: ConfigError::InvalidSchemaModule { .. }
        })
    );

    assert_matches!(
        Options::builder()
            .schema_module("crate::schema<T>")
            .build()
            .generate_text(schema, operations),
        Err(Error::Config {
            source: ConfigError::InvalidSchemaModule { .. }
        })
    );

    for operations in ["", "# comment only\n"] {
        let local_helpers = Options::builder()
            .schema_module("::api_core::schema")
            .build()
            .generate_text(schema, operations)
            .unwrap();
        assert!(local_helpers.contains("pub use ::api_core::schema::{"));
        assert!(local_helpers.contains("macro_rules! __gqlift_fields"));
        assert!(!local_helpers.contains("pub trait Schema"));
        assert!(!local_helpers.contains("pub static METADATA:"));
    }

    let dynamic_shard = Options::builder()
        .runtime_dispatch(true)
        .schema_module("::api_core::schema")
        .build()
        .generate_text(schema, "")
        .unwrap();
    assert!(dynamic_shard.contains("::api_core::schema::__GQLIFT_SCHEMA_FINGERPRINT"));
    assert!(dynamic_shard.contains("pub mod dynamic"));
    assert!(!dynamic_shard.contains("pub trait Schema"));

    let shard = Options::builder()
        .authorize_field(true)
        .lookahead_fields(&["Query.items".to_owned()])
        .schema_module("::api_core::schema")
        .build()
        .generate_text(schema, operations)
        .unwrap();

    assert!(shard.contains("::api_core::schema::__GQLIFT_SCHEMA_FINGERPRINT"));
    assert!(shard.contains("pub use ::api_core::schema::{"));
    assert!(shard.contains("FieldInfo"));
    assert!(shard.contains("Columns_Node"));
    assert!(shard.contains("Layout_Node"));
    assert!(shard.contains("pub mod list_items"));
    assert!(shard.contains("pub mod registered"));
    assert!(!shard.contains("pub trait Schema"));
    assert!(!shard.contains("pub mod enums"));
    assert!(!shard.contains("pub mod inputs"));
    assert!(!shard.contains("pub mod directives"));

    let directory = tempfile::tempdir().unwrap();
    let schema_path = directory.path().join("schema.graphql");
    let ops_path = directory.path().join("ops.graphql");
    let output_path = directory.path().join("shard.rs");
    fs::write(&schema_path, schema).unwrap();
    fs::write(&ops_path, operations).unwrap();
    Compiler::builder()
        .schema(&schema_path)
        .operations(&ops_path)
        .output(&output_path)
        .schema_module("::api_core::schema")
        .split_files(true)
        .build()
        .compile()
        .unwrap();
    assert!(output_path.exists());
    assert!(directory.path().join("shard.rs.parts").is_dir());
}

#[test]
fn duplicate_schema_group_paths_are_configuration_errors() {
    let groups = [
        ("First".into(), "domain.graphql".into()),
        ("Second".into(), "domain.graphql".into()),
    ];
    assert_matches!(
        Options::builder()
            .schema_groups(&groups)
            .build()
            .generate_text("type Query { value: Int }", ""),
        Err(Error::Config {
            source: ConfigError::DuplicateSchemaGroupPath { .. }
        })
    );
}

#[test]
fn schema_groups_validate_names_and_fingerprint_assignments() {
    let generate = |group: &str| {
        Options::builder()
            .schema_groups(&[(group.to_owned(), "domain.graphql".into())])
            .build()
            .generate(
                vec![
                    (Path::new("base.graphql"), "type Query".into()),
                    (
                        Path::new("domain.graphql"),
                        "extend type Query { count: Int! }".into(),
                    ),
                ],
                vec![],
                None,
            )
            .map(|file| prettyplease::unparse(&file))
    };
    for name in ["", "Self", "people", "Bad::Path", "1Domain"] {
        assert_matches!(
            generate(name),
            Err(Error::Config {
                source: ConfigError::InvalidSchemaGroup { .. }
            })
        );
    }
    let people = generate("People").unwrap();
    assert!(people.contains("impl schema::objects::query::groups::People for YourApi"));
    assert!(!people.contains("pub trait Resolvers:"));
    let fingerprint = |code: &str| {
        code.split("__GQLIFT_SCHEMA_FINGERPRINT:")
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    };
    assert_ne!(
        fingerprint(&people),
        fingerprint(&generate("Projects").unwrap())
    );
}

#[test]
fn fields_path_is_crate_relative_and_parser_and_method_are_shared() {
    for invalid in [
        "",
        "bindings",
        "::other::schema",
        "super::schema",
        "crate::super",
        "crate::gen",
        "crate::schema<T>",
    ] {
        assert_matches!(
            generation::helpers_path(invalid).map(|_| ()),
            Err(Error::Config {
                source: ConfigError::InvalidFieldsPath { .. }
            })
        );
    }
    let file = Options::builder()
        .fields_path("crate::app::bindings")
        .build()
        .generate(
            vec![(
                Path::new("schema.graphql"),
                "type Query { a: A b: B } type A { n: Int } type B { s: String }".into(),
            )],
            vec![],
            None,
        )
        .unwrap();
    let code = prettyplease::unparse(&file);
    assert_eq!(
        code.matches("macro_rules! __gqlift_parse_fields").count(),
        1
    );
    assert_eq!(code.matches("macro_rules! __gqlift_fields").count(), 2);
    // Each field dispatches once to the same resolver template, regardless of
    // whether the caller supplies a member, an expression or a misspelling.
    let compact = code.replace(char::is_whitespace, "");
    // Declare the diagnostic trait once inside the direct-member macro arm.
    assert_eq!(compact.matches("trait__GqliftMember").count(), 1);
    assert!(!compact.contains("pub(crate)trait__GqliftMember"));
    assert_eq!(compact.matches("fn$method<'a>").count(), 1);
    assert_eq!(compact.matches("__gqlift_parse_fields!(@method").count(), 2);
    assert!(compact.contains("crate::app::bindings::objects::a::fields!"));
}

#[test]
fn enum_mapping_validates_targets_overrides_and_imported_schemas() {
    use EnumMappingReason as Reason;

    let invalid = |entries: &[(&str, EnumMapping)], imported: bool| {
        let mappings = entries
            .iter()
            .map(|(name, mapping)| ((*name).into(), mapping.clone()))
            .collect::<Vec<_>>();
        let error = Options::builder()
            .enum_mappings(&mappings)
            .maybe_schema_module(imported.then_some("::other::schema"))
            .build()
            .generate_text(
                "enum Status { ACTIVE archived } type Query { value: Status }",
                "query Read { value }",
            )
            .unwrap_err();
        let Error::Config {
            source: ConfigError::EnumMapping { reason, .. },
        } = error
        else {
            panic!("expected enum configuration failure, got {error:?}");
        };
        reason
    };
    let mapping = || EnumMapping::new("crate::Status");
    let status = |mapping| invalid(&[("Status", mapping)], false);
    for name in ["Unknown", "Query", "String"] {
        assert_matches!(invalid(&[(name, mapping())], false), Reason::InvalidTarget);
    }
    assert_matches!(
        invalid(&[("Status", mapping()), ("Status", mapping())], false),
        Reason::Duplicate
    );
    assert_matches!(
        invalid(&[("Status", mapping())], true),
        Reason::ImportedSchema
    );
    assert_matches!(
        status(EnumMapping::new("crate::Bad<T>")),
        Reason::InvalidPath { .. }
    );
    assert_matches!(
        status(mapping().variant("ARCHIVED", "Retired")),
        Reason::UnknownValue { .. }
    );
    assert_matches!(
        status(
            mapping()
                .variant("ACTIVE", "Live")
                .variant("ACTIVE", "Other")
        ),
        Reason::DuplicateValue { .. }
    );
    assert_matches!(
        status(mapping().variant("ACTIVE", "bad::name")),
        Reason::InvalidVariant { .. }
    );
    for name in ["Active", "r#Active"] {
        assert_matches!(
            status(mapping().variant("archived", name)),
            Reason::DuplicateVariant { .. }
        );
    }
}
