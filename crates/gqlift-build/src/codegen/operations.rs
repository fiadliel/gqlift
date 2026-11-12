//! Registered-operation modules containing their public types and implementation.

use proc_macro2::TokenStream;
use quote::quote;

use super::{Error, names, plan::SingleResponse};

pub(super) fn generate(
    name: &str,
    kind: SingleResponse,
    has_inputs: bool,
    body: &TokenStream,
    bounds: &TokenStream,
) -> Result<TokenStream, Error> {
    let module = names::operation(name)?;
    let (kind, operation_kind) = match kind {
        SingleResponse::Query => ("query", quote!(::gqlift::operation::Kind::Query)),
        SingleResponse::Mutation => ("mutation", quote!(::gqlift::operation::Kind::Mutation)),
    };
    let input_docs = if has_inputs {
        format!(
            "For reusable model storage, call [`decode`]({module}::decode) for JSON variables or [`bind`]({module}::bind) for native [`Variables`]({module}::Variables). Keep the resulting [`Inputs`]({module}::Inputs) alive through response encoding.\n\n"
        )
    } else {
        "This operation has no variables or field arguments.\n\n".to_owned()
    };
    let docs = format!(
        "Registered {kind} `{name}`.\n\nCall [`run`]({module}::run) to decode variables, execute, and return owned response bytes, status, and cache policy in one step. Use [`run_into`]({module}::run_into) to reuse an output buffer. It owns temporary inputs and storage until encoding finishes.\n\n{input_docs}Create reusable [`Storage`]({module}::Storage), call [`execute`]({module}::execute), then encode the returned response into a caller-owned byte buffer. Keep the API, context, loaders, and storage alive through encoding. Storage retains model capacity between requests; use [`Storage::reset`]({module}::Storage::reset) to release retained models earlier."
    );
    let bind = if has_inputs {
        quote! {
            let inputs = ::gqlift::__gqlift_phase!("variable_coercion", decode(variables))
                .map_err(|source| ::gqlift::operation::Error::Input { source })?;
        }
    } else {
        quote! {
            ::gqlift::__gqlift_phase!("variable_coercion", ::gqlift::input::VariableValues::validate(variables))
                .map_err(|source| ::gqlift::operation::Error::Input { source })?;
        }
    };
    let input = has_inputs.then(|| quote!(&inputs,));
    let owned = owned_runs(bounds, false);
    Ok(quote! {
        #[doc = #docs]
        pub mod #module {
            #body
            #owned

            /// Decode variables, execute with temporary storage, and append encoded response bytes.
            /// Request resources remain borrowed until encoding finishes.
            /// Returns the encoded response's status and cache policy.
            /// Resolver errors are included in the encoded GraphQL response.
            /// Use [`run`] for owned output.
            /// Use [`execute`] with caller-owned [`Storage`] to reuse model capacity.
            ///
            /// # Errors
            /// Returns variable-coercion or response-encoding failures.
            pub async fn run_into<'a, A: #bounds>(
                api: &A,
                context: impl ::gqlift::wiring::IntoResolverContext<'a, A::Request, A::Loaders>,
                variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                output: &mut ::std::vec::Vec<u8>,
            ) -> ::std::result::Result<::gqlift::operation::ExecutionResult, ::gqlift::operation::Error>
            where A::Request: 'a, A::Loaders: 'a {
                let context = context.into_resolver_context();
                ::gqlift::__gqlift_operation!(#operation_kind, ::std::option::Option::Some(#name), {
                #bind
                let mut storage = Storage::default();
                let response = execute(api, &context, #input &mut storage).await;
                response.encode_into(output)
                    .map_err(|source| ::gqlift::operation::Error::Encoding { source })
                })
            }
            /// Decode variables, execute with an explicit budget and temporary storage,
            /// and append encoded response bytes. Request resources remain borrowed
            /// until encoding finishes. Returns the response's status and cache policy.
            /// Resolver and budget errors are included in the GraphQL response.
            /// Use [`run_budgeted`] for owned output.
            /// Use [`execute_budgeted`] with caller-owned [`Storage`] to reuse model capacity.
            ///
            /// # Errors
            /// Returns variable-coercion or response-encoding failures.
            pub async fn run_into_budgeted<'a, A: #bounds>(
                api: &A,
                context: impl ::gqlift::wiring::IntoResolverContext<'a, A::Request, A::Loaders>,
                budget: &'a ::gqlift::execution::ExecutionBudget,
                variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                output: &mut ::std::vec::Vec<u8>,
            ) -> ::std::result::Result<::gqlift::operation::ExecutionResult, ::gqlift::operation::Error>
            where A::Request: 'a, A::Loaders: 'a {
                let context = context.into_resolver_context();
                ::gqlift::__gqlift_operation!(#operation_kind, ::std::option::Option::Some(#name), {
                #bind
                let mut storage = Storage::default();
                let response = execute_budgeted(api, &context, budget, #input &mut storage).await;
                response.encode_into_budgeted(::std::option::Option::Some(budget), output)
                    .map_err(|source| ::gqlift::operation::Error::Encoding { source })
                })
            }
        }
    })
}

/// Emit the owned-output convenience path over the shared buffer-writing runner.
pub(super) fn owned_runs(bounds: &TokenStream, runtime: bool) -> TokenStream {
    let functions = [false, true].map(|budgeted| {
        let name = if budgeted { quote!(run_budgeted) } else { quote!(run) };
        let target = if budgeted { quote!(run_into_budgeted) } else { quote!(run_into) };
        let budget_parameter = budgeted.then(|| quote!(budget: &'a ::gqlift::execution::ExecutionBudget,));
        let budget_argument = budgeted.then(|| quote!(budget,));
        let plan_parameter = runtime.then(|| quote!(plan: &::gqlift::dynamic::Plan,));
        let plan_argument = runtime.then(|| quote!(plan,));
        let errors = if runtime {
            " Returns variable-coercion or response-encoding failures. Subscriptions require streaming entry points."
        } else {
            " Returns variable-coercion or response-encoding failures."
        };
        let reuse_docs = if budgeted {
            " Use [`run_into_budgeted`] to reuse an output buffer, or [`execute_budgeted`] to reuse model storage."
        } else {
            " Use [`run_into`] to reuse an output buffer, or [`execute`] to reuse model storage."
        };
        let budget_docs = budgeted.then(|| quote!(#[doc = " Resolver and budget errors remain in the encoded GraphQL response."]));
        quote! {
            /// Bind variables, execute, and return an owned encoded response.
            /// Temporary inputs and model storage are released before returning.
            /// Resolver errors remain in the response; inspect its status separately.
            #[doc = #reuse_docs]
            #budget_docs
            ///
            /// # Errors
            #[doc = #errors]
            pub async fn #name<'a, A: #bounds>(
                api: &A,
                context: impl ::gqlift::wiring::IntoResolverContext<'a, A::Request, A::Loaders>,
                #budget_parameter #plan_parameter
                variables: &(impl ::gqlift::input::VariableValues + ?Sized),
            ) -> ::std::result::Result<::gqlift::operation::EncodedResponse, ::gqlift::operation::Error>
            where A::Request: 'a, A::Loaders: 'a {
                let mut body = ::std::vec::Vec::new();
                let result = #target(api, context, #budget_argument #plan_argument variables, &mut body).await?;
                Ok(::gqlift::operation::EncodedResponse { body, status: result.status, cache_policy: result.cache_policy, vary: result.vary })
            }
        }
    });
    quote!(#(#functions)*)
}
