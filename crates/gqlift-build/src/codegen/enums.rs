//! Typed enum leaves and their exact GraphQL names.

use std::collections::{BTreeMap, BTreeSet};

use apollo_compiler::schema::EnumType;
use syn::{ext::IdentExt, parse::Parser};

use super::{Error, Schema, TokenStream, names, quote, types::builtin};
use crate::{ConfigError, EnumMapping, EnumMappingReason as Reason};

pub(super) fn definitions(schema: &Schema) -> impl Iterator<Item = &EnumType> {
    schema
        .types
        .iter()
        .filter(|(name, _)| !builtin(name))
        .filter_map(|(_, ty)| ty.as_enum())
}

pub(super) fn descriptor(definition: &EnumType) -> TokenStream {
    let name = definition.name.as_str();
    let values = definition.values.keys().map(apollo_compiler::Name::as_str);
    quote!(::gqlift::wiring::input::Enum { name: #name, values: &[#(#values,)*] })
}

pub(super) fn generate(
    schema: &Schema,
    mappings: &[(String, EnumMapping)],
) -> Result<TokenStream, Error> {
    let mut types = BTreeMap::new();
    let mut contracts = Vec::new();
    for definition in definitions(schema) {
        let name = definition.name.as_str();
        names::register(&mut types, "enums", names::type_name(name), name.to_owned())?;
        let ty = names::type_ident(name);
        let mut variants = BTreeMap::new();
        let mut members = Vec::new();
        let mut wire_names = Vec::new();
        let mut all = Vec::new();
        let mut decode = Vec::new();
        for value in definition.values.keys() {
            names::register(
                &mut variants,
                &format!("enums::{ty}"),
                names::field_context(value).to_string(),
                format!("{name}.{value}"),
            )?;
            let variant = names::field_context(value);
            let value = value.as_str();
            let docs = format!("GraphQL value `{value}`.");
            members.push(quote!(#[doc = #docs] #variant,));
            wire_names.push(quote!(Self::#variant => #value,));
            decode.push(quote!(#value => ::std::result::Result::Ok(Self::#variant),));
            all.push(quote!(Self::#variant));
        }
        let docs =
            format!("The GraphQL enum `{name}`, for arguments, variables, and resolver outputs.");
        contracts.push(quote! {
            #[doc = #docs]
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
            pub enum #ty { #(#members)* }
            impl #ty {
                /// All values in generated variant order.
                pub const ALL: &'static [Self] = &[#(#all,)*];
                /// The exact GraphQL spelling, independent of the Rust variant name.
                #[must_use]
                pub const fn as_str(self) -> &'static str { match self { #(#wire_names)* } }
            }
            impl ::std::fmt::Display for #ty {
                fn fmt(&self, formatter: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                    formatter.write_str(self.as_str())
                }
            }
            impl ::std::str::FromStr for #ty {
                type Err = ::gqlift::input::EnumParseError;
                fn from_str(value: &str) -> ::std::result::Result<Self, ::gqlift::input::EnumParseError> {
                    match value {
                        #(#decode)*
                        _ => ::std::result::Result::Err(::gqlift::input::EnumParseError::new(#name, value)),
                    }
                }
            }
            impl ::std::convert::TryFrom<&str> for #ty {
                type Error = ::gqlift::input::EnumParseError;
                fn try_from(value: &str) -> ::std::result::Result<Self, ::gqlift::input::EnumParseError> { value.parse() }
            }
            impl ::gqlift::wiring::output::__member::Target for #ty {
                type Rule = ::gqlift::wiring::output::__member::CopyValue<Self>;
            }
            ::gqlift::wiring::output::impl_into_value_codec!(#ty, 'a => Self);
            impl<'a> ::gqlift::wiring::output::IntoValue<'a> for #ty {
                fn into_value(self) -> ::std::result::Result<::gqlift::wiring::output::Value<'a>, ::gqlift::ResolverError> {
                    ::std::result::Result::Ok(::gqlift::wiring::output::Value::Enum(self.as_str()))
                }
            }
            impl<'a> ::gqlift::wiring::input::IntoInput<'a> for #ty {
                fn into_input(self) -> ::gqlift::input::Value<'a> {
                    ::gqlift::input::Value::Enum(::std::borrow::Cow::Borrowed(self.as_str()))
                }
            }
            impl ::gqlift::wiring::input::Decode<'_> for #ty {
                fn decode(value: ::gqlift::input::Value<'_>) -> Self {
                    let ::gqlift::input::Value::Enum(value) = value else { panic!("validated enum input") };
                    value.as_ref().parse().expect("validated enum value")
                }
            }
        });
    }
    let mut mapped = BTreeSet::new();
    for (name, mapping) in mappings {
        let invalid = |reason| ConfigError::EnumMapping {
            name: name.clone(),
            reason,
        };
        if !mapped.insert(name) {
            return Err(invalid(Reason::Duplicate).into());
        }
        let definition = schema
            .types
            .get(name.as_str())
            .filter(|_| !builtin(name))
            .and_then(|ty| ty.as_enum())
            .ok_or_else(|| invalid(Reason::InvalidTarget))?;
        contracts.push(conversions(definition, mapping).map_err(invalid)?);
    }
    Ok(quote! {
        /// Schema enums shared by native variables, arguments, and resolver outputs.
        pub mod enums { #(#contracts)* }
    })
}

fn conversions(definition: &EnumType, mapping: &EnumMapping) -> Result<TokenStream, Reason> {
    let domain = syn::Path::parse_mod_style
        .parse_str(&mapping.path)
        .ok()
        .filter(|path| {
            path.segments
                .iter()
                .all(|segment| segment.ident != "Self" && segment.ident != "gen")
                && path
                    .segments
                    .last()
                    .is_some_and(|last| names::is_rust_identifier(&last.ident.to_string()))
        })
        .ok_or_else(|| Reason::InvalidPath {
            path: mapping.path.clone(),
        })?;
    let mut overrides = BTreeMap::new();
    for (value, variant) in &mapping.variants {
        if !definition.values.contains_key(value.as_str()) {
            return Err(Reason::UnknownValue {
                value: value.clone(),
            });
        }
        let ident = syn::parse_str::<syn::Ident>(variant)
            .ok()
            .filter(|ident| ident != "gen")
            .ok_or_else(|| Reason::InvalidVariant {
                value: value.clone(),
                variant: variant.clone(),
            })?;
        if overrides.insert(value.as_str(), ident).is_some() {
            return Err(Reason::DuplicateValue {
                value: value.clone(),
            });
        }
    }

    let ty = names::type_ident(definition.name.as_str());
    let mut targets = BTreeMap::new();
    let mut to_schema = Vec::new();
    let mut to_domain = Vec::new();
    for value in definition.values.keys() {
        let generated = names::field_context(value);
        let variant = overrides.get(value.as_str()).unwrap_or(&generated);
        let key = variant.unraw().to_string();
        if let Some(first) = targets.insert(key.clone(), value.as_str()) {
            return Err(Reason::DuplicateVariant {
                first: first.to_owned(),
                second: value.to_string(),
                variant: key,
            });
        }
        to_schema.push(quote!(#domain::#variant => Self::#generated,));
        to_domain.push(quote!(#ty::#generated => Self::#variant,));
    }
    // The local enum as projection mode lets a foreign domain enum implement
    // Project without conflicting with the normal CopyValue implementation.
    Ok(quote! {
        impl ::std::convert::From<&#domain> for #ty {
            fn from(value: &#domain) -> Self {
                match value { #(#to_schema)* }
            }
        }
        impl ::std::convert::From<#domain> for #ty {
            fn from(value: #domain) -> Self {
                <Self as ::std::convert::From<&#domain>>::from(&value)
            }
        }
        impl ::std::convert::From<#ty> for #domain {
            fn from(value: #ty) -> Self {
                match value { #(#to_domain)* }
            }
        }
        impl<'a> ::gqlift::wiring::output::__member::Project<
            'a, ::gqlift::wiring::output::__member::CopyValue<#ty>, #ty
        > for #domain {
            type Value = #ty;
            fn project(&'a self) -> #ty {
                <#ty as ::std::convert::From<&#domain>>::from(self)
            }
        }
    })
}
