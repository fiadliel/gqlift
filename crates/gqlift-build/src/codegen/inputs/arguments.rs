//! Schema-level per-field argument views (`args::*`) and owned buffers (`Values_*`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use apollo_compiler::ast::{FieldDefinition, InputValueDefinition};

use super::super::{
    Error, Ident, Schema, SchemaAnalysis, TokenStream, Type, format_ident, names, quote, scalars,
    types::{builtin, named, text},
};
use super::{
    Presence, decode_argument, default, descriptor, field_name, has_custom, owned, presence,
};

/// Group identical definitions within one object. Argument order is significant
/// for positional binding. Apollo compares definitions structurally, ignoring
/// source locations but retaining defaults, directives and descriptions.
#[derive(Default)]
pub(in super::super) struct ArgumentBuffers<'a> {
    aliases: BTreeMap<(&'a str, &'a str), &'a str>,
    views: BTreeMap<(&'a str, &'a str), Vec<&'a str>>,
}

impl<'a> ArgumentBuffers<'a> {
    pub(in super::super) fn new(schema: &'a Schema, reachable: &BTreeSet<String>) -> Self {
        let mut buffers = Self::default();
        for owner in reachable {
            let Some(object) = schema.types[owner.as_str()].as_object() else {
                continue;
            };
            let mut first = HashMap::new();
            for field in object
                .fields
                .values()
                .filter(|field| !field.arguments.is_empty())
            {
                let name = field.name.as_str();
                let buffer = *first.entry(field.arguments.as_slice()).or_insert(name);
                if buffer != name {
                    let owner = object.name.as_str();
                    buffers.aliases.insert((owner, name), buffer);
                    if !builtin(owner) {
                        buffers
                            .views
                            .entry((owner, buffer))
                            .or_insert_with(|| vec![buffer])
                            .push(name);
                    }
                }
            }
        }
        buffers
    }

    pub(in super::super) fn get<'b>(&'b self, owner: &str, name: &'b str) -> &'b str {
        self.aliases.get(&(owner, name)).copied().unwrap_or(name)
    }
}

pub(in super::super) fn view_method(owner: &str, name: &str) -> Ident {
    // Introspection reads members directly, without a resolver context from
    // which Rust could infer the field tag of a shared view.
    if builtin(owner) || builtin(name) {
        format_ident!("view_{}", names::field_context(name))
    } else {
        format_ident!("view")
    }
}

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

fn view_signature(
    schema: &Schema,
    definition: &FieldDefinition,
    method: &Ident,
    view: &TokenStream,
    shared: bool,
) -> TokenStream {
    let tag = shared.then(|| quote!(, Tag));
    if definition
        .arguments
        .iter()
        .any(|argument| has_custom(schema, &argument.ty))
    {
        // Associated scalar families make containing input objects invariant.
        // Execution already borrows Values<'a> for 'a, so preserve that lifetime
        // instead of requiring the compiler to shorten an opaque family.
        let generic = shared.then(|| quote!(<Tag>));
        quote!(fn #method #generic(&'input self) -> #view<'input #tag>)
    } else {
        quote!(fn #method<'a #tag>(&'a self) -> #view<'a #tag> where 'input: 'a)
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
                variables: &mut [::gqlift::input::Input<::gqlift::input::Value<'a>>],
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

fn argument_type(argument: &InputValueDefinition, ty: TokenStream) -> TokenStream {
    match presence(argument) {
        Presence::Required => ty,
        Presence::Defaulted => quote!(::std::option::Option<#ty>),
        Presence::Optional => quote!(::gqlift::input::Input<#ty>),
    }
}

fn storage_contract(
    analysis: &SchemaAnalysis<'_>,
    owner: &str,
    name: &str,
    definition: &FieldDefinition,
    values: &Ident,
    registered: bool,
) -> Result<TokenStream, Error> {
    let buffer = analysis.argument_buffers.get(owner, name);
    if buffer != name {
        let shared = format_ident!("Values_{}", names::field_context(buffer));
        return Ok(quote!(pub(in super::super) type #values<'a> = #shared<'a>;));
    }
    let schema = analysis.schema;
    let bind = registered || analysis.options.runtime_dispatch;
    let bindings = bind
        .then(|| binding_contract(schema, definition, values, registered))
        .transpose()?;
    let emit_reborrow = analysis.has_custom_arguments && bind;
    let mut argument_names = BTreeMap::new();
    let mut stored = Vec::new();
    let mut reborrows = Vec::new();
    for argument in &definition.arguments {
        if !bind {
            descriptor(schema, &argument.ty, &quote!(super::super::))?;
        }
        let field = field_name(argument.name.as_str())?;
        names::register(
            &mut argument_names,
            &format!("arguments::{name}"),
            field.to_string(),
            argument.name.to_string(),
        )?;
        let own = owned(schema, &argument.ty, true, &quote!(super::super::));
        let ty = argument_type(argument, own);
        stored.push(quote!(pub(in super::super) #field: #ty,));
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
    }
    let reborrow = emit_reborrow.then(|| {
        quote! {
            impl<'input> #values<'input> {
                #[must_use]
                pub(in super::super) fn __gqlift_reborrow<'__reborrow>(&'__reborrow self) -> #values<'__reborrow> {
                    #values { #(#reborrows)* _lifetime: ::std::marker::PhantomData }
                }
            }
        }
    });
    Ok(quote! {
        #[derive(Debug)]
        pub(in super::super) struct #values<'a> { #(#stored)* pub(in super::super) _lifetime: ::std::marker::PhantomData<&'a ()> }
        #bindings
        #reborrow
    })
}

/// Keep the public field names as distinct types, with one constructor and
/// one conversion from storage per layout. The tag uses no runtime storage.
fn shared_view(
    layout: &Ident,
    members: &[&str],
    borrowed: &[TokenStream],
    constructor: &TokenStream,
    fields: &[Ident],
) -> TokenStream {
    let tags = members
        .iter()
        .map(|name| names::field_context(name))
        .collect::<Vec<_>>();
    let labels = fields
        .iter()
        .map(|field| field.to_string().trim_start_matches("r#").to_owned());
    quote! {
        #[doc(hidden)]
        pub mod #layout {
            pub trait Field { const NAME: &'static str; }
            pub mod fields {
                #(
                    pub enum #tags {}
                    impl super::Field for #tags { const NAME: &'static str = stringify!(#tags); }
                )*
            }

            pub struct Arguments<'a, Tag> {
                #(#borrowed)*
                pub(in super::super) _lifetime: ::std::marker::PhantomData<(&'a (), Tag)>,
            }
            impl<'a, Tag> Arguments<'a, Tag> { #constructor }
            impl<Tag> ::std::marker::Copy for Arguments<'_, Tag> {}
            impl<Tag> ::std::clone::Clone for Arguments<'_, Tag> {
                fn clone(&self) -> Self { *self }
            }
            impl<Tag: Field> ::std::fmt::Debug for Arguments<'_, Tag> {
                fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                    f.debug_struct(Tag::NAME)
                        #(.field(#labels, &self.#fields))*
                        .field("_lifetime", &::std::marker::PhantomData::<&()>)
                        .finish()
                }
            }
        }
        #(
            /// Borrowed, typed field arguments with checked snake-case names.
            pub type #tags<'a> = #layout::Arguments<'a, #layout::fields::#tags>;
        )*
    }
}

pub(in super::super) fn contracts(
    analysis: &SchemaAnalysis<'_>,
    owner: &str,
    name: &str,
    definition: &FieldDefinition,
    registered: bool,
) -> Result<(TokenStream, TokenStream), Error> {
    if definition.arguments.is_empty() {
        return Ok((TokenStream::new(), TokenStream::new()));
    }
    let schema = analysis.schema;
    let args = names::field_context(name);
    let values = format_ident!("Values_{args}");
    let storage = storage_contract(analysis, owner, name, definition, &values, registered)?;
    let buffer = analysis.argument_buffers.get(owner, name);
    let members = analysis.argument_buffers.views.get(&(owner, buffer));
    if members.is_some() && buffer != name {
        // The first field declares every alias, including those used by shards.
        return Ok((TokenStream::new(), storage));
    }
    let prefix = if members.is_some() {
        quote!(super::super::super::super::)
    } else {
        quote!(super::super::super::)
    };
    let mut borrowed = Vec::new();
    let mut views = Vec::new();
    let mut parameters = Vec::new();
    let mut fields = Vec::new();
    for argument in &definition.arguments {
        let field = field_name(argument.name.as_str())?;
        let view = view_type(schema, &argument.ty, &prefix);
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
        let param_ty = argument_type(argument, view);
        parameters.push(quote!(#field: #param_ty));
        borrowed.push(quote!(#[doc = #docs] pub #field: #param_ty,));
    }
    let constructor = quote! {
        /// Construct argument views directly, for example in resolver unit tests.
        /// Values must already satisfy GraphQL coercion rules; defaults are not applied.
        #[must_use]
        pub const fn new(#(#parameters),*) -> Self {
            Self { #(#fields,)* _lifetime: ::std::marker::PhantomData }
        }
    };
    let (definition_tokens, view) = if let Some(members) = members {
        let layout = format_ident!("__layout_{args}");
        (
            shared_view(&layout, members, &borrowed, &constructor, &fields),
            quote!(args::#layout::Arguments),
        )
    } else {
        let tokens = quote! {
            /// Borrowed, typed field arguments with checked snake-case names.
            #[derive(Clone, Copy, Debug)]
            pub struct #args<'a> { #(#borrowed)* pub(super) _lifetime: ::std::marker::PhantomData<&'a ()> }
            impl<'a> #args<'a> { #constructor }
        };
        (tokens, quote!(args::#args))
    };
    let method = view_method(owner, name);
    let signature = view_signature(schema, definition, &method, &view, members.is_some());
    Ok((
        definition_tokens,
        quote! {
            #storage
            impl<'input> #values<'input> {
                pub(in super::super) #signature {
                    #view::new(#(#views)*)
                }
            }
        },
    ))
}
