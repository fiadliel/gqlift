//! Generate serving implementations after Rust has resolved conditional fields.

use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, parse_macro_input, parse_quote};

/// Implementation detail of `gqlift_loader::loaders!`.
#[proc_macro_derive(LoaderSet, attributes(gqlift_loader))]
pub fn derive_loader_set(input: TokenStream) -> TokenStream {
    expand(&parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(|error| error.into_compile_error().into())
}

fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;
    let Data::Struct(syn::DataStruct {
        fields: Fields::Named(fields),
        ..
    }) = &input.data
    else {
        return Err(syn::Error::new_spanned(
            name,
            "loaders! expects a struct with named fields, e.g. struct Loaders { users: Loader<Users> }",
        ));
    };

    // The declarative wrapper supplies its hygienic $crate, including when
    // the dependency is renamed or the macro is re-exported.
    let runtime = &input
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("gqlift_loader"))
        .ok_or_else(|| syn::Error::new_spanned(name, "declare this set with loaders!"))?
        .meta
        .require_list()?
        .tokens;
    let mut context = format_ident!("__GqliftContext");
    while input.generics.type_params().any(|p| p.ident == context)
        || input.generics.const_params().any(|p| p.ident == context)
    {
        context = format_ident!("{context}_");
    }
    let mut generics = input.generics.clone();
    generics
        .params
        .push(parse_quote!(#context: ::core::marker::Sync));
    for field in &fields.named {
        let ty = &field.ty;
        generics
            .make_where_clause()
            .predicates
            .push(parse_quote!(#ty: #runtime::Serve<#context>));
    }
    let (impl_generics, _, predicates) = generics.split_for_impl();
    let (_, type_generics, _) = input.generics.split_for_impl();

    // A single field needs no combinator. Keep the existing nested pair
    // layout for larger sets so driving and cancellation stay in one place.
    let mut refs = fields.named.iter().rev().map(|field| {
        let ident = &field.ident;
        quote!(&self.#ident)
    });
    let last = refs.next().unwrap_or_else(|| quote!(()));
    let set = refs.fold(last, |tail, head| quote!((#head, #tail)));
    Ok(quote! {
        impl #impl_generics #runtime::Serve<#context> for #name #type_generics #predicates {
            fn serve(
                &self,
                context: &#context,
                progress: &#runtime::Progress,
            ) -> impl ::core::future::Future<Output = ()> + ::core::marker::Send {
                #runtime::__serve_fields(#set, context, progress)
            }
        }
    }
    .into())
}
