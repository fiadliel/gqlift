//! Request-specific visibility of application objects in the introspection graph.

use super::{Graph, Schema, TokenStream, builtin, quote};

pub(in crate::codegen) fn descriptors(schema: &Schema) -> TokenStream {
    let roots = &schema.schema_definition;
    let is_root =
        |root: Option<&str>| root.map_or_else(|| quote!(false), |name| quote!(self.name == #name));
    let query = is_root(roots.query.as_deref().map(apollo_compiler::Name::as_str));
    let mutation = is_root(roots.mutation.as_deref().map(apollo_compiler::Name::as_str));
    let subscription = is_root(
        roots
            .subscription
            .as_deref()
            .map(apollo_compiler::Name::as_str),
    );
    quote! {
        /// Schema type categories supported by the introspection visibility hook.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum TypeKind {
            /// An application object, including an operation root.
            Object,
        }

        /// Static metadata for the type being described by introspection.
        pub struct TypeInfo {
            /// Original GraphQL type name.
            pub name: &'static str,
            /// GraphQL type category.
            pub kind: TypeKind,
        }

        impl TypeInfo {
            /// Whether this type is the schema's query root.
            #[must_use]
            pub fn is_query_root(&self) -> bool { #query }
            /// Whether this type is the schema's mutation root.
            #[must_use]
            pub fn is_mutation_root(&self) -> bool { #mutation }
            /// Whether this type is the schema's subscription root.
            #[must_use]
            pub fn is_subscription_root(&self) -> bool { #subscription }

            /// Applications on this object, independent of interface annotations.
            ///
            /// # Errors
            /// Returns an error if schema annotations cannot be coerced.
            pub fn directives(&self) -> ::gqlift::Result<&'static directives::Applications<'static>> {
                directives::metadata()
                    .map_err(|error| error.resolver_error())?
                    // Generated descriptors always have a metadata entry. A
                    // hand-built TypeInfo can supply an unknown name.
                    .get(self.name)
                    .ok_or_else(|| ::gqlift::ResolverError::new("Unknown schema type.", "unknown_type"))
            }
        }
    }
}

pub(in crate::codegen) fn method() -> TokenStream {
    quote! {
        /// Decide which application objects this request can discover through
        /// `__schema` and `__type`. Hiding the query root denies introspection.
        /// This does not restrict queries, field access, or `__typename`.
        ///
        /// # Errors
        /// An error rejects the entire introspection operation before resolution.
        fn visible_in_introspection(
            &self,
            request: &<Self as Schema>::Request,
            ty: &'static TypeInfo,
        ) -> ::gqlift::Result<bool>;
    }
}

pub(super) fn prepare(graph: &Graph<'_>) -> TokenStream {
    let objects = graph
        .types
        .iter()
        .filter(|(name, _)| {
            !builtin(name) && graph.schema.types[name.as_str()].as_object().is_some()
        })
        .map(|(name, index)| quote!((#index, TypeInfo { name: #name, kind: TypeKind::Object })));
    quote! {
        fn __gqlift_prepare_visibility<A: Schema>(
            api: &A,
            request: &<A as Schema>::Request,
            visibility: &mut ::gqlift::wiring::introspection::Visibility,
            response: &::gqlift::ResponsePolicy,
        ) -> ::gqlift::Result<()> {
            static OBJECTS: &[(usize, TypeInfo)] = &[#(#objects,)*];
            response.constrain_cache(::gqlift::CachePolicy::NoStore);
            visibility.prepare(&__GQLIFT_INTROSPECTION, OBJECTS, |ty| api.visible_in_introspection(request, ty))
        }
    }
}
