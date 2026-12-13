//! Custom scalar registration, concrete codec aliases, and shared descriptors.

use std::collections::{BTreeMap, BTreeSet};

use snafu::{IntoError, ResultExt};

use super::{
    Error, Schema, TokenStream, format_ident, names, quote,
    types::{named, scalar},
};
use crate::error::{InvalidCodecSnafu, ScalarBindingSnafu};

pub(super) fn custom(schema: &Schema, name: &str) -> bool {
    scalar(name).is_none()
        && schema
            .types
            .get(name)
            .is_some_and(|ty| ty.as_scalar().is_some())
}

fn error(name: &str, reason: crate::ScalarBindingReason) -> Error {
    ScalarBindingSnafu { scalar: name }
        .into_error(reason)
        .into()
}

pub(super) struct Binding<'a> {
    pub(super) name: &'a str,
    ident: super::Ident,
    codec: syn::TypePath,
}

pub(super) fn validate_bindings<'a>(
    schema: &Schema,
    bindings: &'a [(String, String)],
) -> Result<Vec<Binding<'a>>, Error> {
    let mut seen = BTreeMap::new();
    let mut registered = BTreeSet::new();
    let mut validated = Vec::with_capacity(bindings.len());
    for (name, codec) in bindings {
        if !custom(schema, name) {
            return Err(error(name, crate::ScalarBindingReason::InvalidTarget));
        }
        if !registered.insert(name) {
            return Err(error(name, crate::ScalarBindingReason::Duplicate));
        }
        let ident = names::object_trait(name);
        names::register(&mut seen, "scalars", ident.to_string(), name.clone())?;
        let codec: syn::TypePath = syn::parse_str(codec)
            .context(InvalidCodecSnafu {
                codec: codec.as_str(),
            })
            .context(ScalarBindingSnafu {
                scalar: name.as_str(),
            })?;
        validated.push(Binding { name, ident, codec });
    }
    Ok(validated)
}

pub(super) fn generate(bindings: &[Binding<'_>]) -> TokenStream {
    let mut aliases = Vec::new();
    let mut columns = Vec::new();
    let mut initialize = Vec::new();
    let mut validation = Vec::new();
    let mut serialization = Vec::new();
    let mut codecs = Vec::new();
    for Binding { name, ident, codec } in bindings {
        let docs = format!("Rust codec registered for the GraphQL scalar `{name}`.");
        aliases.push(quote!(#[doc = #docs] pub type #ident = #codec;));
        let column_index = columns.len();
        let column = format_ident!("values_{column_index}");
        let binding = codec_ident(name);
        columns.push(quote!(#column: ::gqlift::wiring::input::ScalarValues<<super::scalars::#ident as ::gqlift::scalar::Scalar>::Value<'a>>,));
        initialize.push(quote!(#column: ::gqlift::wiring::input::ScalarValues::default(),));
        validation.push(quote! {
            #name => {
                if let ::gqlift::input::Value::Cached(reference) = value {
                    if reference.column != #column_index { return Err(::gqlift::wiring::input::invalid_binding("cached scalar belongs to another column")); }
                    self.#column.get(reference.index)?;
                    return Ok(::gqlift::input::Value::Cached(reference));
                }
                let value = ::gqlift::wiring::input::parse_custom_cached::<super::scalars::#ident>(value, self)?;
                let index = self.#column.push(value);
                Ok(::gqlift::input::Value::Cached(::gqlift::wiring::input::ScalarRef { column: #column_index, index }))
            }
        });
        serialization.push(quote! {
            #column_index => ::gqlift::wiring::input::serialize_custom_cached::<super::scalars::#ident>(self.#column.cloned(reference.index)?),
        });
        codecs.push(quote! {
            #[doc(hidden)]
            pub struct #binding;
            impl<'a> ::gqlift::wiring::input::Codec<'a> for #binding {
                type Native = <::gqlift::wiring::input::Custom<super::scalars::#ident> as ::gqlift::wiring::input::Codec<'a>>::Native;
                type Coerced = Self::Native;
                fn encode(value: Self::Native) -> Result<::gqlift::input::Value<'a>, ::gqlift::input::InputError> {
                    <::gqlift::wiring::input::Custom<super::scalars::#ident> as ::gqlift::wiring::input::Codec<'a>>::encode(value)
                }
                fn decode(value: ::gqlift::input::Value<'a>) -> Result<Self::Coerced, ::gqlift::input::InputError> {
                    <::gqlift::wiring::input::Custom<super::scalars::#ident> as ::gqlift::wiring::input::Codec<'a>>::decode(value)
                }
            }
            impl<'a> ::gqlift::wiring::input::CachedDecode<'a, Store<'a>> for #binding {
                fn decode_cached(value: ::gqlift::input::Value<'a>, scalars: &Store<'a>) -> Result<Self::Coerced, ::gqlift::input::InputError> {
                    match value {
                        ::gqlift::input::Value::Cached(reference) => {
                            if reference.column != #column_index {
                                return Err(::gqlift::wiring::input::invalid_binding("cached scalar belongs to another column"));
                            }
                            scalars.#column.cloned(reference.index)
                        }
                        value => <Self as ::gqlift::wiring::input::Codec<'a>>::decode(value),
                    }
                }
            }
        });
    }
    let descriptors = bindings
        .iter()
        .map(|binding| descriptor(binding.name, &quote!(super::)))
        .collect::<Vec<_>>();
    let validation = dispatch(&quote!(definition.name), &validation);
    let serialization = dispatch(&quote!(reference.column), &serialization);
    quote! {
        /// Concrete Rust scalar codecs selected by the application's build script.
        pub mod scalars { #(#aliases)* }
        #[doc(hidden)]
        pub mod __gqlift_scalar_inputs {
            #[doc(hidden)]
            pub const DESCRIPTORS: &[::gqlift::wiring::input::CustomScalar] = &[#(#descriptors,)*];
            #[doc(hidden)]
            pub struct Store<'a> { #(#columns)* marker: ::std::marker::PhantomData<&'a ()> }
            impl ::std::default::Default for Store<'_> {
                fn default() -> Self { Self { #(#initialize)* marker: ::std::marker::PhantomData } }
            }
            impl<'a> ::gqlift::wiring::input::ScalarCache<'a> for Store<'a> {
                fn validate(&mut self, definition: &::gqlift::wiring::input::CustomScalar, value: ::gqlift::input::Value<'a>) -> Result<::gqlift::input::Value<'a>, ::gqlift::input::InputError> {
                    #validation
                }
                fn serialize(&self, reference: ::gqlift::wiring::input::ScalarRef) -> Result<::gqlift::scalar::Value<'a>, ::gqlift::input::InputError> {
                    #serialization
                }
            }
            #(#codecs)*
        }
    }
}

fn dispatch(discriminant: &TokenStream, arms: &[TokenStream]) -> TokenStream {
    let invalid = quote!(Err(::gqlift::wiring::input::invalid_binding(
        "scalar is absent from this binding store"
    )));
    if arms.is_empty() {
        invalid
    } else {
        quote!(match #discriminant { #(#arms)* _ => #invalid, })
    }
}

pub(super) fn codec_ident(name: &str) -> proc_macro2::Ident {
    format_ident!("Codec_{}", names::object_trait(name))
}

pub(super) fn require(schema: &Schema, name: &str, bindings: &[Binding<'_>]) -> Result<(), Error> {
    if custom(schema, name) && !bindings.iter().any(|candidate| candidate.name == name) {
        return Err(error(name, crate::ScalarBindingReason::Missing));
    }
    Ok(())
}

pub(super) fn validate_usage(
    schema: &Schema,
    document: &apollo_compiler::ExecutableDocument,
    reachable: &BTreeSet<String>,
    bindings: &[Binding<'_>],
) -> Result<(), Error> {
    for name in reachable {
        if let Some(object) = schema.types[name.as_str()].as_object() {
            for field in object.fields.values() {
                require(schema, named(&field.ty), bindings)?;
                for argument in &field.arguments {
                    require(schema, named(&argument.ty), bindings)?;
                }
            }
        }
    }
    for object in super::input_objects::definitions(schema) {
        for field in object.fields.values() {
            require(schema, named(&field.ty), bindings)?;
        }
    }
    for interface in schema.types.values().filter_map(|ty| ty.as_interface()) {
        for field in interface.fields.values() {
            require(schema, named(&field.ty), bindings)?;
            for argument in &field.arguments {
                require(schema, named(&argument.ty), bindings)?;
            }
        }
    }
    for operation in document.operations.iter() {
        for directive in &operation.directives {
            for argument in &schema.directive_definitions[&directive.name].arguments {
                require(schema, named(&argument.ty), bindings)?;
            }
        }
        for variable in &operation.variables {
            require(schema, named(&variable.ty), bindings)?;
        }
    }
    Ok(())
}

pub(super) fn descriptor(name: &str, prefix: &TokenStream) -> TokenStream {
    let ident = names::object_trait(name);
    quote!(::gqlift::wiring::input::CustomScalar {
        name: #name,
        validate: ::gqlift::wiring::input::validate::<#prefix scalars::#ident>,
    })
}
