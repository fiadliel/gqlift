//! Object resolver contracts and contexts, emitted before operation helpers.

use std::collections::{BTreeMap, BTreeSet};

use apollo_compiler::{Node, ast::FieldDefinition};

use super::{
    Error, Ident, SchemaAnalysis, TokenStream, directives, guards, helpers, inputs, invocation,
    leaf, method, names, object_fields, plan, quote,
    resolution::Helper,
    subscriptions,
    types::{self, abstract_type, builtin, rust_type},
};

pub(super) struct Definitions {
    pub model_contracts: Vec<Ident>,
    pub object_traits: Vec<TokenStream>,
    pub object_contracts: Vec<Module>,
}

/// Retain the object module's insertion point until operations intern leaf helpers.
pub(super) struct Module {
    owner: String,
    name: Ident,
    body: TokenStream,
}

impl Module {
    pub(super) fn finish(self, shared: &mut leaf::Helpers) -> TokenStream {
        let Self {
            owner,
            name: module,
            body,
        } = self;
        let leaf_helpers = shared.take(&owner);
        quote! {
            /// Resolver contracts, field contexts and argument views for this object.
            pub mod #module {
                use super::super::Models;
                #body
                #leaf_helpers
            }
        }
    }
}

struct Object<'a> {
    owner: &'a str,
    module: Ident,
    root: bool,
    subscription_root: bool,
}

pub(super) struct Emitter<'a> {
    analysis: &'a SchemaAnalysis<'a>,
    registered_arguments: BTreeSet<(&'a str, &'a str)>,
    direct_resolvers: BTreeMap<(&'a str, &'a str), Helper<'a>>,
    selection_resolvers: BTreeMap<(&'a str, &'a str), Helper<'a>>,
    guards: &'a guards::Generator,
}

impl<'a> Emitter<'a> {
    pub(super) fn new(
        analysis: &'a SchemaAnalysis<'a>,
        prepared_operations: &'a [plan::Operation<'_>],
        guards: &'a guards::Generator,
    ) -> Self {
        let registered_arguments = prepared_operations
            .iter()
            .flat_map(|operation| &operation.fields)
            .filter(|field| !field.argument_definitions.is_empty())
            .flat_map(|field| {
                // A shard may select only an alias. Emit its shared buffer and bind method too.
                let owner = field.owner.as_str();
                let name = field.name.as_str();
                [
                    (owner, name),
                    (owner, analysis.argument_buffers.get(owner, name)),
                ]
            })
            .collect::<BTreeSet<_>>();
        // Dynamic dispatch invokes application methods directly. Only registered
        // selections need opaque compiled helpers; built-in typename and event
        // roots are supplied directly by the invocation builder.
        let registered_resolvers = prepared_operations
            .iter()
            .flat_map(|operation| &operation.fields)
            .filter_map(|field| field.resolution.helper().map(|helper| (field, helper)));
        let direct_resolvers = registered_resolvers
            .clone()
            .filter(|(field, _)| field.authorization.selection().is_none())
            .map(|(field, helper)| ((field.owner.as_str(), field.name.as_str()), helper))
            .collect::<BTreeMap<_, _>>();
        let selection_resolvers = registered_resolvers
            .filter(|(field, _)| field.authorization.selection().is_some())
            .map(|(field, helper)| ((field.owner.as_str(), field.name.as_str()), helper))
            .collect::<BTreeMap<_, _>>();
        Self {
            analysis,
            registered_arguments,
            direct_resolvers,
            selection_resolvers,
            guards,
        }
    }

    pub(super) fn generate(
        &self,
        directives: &mut directives::Generator,
    ) -> Result<Definitions, Error> {
        let schema = self.analysis.schema;
        let mut model_contracts = Vec::new();
        let mut object_contracts = Vec::new();
        let mut object_traits = Vec::new();
        for owner in &self.analysis.reachable {
            if abstract_type(schema, owner) {
                continue;
            }
            let builtin_owner = builtin(owner);
            if !self.analysis.operation_roots.contains(owner) && !builtin_owner {
                model_contracts.push(names::type_ident(owner));
            }
            if !builtin_owner {
                if self.analysis.groups.has_default(owner) {
                    object_traits.push(super::groups::path(owner, None));
                }
                for name in self.analysis.groups.names(owner) {
                    object_traits.push(super::groups::path(owner, Some(name)));
                }
            }
            object_contracts.push(self.object(owner, directives)?);
        }
        Ok(Definitions {
            model_contracts,
            object_traits,
            object_contracts,
        })
    }

    fn object(&self, owner: &str, directives: &mut directives::Generator) -> Result<Module, Error> {
        let schema = self.analysis.schema;
        let builtin_owner = builtin(owner);
        let object_info = Object {
            owner,
            module: names::object_module(owner),
            root: self.analysis.operation_roots.contains(owner),
            subscription_root: types::subscription_root(schema, owner),
        };
        if self.analysis.paths.schema_module.is_some() && !builtin_owner {
            return self.shard_object(&object_info);
        }
        let mut methods = Vec::new();
        let mut grouped = BTreeMap::<&str, Vec<TokenStream>>::new();
        let mut context_fields = Vec::new();
        let mut arguments = Vec::new();
        let mut buffers = Vec::new();
        let mut argument_resolvers = Vec::new();
        for (name, field) in object_fields(schema, owner, self.analysis.emit_introspection) {
            let (args, values) = inputs::contracts(
                self.analysis,
                owner,
                name,
                &field,
                self.registered_arguments.contains(&(owner, name)),
            )?;
            arguments.push(args);
            buffers.push(values);
            argument_resolvers.push(self.resolver_helpers(&object_info, name, &field));
            // Built-in owners and root meta-fields need argument contracts for
            // shared coercion, but do not require application resolver contexts
            // or trait methods: their values come from static schema metadata.
            if builtin_owner || builtin(name) {
                continue;
            }
            let group = self.analysis.groups.get(owner, name);
            let method = self.method(&object_info, name, &field, group);
            if let Some(group) = group {
                grouped.entry(group).or_default().push(method);
            } else {
                methods.push(method);
            }
            context_fields.push((name, field));
        }
        let contexts = self.contexts(&object_info, &context_fields, directives);
        let helpers = if object_info.root || builtin_owner {
            TokenStream::new()
        } else {
            helpers::fields(schema, owner, &self.analysis.paths.fields)
        };
        let module = &object_info.module;
        let docs = format!("Resolvers for the GraphQL object `{owner}`.");
        let diagnostic =
            format!("`{{Self}}` does not implement resolvers for GraphQL object `{owner}`");
        let diagnostic_note = format!(
            "Implement the generated `objects::{module}::Resolvers` trait on your API type using its field contexts."
        );
        let contract = (!builtin_owner && self.analysis.groups.has_default(owner)).then(|| {
            quote! {
                #[doc = #docs]
                #[diagnostic::on_unimplemented(message = #diagnostic, note = #diagnostic_note)]
                pub trait Resolvers: super::super::Schema { #(#methods)* }
            }
        });
        let groups = (!grouped.is_empty()).then(|| {
            let traits = grouped.into_iter().map(|(name, methods)| {
                let ident = super::format_ident!("{name}");
                let docs = format!("Resolvers for the `{name}` group on `{owner}`.");
                let message =
                    format!("`{{Self}}` does not implement resolver group `{name}` on `{owner}`");
                let note =
                    format!("Implement `objects::{module}::groups::{name}` on your API type.");
                quote! {
                    #[doc = #docs]
                    #[diagnostic::on_unimplemented(message = #message, note = #note)]
                    pub trait #ident: super::super::super::Schema { #(#methods)* }
                }
            });
            quote! {
                /// Root resolver traits grouped by schema source.
                pub mod groups { #(#traits)* }
            }
        });
        let body = quote! {
            #contract
            #groups
            /// Typed argument views exposed through each field context's `args`.
            pub mod args { #(#arguments)* }
            #(#buffers)*
            /// Borrowed contexts passed to field resolvers.
            pub mod context { #contexts }
            #(#argument_resolvers)*
            #helpers
        };
        Ok(Module {
            owner: owner.to_owned(),
            name: object_info.module,
            body,
        })
    }

    fn shard_object(&self, object_info: &Object<'_>) -> Result<Module, Error> {
        let schema = self.analysis.schema;
        let owner = object_info.owner;
        let module = &object_info.module;
        let mut builtin_arguments = Vec::new();
        let mut buffers = Vec::new();
        let mut argument_resolvers = Vec::new();
        let runtime_dispatch = self.analysis.options.runtime_dispatch;
        for (name, field) in object_fields(schema, owner, self.analysis.emit_introspection) {
            let registered = self.registered_arguments.contains(&(owner, name));
            if registered || runtime_dispatch {
                let (args, values) =
                    inputs::contracts(self.analysis, owner, name, &field, registered)?;
                if builtin(name) {
                    builtin_arguments.push(args);
                }
                buffers.push(values);
            }
            argument_resolvers.push(self.resolver_helpers(object_info, name, &field));
        }
        let args_reexport = builtin_arguments.is_empty().then(|| quote!(args,));
        let builtin_args_override = (!builtin_arguments.is_empty()).then(|| {
            quote! {
                pub mod args {
                    pub use super::super::super::__gqlift_schema::objects::#module::args::*;
                    #(#builtin_arguments)*
                }
            }
        });
        let contract = self
            .analysis
            .groups
            .has_default(owner)
            .then(|| quote!(Resolvers,));
        let groups = (!self.analysis.groups.names(owner).is_empty()).then(|| quote!(groups,));
        let helpers = (!object_info.root)
            .then(|| helpers::fields(schema, owner, &self.analysis.paths.fields));
        let body = quote! {
            pub use super::super::__gqlift_schema::objects::#module::{
                #groups
                context,
                #args_reexport
                #contract
            };
            #builtin_args_override
            #(#buffers)*
            #(#argument_resolvers)*
            #helpers
        };
        Ok(Module {
            owner: owner.to_owned(),
            name: object_info.module.clone(),
            body,
        })
    }

    fn resolver_helpers(
        &self,
        object: &Object<'_>,
        name: &str,
        field: &FieldDefinition,
    ) -> TokenStream {
        if object.subscription_root {
            return TokenStream::new();
        }
        let owner = object.owner;
        let mut helpers = TokenStream::new();
        if let Some(&resolver) = self.direct_resolvers.get(&(owner, name)) {
            helpers.extend(invocation::resolver(
                self.analysis,
                owner,
                name,
                field,
                resolver,
                self.guards.field(owner, name).map_or(
                    invocation::ResolverGuard::None,
                    invocation::ResolverGuard::Inline,
                ),
            ));
        }
        if let Some(&resolver) = self.selection_resolvers.get(&(owner, name)) {
            helpers.extend(invocation::resolver(
                self.analysis,
                owner,
                name,
                field,
                resolver,
                invocation::ResolverGuard::Selection,
            ));
        }
        helpers
    }

    fn contexts(
        &self,
        object: &Object<'_>,
        fields: &[(&str, Node<FieldDefinition>)],
        directives: &mut directives::Generator,
    ) -> TokenStream {
        let owner = object.owner;
        let mut contexts = Vec::new();
        // Parent, operation context and loader policy are fixed within one
        // object. Lookahead and directive metadata are field-specific.
        let shareable = |name: &str, field: &FieldDefinition| {
            field.directives.is_empty()
                && !self.analysis.requested_lookahead.contains(&(owner, name))
        };
        let eligible = fields.iter().filter(|(name, field)| shareable(name, field));
        let share_plain = eligible
            .clone()
            .filter(|(_, field)| field.arguments.is_empty())
            .nth(1)
            .is_some();
        let share_args = eligible
            .filter(|(_, field)| !field.arguments.is_empty())
            .nth(1)
            .is_some();
        let mut markers = Vec::new();
        let mut emitted_args = false;
        for (name, field) in fields {
            let element = directives.field(owner, name, &field.directives);
            let plain = field.arguments.is_empty();
            let repeated = if plain { share_plain } else { share_args };
            if !repeated || !shareable(name, field) {
                contexts.push(self.context(object, name, field, &element, false));
                continue;
            }

            let context = names::field_context(name);
            let docs = format!("Borrowed inputs for resolving `{owner}.{name}`.");
            let target = if plain {
                if markers.is_empty() {
                    contexts.push(self.context(object, name, field, &element, true));
                }
                markers.push(context.clone());
                quote!(__GqliftContext<'a, A, __gqlift_tags::#context>)
            } else {
                if !emitted_args {
                    contexts.push(self.context(object, name, field, &element, true));
                    emitted_args = true;
                }
                // Each field already has a distinct argument view, even when
                // its decoder is shared. No additional marker is needed.
                quote!(__GqliftArgsContext<'a, A, super::args::#context<'a>>)
            };
            contexts.push(quote! {
                #[doc = #docs]
                pub type #context<'a, A> = #target;
            });
        }
        // Project the unit argument through a named marker. This keeps contexts
        // distinct without adding a field to resolver context literals.
        let tags = (!markers.is_empty()).then(|| {
            quote! {
                #[doc(hidden)]
                pub mod __gqlift_tags {
                    pub trait __Field { type Args: ::std::marker::Copy; }
                    impl<T> __Field for T { type Args = (); }
                    #(pub enum #markers {})*
                }
            }
        });
        quote!(#tags #(#contexts)*)
    }

    fn context(
        &self,
        object: &Object<'_>,
        name: &str,
        field: &FieldDefinition,
        directive_element: &Ident,
        shared: bool,
    ) -> TokenStream {
        let schema = self.analysis.schema;
        let (field_context, parameter, args_type) = match (shared, field.arguments.is_empty()) {
            (true, true) => (
                super::format_ident!("__GqliftContext"),
                quote!(, F: __gqlift_tags::__Field),
                quote!(F::Args),
            ),
            (true, false) => (
                super::format_ident!("__GqliftArgsContext"),
                quote!(, F: ::std::marker::Copy),
                quote!(F),
            ),
            (false, plain) => {
                let context = names::field_context(name);
                let args = if plain {
                    quote!(())
                } else {
                    quote!(super::args::#context<'a>)
                };
                (context, TokenStream::new(), args)
            }
        };
        let type_arg = shared.then(|| quote!(, F));
        let owner = object.owner;
        let parent = if object.root {
            quote!(())
        } else {
            let model =
                types::model_type_at(schema, owner, &quote!(A), &quote!(super::super::super::));
            quote!(&'a #model)
        };
        let operation_context = self.analysis.options.operation_context().then(|| {
            quote! {
                /// Selected operation and its coerced executable directives.
                pub operation: super::super::super::OperationContext<'a>,
                #[doc(hidden)] pub __selection: ::gqlift::wiring::directives::Occurrences,
            }
        });
        let selections = self.analysis.options.operation_context().then(|| quote! {
            impl<'a, A: super::super::super::Schema + ?Sized #parameter> #field_context<'a, A #type_arg> {
                /// Active occurrences of this response field in collection order.
                /// Each exposes its own client-supplied custom directives.
                pub fn selections(self) -> impl ExactSizeIterator<Item = super::super::super::directives::FieldSelection<'a>> {
                    self.operation.__selections(self.__selection)
                }
            }
        });
        let docs = if shared {
            quote!(#[doc(hidden)])
        } else {
            let docs = format!("Borrowed inputs for resolving `{owner}.{name}`.");
            quote!(#[doc = #docs])
        };
        let loaders = (!object.subscription_root).then(|| {
            quote! {
                /// Application-owned loader set served by the operation driver.
                pub loaders: &'a <A as super::super::super::Schema>::Loaders,
            }
        });
        let lookahead_context = self
            .analysis
            .requested_lookahead
            .contains(&(owner, name))
            .then(|| {
                quote! {
                    /// Active possible child selections for backend planning.
                    pub lookahead: ::gqlift::lookahead::Lookahead<'a>,
                }
            });
        quote! {
            #selections
            #docs
            pub struct #field_context<'a, A: super::super::super::Schema + ?Sized #parameter> {
                /// Application model for this row; root fields use `()`.
                pub parent: #parent,
                /// Typed field arguments; argument-free fields use `()`.
                pub args: #args_type,
                /// Application-owned request state.
                pub request: &'a <A as super::super::super::Schema>::Request,
                /// Response constraints shared by guards and resolvers.
                pub response: &'a ::gqlift::ResponsePolicy,
                #operation_context
                #loaders
                #lookahead_context
            }
            impl<A: super::super::super::Schema + ?Sized #parameter> ::std::marker::Copy for #field_context<'_, A #type_arg> {}
            impl<A: super::super::super::Schema + ?Sized #parameter> ::std::clone::Clone for #field_context<'_, A #type_arg> {
                fn clone(&self) -> Self { *self }
            }
            impl<A: super::super::super::Schema + ?Sized #parameter> #field_context<'_, A #type_arg> {
                /// Schema annotations explicitly applied to this field, in declaration order.
                ///
                /// # Errors
                /// Returns a cached schema annotation coercion error, including custom scalar failures.
                pub fn directives(self) -> ::gqlift::Result<&'static super::super::super::directives::Applications<'static>> {
                    super::super::super::directives::field(&super::super::super::directives::#directive_element)
                }
            }
        }
    }

    fn method(
        &self,
        object: &Object<'_>,
        name: &str,
        field: &FieldDefinition,
        group: Option<&str>,
    ) -> TokenStream {
        let schema = self.analysis.schema;
        let owner = object.owner;
        let module = &object.module;
        let field_context = names::field_context(name);
        let method = method(name);
        let ty = types::OutputType::from_field(schema, field);
        let (prefix, context, object_trait) = if let Some(group) = group {
            (
                quote!(super::super::super::),
                quote!(super::context::#field_context),
                format!("{module}::groups::{group}"),
            )
        } else {
            (
                quote!(super::super::),
                quote!(context::#field_context),
                format!("{module}::Resolvers"),
            )
        };
        let output = rust_type(schema, &ty, quote!(Self), &prefix);
        let implementation_output = rust_type(schema, &ty, quote!(Self), &quote!(schema::));
        let implementation: syn::File = if object.subscription_root {
            let method = subscriptions::method(name);
            syn::parse_quote! {
                async fn #method<'a>(
                    &'a self,
                    cx: schema::objects::#module::context::#field_context<'a, Self>,
                    setup_loaders: &<Self as schema::Schema>::Loaders,
                ) -> ::gqlift::Result<::gqlift::subscription::Source<'a, #implementation_output>> {
                    todo!()
                }
            }
        } else if matches!(ty.named(), "String" | "ID")
            || super::scalars::custom(schema, ty.named())
        {
            // Text and custom scalars can borrow from the field context, even inside lists.
            syn::parse_quote! {
                async fn #method<'a>(
                    &'a self,
                    cx: schema::objects::#module::context::#field_context<'a, Self>,
                ) -> ::gqlift::Result<#implementation_output> {
                    todo!()
                }
            }
        } else {
            syn::parse_quote! {
                async fn #method(
                    &self,
                    cx: schema::objects::#module::context::#field_context<'_, Self>,
                ) -> ::gqlift::Result<#implementation_output> {
                    todo!()
                }
            }
        };
        let docs = format!(
            "Resolves the `{owner}.{name}` field.\n\n\
             Copy this method into `impl schema::objects::{object_trait} for YourApi` \
             and replace `todo!()` with your resolver. The example assumes the generated \
             module is named `schema`.\n\n```text\n{}```\n\n\
             See the [resolver mapping rules](https://github.com/fiadliel/gqlift/blob/main/docs/reference/compiler.md#resolver-contracts).",
            prettyplease::unparse(&implementation),
        );
        if object.subscription_root {
            let method = subscriptions::method(name);
            quote! {
                #[doc = #docs]
                fn #method<'a>(&'a self, cx: #context<'a, Self>, setup_loaders: &<Self as #prefix Schema>::Loaders)
                    -> impl ::std::future::Future<Output = ::gqlift::Result<::gqlift::subscription::Source<'a, #output>>> + ::std::marker::Send;
            }
        } else {
            quote! {
                #[doc = #docs]
                fn #method<'a>(&'a self, cx: #context<'a, Self>)
                    -> impl ::std::future::Future<Output = ::std::result::Result<#output, ::gqlift::ResolverError>> + ::std::marker::Send + 'a;
            }
        }
    }
}
