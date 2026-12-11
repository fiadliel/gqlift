//! `OneOf` input objects are enums with exactly one non-null payload.

use super::{
    BTreeMap, BTreeSet, Error, Ident, InputObjectType, Schema, TokenStream, Type, descriptor_name,
    field_type, format_ident, inputs, named, names, quote,
};

#[derive(Clone, Copy)]
pub(super) struct Context<'a> {
    pub schema: &'a Schema,
    pub definition: &'a InputObjectType,
    pub boxed: &'a BTreeSet<(String, String)>,
    pub ty: &'a Ident,
    pub module: &'a Ident,
    pub lifetime: Option<&'a TokenStream>,
    pub emit_reborrow: bool,
}

#[allow(
    clippy::too_many_lines,
    reason = "Keep native, validated, and cached OneOf conversions together."
)]
pub(super) fn generate(cx: Context<'_>) -> Result<(TokenStream, TokenStream, TokenStream), Error> {
    let Context {
        schema,
        definition,
        boxed,
        ty,
        module,
        lifetime,
        emit_reborrow,
    } = cx;
    let name = definition.name.as_str();
    let mut variants = BTreeMap::new();
    let mut native_variants = Vec::new();
    let mut value_variants = Vec::new();
    let mut reborrow_variants = Vec::new();
    let mut encode = Vec::new();
    let mut cached_decode = Vec::new();
    let mut fields = Vec::new();
    let emit_reborrow = emit_reborrow
        && definition
            .fields
            .values()
            .any(|field| inputs::has_custom(schema, &field.ty));
    for field in definition.fields.values() {
        let name = field.name.as_str();
        let variant = names::type_name(name);
        names::register(
            &mut variants,
            &format!("inputs::{ty}"),
            variant.clone(),
            name.to_owned(),
        )?;
        let variant = format_ident!("{variant}");
        let recursive = matches!(&*field.ty, Type::Named(_))
            && boxed.contains(&(definition.name.to_string(), named(&field.ty).to_owned()));
        let native = field_type(schema, &field.ty, true, &quote!(super::super::), recursive);
        let owned = field_type(schema, &field.ty, false, &quote!(super::super::), recursive);
        let docs = format!("Select the non-null `{name}` field.");
        native_variants.push(quote!(#[doc = #docs] #variant(#native),));
        value_variants.push(quote!(#[doc = #docs] #variant(#owned),));
        if emit_reborrow {
            let ref_expr = if recursive {
                quote!(value.as_ref())
            } else {
                quote!(value)
            };
            let reborrowed =
                inputs::reborrow_value(schema, &field.ty, true, &ref_expr, &quote!(super::super::));
            let reborrowed = if recursive {
                quote!(::std::boxed::Box::new(#reborrowed))
            } else {
                reborrowed
            };
            reborrow_variants.push(quote!(Self::#variant(value) => #ty::#variant(#reborrowed),));
        }
        let mut codec = inputs::codec(schema, &field.ty, true, &quote!(super::super::));
        if recursive {
            codec = quote!(::gqlift::wiring::input::Boxed<#codec>);
        }
        encode.push(quote! {
            super::#ty::#variant(value) => ::gqlift::input::Value::Object(::std::vec![(
                ::std::borrow::Cow::Borrowed(#name),
                ::gqlift::wiring::input::encode_with::<#codec>(#name, ::gqlift::input::Input::Value(value))?,
            )]),
        });
        cached_decode.push(quote! {
            #name => ::std::result::Result::Ok(#ty::#variant(
                ::gqlift::wiring::input::required_cached::<#codec, _>(#name, value, scalar_cache)?,
            )),
        });
        let descriptor = inputs::descriptor(schema, &field.ty, &quote!(super::))?;
        fields.push(quote!(::gqlift::wiring::input::ObjectField {
            name: #name, ty: #descriptor, default: ::gqlift::wiring::input::Expr::Missing,
        }));
    }
    let docs = format!("Native `{name}` `OneOf` input. Each variant selects one non-null field.");
    let equality = (!definition
        .fields
        .values()
        .any(|field| inputs::has_custom(schema, &field.ty)))
    .then(|| quote!(, PartialEq));
    let native = quote! {
        /// Native `OneOf` input value.
        pub mod #module {
            #[doc = #docs]
            #[derive(Clone, Debug #equality)]
            pub enum #ty #lifetime { #(#native_variants)* }
        }
        #[doc(inline)]
        pub use #module::#ty;
    };
    let docs = format!("Validated `{name}` `OneOf` input, borrowed by resolver arguments.");
    let codec = format_ident!("Codec_{name}");
    let reborrow_impl = emit_reborrow.then(|| {
        quote! {
            impl #ty<'_> {
                #[doc(hidden)]
                #[must_use]
                pub fn __gqlift_reborrow<'__reborrow>(&'__reborrow self) -> #ty<'__reborrow> {
                    match self { #(#reborrow_variants)* }
                }
            }
        }
    });
    let value = quote! {
        #[doc = #docs]
        #[derive(Clone, Debug #equality)]
        pub enum #ty #lifetime { #(#value_variants)* }
        #reborrow_impl
        #[doc(hidden)]
        pub struct #codec;
        impl<'a> ::gqlift::wiring::input::Codec<'a> for #codec {
            type Native = super::#ty #lifetime;
            type Coerced = #ty #lifetime;
            fn encode(value: Self::Native) -> ::std::result::Result<::gqlift::input::Value<'a>, ::gqlift::input::InputError> {
                ::std::result::Result::Ok(match value { #(#encode)* })
            }
            fn decode(value: ::gqlift::input::Value<'a>) -> ::std::result::Result<Self::Coerced, ::gqlift::input::InputError> {
                <Self as ::gqlift::wiring::input::CachedDecode<'a, super::super::__gqlift_scalar_inputs::Store<'a>>>::decode_cached(
                    value, &super::super::__gqlift_scalar_inputs::Store::default(),
                )
            }
        }
        impl<'a> ::gqlift::wiring::input::CachedDecode<'a, super::super::__gqlift_scalar_inputs::Store<'a>> for #codec {
            fn decode_cached(value: ::gqlift::input::Value<'a>, scalar_cache: &super::super::__gqlift_scalar_inputs::Store<'a>) -> ::std::result::Result<Self::Coerced, ::gqlift::input::InputError> {
                let ::gqlift::input::Value::Object(mut fields) = value else {
                    return ::std::result::Result::Err(::gqlift::input::InputError::new(::gqlift::input::InputErrorKind::Type));
                };
                debug_assert_eq!(fields.len(), 1, "validated OneOf field count");
                let (name, value) = fields.pop().expect("validated OneOf field");
                match name.as_ref() { #(#cached_decode)* _ => unreachable!("validated OneOf field name"), }
            }
        }
    };
    let descriptor_name = descriptor_name(name);
    let descriptor = quote! {
        #[doc(hidden)]
        pub const fn #descriptor_name() -> &'static ::gqlift::wiring::input::Object {
            &::gqlift::wiring::input::Object { name: #name, fields: &[#(#fields,)*], one_of: true }
        }
    };
    Ok((native, value, descriptor))
}
