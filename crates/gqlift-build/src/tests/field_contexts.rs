use super::*;

fn query_contract(file: &syn::File) -> &syn::ItemTrait {
    let mut items = &file.items;
    for name in ["objects", "query"] {
        items = items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == name => Some(&module.content.as_ref()?.1),
                _ => None,
            })
            .unwrap();
    }
    items
        .iter()
        .find_map(|item| match item {
            syn::Item::Trait(contract) if contract.ident == "Resolvers" => Some(contract),
            _ => None,
        })
        .unwrap()
}

#[test]
fn aliases_preserve_response_keys_and_resolver_identity() {
    let code = generate(
        "type Query { type: String! }",
        "query match { result: type }",
    )
    .unwrap();
    assert!(code.contains("pub mod r#match"));
    let tokens = syn::parse_file(&code).unwrap();
    let compact = quote::quote!(#tokens).to_string();
    assert!(compact.contains("objects :: query :: Resolvers > :: resolve_type (api , super :: super :: objects :: query :: context :: Type :: < A >"));
    assert!(compact.contains("field (\"result\""));
}

#[test]
fn adding_an_object_field_preserves_existing_scalar_operation_api() {
    fn existing_api(code: &str) -> (String, String) {
        let file = syn::parse_file(code).unwrap();
        let resolver = query_contract(&file)
            .items
            .iter()
            .filter_map(|item| match item {
                syn::TraitItem::Fn(method) => Some(method),
                _ => None,
            })
            .find(|method| method.sig.ident == "resolve_value")
            .unwrap();
        let operations = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "operations" => module.content.as_ref(),
                _ => None,
            })
            .unwrap();
        let operation = operations
            .1
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "q" => Some(module),
                _ => None,
            })
            .unwrap();
        (
            quote::quote!(#resolver).to_string(),
            quote::quote!(#operation).to_string(),
        )
    }
    let before = generate("type Query { value: String! }", "query Q { value }").unwrap();
    let after = generate(
        "type Query { value: String! viewer: Person } type Person { name: String! }",
        "query Q { value }",
    )
    .unwrap();
    assert_eq!(existing_api(&before), existing_api(&after));
}

#[test]
fn rejects_ambiguous_generated_names_before_rust_emission() {
    for (schema, expected) in [
        (
            "type Query { fooBar: String foo_bar: String }",
            "resolve_foo_bar",
        ),
        ("type Query { _id: ID id: ID }", "resolve_id"),
        ("type Query { IPv4: String i_pv4: String }", "resolve_i_pv4"),
        (
            "type Query { a: PersonName b: person_name } type PersonName { id: ID } type person_name { id: ID }",
            "ModelPersonName",
        ),
        ("type Query { foo1: String foo_1: String }", "Foo1"),
        (
            "type Query { a: HitRecord b: hit_record } union HitRecord = Person union hit_record = Person type Person { id: ID }",
            "HitRecord",
        ),
        (
            "type Query { a: NodeRecord b: node_record } interface NodeRecord { id: ID } interface node_record { id: ID } type Person implements NodeRecord & node_record { id: ID }",
            "NodeRecord",
        ),
    ] {
        let error = generate(schema, "query Q { __typename }").unwrap_err();
        let Error::Codegen {
            source:
                CodegenError::NameCollision {
                    rust_name,
                    first,
                    second,
                    ..
                },
        } = error
        else {
            panic!("expected name collision: {error}")
        };
        assert_eq!(rust_name, expected);
        assert_ne!(first, second);
    }
}

#[test]
fn self_field_uses_an_escaped_context_name() {
    let code = generate("type Query { self: ID }", "query Q { self }").unwrap();
    let tokens = syn::parse_file(&code).unwrap();
    assert!(
        quote::quote!(#tokens)
            .to_string()
            .contains("context :: Self_")
    );
}

#[test]
fn collision_errors_name_the_generated_namespace() {
    for (first, second, expected) in [
        (
            "type Query { fooBar: Int foo_bar: Int }",
            "",
            "objects::query::groups::People::resolve_foo_bar",
        ),
        (
            "type Query { fooBar: Int }",
            "extend type Query { foo_bar: Int }",
            "objects::query::context::FooBar",
        ),
        (
            "type Query { a: PersonName b: person_name } type PersonName { id: ID } type person_name { id: ID }",
            "",
            "Schema::ModelPersonName",
        ),
    ] {
        let mut sources = vec![(Path::new("people.graphql"), first.into())];
        if !second.is_empty() {
            sources.push((Path::new("teams.graphql"), second.into()));
        }
        let error = Options::builder()
            .schema_groups(&[
                ("People".into(), "people.graphql".into()),
                ("Teams".into(), "teams.graphql".into()),
            ])
            .build()
            .generate(sources, vec![], None)
            .err()
            .expect("expected a name collision");
        let Error::Codegen { source } = error else {
            panic!("unexpected error: {error}")
        };
        assert!(source.to_string().contains(expected), "{source}");
    }
}

#[test]
fn shared_contexts_only_cover_plain_fields_on_the_same_object() {
    let code = Options::builder()
        .lookahead_fields(&["Query.child".into()])
        .build()
        .generate_text(
            "directive @marked on FIELD_DEFINITION
             type Query { first: Int second: String marked: Int @marked
                          search(id: Int): Int child: Child }
             type Child { first: Int second: Int }",
            "query Read { first second marked search child { first second } }",
        )
        .unwrap();
    assert_eq!(code.matches("pub struct __GqliftContext").count(), 2);
    for name in ["First", "Second"] {
        assert_eq!(code.matches(&format!("pub type {name}<'a, A>")).count(), 2);
        assert_eq!(code.matches(&format!("__gqlift_tags::{name}")).count(), 2);
    }
    for name in ["Marked", "Search", "Child"] {
        assert!(code.contains(&format!("pub struct {name}<'a, A:")));
    }
}

#[test]
fn argument_contexts_share_across_shapes_but_keep_field_specific_inputs() {
    let code = Options::builder()
        .lookahead_fields(&["Query.planned".into()])
        .build()
        .generate_text(
            "directive @marked on FIELD_DEFINITION
             type Query {
                 first: Int second: Int
                 byId(id: ID!): Child byName(name: String): Child
                 marked(id: ID!): Child @marked
                 planned(id: ID!): Child
             }
             type Child { only(id: ID!): Int }",
            "query Read { byName { only(id: 1) } }",
        )
        .unwrap();
    let compact = code.replace(char::is_whitespace, "");
    assert_eq!(compact.matches("pubstruct__GqliftArgsContext<").count(), 1);
    assert_eq!(compact.matches("pubstruct__GqliftContext<").count(), 1);
    for name in ["ById", "ByName"] {
        assert!(compact.contains(&format!(
            "pubtype{name}<'a,A>=__GqliftArgsContext<'a,A,super::args::{name}<'a>>;"
        )));
    }
    for name in ["Marked", "Planned", "Only"] {
        assert!(code.contains(&format!("pub struct {name}<'a, A:")));
        assert!(code.contains(&format!("pub args: super::args::{name}<'a>")));
    }
}

#[test]
fn field_contexts_keep_signatures_stable_when_arguments_are_added() {
    fn resolver(code: &str) -> String {
        let file = syn::parse_file(code).unwrap();
        let contract = query_contract(&file);
        quote::quote!(#contract).to_string()
    }
    let before = generate("type Query { name: String! }", "query Q { name }").unwrap();
    let after = generate(
        "type Query { name(prefix: String): String! }",
        "query Q { name }",
    )
    .unwrap();
    assert_eq!(resolver(&before), resolver(&after));
    assert!(after.contains("pub struct Name<'a, A:"));
    assert!(after.contains("pub args: super::args::Name<'a>"));
    assert!(!after.contains("Args_Query_name"));
    assert!(!after.contains("execute_Q"));
    assert!(!after.contains("Variables_Q"));
    assert!(!after.contains("Storage_Q"));
}

#[test]
fn argument_buffers_group_only_identical_definitions_within_an_owner() {
    let code = Options::builder()
        .runtime_dispatch(true)
        .introspection(false)
        .build()
        .generate_text(
            "directive @marked on ARGUMENT_DEFINITION
             type Query {
                 first(n: Int = 1, s: String): Int
                 changed(n: Int = 2, s: String): Int
                 second(n: Int = 1, s: String): String
                 reversed(s: String, n: Int = 1): Int
                 marked(n: Int = 1 @marked, s: String): Int
                 other: Other
             }
             type Other { third(n: Int = 1, s: String): Int }",
            "query Read { second }",
        )
        .unwrap();
    let compact = code.replace(char::is_whitespace, "").replace(",>", ">");
    assert_eq!(compact.matches("pubstructArguments<'a,Tag>").count(), 1);
    for field in ["First", "Second"] {
        assert!(compact.contains(&format!(
            "pubtype{field}<'a>=__layout_First::Arguments<'a,__layout_First::fields::{field}>;"
        )));
    }
    for field in ["Changed", "Reversed", "Marked", "Third"] {
        assert!(compact.contains(&format!("pubstruct{field}<'a>{{")));
    }
    assert_eq!(compact.matches("fnview<'a,Tag>").count(), 1);
    assert!(compact.contains("typeValues_Second<'a>=Values_First<'a>"));
    for field in ["First", "Changed", "Reversed", "Marked", "Third"] {
        assert!(compact.contains(&format!("structValues_{field}<'a>")));
    }
    assert_eq!(
        compact
            .matches("objects::query::Values_First::decode")
            .count(),
        1
    );
    assert!(!compact.contains("objects::query::Values_Second::decode"));
}

#[test]
fn registered_shards_bind_arguments_when_only_an_alias_is_selected() {
    let code = Options::builder()
        .schema_module("crate::core_schema")
        .build()
        .generate_text(
            "type Query { first(n: Int!): Int second(n: Int!): Int }",
            "query Read { second(n: 2) }",
        )
        .unwrap();
    assert!(code.contains("struct Values_First"));
    assert!(code.contains("type Values_Second"));
    assert_eq!(code.matches("fn bind(").count(), 1);
}

#[test]
fn argument_views_are_scoped_by_object_and_separate_from_context_names() {
    let code = generate(
            "type Query { a: A b: A_B } type A { B_c(value: Int): String B_cArgs: String } type A_B { c(value: Int): String }",
            "query Q { a { B_c(value: 1) B_cArgs } b { c(value: 2) } }",
        ).unwrap();
    assert!(code.contains("pub mod a_b"));
    assert!(code.contains("pub struct BCArgs<'a, A:"));
    assert!(code.contains("pub args: super::args::BC<'a>"));
    assert!(code.contains("pub args: super::args::C<'a>"));
}
