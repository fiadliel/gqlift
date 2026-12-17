//! Generated input contracts and static connections to shared coercion rules.

mod arguments;
mod descriptors;
mod executable;
mod operation;

use std::collections::BTreeSet;

use apollo_compiler::ast::InputValueDefinition;
pub(super) use arguments::{ArgumentBuffers, contracts, view_method};
pub(super) use descriptors::{default, descriptor};
pub(super) use operation::operation;

use super::{
    Error, Ident, Schema, TokenStream, Type, format_ident, names, native as native_api, quote,
    scalars,
    types::{named, nullable, scalar, text},
};

enum Presence {
    Required,
    Defaulted,
    Optional,
}

fn presence(argument: &InputValueDefinition) -> Presence {
    if !nullable(&argument.ty) {
        Presence::Required
    } else if argument.default_value.is_some() {
        Presence::Defaulted
    } else {
        Presence::Optional
    }
}

pub(super) fn is_defaulted(argument: &InputValueDefinition) -> bool {
    matches!(presence(argument), Presence::Defaulted)
}

pub(super) fn decode_argument(
    schema: &Schema,
    argument: &InputValueDefinition,
    value: &TokenStream,
    prefix: &TokenStream,
) -> TokenStream {
    let rust = owned(schema, &argument.ty, true, prefix);
    decode_argument_as(schema, argument, value, prefix, &rust)
}

/// Reuse argument decoding where the destination supplies the concrete lifetime.
pub(super) fn decode_argument_as(
    schema: &Schema,
    argument: &InputValueDefinition,
    value: &TokenStream,
    prefix: &TokenStream,
    rust: &TokenStream,
) -> TokenStream {
    if uses_codec(schema, &argument.ty) {
        let codec = codec(schema, &argument.ty, true, prefix);
        let name = argument.name.as_str();
        return match presence(argument) {
            Presence::Required => {
                quote!(::gqlift::wiring::input::required_cached::<#codec, _>(#name, #value, scalar_cache)?)
            }
            Presence::Optional => {
                quote!(::gqlift::wiring::input::decode_cached::<#codec, _>(#name, #value, scalar_cache)?)
            }
            Presence::Defaulted => {
                quote!(::gqlift::wiring::input::defaulted_cached::<#codec, _>(#name, #value, scalar_cache)?)
            }
        };
    }
    match presence(argument) {
        Presence::Required => quote!(::gqlift::wiring::input::required::<#rust>(#value)),
        Presence::Optional => quote!(::gqlift::wiring::input::optional::<#rust>(#value)),
        Presence::Defaulted => {
            let name = argument.name.as_str();
            quote!(::gqlift::wiring::input::defaulted::<#rust>(#name, #value)?)
        }
    }
}

pub(super) fn field_name(name: &str) -> Result<Ident, Error> {
    names::input_field(name)
}

pub(super) fn values(owner: &str, field: &str, prefix: &TokenStream) -> TokenStream {
    let module = names::object_module(owner);
    let name = format_ident!("Values_{}", names::field_context(field));
    quote!(#prefix objects::#module::#name)
}

pub(super) fn slot(index: usize) -> Ident {
    format_ident!("arguments_{index}")
}

pub(super) fn borrows(schema: &Schema, ty: &Type) -> bool {
    fn visit(schema: &Schema, ty: &Type, seen: &mut BTreeSet<String>) -> bool {
        if text(ty) || scalars::custom(schema, named(ty)) {
            return true;
        }
        let name = named(ty);
        if !seen.insert(name.to_owned()) {
            return false;
        }
        schema.types[name].as_input_object().is_some_and(|object| {
            object
                .fields
                .values()
                .any(|field| visit(schema, &field.ty, seen))
        })
    }
    visit(schema, ty, &mut BTreeSet::new())
}

pub(super) fn has_custom(schema: &Schema, ty: &Type) -> bool {
    fn visit(schema: &Schema, name: &str, seen: &mut BTreeSet<String>) -> bool {
        if scalars::custom(schema, name) {
            return true;
        }
        if !seen.insert(name.to_owned()) {
            return false;
        }
        schema.types[name].as_input_object().is_some_and(|object| {
            object
                .fields
                .values()
                .any(|field| visit(schema, named(&field.ty), seen))
        })
    }
    visit(schema, named(ty), &mut BTreeSet::new())
}

pub(super) fn uses_codec(schema: &Schema, ty: &Type) -> bool {
    scalars::custom(schema, named(ty)) || schema.types[named(ty)].as_input_object().is_some()
}

/// Typed adapters retain actual Rust values while composing lists and objects.
pub(super) fn codec(schema: &Schema, ty: &Type, top: bool, prefix: &TokenStream) -> TokenStream {
    let value = match ty {
        Type::List(inner) | Type::NonNullList(inner) => {
            let item = codec(schema, inner, false, prefix);
            quote!(::gqlift::wiring::input::List<#item>)
        }
        _ if scalars::custom(schema, named(ty)) => {
            let ident = scalars::codec_ident(named(ty));
            quote!(#prefix __gqlift_scalar_inputs::#ident)
        }
        _ if schema.types[named(ty)].as_input_object().is_some() => {
            let ident = format_ident!("Codec_{}", named(ty));
            quote!(#prefix inputs::values::#ident)
        }
        _ => {
            let native = native(schema, ty, true, prefix);
            let value = owned(schema, ty, true, prefix);
            quote!(::gqlift::wiring::input::Builtin<#native, #value>)
        }
    };
    if !top && nullable(ty) {
        quote!(::gqlift::wiring::input::Nullable<#value>)
    } else {
        value
    }
}

pub(super) fn native_value(
    schema: &Schema,
    ty: &Type,
    name: &str,
    value: &TokenStream,
    required: bool,
    prefix: &TokenStream,
) -> TokenStream {
    if !uses_codec(schema, ty) {
        return native_api::value(value, required);
    }
    let codec = codec(schema, ty, true, prefix);
    let value = if required {
        quote!(::gqlift::input::Input::Value(#value))
    } else {
        value.clone()
    };
    quote!(::gqlift::wiring::input::encode_with::<#codec>(#name, #value)?)
}

pub(super) fn owned(schema: &Schema, ty: &Type, top: bool, prefix: &TokenStream) -> TokenStream {
    rust_type(schema, ty, top, prefix, true)
}

pub(super) fn native(schema: &Schema, ty: &Type, top: bool, prefix: &TokenStream) -> TokenStream {
    rust_type(schema, ty, top, prefix, false)
}

/// Reborrow a stored coerced value (`&'a T<'input>`) to `T<'a>` using `Scalar::borrow`.
pub(super) fn reborrow_value(
    schema: &Schema,
    ty: &Type,
    top: bool,
    value: &TokenStream,
    prefix: &TokenStream,
) -> TokenStream {
    if !top && nullable(ty) {
        let inner = reborrow_value(schema, ty, true, &quote!(value), prefix);
        return quote!((#value).as_ref().map(|value| #inner));
    }
    match ty {
        Type::List(inner) | Type::NonNullList(inner) => {
            let item = reborrow_value(schema, inner, false, &quote!(value), prefix);
            quote!((#value).iter().map(|value| #item).collect())
        }
        Type::Named(name) | Type::NonNullNamed(name) => {
            if scalars::custom(schema, name) {
                let ident = names::type_ident(name);
                quote!(<#prefix scalars::#ident as ::gqlift::scalar::Scalar>::borrow(#value))
            } else if text(ty) {
                quote!(::std::borrow::Cow::Borrowed((#value).as_ref()))
            } else if schema.types[name].as_input_object().is_some() {
                if has_custom(schema, ty) {
                    quote!((#value).__gqlift_reborrow())
                } else {
                    quote!(::std::clone::Clone::clone(#value))
                }
            } else {
                quote!(*(#value))
            }
        }
    }
}

pub(super) fn reborrow_field(
    schema: &Schema,
    field: &InputValueDefinition,
    access: &TokenStream,
    prefix: &TokenStream,
    boxed: bool,
) -> TokenStream {
    let wrap_box = |expr: TokenStream| {
        if boxed {
            quote!(::std::boxed::Box::new(#expr))
        } else {
            expr
        }
    };
    match presence(field) {
        Presence::Required => {
            let ref_expr = if boxed {
                quote!(#access.as_ref())
            } else {
                quote!(&#access)
            };
            wrap_box(reborrow_value(schema, &field.ty, true, &ref_expr, prefix))
        }
        Presence::Defaulted => {
            let inner = wrap_box(reborrow_value(
                schema,
                &field.ty,
                true,
                &quote!(value),
                prefix,
            ));
            if boxed {
                quote!(#access.as_deref().map(|value| #inner))
            } else {
                quote!(#access.as_ref().map(|value| #inner))
            }
        }
        Presence::Optional => {
            let ref_expr = if boxed {
                quote!(value.as_ref())
            } else {
                quote!(value)
            };
            let inner = wrap_box(reborrow_value(schema, &field.ty, true, &ref_expr, prefix));
            quote!(match &#access {
                ::gqlift::input::Input::Missing => ::gqlift::input::Input::Missing,
                ::gqlift::input::Input::Null => ::gqlift::input::Input::Null,
                ::gqlift::input::Input::Value(value) => ::gqlift::input::Input::Value(#inner),
            })
        }
    }
}

fn rust_type(
    schema: &Schema,
    ty: &Type,
    top: bool,
    prefix: &TokenStream,
    coerced: bool,
) -> TokenStream {
    let value = match ty {
        Type::Named(name) | Type::NonNullNamed(name) => {
            if scalars::custom(schema, name) {
                let ident = names::type_ident(name);
                quote!(<#prefix scalars::#ident as ::gqlift::scalar::Scalar>::Value<'a>)
            } else {
                scalar(name.as_str()).unwrap_or_else(|| {
                    let ident = names::type_ident(name);
                    if schema.types[name].as_input_object().is_some() {
                        let lifetime = borrows(schema, ty).then(|| quote!(<'a>));
                        if coerced {
                            quote!(#prefix inputs::values::#ident #lifetime)
                        } else {
                            quote!(#prefix inputs::#ident #lifetime)
                        }
                    } else {
                        quote!(#prefix enums::#ident)
                    }
                })
            }
        }
        Type::List(inner) | Type::NonNullList(inner) => {
            let item = rust_type(schema, inner, false, prefix, coerced);
            quote!(::std::vec::Vec<#item>)
        }
    };
    if !top && nullable(ty) {
        quote!(::std::option::Option<#value>)
    } else {
        value
    }
}
