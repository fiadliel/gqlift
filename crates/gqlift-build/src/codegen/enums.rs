//! Typed enum leaves and their exact GraphQL names.

use std::collections::BTreeMap;

use apollo_compiler::schema::EnumType;

use super::types::builtin;
use super::{Error, Schema, TokenStream, names, quote};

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

pub(super) fn generate(schema: &Schema) -> Result<TokenStream, Error> {
    let mut types = BTreeMap::new();
    let mut contracts = Vec::new();
    for definition in definitions(schema) {
        let name = definition.name.as_str();
        names::register(&mut types, "enums", names::type_name(name), name.to_owned())?;
        let ty = names::object_trait(name);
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
    Ok(quote! {
        /// Schema enums shared by native variables, arguments, and resolver outputs.
        pub mod enums { #(#contracts)* }
    })
}
