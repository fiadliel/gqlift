//! Shared native field policy and required-field builders.

use std::collections::BTreeMap;

use super::{Error, Ident, TokenStream, Type, format_ident, names, quote, types::nullable};

fn setter_name(name: &Ident) -> Ident {
    if name == "build" {
        format_ident!("build_")
    } else if name.to_string().starts_with('_') {
        // bon strips leading underscores and derives PascalCase state types.
        // A word prefix keeps both setters and state types valid Rust names.
        format_ident!("field{name}")
    } else {
        name.clone()
    }
}

#[derive(Default)]
pub(super) struct Names {
    setters: BTreeMap<String, String>,
    states: BTreeMap<String, String>,
}

pub(super) fn required(ty: &Type, has_default: bool) -> bool {
    !nullable(ty) && !has_default
}

pub(super) fn register_setters(
    seen: &mut Names,
    namespace: &str,
    name: &Ident,
    required: bool,
    graphql_name: &str,
) -> Result<(), Error> {
    let setter = setter_name(name).to_string();
    names::register(
        &mut seen.setters,
        namespace,
        setter.clone(),
        graphql_name.to_owned(),
    )?;
    let raw = setter.strip_prefix("r#").unwrap_or(&setter);
    // For normalized snake-case setters this is also bon's PascalCase rule.
    // bon additionally escapes the reserved associated type name `Self`.
    let state = match names::type_name(raw) {
        name if name == "Self" => "Self_".to_owned(),
        name => name,
    };
    names::register(
        &mut seen.states,
        &format!("{namespace}::State"),
        state,
        graphql_name.to_owned(),
    )?;
    if !required {
        names::register(
            &mut seen.setters,
            namespace,
            format!("maybe_{raw}"),
            graphql_name.to_owned(),
        )?;
    }
    Ok(())
}

pub(super) fn field(name: &Ident, ty: &TokenStream, required: bool, docs: &str) -> TokenStream {
    let (ty, policy) = if required {
        (ty.clone(), quote!(into))
    } else {
        (quote!(::gqlift::input::Input<#ty>), quote!(default, into))
    };
    let setter = setter_name(name);
    // Rename the member so bon's state names follow register_setters too.
    let rename = (setter != *name).then(|| quote!(, name = #setter));
    quote!(#[doc = #docs] #[builder(#policy #rename)] pub #name: #ty,)
}

pub(super) fn value(value: &TokenStream, required: bool) -> TokenStream {
    if required {
        quote!(::gqlift::input::Input::Value(::gqlift::wiring::input::IntoInput::into_input(#value)))
    } else {
        quote!(#value.map(::gqlift::wiring::input::IntoInput::into_input))
    }
}

pub(super) fn contract(
    name: &Ident,
    lifetime: Option<&TokenStream>,
    fields: &[TokenStream],
    has_required: bool,
    partial_eq: bool,
    docs: &str,
) -> TokenStream {
    let default = (!has_required).then(|| quote!(, Default));
    let equality = partial_eq.then(|| quote!(, PartialEq));
    quote! {
        #[doc = #docs]
        #[derive(Clone, Debug #equality, ::gqlift::wiring::bon::Builder #default)]
        #[builder(crate = ::gqlift::wiring::bon)]
        pub struct #name #lifetime { #(#fields)* }
    }
}
