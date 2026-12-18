//! Names shared by resolver contracts and both dispatch representations.

use std::collections::BTreeMap;

use apollo_compiler::{ExecutableDocument, Schema};
use heck::{ToSnakeCase, ToUpperCamelCase};
use proc_macro2::Ident;
use quote::format_ident;
use snafu::ResultExt;

use super::{
    SchemaAnalysis,
    types::{abstract_type, builtin, members},
};
use crate::{Error, InvalidRustNameSnafu, NameCollisionSnafu};

// Convert the initial digit run separately: heck would otherwise turn
// `1455Filter` into `1455filter`, losing the type/module distinction.
fn leading_digits(name: &str) -> (&str, &str) {
    let name = name.trim_start_matches('_');
    let end = name.bytes().take_while(u8::is_ascii_digit).count();
    name.split_at(end)
}

fn camel_case(name: &str) -> String {
    let (digits, rest) = leading_digits(name);
    format!("{digits}{}", rest.to_upper_camel_case())
}

pub(super) fn snake_case(name: &str) -> String {
    let (digits, rest) = leading_digits(name);
    let rest = rest.to_snake_case();
    if digits.is_empty() || rest.is_empty() {
        format!("{digits}{rest}")
    } else {
        format!("{digits}_{rest}")
    }
}

fn escape(name: &str, converted: String) -> String {
    if converted.is_empty() {
        // Rust reserves `_` itself. Other underscore-only operation names can
        // retain their spelling; ambiguous combinations are rejected as usual.
        if name == "_" {
            "__".to_owned()
        } else {
            name.to_owned()
        }
    } else if converted.starts_with(|c: char| c.is_ascii_digit()) {
        format!("_{converted}")
    } else {
        converted
    }
}

pub(super) fn type_name(name: &str) -> String {
    let ident = escape(name, camel_case(name));
    if ident == "Self" {
        "Self_".to_owned()
    } else {
        ident
    }
}

pub(super) fn type_ident(name: &str) -> Ident {
    format_ident!("{}", type_name(name))
}

pub(super) fn abstract_module(schema: &Schema, name: &str) -> &'static str {
    if schema.types[name].as_interface().is_some() {
        "interfaces"
    } else {
        "unions"
    }
}

pub(super) fn model(name: &str) -> Ident {
    // The prefix handles digits; type-name validation catches model collisions.
    format_ident!("Model{}", camel_case(name))
}

pub(super) fn allow_generated_lints(item: &mut syn::Item) {
    // Apply this at top-level declarations so private `mod schema` blocks do not
    // require `#[allow(dead_code)]` and escaped GraphQL names work without lint
    // noise from application code. Use allow rather than expect because the
    // lints that fire depend on the schema and how the application uses it.
    let attrs = match item {
        syn::Item::Const(item) => &mut item.attrs,
        syn::Item::Enum(item) => &mut item.attrs,
        syn::Item::ExternCrate(item) => &mut item.attrs,
        syn::Item::Fn(item) => &mut item.attrs,
        syn::Item::ForeignMod(item) => &mut item.attrs,
        syn::Item::Impl(item) => &mut item.attrs,
        // Lint attributes apply to macro definitions, but not invocations.
        syn::Item::Macro(item) if item.ident.is_some() => &mut item.attrs,
        syn::Item::Mod(item) => &mut item.attrs,
        syn::Item::Static(item) => &mut item.attrs,
        syn::Item::Struct(item) => &mut item.attrs,
        syn::Item::Trait(item) => &mut item.attrs,
        syn::Item::TraitAlias(item) => &mut item.attrs,
        syn::Item::Type(item) => &mut item.attrs,
        syn::Item::Union(item) => &mut item.attrs,
        syn::Item::Use(item) => &mut item.attrs,
        _ => return,
    };
    attrs.push(syn::parse_quote! {
        #[allow(
            dead_code,
            non_camel_case_types,
            non_snake_case,
            non_upper_case_globals,
            unused_imports,
            unused_macros,
            unused_mut,
            unused_variables,
            clippy::allow_attributes,
            clippy::style,
            clippy::complexity,
            clippy::pedantic,
            reason = "Generated schema code may expose unused APIs, escaped GraphQL names, and mechanical patterns."
        )]
    });
}

pub(super) fn method(field: &str) -> Ident {
    format_ident!("resolve_{}", snake_case(field))
}

fn object_module_name(name: &str) -> String {
    // Preserve the established module spelling for numeric and underscore-only names.
    if name.chars().all(|c| c == '_' || c.is_ascii_digit()) {
        return format!("{}_", escape(name, snake_case(name)));
    }
    if let Some(name) = name.strip_prefix("__") {
        return format!("__{}", snake_case(name));
    }
    identifier_name(name)
}

pub(crate) fn is_rust_identifier(name: &str) -> bool {
    // syn accepts `gen` as a plain identifier, but Rust 2024 reserves it.
    name != "gen" && syn::parse_str::<Ident>(name).is_ok()
}

pub(super) fn escape_keyword(name: String) -> String {
    if is_rust_identifier(&name) {
        name
    } else {
        format!("r#{name}")
    }
}

fn identifier_name(name: &str) -> String {
    let name = escape(name, snake_case(name));
    match name.as_str() {
        "self" | "super" | "crate" => format!("{name}_"),
        _ => escape_keyword(name),
    }
}

pub(super) fn object_module(name: &str) -> Ident {
    syn::parse_str(&object_module_name(name)).expect("validated object module name")
}

pub(super) fn input_field(name: &str) -> Result<Ident, Error> {
    let rust_name = identifier_name(name);
    Ok(syn::parse_str(&rust_name).context(InvalidRustNameSnafu {
        graphql_name: format!("input field {name}"),
        rust_name,
    })?)
}

pub(super) fn field_context(name: &str) -> Ident {
    if let Some(name) = name.strip_prefix("__") {
        return format_ident!("__{}", camel_case(name));
    }
    format_ident!("{}", type_name(name))
}

pub(super) fn operation(name: &str) -> Result<Ident, Error> {
    let rust_name = escape_keyword(escape(name, snake_case(name)));
    Ok(syn::parse_str(&rust_name).context(InvalidRustNameSnafu {
        graphql_name: format!("operation {name}"),
        rust_name,
    })?)
}

pub(super) fn validate_operations(document: &ExecutableDocument) -> Result<(), Error> {
    let mut names = BTreeMap::new();
    for operation_definition in document.operations.iter() {
        if let Some(name) = &operation_definition.name {
            register(
                &mut names,
                "operations",
                operation(name)?.to_string(),
                format!("operation {name}"),
            )?;
        }
    }
    Ok(())
}

pub(super) fn register(
    names: &mut BTreeMap<String, String>,
    namespace: &str,
    rust_name: String,
    graphql_name: String,
) -> Result<(), Error> {
    syn::parse_str::<Ident>(&rust_name).context(InvalidRustNameSnafu {
        graphql_name: graphql_name.clone(),
        rust_name: rust_name.clone(),
    })?;
    if let Some(first) = names.insert(rust_name.clone(), graphql_name.clone()) {
        NameCollisionSnafu {
            namespace,
            rust_name,
            first,
            second: graphql_name,
        }
        .fail()?;
    }
    Ok(())
}

pub(super) fn validate(analysis: &SchemaAnalysis<'_>) -> Result<(), Error> {
    let schema = analysis.schema;
    let mut models = BTreeMap::new();
    let mut objects = BTreeMap::new();
    let mut root_types = BTreeMap::new();
    let mut abstract_types = BTreeMap::new();
    for owner in &analysis.reachable {
        if builtin(owner) {
            continue;
        }
        if abstract_type(schema, owner) {
            for prefix in ["Columns", "Layout"] {
                register(
                    &mut root_types,
                    "schema",
                    format!("{prefix}_{owner}"),
                    owner.clone(),
                )?;
            }
            let module = abstract_module(schema, owner);
            register(
                abstract_types.entry(module).or_default(),
                module,
                type_ident(owner).to_string(),
                owner.clone(),
            )?;
            let mut variants = BTreeMap::new();
            for member in members(schema, owner) {
                register(
                    &mut variants,
                    &format!("{module}::{}", type_ident(owner)),
                    type_ident(&member).to_string(),
                    member,
                )?;
            }
            continue;
        }
        if !analysis.operation_roots.contains(owner) {
            register(
                &mut models,
                "Schema",
                model(owner).to_string(),
                owner.clone(),
            )?;
        }
        let module = object_module_name(owner);
        register(&mut objects, "objects", module.clone(), owner.clone())?;
        // Each group has its own trait, but all groups share the object's field contexts.
        let mut methods = BTreeMap::new();
        let context_namespace = format!("objects::{module}::context");
        let mut contexts = BTreeMap::new();
        for (field, _) in &schema.types[owner.as_str()].as_object().unwrap().fields {
            let declaration = format!("{owner}.{field}");
            let resolver = if super::types::subscription_root(schema, owner) {
                super::subscriptions::method(field)
            } else {
                method(field)
            };
            let group = analysis.groups.get(owner, field);
            let (namespace, names) = methods.entry(group).or_insert_with(|| {
                let namespace = match group {
                    Some(group) => format!("objects::{module}::groups::{group}"),
                    None => format!("objects::{module}::Resolvers"),
                };
                (namespace, BTreeMap::new())
            });
            register(names, namespace, resolver.to_string(), declaration.clone())?;
            register(
                &mut contexts,
                &context_namespace,
                field_context(field).to_string(),
                declaration,
            )?;
        }
    }
    Ok(())
}
