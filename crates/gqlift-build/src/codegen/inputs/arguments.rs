//! Schema-level per-field argument views (`args::*`) and owned buffers (`Values_*`).

use std::collections::BTreeMap;

use apollo_compiler::ast::{FieldDefinition, InputValueDefinition};

use super::super::{
    Error, Ident, Schema, TokenStream, Type, format_ident, names, quote, scalars,
    types::{named, text},
};
use super::{
    Presence, decode_argument, default, descriptor, field_name, has_custom, owned, presence,
};

fn object(schema: &Schema, ty: &Type) -> bool {
    matches!(ty, Type::Named(_) | Type::NonNullNamed(_))
        && (schema.types[named(ty)].as_input_object().is_some()
            || scalars::custom(schema, named(ty)))
}

fn view_type(schema: &Schema, ty: &Type, prefix: &TokenStream) -> TokenStream {
    match ty {
        Type::List(inner) | Type::NonNullList(inner) => {
            let item = owned(schema, inner, false, prefix);
            quote!(&'a [#item])
        }
        _ if text(ty) => quote!(&'a str),
        _ if object(schema, ty) => {
            let ty = owned(schema, ty, true, prefix);
            quote!(&'a #ty)
        }
        _ => owned(schema, ty, true, prefix),
    }
}

fn view_signature(schema: &Schema, definition: &FieldDefinition, args: &Ident) -> TokenStream {
    if definition
        .arguments
        .iter()
        .any(|argument| has_custom(schema, &argument.ty))
    {
        // Associated scalar families make containing input objects invariant.
        // Execution already borrows Values<'a> for 'a, so preserve that lifetime
        // instead of requiring the compiler to shorten an opaque family.
        quote!(fn view(&'input self) -> args::#args<'input>)
    } else {
        quote!(fn view<'a>(&'a self) -> args::#args<'a> where 'input: 'a)
    }
}

fn view_access(schema: &Schema, argument: &InputValueDefinition, field: &Ident) -> TokenStream {
    match presence(argument) {
        Presence::Required => match &*argument.ty {
            Type::List(_) | Type::NonNullList(_) => quote!(self.#field.as_slice()),
            _ if text(&argument.ty) => quote!(self.#field.as_ref()),
            _ if object(schema, &argument.ty) => quote!(&self.#field),
            _ => quote!(self.#field),
        },
        Presence::Defaulted => {
            if matches!(&*argument.ty, Type::List(_) | Type::NonNullList(_)) || text(&argument.ty) {
                quote!(self.#field.as_deref())
            } else if object(schema, &argument.ty) {
                quote!(self.#field.as_ref())
            } else {
                quote!(self.#field)
            }
        }
        Presence::Optional => {
            if object(schema, &argument.ty) {
                quote!(self.#field.as_ref())
            } else {
                let conversion = match &*argument.ty {
                    Type::List(_) | Type::NonNullList(_) => quote!(::std::vec::Vec::as_slice),
                    _ if text(&argument.ty) => quote!(::std::convert::AsRef::as_ref),
                    _ => quote!(|value| *value),
                };
                quote!(self.#field.as_ref().map(#conversion))
            }
        }
    }
}

fn binding_contract(
    schema: &Schema,
    definition: &FieldDefinition,
    values: &Ident,
    registered: bool,
) -> Result<TokenStream, Error> {
    let mut definitions = Vec::new();
    let mut conversions = Vec::new();
    for argument in &definition.arguments {
        let ty = descriptor(schema, &argument.ty, &quote!(super::super::))?;
        let default = default(argument.default_value.as_ref())?;
        let name = argument.name.as_str();
        definitions.push(quote!(::gqlift::wiring::input::Argument {
            name: #name, ty: #ty, value: ::gqlift::wiring::input::Expr::Missing, default: #default,
        }));
        let field = field_name(name)?;
        let value = decode_argument(
            schema,
            argument,
            &quote!(arguments.next().expect("schema argument")),
            &quote!(super::super::),
        );
        conversions.push(quote!(#field: #value,));
    }
    let bind = registered.then(|| {
        quote! {
            pub(in super::super) fn bind(
                expressions: &[::gqlift::wiring::input::Expr],
                variables: &[::gqlift::input::Input<::gqlift::input::Value<'a>>],
                scalar_cache: &mut super::super::__gqlift_scalar_inputs::Store<'a>,
            ) -> ::std::result::Result<Self, ::gqlift::input::InputError> {
                let arguments = ::gqlift::wiring::input::bind_argument_expressions_cached(Self::ARGUMENTS, expressions, variables, scalar_cache)?;
                Self::decode(arguments, scalar_cache)
            }
        }
    });
    Ok(quote! {
       impl<'a> #values<'a> {
           pub(in super::super) const ARGUMENTS: &'static [::gqlift::wiring::input::Argument] = &[#(#definitions,)*];
           #bind
           pub(in super::super) fn decode(
               arguments: ::std::vec::Vec<::gqlift::input::Input<::gqlift::input::Value<'a>>>,
               scalar_cache: &super::super::__gqlift_scalar_inputs::Store<'a>,
           ) -> ::std::result::Result<Self, ::gqlift::input::InputError> {
               let mut arguments = arguments.into_iter();
               ::std::result::Result::Ok(Self { #(#conversions)* _lifetime: ::std::marker::PhantomData })
           }
       }
    })
}

pub(in super::super) fn contracts(
    schema: &Schema,
    name: &str,
    definition: &FieldDefinition,
    registered: bool,
    runtime_dispatch: bool,
    emit_reborrow: bool,
) -> Result<(TokenStream, TokenStream), Error> {
    if definition.arguments.is_empty() {
        return Ok((TokenStream::new(), TokenStream::new()));
    }
    let args = names::field_context(name);
    let values = format_ident!("Values_{args}");
    let mut stored = Vec::new();
    let mut borrowed = Vec::new();
    let mut views = Vec::new();
    let mut reborrows = Vec::new();
    let mut parameters = Vec::new();
    let mut fields = Vec::new();
    let mut argument_names = BTreeMap::new();
    let emit_reborrow = emit_reborrow && (registered || runtime_dispatch);
    for argument in &definition.arguments {
        descriptor(schema, &argument.ty, &quote!(super::super::))?;
        let field = field_name(argument.name.as_str())?;
        names::register(
            &mut argument_names,
            &format!("arguments::{name}"),
            field.to_string(),
            argument.name.to_string(),
        )?;
        let own = owned(schema, &argument.ty, true, &quote!(super::super::));
        let view = view_type(schema, &argument.ty, &quote!(super::super::super::));
        let name = &argument.name;
        let docs = match presence(argument) {
            Presence::Required => format!("Argument `{name}`; a required value after coercion."),
            Presence::Defaulted => {
                format!("Argument `{name}`; omission receives the schema default; null is None.")
            }
            Presence::Optional => {
                let fallback = if matches!(&*argument.ty, Type::Named(ty) if ty == "String") {
                    format!(
                        r#" For example, `cx.args.{field}.into_option().unwrap_or("")` defaults both to an empty string."#
                    )
                } else {
                    String::new()
                };
                format!(
                    "For `{name}`, match `cx.args.{field}` against `Input::Missing` (omitted), \
                     `Input::Null` (explicit null), or `Input::Value(value)` (provided).\n\n\
                     Use `cx.args.{field}.into_option()` to map omission and null to `None`.{fallback}"
                )
            }
        };
        let access = view_access(schema, argument, &field);
        fields.push(field.clone());
        views.push(quote!(#access,));
        if emit_reborrow {
            let reborrowed = super::reborrow_field(
                schema,
                argument,
                &quote!(self.#field),
                &quote!(super::super::),
                false,
            );
            reborrows.push(quote!(#field: #reborrowed,));
        }
        let (param_ty, stored_ty) = match presence(argument) {
            Presence::Required => (view, own),
            Presence::Defaulted => (
                quote!(::std::option::Option<#view>),
                quote!(::std::option::Option<#own>),
            ),
            Presence::Optional => (
                quote!(::gqlift::input::Input<#view>),
                quote!(::gqlift::input::Input<#own>),
            ),
        };
        parameters.push(quote!(#field: #param_ty));
        stored.push(quote!(pub(in super::super) #field: #stored_ty,));
        borrowed.push(quote!(#[doc = #docs] pub #field: #param_ty,));
    }
    let bindings = (registered || runtime_dispatch)
        .then(|| binding_contract(schema, definition, &values, registered))
        .transpose()?;
    let reborrow_method = emit_reborrow.then(|| {
        quote! {
            #[must_use]
            pub(in super::super) fn __gqlift_reborrow<'__reborrow>(&'__reborrow self) -> #values<'__reborrow> {
                #values { #(#reborrows)* _lifetime: ::std::marker::PhantomData }
            }
        }
    });
    let view_signature = view_signature(schema, definition, &args);
    Ok((
        quote! {
            /// Borrowed, typed field arguments with checked snake-case names.
            #[derive(Clone, Copy, Debug)]
            pub struct #args<'a> { #(#borrowed)* pub(super) _lifetime: ::std::marker::PhantomData<&'a ()> }
            impl<'a> #args<'a> {
                /// Construct argument views directly, for example in resolver unit tests.
                /// Values must already satisfy GraphQL coercion rules; defaults are not applied.
                #[must_use]
                pub const fn new(#(#parameters),*) -> Self {
                    Self { #(#fields,)* _lifetime: ::std::marker::PhantomData }
                }
            }
        },
        quote! {
            #[derive(Debug)]
            pub(in super::super) struct #values<'a> { #(#stored)* pub(in super::super) _lifetime: ::std::marker::PhantomData<&'a ()> }
            #bindings
            impl<'input> #values<'input> {
                pub(in super::super) #view_signature {
                    args::#args::new(#(#views)*)
                }
                #reborrow_method
            }
        },
    ))
}
