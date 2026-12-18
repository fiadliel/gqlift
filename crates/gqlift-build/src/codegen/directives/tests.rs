use crate::{Error, ScalarBindingReason};

#[test]
fn interface_coordinates_include_all_and_only_matching_fields() {
    let schema = super::Schema::parse_and_validate(
        "interface Node { id: ID! }
         interface Record implements Node { id: ID! title: String }
         type Person implements Record & Node { id: ID! title: String name: String }
         type Query { person: Person }",
        "schema.graphql",
    )
    .unwrap();
    let fields = super::interface_fields(&schema);
    assert_eq!(fields["Person.id"], ["Record.id", "Node.id"]);
    assert_eq!(fields["Record.id"], ["Node.id"]);
    assert_eq!(fields["Person.title"], ["Record.title"]);
    assert!(!fields.contains_key("Person.name"));
}

#[test]
fn field_registration_supplies_entries_omitted_by_general_collection() {
    let schema = super::Schema::parse_and_validate(
        "directive @tag on FIELD_DEFINITION type Query { value: Int @tag } interface Node { id: ID! @tag plain: String }",
        "schema.graphql",
    ).unwrap();
    // Simulate a collector that omitted all object and interface fields.
    let mut generator = super::Generator {
        schema_elements: Vec::new(),
        indices: std::collections::BTreeMap::new(),
    };
    generator.register(String::new(), &schema.schema_definition.directives);
    let mut handles = Vec::new();
    for (owner, name) in [("Query", "value"), ("Node", "id"), ("Node", "plain")] {
        let field = schema.type_field(owner, name).unwrap();
        let handle = generator.field(owner, name, &field.directives);
        assert_eq!(handle, generator.field(owner, name, &field.directives));
        handles.push(handle);
    }
    assert_eq!(
        generator
            .schema_elements
            .iter()
            .map(|(coordinate, _)| coordinate.as_str())
            .collect::<Vec<_>>(),
        ["", "Query.value", "Node.id", "Node.plain"]
    );
    assert!(
        generator.schema_elements[1..3]
            .iter()
            .all(|(_, directives)| directives.get("tag").is_some())
    );
    assert!(generator.schema_elements[3].1.is_empty());
    let generated = syn::parse2::<syn::File>(
        generator
            .generate(&schema, &[], crate::generation::Options::builder().build())
            .unwrap(),
    )
    .unwrap();
    let syn::Item::Mod(module) = &generated.items[0] else {
        panic!("directive module")
    };
    let statics = module
        .content
        .as_ref()
        .unwrap()
        .1
        .iter()
        .filter_map(|item| {
            if let syn::Item::Static(item) = item {
                Some(&item.ident)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    for handle in &handles {
        assert!(
            statics.contains(&handle),
            "missing registered element {handle}"
        );
    }
}

#[test]
fn directive_names_and_argument_names_use_checked_rust_namespaces() {
    for definition in [
        "directive @fooBar on FIELD_DEFINITION directive @foo_bar on FIELD_DEFINITION",
        "directive @custom(fooBar: Int, foo_bar: Int) on FIELD_DEFINITION",
    ] {
        let error = crate::generate(
            &format!("{definition} type Query {{ value: Int }}"),
            "query Q { value }",
        )
        .unwrap_err();
        std::assert_matches!(
            error,
            Error::Codegen {
                source: crate::CodegenError::NameCollision { .. }
            },
            "{error:?}"
        );
    }
    crate::generate(
        "directive @type(type: Int!) on FIELD_DEFINITION type Query { value: Int @type(type: 1) }",
        "query Q { value }",
    )
    .unwrap();
}

#[test]
fn applied_directive_arguments_require_registered_custom_scalar_codecs() {
    let error = crate::generate("scalar Secret directive @auth(value: Secret) on FIELD_DEFINITION type Query { value: Int @auth(value: \"secret\") }", "query Q { value }").unwrap_err();
    std::assert_matches!(
        error,
        Error::Config {
            source: crate::ConfigError::ScalarBinding {
                scalar,
                reason: ScalarBindingReason::Missing
            }
        } if scalar == "Secret"
    );
}

#[test]
fn unapplied_directive_definitions_do_not_require_custom_scalar_codecs() {
    let code = crate::generate(
        "scalar FieldSet directive @key(fields: FieldSet!) repeatable on OBJECT | INTERFACE type Query { value: Int }",
        "query Q { value }",
    ).unwrap();
    assert!(code.contains("\"FieldSet!\""));
    assert!(!code.contains("pub struct Key"));
}

#[test]
fn annotation_filenames_are_portable_without_changing_diagnostic_paths() {
    use std::path::Path;

    use super::source_filename;

    let current = std::env::current_dir().unwrap();
    let root = current.ancestors().last().unwrap();
    let build = root.join("build/app");
    let other = root.join("other/app");
    let external = root.join("external/api.graphql");
    assert_eq!(
        source_filename(&build.join("schema/api.graphql"), Some(&build)),
        "schema/api.graphql"
    );
    assert_eq!(
        source_filename(&other.join("schema/api.graphql"), Some(&other)),
        "schema/api.graphql"
    );
    assert_eq!(source_filename(&external, Some(&build)), "api.graphql");
    assert_eq!(source_filename(&external, None), "api.graphql");
    assert_eq!(
        source_filename(&Path::new("schema").join("api.graphql"), None),
        "schema/api.graphql"
    );
    #[cfg(windows)]
    assert_eq!(
        source_filename(
            Path::new(r"C:\build\app\schema\api.graphql"),
            Some(Path::new(r"C:\build\app"))
        ),
        "schema/api.graphql"
    );

    let schema = "directive @tag(name: String!) repeatable on OBJECT type Query @tag(name: \"base\") { value: Int } extend type Query @tag(name: \"extended\")";
    let generated = |root: &Path| {
        crate::generate_with_paths(
            schema,
            root.join("schema.graphql"),
            "query Q { value }",
            "operations.graphql",
        )
        .unwrap()
    };
    let first = generated(&root.join("build-machine-a/app"));
    assert_eq!(first, generated(&root.join("build-machine-b/app")));
    assert!(!first.contains("build-machine-a"));

    let diagnostic_path = root.join("build-machine-a/app/schema.graphql");
    let error = crate::generate_with_paths(
        "type Query { value: Missing }",
        &diagnostic_path,
        "",
        "operations.graphql",
    )
    .unwrap_err();
    assert!(
        std::error::Error::source(&error)
            .unwrap()
            .to_string()
            .contains(diagnostic_path.to_str().unwrap())
    );
}

#[test]
fn schema_validation_rejects_invalid_directive_structures() {
    for schema in [
        "directive @auth on FIELD_DEFINITION type Query { value: Int @auth @auth }",
        "directive @auth(role: Role!) on FIELD_DEFINITION enum Role { ADMIN } type Query { value: Int @auth(role: \"ADMIN\") }",
        "directive @auth(role: Int!) on FIELD_DEFINITION type Query { value: Int @auth }",
        "directive @auth on OBJECT type Query @auth { value: Int } extend type Query @auth",
        "directive @a @b on DIRECTIVE_DEFINITION directive @b @a on DIRECTIVE_DEFINITION type Query { value: Int }",
        "directive @a(input: Policy) on INPUT_OBJECT input Policy @a { value: Int } type Query { value: Int }",
    ] {
        std::assert_matches!(
            crate::generate(schema, "query Q { value }"),
            Err(Error::Validation { .. }),
            "{schema}"
        );
    }
}
#[test]
fn decoders_cover_schema_applications_and_operation_locations_only() {
    let code = crate::generation::Options::builder()
        .operation_directives(true)
        .build()
        .generate_text(
            "directive @used on FIELD_DEFINITION
             directive @unused on FIELD_DEFINITION
             directive @runtime on QUERY
             type Query { value: Int @used }",
            "query Q { value }",
        )
        .unwrap();
    let file = syn::parse_file(&code).unwrap();
    let module = file
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "directives" => Some(module),
            _ => None,
        })
        .unwrap();
    let mut decoders = module
        .content
        .as_ref()
        .unwrap()
        .1
        .iter()
        .filter_map(|item| match item {
            syn::Item::Fn(function)
                if function
                    .sig
                    .ident
                    .to_string()
                    .starts_with("__gqlift_decode_") =>
            {
                Some(function.sig.ident.to_string())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    decoders.sort();
    assert_eq!(
        decoders,
        [
            "__gqlift_decode_directive_runtime",
            "__gqlift_decode_directive_used",
            "__gqlift_decode_operation",
            "__gqlift_decode_values_runtime",
            "__gqlift_decode_values_used"
        ]
    );
}

#[test]
fn schema_only_custom_scalars_do_not_force_subscription_input_reborrowing() {
    let code = crate::generation::Options::builder()
        .scalars(&[("Label".into(), "crate::Label".into())])
        .runtime_dispatch(true)
        .operation_directives(true)
        .build()
        .generate_text(
            "scalar Label input Policy { label: Label! }
             directive @policy(value: Policy!) on FIELD_DEFINITION
             type Query { value: Int }
             type Subscription { events(count: Int): String! @policy(value: {label: \"audit\"}) }",
            "subscription S($count: Int) { events(count: $count) }",
        )
        .unwrap();
    assert!(!code.contains("let reborrowed_inputs"));
    assert!(!code.contains("let reborrowed_arguments"));
    let file = syn::parse_file(&code).unwrap();
    let module = file
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "directives" => Some(module),
            _ => None,
        })
        .unwrap();
    let operation = module
        .content
        .as_ref()
        .unwrap()
        .1
        .iter()
        .find_map(|item| match item {
            syn::Item::Enum(item) if item.ident == "OperationDirective" => Some(item),
            _ => None,
        })
        .unwrap();
    assert!(
        !operation
            .variants
            .iter()
            .any(|variant| variant.ident == "Policy")
    );
}

#[test]
fn directive_decoder_names_do_not_collide_with_operation_or_values_prefixes() {
    let schema = r"
        directive @operation on QUERY | FIELD_DEFINITION
        directive @foo on QUERY | FIELD_DEFINITION
        directive @values_foo on QUERY | FIELD_DEFINITION
        type Query { value: String! @operation @foo @values_foo }
    ";
    let generated = crate::generation::Options::builder()
        .operation_directives(true)
        .build()
        .generate_text(schema, "query Read @operation @foo @values_foo { value }")
        .unwrap();
    let file = syn::parse_file(&generated).unwrap();
    let module = file
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "directives" => Some(module),
            _ => None,
        })
        .unwrap();
    let mut names = std::collections::BTreeSet::new();
    for item in &module.content.as_ref().unwrap().1 {
        if let syn::Item::Fn(function) = item {
            let ident = function.sig.ident.to_string();
            assert!(
                names.insert(ident.clone()),
                "duplicate generated function {ident} in mod directives"
            );
        }
    }
    assert!(names.contains("__gqlift_decode_operation"));
    assert!(names.contains("__gqlift_decode_directive_operation"));
    assert!(names.contains("__gqlift_decode_values_foo"));
    assert!(names.contains("__gqlift_decode_directive_values_foo"));
}
