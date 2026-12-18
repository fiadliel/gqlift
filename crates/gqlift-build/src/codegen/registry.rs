use apollo_compiler::{ExecutableDocument, ast::OperationType};
use proc_macro2::TokenStream;
use quote::quote;

use super::{Error, names};

// Keep numeric dispatch indexes out of split operation files. The prefix also
// keeps GraphQL names distinct from local bindings and Rust keywords.
pub(super) fn identifier(name: &str) -> proc_macro2::Ident {
    quote::format_ident!("__GQLIFT_OPERATION_{}", name)
}

pub(super) struct Definition {
    pub name: String,
    pub kind: OperationType,
}

#[allow(
    clippy::too_many_lines,
    reason = "Each operation contributes identity and both execution entry points."
)]
pub(super) fn generate(
    document: &ExecutableDocument,
    manifest: &mut crate::manifest::Manifest,
    operations: &[Definition],
    runtime_dispatch: bool,
    operation_directives: bool,
) -> Result<TokenStream, Error> {
    let mut names_cases = Vec::new();
    let mut document_id_cases = Vec::new();
    let mut document_cases = Vec::new();
    let mut query_ids = Vec::new();
    let mut mutation_ids = Vec::new();
    let mut subscription_ids = Vec::new();
    let mut executions = Vec::new();
    let mut contextual_executions = Vec::new();
    let mut subscriptions = Vec::new();
    let identifiers = operations
        .iter()
        .map(|op| identifier(&op.name))
        .collect::<Vec<_>>();
    let ids = 0..operations.len();
    for (id, definition) in operations.iter().enumerate() {
        let name = &definition.name;
        let module = names::operation(name)?;
        let operation = document
            .operations
            .named
            .get(name.as_str())
            .ok_or_else(|| crate::ConfigError::MissingOperation { name: name.clone() })?;
        let normalized = gqlift_frontend::operation_document(document, operation);
        match definition.kind {
            OperationType::Query => query_ids.push(id),
            OperationType::Mutation => mutation_ids.push(id),
            OperationType::Subscription => subscription_ids.push(id),
        }
        names_cases.push(quote!(#id => #name,));
        let document_id = manifest.register(name, &normalized)?;
        document_id_cases.push(quote!(#id => #document_id,));
        document_cases.push(quote!(#id => #normalized,));
        if definition.kind == OperationType::Subscription {
            subscriptions.push(quote! {
                #id => super::operations::#module::stream_with_options(api, variables, options, resources, send).await,
            });
        } else {
            contextual_executions.push(quote!(#id => super::operations::#module::run_into_with_context(api, variables, options, output, context).await,));
            executions.push(quote! {
                #id => super::operations::#module::run_into(api, &context, variables, output).await
            });
        }
    }
    let kind_cases = kind_cases(&query_ids, &mutation_ids, &subscription_ids);
    if !subscription_ids.is_empty() {
        contextual_executions.push(quote!(#(#subscription_ids)|* => Err(::gqlift::operation::Error::SubscriptionRequiresStream),));
        executions.push(quote!(#(#subscription_ids)|* => ::std::result::Result::Err(::gqlift::operation::Error::SubscriptionRequiresStream)));
    }
    let owned = super::operations::owned_runs(
        &quote!(super::AllResolvers),
        super::operations::RunTarget::Registry,
    );
    let dynamic_execution = dynamic_execution(runtime_dispatch);
    let subscription_execution = subscription_execution(&subscriptions, runtime_dispatch);
    let runtime_schema = if runtime_dispatch {
        quote!(::std::option::Option::Some(&dynamic::METADATA))
    } else {
        quote!(::std::option::Option::None)
    };
    let contextual_dynamic = runtime_dispatch.then(|| quote! {
        async fn run_dynamic_into_with_context<F>(api: &A, plan: &::gqlift::dynamic::Plan, variables: &(impl ::gqlift::input::VariableValues + ?Sized), options: ::gqlift::execution::ExecutionOptions<'_>, output: &mut Vec<u8>, context: F)
            -> Result<::gqlift::operation::ExecutionResult, ::gqlift::operation::Error>
        where <A as Schema>::Request: Send, <A as Schema>::Loaders: Send,
            F: for<'a> FnOnce(Self::OperationContext<'a>) -> ::gqlift::Result<::gqlift::ResolverContext<Self::Request, Self::Loaders>> + Send,
        { super::dynamic::run_into_with_context(api, plan, variables, options, output, context).await }
    });
    let contextual = operation_directives.then(|| quote! {
            impl<A: super::AllResolvers> ::gqlift::schema::ContextualExecutable<A> for super::Definition {
                type OperationContext<'a> = super::OperationContext<'a>;
                async fn run_registered_into_with_context<F>(operation: Self::Operation, api: &A, variables: &(impl ::gqlift::input::VariableValues + ?Sized), options: ::gqlift::execution::ExecutionOptions<'_>, output: &mut Vec<u8>, context: F)
                    -> Result<::gqlift::operation::ExecutionResult, ::gqlift::operation::Error>
                where <A as Schema>::Request: Send, <A as Schema>::Loaders: Send,
                    F: for<'a> FnOnce(Self::OperationContext<'a>) -> ::gqlift::Result<::gqlift::ResolverContext<Self::Request, Self::Loaders>> + Send,
                { match operation.0 { #(#contextual_executions)* _ => unreachable!("registered operation") } }
                #contextual_dynamic
            }
    });
    Ok(quote! {
        /// Generated server adapter for operation selection and execution.
        ///
        /// Pass this type to `gqlift_server::Resolver`. Applications implement
        /// [`Schema`] on their API type; the compiler implements this adapter.
        #[derive(Clone, Copy, Debug)]
        pub struct Definition;

        impl ::gqlift::schema::Definition for Definition {
            type Operation = registered::Operation;
            const RUNTIME_SCHEMA: ::std::option::Option<&'static ::gqlift::dynamic::Metadata> = #runtime_schema;
        }

        /// Name-addressable registered operations with concrete generated dispatch.
        pub mod registered {
            use super::Schema;
            /// An operation compiled into this schema. Resolve names through [`Operation::by_name`].
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
            pub struct Operation(usize);

            #(pub(super) const #identifiers: Operation = Operation(#ids);)*

            impl ::gqlift::operation::Registered for Operation {
                const ALL: &'static [Self] = &[#(#identifiers),*];
                fn name(self) -> &'static str { match self.0 { #(#names_cases)* _ => unreachable!("registered operation") } }
                fn document_id(self) -> &'static str { match self.0 { #(#document_id_cases)* _ => unreachable!("registered operation") } }
                fn document(self) -> &'static str { match self.0 { #(#document_cases)* _ => unreachable!("registered operation") } }
                fn kind(self) -> ::gqlift::operation::Kind { match self.0 { #(#kind_cases)* _ => unreachable!("registered operation") } }
            }

            impl<A: super::AllResolvers> ::gqlift::schema::Executable<A> for super::Definition {
                type Request = <A as Schema>::Request;
                type Loaders = <A as Schema>::Loaders;

                async fn run_registered_into(
                    operation: Self::Operation,
                    api: &A,
                    context: ::gqlift::BorrowedResolverContext<'_, Self::Request, Self::Loaders>,
                    variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                    output: &mut ::std::vec::Vec<u8>,
                ) -> ::std::result::Result<::gqlift::operation::ExecutionResult, ::gqlift::operation::Error> {
                    operation.run_into(api, &context, variables, output).await
                }

                #dynamic_execution
            }

            #subscription_execution
            #contextual


            impl Operation {
                /// Look up an exact, case-sensitive operation name without query text.
                /// This convenience method scans the registry. Server resolvers can
                /// build a hash index from [`Registered::ALL`](::gqlift::operation::Registered::ALL).
                #[must_use]
                pub fn by_name(name: &str) -> ::std::option::Option<Self> {
                    use ::gqlift::operation::Registered;
                    Self::ALL.iter().copied().find(|operation| operation.name() == name)
                }

                #owned

                /// Bind variables, execute with concrete storage, and append encoded response bytes.
                /// Request resources remain borrowed until encoding finishes.
                /// Returns the encoded response's status and cache policy.
                ///
                /// # Errors
                /// Returns variable-coercion or response-encoding failures.
                /// Subscriptions require their generated streaming entry points.
                pub async fn run_into<'a, A: super::AllResolvers>(
                    self,
                    api: &A,
                    context: impl ::gqlift::IntoResolverContext<'a, <A as Schema>::Request, <A as Schema>::Loaders>,
                    variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                    output: &mut ::std::vec::Vec<u8>,
                ) -> ::std::result::Result<::gqlift::operation::ExecutionResult, ::gqlift::operation::Error>
                where <A as Schema>::Request: 'a, <A as Schema>::Loaders: 'a {
                    let context = context.into_resolver_context();
                    match self.0 { #(#executions,)* _ => unreachable!("registered operation") }
                }
            }
        }
    })
}

fn kind_cases(queries: &[usize], mutations: &[usize], subscriptions: &[usize]) -> Vec<TokenStream> {
    [
        (queries, quote!(::gqlift::operation::Kind::Query)),
        (mutations, quote!(::gqlift::operation::Kind::Mutation)),
        (
            subscriptions,
            quote!(::gqlift::operation::Kind::Subscription),
        ),
    ]
    .into_iter()
    .filter(|(ids, _)| !ids.is_empty())
    .map(|(ids, kind)| quote!(#(#ids)|* => #kind,))
    .collect()
}

fn subscription_execution(subscriptions: &[TokenStream], runtime_dispatch: bool) -> TokenStream {
    let dispatch = if subscriptions.is_empty() {
        quote!(Err(::gqlift::subscription::Error::NotSubscription))
    } else {
        quote! {
            match operation.0 {
                #(#subscriptions)*
                _ => Err(::gqlift::subscription::Error::NotSubscription),
            }
        }
    };
    let dynamic = runtime_dispatch.then(|| {
        quote! {
            async fn execute_dynamic_subscription_with_options<F, Fut, S, SendFut>(
                api: &A, plan: &::gqlift::dynamic::Plan,
                variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                options: ::gqlift::subscription::Options, resources: F, send: S,
            ) -> Result<(), ::gqlift::subscription::Error>
            where F: FnMut() -> Fut + Send,
                Fut: Future<Output = ::gqlift::Result<(Self::Request, Self::Loaders)>> + Send,
                S: FnMut(::gqlift::subscription::EncodedResponse) -> SendFut + Send,
                SendFut: Future<Output = ::std::ops::ControlFlow<()>> + Send {
                super::dynamic::stream_with_options(api, plan, variables, options, resources, send).await
            }
        }
    });
    quote! {
        impl<A: super::AllResolvers> ::gqlift::subscription::Executable<A> for super::Definition
        where <A as Schema>::Request: ::std::marker::Send, <A as Schema>::Loaders: ::std::marker::Send {
            #dynamic
            async fn execute_subscription_with_options<F, Fut, S, SendFut>(
                operation: Self::Operation,
                api: &A,
                variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                options: ::gqlift::subscription::Options,
                resources: F,
                send: S,
            ) -> ::std::result::Result<(), ::gqlift::subscription::Error>
            where
                F: FnMut() -> Fut + ::std::marker::Send,
                Fut: ::std::future::Future<Output = ::gqlift::Result<(Self::Request, Self::Loaders)>> + ::std::marker::Send,
                S: FnMut(::gqlift::subscription::EncodedResponse) -> SendFut + ::std::marker::Send,
                SendFut: ::std::future::Future<Output = ::std::ops::ControlFlow<()>> + ::std::marker::Send,
            {
                #dispatch
            }
        }
    }
}

fn dynamic_execution(runtime_dispatch: bool) -> Option<TokenStream> {
    runtime_dispatch.then(|| {
        quote! {
            async fn run_dynamic_into(
                api: &A,
                context: ::gqlift::BorrowedResolverContext<'_, Self::Request, Self::Loaders>,
                plan: &::gqlift::dynamic::Plan,
                variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                output: &mut ::std::vec::Vec<u8>,
            ) -> ::std::result::Result<::gqlift::operation::ExecutionResult, ::gqlift::operation::Error> {
                super::dynamic::run_into(api, &context, plan, variables, output).await
            }
        }
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_registration_metadata_returns_an_error() {
        let schema =
            apollo_compiler::Schema::parse_and_validate("type Query { a: String }", "schema")
                .unwrap();
        let document =
            ExecutableDocument::parse_and_validate(&schema, "query Present { a }", "query")
                .unwrap();
        let result = generate(
            &document,
            &mut crate::manifest::Manifest::default(),
            &[Definition {
                name: "Missing".to_owned(),
                kind: OperationType::Query,
            }],
            false,
            false,
        );
        std::assert_matches!(
            result,
            Err(Error::Config {
                source: crate::ConfigError::MissingOperation { name }
            }) if name == "Missing"
        );
    }
}
