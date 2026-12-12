//! Context factories run after binding and before any resolver work.

use super::{TokenStream, quote};

pub(super) fn runners(bounds: &TokenStream, has_inputs: bool, runtime: bool) -> TokenStream {
    let prefix = if runtime {
        quote!(super::)
    } else {
        quote!(super::super::)
    };
    let plan_parameter = runtime.then(|| quote!(plan: &::gqlift::dynamic::Plan,));
    let plan_argument = runtime.then(|| quote!(plan,));
    let operation = if has_inputs {
        quote!(inputs.operation())
    } else {
        quote!(operation())
    };
    let decode = if runtime {
        quote!(decode(plan, variables))
    } else if has_inputs {
        quote!(decode(variables))
    } else {
        quote!(::gqlift::input::VariableValues::validate(variables))
    };
    let bind = has_inputs.then(|| quote!(let inputs =));
    let input = has_inputs.then(|| quote!(&inputs,));
    let data = if runtime {
        quote!(::gqlift::dynamic::Data<Column<'_>>)
    } else {
        quote!(Data<'_>)
    };
    let reject_subscription = runtime.then(|| quote! {
        if plan.kind() == ::gqlift::operation::Kind::Subscription { return Err(::gqlift::operation::Error::SubscriptionRequiresStream); }
    });
    quote! {
        /// Bind, execute, and encode using the selected GraphQL error behavior.
        ///
        /// # Errors
        /// Returns input or encoding failures. Context rejection is encoded as a request error.
        pub async fn run_into_with_context<A: #bounds, F>(
            api: &A, #plan_parameter variables: &(impl ::gqlift::input::VariableValues + ?Sized),
            budget: Option<&::gqlift::execution::ExecutionBudget>, on_error: ::gqlift::execution::ErrorBehavior, output: &mut Vec<u8>, context: F,
        ) -> Result<::gqlift::operation::ExecutionResult, ::gqlift::operation::Error>
        where A::Request: Send, A::Loaders: Send,
            F: for<'input> FnOnce(#prefix OperationContext<'input>) -> ::gqlift::Result<::gqlift::ResolverContext<A::Request, A::Loaders>> + Send,
        {
            #reject_subscription
            #bind #decode.map_err(|source| ::gqlift::operation::Error::Input { source })?;
            let context = match context(#operation) {
                Ok(context) => context,
                Err(error) => return ::gqlift::wiring::context_rejected::<#data>(error).encode_into_budgeted(budget, output)
                    .map_err(|source| ::gqlift::operation::Error::Encoding { source }),
            };
            let context = ::gqlift::wiring::IntoResolverContext::with_on_error(&context, on_error);
            let mut storage = Storage::default();
            if let Some(budget) = budget {
                execute_budgeted(api, &context, budget, #input &mut storage).await.encode_into_budgeted(Some(budget), output)
            } else { execute(api, &context, #input &mut storage).await.encode_into(output) }
                .map_err(|source| ::gqlift::operation::Error::Encoding { source })
        }
        /// Bind inputs and create request resources after directive coercion.
        ///
        /// # Errors
        /// Returns input or encoding failures. Context rejection is encoded as a request error.
        pub async fn run_with_context<A: #bounds, F>(api: &A, #plan_parameter variables: &(impl ::gqlift::input::VariableValues + ?Sized), on_error: ::gqlift::execution::ErrorBehavior, context: F)
            -> Result<::gqlift::operation::EncodedResponse, ::gqlift::operation::Error>
        where A::Request: Send, A::Loaders: Send,
            F: for<'input> FnOnce(#prefix OperationContext<'input>) -> ::gqlift::Result<::gqlift::ResolverContext<A::Request, A::Loaders>> + Send,
        {
            let mut body = Vec::new();
            let result = run_into_with_context(api, #plan_argument variables, None, on_error, &mut body, context).await?;
            Ok(::gqlift::operation::EncodedResponse { body, status: result.status, cache_policy: result.cache_policy, vary: result.vary })
        }
    }
}

pub(super) fn endpoint_bridge(bounds: &TokenStream, has_inputs: bool) -> TokenStream {
    let input = has_inputs.then(|| quote!(&inputs,));
    let bind = has_inputs.then(|| quote!(let inputs =));
    let operation = if has_inputs {
        quote!(inputs.operation())
    } else {
        quote!(operation())
    };
    quote! {
        impl<A: #bounds> ::gqlift::contract::ContextualExecute<A> for Op {
            type OperationContext<'a> = super::super::OperationContext<'a>;
            async fn run_into_with_context<F>(api: &A, variables: &(impl ::gqlift::contract::EndpointInput + ?Sized), encoding: ::gqlift::contract::EndpointEncoding<'_>, context: F)
                -> Result<::gqlift::contract::EncodedEndpoint, ::gqlift::contract::ExecutionError>
            where A::Request: Send, A::Loaders: Send,
                F: for<'input> FnOnce(Self::OperationContext<'input>) -> ::gqlift::Result<::gqlift::ResolverContext<Self::Request, Self::Loaders>> + Send,
            {
                #bind decode_endpoint(variables).map_err(|source| ::gqlift::contract::ExecutionError::Input { source })?;
                let context = context(#operation).map_err(|source| ::gqlift::contract::ExecutionError::Request { source })?;
                let context = ::gqlift::wiring::IntoResolverContext::into_resolver_context(&context);
                let mut storage = Storage::default();
                let response = __gqlift_execute(api, context, encoding.budget, #input &mut storage).await;
                response.encode_endpoint_into(encoding)
            }
        }
    }
}
