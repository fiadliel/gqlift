use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Attribute, Data, DeriveInput, Error, Fields, Ident, LitStr, Path, PathSegment, Result,
    parse_quote,
    visit_mut::{self, VisitMut},
};

pub(super) fn expand(input: &DeriveInput) -> Result<TokenStream> {
    let name = &input.ident;
    let attrs = Attributes::parse(&input.attrs, true)?;
    let mapping = match &input.data {
        Data::Struct(data) => attrs.builder(name, &data.fields)?,
        Data::Enum(data) => {
            if let Some(value) = attrs.code.or(attrs.message) {
                return Err(Error::new_spanned(
                    value,
                    "put code and message on each variant",
                ));
            }
            if data.variants.is_empty() {
                return Err(Error::new_spanned(
                    name,
                    "expected at least one error variant",
                ));
            }
            let mut arms = Vec::new();
            for variant in &data.variants {
                let ident = &variant.ident;
                let values =
                    Attributes::parse(&variant.attrs, false)?.builder(ident, &variant.fields)?;
                let pattern = match variant.fields {
                    Fields::Unit => quote!(),
                    Fields::Unnamed(_) => quote!((..)),
                    Fields::Named(_) => quote!({ .. }),
                };
                arms.push(quote!(#name::#ident #pattern => #values));
            }
            quote!(match &__gqlift_source { #(#arms,)* })
        }
        Data::Union(_) => {
            return Err(Error::new_spanned(
                name,
                "ResolverError requires a struct or enum",
            ));
        }
    };

    let runtime = attrs.runtime.unwrap_or_else(|| parse_quote!(::gqlift));
    let (_, args, _) = input.generics.split_for_impl();
    let mut generics = input.generics.clone();
    let turbofish = args.as_turbofish();
    SourceType(parse_quote!(#name #turbofish)).visit_generics_mut(&mut generics);
    generics.make_where_clause().predicates.push(parse_quote!(
        #name #args: ::std::error::Error + ::core::marker::Send + ::core::marker::Sync + 'static
    ));
    let (params, _, bounds) = generics.split_for_impl();
    Ok(quote! {
        impl #params ::core::convert::From<#name #args> for #runtime::ResolverError #bounds {
            fn from(__gqlift_source: #name #args) -> Self {
                (#mapping).source(__gqlift_source).build()
            }
        }
    })
}

// In the From impl, Self denotes ResolverError. Keep bounds such as
// T: Handler<Self> referring to the original error, including its type arguments.
struct SourceType(PathSegment);

impl VisitMut for SourceType {
    fn visit_path_mut(&mut self, path: &mut Path) {
        visit_mut::visit_path_mut(self, path);
        if path.leading_colon.is_none()
            && path
                .segments
                .first()
                .is_some_and(|segment| segment.ident == "Self")
        {
            path.segments[0] = self.0.clone();
        }
    }
}

#[derive(Default)]
struct Attributes {
    runtime: Option<Path>,
    code: Option<LitStr>,
    message: Option<LitStr>,
}

impl Attributes {
    fn parse(attrs: &[Attribute], on_type: bool) -> Result<Self> {
        let mut options = Self::default();
        for attr in attrs.iter().filter(|attr| attr.path().is_ident("gqlift")) {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("crate") {
                    if !on_type {
                        return Err(meta.error("put `crate` on the enum"));
                    }
                    if options.runtime.is_some() {
                        return Err(meta.error("duplicate `crate`"));
                    }
                    let value = meta.value()?.parse::<LitStr>()?;
                    options.runtime = Some(value.parse_with(Path::parse_mod_style)?);
                    return Ok(());
                }
                let slot = if meta.path.is_ident("code") {
                    &mut options.code
                } else if meta.path.is_ident("message") {
                    &mut options.message
                } else {
                    return Err(meta.error("expected `code` or `message`"));
                };
                if slot.is_some() {
                    return Err(meta.error("duplicate resolver error attribute"));
                }
                *slot = Some(meta.value()?.parse()?);
                Ok(())
            })?;
        }
        Ok(options)
    }

    fn builder(&self, name: &Ident, fields: &Fields) -> Result<TokenStream> {
        for field in fields {
            if let Some(attr) = field
                .attrs
                .iter()
                .find(|attr| attr.path().is_ident("gqlift"))
            {
                return Err(Error::new_spanned(
                    attr,
                    "put #[gqlift(...)] on the struct or variant",
                ));
            }
        }
        let code = self
            .code
            .as_ref()
            .ok_or_else(|| Error::new_spanned(name, r#"missing #[gqlift(code = "...")]"#))?;
        let message = self.message.as_ref().unwrap_or(code);
        Ok(quote!(Self::builder().code(#code).message(#message)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_incomplete_or_misplaced_mappings() {
        for (input, expected) in [
            (
                quote!(
                    struct Missing;
                ),
                "missing #[gqlift",
            ),
            (
                quote!(
                    enum Partial {
                        #[gqlift(code = "first")]
                        First,
                        Second,
                    }
                ),
                "missing #[gqlift",
            ),
            (
                quote!(
                    #[gqlift(code = "a", code = "b")]
                    struct Duplicate;
                ),
                "duplicate",
            ),
            (
                quote!(
                    #[gqlift(code = "a", msg = "b")]
                    struct Unknown;
                ),
                "expected `code` or `message`",
            ),
            (
                quote!(
                    #[gqlift(code = "a", message = 42)]
                    struct Invalid;
                ),
                "string literal",
            ),
            (
                quote!(
                    #[gqlift(code = "a")]
                    enum Misplaced {
                        A,
                    }
                ),
                "on each variant",
            ),
            (
                quote!(
                    struct Field(#[gqlift(code = "a")] u8);
                ),
                "on the struct or variant",
            ),
            (
                quote!(
                    #[gqlift(crate = "a", crate = "b", code = "c")]
                    struct DuplicatePath;
                ),
                "duplicate `crate`",
            ),
            (
                quote!(
                    enum MisplacedPath {
                        #[gqlift(crate = "a", code = "c")]
                        A,
                    }
                ),
                "on the enum",
            ),
            (quote!(union Unsupported { a: u8 }), "struct or enum"),
        ] {
            let error = expand(&syn::parse2(input).unwrap()).unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
    }
}
