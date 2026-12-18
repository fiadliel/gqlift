//! Query and mutation execution entry points.

use super::{
    super::{self as codegen, TokenStream, quote},
    DispatchContext,
};

pub(super) fn generate(cx: &DispatchContext<'_>) -> TokenStream {
    let subscription_root = cx.subscription_root;
    let attach_operation = cx
        .operation_context
        .then(|| quote!(.with_operation(::gqlift::wiring::directives::ResolverDirectives::new(inputs.operation()))));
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
    let mask = cx.introspection_visibility.then(|| quote!(, visibility));
    let prepare = cx.introspection_visibility.then(|| {
        quote! {
            if inputs.plan.uses_introspection() {
                if let ::std::result::Result::Err(error) = super::__gqlift_prepare_visibility(
                    api, context.request, visibility, response_policy,
                ) {
                    return ::gqlift::wiring::context_rejected(error);
                }
            }
            let context = context.with_introspection(visibility);
        }
    });
    let authorize = cx.authorize_operation.then(|| quote! {
        if let Err(error) = super::OperationAuthorizationContext::__gqlift_check(api, context.request, response_policy, context.operation.operation) {
            return ::gqlift::wiring::context_rejected(error);
        }
    });
    let entrypoints = quote! {
            /// Execute an interpreted query or mutation using the context's options.
            /// Subscription plans return a request error and must use a subscription run entry point.
            pub fn execute<'a, A: AllResolvers + 'a>(api: &'a A, context: impl ::gqlift::IntoResolverContext<'a, <A as Schema>::Request, <A as Schema>::Loaders>, inputs: &'a Inputs<'a>, storage: &'a mut Storage<A>) -> impl ::std::future::Future<Output = ::gqlift::Response<'a, impl ::gqlift::execution::Completed<'a> + Send>> + Send + 'a where <A as Schema>::Request: 'a, <A as Schema>::Loaders: 'a {
                let context = context.into_resolver_context();
                let budget = context.options.budget;
                let work = async move {
                    // Release the previous run on first poll, even if this plan is rejected.
                    storage.reset();
                    if inputs.plan.uses_introspection() && !api.allow_introspection(context.request) {
                        return ::gqlift::wiring::introspection_disabled();
                    }
                    #reject_subscription
                    let (destinations, response_policy #mask) = storage.destinations(inputs.plan, &inputs.selected);
                    let context = context.with_response(response_policy) #attach_operation;
                    #authorize
                    #prepare
                    let operation = ::gqlift::dynamic::execute::<DynamicSchema<A>>(Api { resolver: api, context, budget, #lookahead_initial }, inputs.plan, &inputs.selected, &inputs.arguments, destinations);
                    let response = ::gqlift::execution::drive(operation, context.loaders, context.request).await;
                    ::gqlift::wiring::with_response_policy(response, response_policy, inputs.plan.kind())
                };
                ::gqlift::wiring::retain_budget(budget, work)
            }
    };
    let owned_runs = codegen::operations::owned_runs(
        &quote!(AllResolvers),
        codegen::operations::RunTarget::Dynamic,
    );
    let runners = quote! {
            /// Bind variables, execute with temporary model storage, and append JSON bytes.
            /// Returns execution status and cache policy. Resolver errors remain in the response.
            /// Use [`run`] for owned output or [`execute`] for caller-owned storage.
            ///
            /// # Errors
            /// Returns variable-coercion or encoding failures. Subscriptions require a streaming API.
            pub async fn run_into<'a, A: AllResolvers>(
                api: &A,
                context: impl ::gqlift::IntoResolverContext<'a, <A as Schema>::Request, <A as Schema>::Loaders>,
                plan: &::gqlift::dynamic::Plan,
                variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                output: &mut ::std::vec::Vec<u8>,
            ) -> ::std::result::Result<::gqlift::operation::ExecutionResult, ::gqlift::operation::Error>
            where <A as Schema>::Request: 'a, <A as Schema>::Loaders: 'a {
                if plan.kind() == ::gqlift::operation::Kind::Subscription {
                    return Err(::gqlift::operation::Error::SubscriptionRequiresStream);
                }
                let context = context.into_resolver_context();
                ::gqlift::__gqlift_operation!(plan.kind(), plan.operation_name(), {
                    let inputs = ::gqlift::__gqlift_phase!("variable_coercion", decode(plan, variables))?;
                    let mut storage = Storage::default();
                    let response = execute(api, &context, &inputs, &mut storage).await;
                    response.encode_into(output)
                        .map_err(|source| ::gqlift::operation::Error::Encoding { source })
                })
            }
    };
    let contextual = cx
        .operation_context
        .then(|| codegen::contextual::runners(&quote!(AllResolvers), true, true));
    quote!(#owned_runs #runners #entrypoints #contextual)
}
