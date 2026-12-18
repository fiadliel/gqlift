//! Shared schema type classification and generated Rust representations.

use apollo_compiler::{Name, Schema, ast::Type};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

use super::{
    names::{self, type_ident},
    scalars,
};

/// Separate domain nullability from GraphQL error-propagation semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Nullability {
    /// Strictly non-null (`!`): never domain-null, and errors bubble to the parent.
    Strict,
    /// Ordinarily nullable: may be domain-null, and errors turn into `null` here.
    Nullable,
    /// Semantically non-null (`@semanticNonNull`): never domain-null on success,
    /// while GraphQL errors turn into `null` here without bubbling.
    Semantic,
}

impl Nullability {
    /// Whether an error-free value can be `null` (Rust `Option<T>`, `OpenAPI` nullability).
    pub(super) const fn allows_domain_null(self) -> bool {
        matches!(self, Self::Nullable)
    }

    /// Whether an error at this position bubbles up to the enclosing parent (GraphQL `!`).
    pub(super) const fn propagates_error(self) -> bool {
        matches!(self, Self::Strict)
    }

    /// Wrap a publication shape token stream according to this nullability policy.
    pub(super) fn wrap_shape(self, inner: TokenStream) -> TokenStream {
        match self {
            Self::Strict => inner,
            Self::Nullable => quote!(::gqlift::wiring::output::Nullable<#inner>),
            Self::Semantic => quote!(::gqlift::wiring::output::SemanticNonNull<#inner>),
        }
    }
}

/// Lowered GraphQL output type with explicit per-level [`Nullability`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OutputType {
    Named {
        name: Name,
        nullability: Nullability,
    },
    List {
        inner: Box<Self>,
        nullability: Nullability,
    },
}

impl OutputType {
    pub(super) fn from_field(
        schema: &Schema,
        field: &apollo_compiler::ast::FieldDefinition,
    ) -> Self {
        super::semantic_non_null::lower(schema, field)
    }

    pub(super) fn non_null_named(name: Name) -> Self {
        Self::Named {
            name,
            nullability: Nullability::Strict,
        }
    }

    /// Return this type with its outermost nullability stripped to [`Nullability::Strict`].
    pub(super) fn required(&self) -> Self {
        match self {
            Self::Named { name, .. } => Self::Named {
                name: name.clone(),
                nullability: Nullability::Strict,
            },
            Self::List { inner, .. } => Self::List {
                inner: inner.clone(),
                nullability: Nullability::Strict,
            },
        }
    }

    pub(super) fn nullability(&self) -> Nullability {
        match self {
            Self::Named { nullability, .. } | Self::List { nullability, .. } => *nullability,
        }
    }

    pub(super) fn allows_domain_null(&self) -> bool {
        self.nullability().allows_domain_null()
    }

    pub(super) fn propagates_error(&self) -> bool {
        self.nullability().propagates_error()
    }

    pub(super) fn named(&self) -> &str {
        match self {
            Self::Named { name, .. } => name.as_str(),
            Self::List { inner, .. } => inner.named(),
        }
    }
}

/// Whether a field may return null without a resolver error.
pub(crate) fn output_allows_null(
    schema: &Schema,
    field: &apollo_compiler::ast::FieldDefinition,
) -> bool {
    OutputType::from_field(schema, field).allows_domain_null()
}

/// A non-null named output, including semantic nullability annotations.
pub(crate) fn required_output_name(
    schema: &Schema,
    field: &apollo_compiler::ast::FieldDefinition,
) -> Option<Name> {
    let ty = OutputType::from_field(schema, field);
    if ty.allows_domain_null() {
        return None;
    }
    match ty {
        OutputType::Named { name, .. } => Some(name),
        OutputType::List { .. } => None,
    }
}

pub(super) fn nullable(ty: &Type) -> bool {
    matches!(ty, Type::Named(_) | Type::List(_))
}
pub(super) fn text(ty: &Type) -> bool {
    matches!(named(ty), "String" | "ID")
}
pub(super) fn named(ty: &Type) -> &str {
    match ty {
        Type::Named(name) | Type::NonNullNamed(name) => name.as_str(),
        Type::List(inner) | Type::NonNullList(inner) => named(inner),
    }
}

pub(super) fn abstract_type(schema: &Schema, name: &str) -> bool {
    schema.types[name].as_union().is_some() || schema.types[name].as_interface().is_some()
}
pub(super) fn query_root(schema: &Schema, owner: &str) -> bool {
    schema
        .schema_definition
        .query
        .as_ref()
        .is_some_and(|root| root.as_str() == owner)
}
pub(super) fn subscription_root(schema: &Schema, owner: &str) -> bool {
    schema
        .schema_definition
        .subscription
        .as_ref()
        .is_some_and(|root| root.as_str() == owner)
}
pub(super) fn non_query_root(schema: &Schema, owner: &str) -> bool {
    schema
        .schema_definition
        .mutation
        .as_ref()
        .is_some_and(|root| root.as_str() == owner)
        || subscription_root(schema, owner)
}
pub(super) fn members(schema: &Schema, name: &str) -> Vec<String> {
    gqlift_frontend::collect::concrete_types(schema, name)
}

pub(super) fn builtin(name: &str) -> bool {
    name.starts_with("__")
}

pub(super) fn model_type(schema: &Schema, name: &str, owner: &TokenStream) -> TokenStream {
    model_type_at(schema, name, owner, &TokenStream::new())
}

pub(super) fn model_type_at(
    schema: &Schema,
    name: &str,
    owner: &TokenStream,
    prefix: &TokenStream,
) -> TokenStream {
    if query_root(schema, name) {
        quote!(())
    } else if builtin(name) {
        quote!(::gqlift::wiring::introspection::Object)
    } else {
        let model = type_ident(name);
        quote!(<#owner as #prefix Models>::#model)
    }
}

fn composite_rust(
    schema: &Schema,
    name: &str,
    owner: &TokenStream,
    prefix: &TokenStream,
) -> TokenStream {
    if abstract_type(schema, name) {
        let module = format_ident!("{}", names::abstract_module(schema, name));
        let ty = type_ident(name);
        quote!(#prefix #module::#ty<#owner>)
    } else {
        model_type_at(schema, name, owner, prefix)
    }
}
pub(super) fn store_type(schema: &Schema, name: &str, owner: &TokenStream) -> TokenStream {
    if abstract_type(schema, name) {
        let columns = format_ident!("Columns_{name}");
        let types = members(schema, name)
            .iter()
            .map(|name| model_type(schema, name, owner))
            .collect::<Vec<_>>();
        quote!(#columns<#(#types),*>)
    } else {
        let model = model_type(schema, name, owner);
        quote!(::std::vec::Vec<#model>)
    }
}
/// String and ID tokens use `Cow<'a, str>`; the caller must provide `'a` in scope.
pub(super) fn scalar(name: &str) -> Option<TokenStream> {
    match name {
        "String" | "ID" => Some(quote!(::std::borrow::Cow<'a, str>)),
        "Int" => Some(quote!(i32)),
        "Float" => Some(quote!(f64)),
        "Boolean" => Some(quote!(bool)),
        _ => None,
    }
}

pub(super) fn is_leaf(schema: &Schema, name: &str) -> bool {
    schema.types[name].as_scalar().is_some() || schema.types[name].as_enum().is_some()
}
fn leaf_type(schema: &Schema, name: &str, prefix: &TokenStream) -> Option<TokenStream> {
    if scalars::custom(schema, name) {
        let codec = names::type_ident(name);
        return Some(quote!(<#prefix scalars::#codec as ::gqlift::scalar::Scalar>::Value<'a>));
    }
    scalar(name).or_else(|| {
        schema.types[name].as_enum().map(|_| {
            if builtin(name) {
                return quote!(::gqlift::wiring::introspection::Enum);
            }
            let ty = names::type_ident(name);
            quote!(#prefix enums::#ty)
        })
    })
}

pub(super) fn rust_type(
    schema: &Schema,
    ty: &OutputType,
    owner: TokenStream,
    prefix: &TokenStream,
) -> TokenStream {
    let required = match ty {
        OutputType::Named { name, .. } => leaf_type(schema, name.as_str(), prefix)
            .unwrap_or_else(|| composite_rust(schema, name.as_str(), &owner, prefix)),
        OutputType::List { inner, .. } => {
            let item = rust_type(schema, inner, owner, prefix);
            quote!(::std::vec::Vec<#item>)
        }
    };
    if ty.allows_domain_null() {
        quote!(::std::option::Option<#required>)
    } else {
        required
    }
}

pub(super) fn shape(schema: &Schema, ty: &OutputType) -> TokenStream {
    shape_inner(schema, ty, false)
}

pub(super) fn response_shape(schema: &Schema, ty: &OutputType) -> TokenStream {
    shape_inner(schema, ty, true)
}

fn shape_inner(schema: &Schema, ty: &OutputType, response: bool) -> TokenStream {
    let required = match ty {
        OutputType::Named { name, .. } => match scalar(name.as_str()) {
            Some(_) => {
                let codec = match name.as_str() {
                    "String" | "ID" => quote!(::gqlift::wiring::output::Text),
                    "Int" => quote!(::gqlift::wiring::output::Int),
                    "Float" => quote!(::gqlift::wiring::output::Float),
                    "Boolean" => quote!(::gqlift::wiring::output::Boolean),
                    _ => unreachable!(),
                };
                quote!(::gqlift::wiring::output::Scalar<#codec>)
            }
            None if schema.types[name].as_enum().is_some() => {
                if builtin(name) {
                    quote!(::gqlift::wiring::output::Scalar<::gqlift::wiring::introspection::Enum>)
                } else {
                    let ty = names::type_ident(name);
                    quote!(::gqlift::wiring::output::Scalar<enums::#ty>)
                }
            }
            None if scalars::custom(schema, name) => {
                let codec = names::type_ident(name);
                quote!(::gqlift::wiring::output::Scalar<::gqlift::wiring::output::Custom<scalars::#codec>>)
            }
            None if abstract_type(schema, name.as_str()) => {
                let layout = format_ident!("Layout_{}", name.as_str());
                if response {
                    quote!(
                        ::gqlift::wiring::output::Abstract<
                            ::gqlift::wiring::output::ResponseLayout,
                        >
                    )
                } else {
                    quote!(::gqlift::wiring::output::Abstract<#layout<A>>)
                }
            }
            None => {
                let model = model_type(schema, name.as_str(), &quote!(A));
                if response {
                    quote!(::gqlift::wiring::output::Object<()>)
                } else {
                    quote!(::gqlift::wiring::output::Object<#model>)
                }
            }
        },
        OutputType::List { inner, .. } => {
            let item = shape_inner(schema, inner, response);
            quote!(::gqlift::wiring::output::List<#item>)
        }
    };
    if response {
        if ty.propagates_error() {
            required
        } else {
            quote!(::gqlift::wiring::output::Nullable<#required>)
        }
    } else {
        ty.nullability().wrap_shape(required)
    }
}
