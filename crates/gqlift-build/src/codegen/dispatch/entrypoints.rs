//! Query and mutation execution entry points.

use super::{
    super::{self as codegen, TokenStream, format_ident, quote},
    DispatchContext,
};

pub(super) fn generate(cx: &DispatchContext<'_>) -> TokenStream {
    let subscription_root = cx.subscription_root;
    let attach_operation = cx
        .operation_directives
        .then(|| quote!(.with_operation(inputs.operation())));
    let has_lookahead = !cx.requested_lookahead.is_empty();
    let lookahead_initial =
        has_lookahead.then(|| quote!(lookahead: ::gqlift::lookahead::Lookahead::empty(),));
    // Plan construction rejects subscriptions when this schema has no root.
    let reject_subscription = subscription_root.is_some().then(|| {
        quote! {
            if inputs.plan.kind() == ::gqlift::operation::Kind::Subscription {
                return ::gqlift::wiring::subscription_requires_stream();
            }
        }
    });
    let entrypoints = [false, true].map(|limited| {
        let name = format_ident!("{}", if limited { "execute_budgeted" } else { "execute" });
        let parameter = limited.then(|| quote!(budget: &'a ::gqlift::execution::ExecutionBudget,));
        let budget = if limited {
            quote!(budget: ::std::option::Option::Some(budget))
        } else {
            quote!(budget: ::std::option::Option::None)
        };
        let budget = if has_lookahead { quote!(#budget, #lookahead_initial) } else { budget };
        let boundary = limited.then(|| quote! {
            let operation: ::gqlift::dynamic::Resolve<'a, ::gqlift::Response<::gqlift::dynamic::Data<Column<'a>>>> = if inputs.plan.kind() == ::gqlift::operation::Kind::Mutation {
                ::std::boxed::Box::pin(operation)
            } else { ::std::boxed::Box::pin(::gqlift::execution::query(budget, operation)) };
        });
        quote! {
            /// Execute an interpreted query or mutation; the budgeted variant accepts an explicit operation budget.
            /// Subscription plans return a request error and must use a subscription run entry point.
            pub fn #name<'a, A: Resolvers + 'a>(api: &'a A, context: impl ::gqlift::wiring::IntoResolverContext<'a, A::Request, A::Loaders>, #parameter inputs: &'a Inputs<'a>, storage: &'a mut Storage<A>) -> impl ::std::future::Future<Output = ::gqlift::Response<impl ::gqlift::wiring::Completed<'a> + Send>> + Send + 'a where A::Request: 'a, A::Loaders: 'a {
                let context = context.into_resolver_context();
                async move {
                    if inputs.plan.uses_introspection() && !api.allow_introspection(context.request) {
                        return ::gqlift::wiring::introspection_disabled();
                    }
                    #reject_subscription
                    let (destinations, response_policy) = storage.destinations(inputs.plan, &inputs.selected);
                    let context = context.with_response(response_policy) #attach_operation;
                    let operation = ::gqlift::dynamic::execute::<DynamicSchema<A>>(Api { resolver: api, context, #budget }, inputs.plan, &inputs.selected, &inputs.arguments, destinations);
                    #boundary
                    let response = ::gqlift::execution::drive(operation, context.loaders, context.request).await;
                    ::gqlift::wiring::with_response_policy(response, response_policy, inputs.plan.kind())
                }
            }
        }
    });
    let owned_runs = codegen::operations::owned_runs(&quote!(Resolvers), true);
    let runners = [false, true].map(|budgeted| {
        let name = if budgeted { quote!(run_into_budgeted) } else { quote!(run_into) };
        let execute = if budgeted { quote!(execute_budgeted) } else { quote!(execute) };
        let reuse_docs = if budgeted {
            " Use [`run_budgeted`] for owned output or [`execute_budgeted`] for caller-owned model storage."
        } else {
            " Use [`run`] for owned output or [`execute`] for caller-owned model storage."
        };
        let budget_parameter = budgeted.then(|| quote!(budget: &'a ::gqlift::execution::ExecutionBudget,));
        let budget_argument = budgeted.then(|| quote!(budget,));
        let encode_budget = if budgeted {
            quote!(::std::option::Option::Some(budget))
        } else {
            quote!(::std::option::Option::None)
        };
        quote! {
            /// Bind variables, execute with temporary model storage, and append JSON bytes.
            /// Returns execution status and cache policy. Resolver errors remain in the response.
            #[doc = #reuse_docs]
            ///
            /// # Errors
            /// Returns variable-coercion or encoding failures. Subscriptions require a streaming API.
            pub async fn #name<'a, A: Resolvers>(
                api: &A,
                context: impl ::gqlift::wiring::IntoResolverContext<'a, A::Request, A::Loaders>,
                #budget_parameter
                plan: &::gqlift::dynamic::Plan,
                variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                output: &mut ::std::vec::Vec<u8>,
            ) -> ::std::result::Result<::gqlift::operation::ExecutionResult, ::gqlift::operation::Error>
            where A::Request: 'a, A::Loaders: 'a {
                if plan.kind() == ::gqlift::operation::Kind::Subscription {
                    return Err(::gqlift::operation::Error::SubscriptionRequiresStream);
                }
                let context = context.into_resolver_context();
                ::gqlift::__gqlift_operation!(plan.kind(), plan.operation_name(), {
                    let inputs = ::gqlift::__gqlift_phase!("variable_coercion", decode(plan, variables))
                        .map_err(|source| ::gqlift::operation::Error::Input { source })?;
                    let mut storage = Storage::default();
                    let response = #execute(api, &context, #budget_argument &inputs, &mut storage).await;
                    response.encode_into_budgeted(#encode_budget, output)
                        .map_err(|source| ::gqlift::operation::Error::Encoding { source })
                })
            }
        }
    });
    let contextual = cx
        .operation_directives
        .then(|| codegen::contextual::runners(&quote!(Resolvers), true, true));
    quote!(#owned_runs #(#runners)* #(#entrypoints)* #contextual)
}
