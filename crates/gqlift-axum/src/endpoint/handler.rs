//! Shared request setup for fixed operations with ordinary owned request resources.

use std::{any::Any, future::Future, marker::PhantomData, pin::Pin, sync::Arc};

use axum::{
    Extension,
    extract::{FromRequest, FromRequestParts, Request},
    handler::Handler,
    http::request::Parts,
    response::{IntoResponse, Response},
};
use gqlift::{ResolverContext, contract::Execute, execution::Serve};
use gqlift_openapi::Endpoint;

use super::EndpointRequest;

type ErasedExecuteFn<A, C, L> = for<'a> fn(
    &'a EndpointRequest,
    &'a (dyn Any + Send + Sync),
    &'a A,
    &'a ResolverContext<C, L>,
) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>>;

/// Type-erased endpoint runner so `route_with` monomorphizes Axum routing once per API.
pub(super) struct ErasedEndpoint<A, C, L> {
    endpoint: Box<dyn Any + Send + Sync>,
    execute: ErasedExecuteFn<A, C, L>,
}

impl<A, C, L> ErasedEndpoint<A, C, L>
where
    A: Sync,
    C: Sync,
    L: Sync,
{
    pub(super) fn new<O>(endpoint: Endpoint<O>) -> Self
    where
        O: Execute<A, Request = C, Loaders = L>,
    {
        fn run<'a, A, C, L, O>(
            request: &'a EndpointRequest,
            endpoint: &'a (dyn Any + Send + Sync),
            api: &'a A,
            context: &'a ResolverContext<C, L>,
        ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>>
        where
            A: Sync,
            C: Sync,
            L: Sync,
            O: Execute<A, Request = C, Loaders = L>,
        {
            let endpoint = endpoint
                .downcast_ref::<Endpoint<O>>()
                .expect("erased endpoint type");
            Box::pin(async move {
                request
                    .execute(endpoint, api, context)
                    .await
                    .into_response()
            })
        }

        Self {
            endpoint: Box::new(endpoint),
            execute: run::<A, C, L, O>,
        }
    }
}

type ErasedMarker<A, C, L> = fn() -> (A, C, L);

/// Internal handler marker independent of individual operation types.
pub(super) struct Erased<A, C, L>(PhantomData<ErasedMarker<A, C, L>>);

/// Reusable API access and request-context construction for fixed endpoints.
///
/// Start with [`EndpointHandler::empty`] when the Axum state is the API.
/// Use [`Self::api`] to borrow the API from a larger state and [`Self::context`]
/// to supply request data or loaders.
/// Configure once and pass a reference to [`super::EndpointRouter::route_with`]
/// for each operation. Only mount this adapter through `route_with`, which
/// supplies the typed endpoint and route policy it requires.
/// `api` borrows application services from Axum state;
/// `context` returns fresh owned request data and loaders, or an application
/// rejection implementing `IntoResponse`. Rejections are returned unchanged;
/// return an [`super::EndpointError`] constructed by the configured error policy
/// when Problem Details formatting is wanted. Construction runs after HTTP extraction
/// and before execution. Use middleware for authentication before body buffering,
/// or an ordinary Axum handler to await a transaction/snapshot, use an existing
/// async extractor, or supply and inspect a per-request execution budget.
#[derive(Clone)]
pub struct EndpointHandler<GetApi, Context> {
    api: GetApi,
    context: Context,
}

impl EndpointHandler<(), ()> {
    /// Use the Axum state as the API with no request data or loaders.
    #[must_use]
    pub fn empty<S>() -> EndpointHandler<
        impl Fn(&S) -> &S + Clone,
        impl Fn(&S, &Parts) -> Result<ResolverContext, !> + Clone,
    > {
        EndpointHandler::new(|state: &S| state, |_, _| Ok(ResolverContext::empty()))
    }
}

impl<GetApi, Context> EndpointHandler<GetApi, Context> {
    /// Share an API accessor and a fallible synchronous context factory.
    pub fn new<S, A, C, L, E>(api: GetApi, context: Context) -> Self
    where
        GetApi: for<'a> Fn(&'a S) -> &'a A,
        Context: Fn(&S, &Parts) -> Result<ResolverContext<C, L>, E>,
    {
        Self { api, context }
    }

    /// Replace the API accessor, keeping the request context factory.
    #[must_use]
    pub fn api<S, A, B, F>(self, api: F) -> EndpointHandler<F, Context>
    where
        GetApi: Fn(&S) -> &A,
        F: Fn(&S) -> &B,
    {
        EndpointHandler {
            api,
            context: self.context,
        }
    }

    /// Replace the request context factory, keeping the API accessor.
    #[must_use]
    pub fn context<S, A, C, L, E, F>(self, context: F) -> EndpointHandler<GetApi, F>
    where
        GetApi: Fn(&S) -> &A,
        F: Fn(&S, &Parts) -> Result<ResolverContext<C, L>, E>,
    {
        EndpointHandler {
            api: self.api,
            context,
        }
    }
}

impl<S, A, C, L, GetApi, Context, Rejection> Handler<(Erased<A, C, L>,), S>
    for EndpointHandler<GetApi, Context>
where
    S: Clone + Send + Sync + 'static,
    A: Sync + 'static,
    C: Send + Sync + 'static,
    L: Serve<C> + Send + 'static,
    GetApi: for<'a> Fn(&'a S) -> &'a A + Clone + Send + Sync + 'static,
    Context:
        Fn(&S, &Parts) -> Result<ResolverContext<C, L>, Rejection> + Clone + Send + Sync + 'static,
    Rejection: IntoResponse + Send + 'static,
{
    type Future = Pin<Box<dyn Future<Output = Response> + Send>>;

    fn call(self, request: Request, state: S) -> Self::Future {
        Box::pin(async move {
            let (mut parts, body) = request.into_parts();
            let Extension(endpoint) =
                match Extension::<Arc<ErasedEndpoint<A, C, L>>>::from_request_parts(
                    &mut parts, &state,
                )
                .await
                {
                    Ok(endpoint) => endpoint,
                    Err(error) => return error.into_response(),
                };
            let request =
                match EndpointRequest::from_request(Request::from_parts(parts, body), &state).await
                {
                    Ok(request) => request,
                    Err(error) => return error.into_response(),
                };
            let context = match (self.context)(&state, request.parts()) {
                Ok(context) => context,
                Err(error) => return error.into_response(),
            };
            (endpoint.execute)(
                &request,
                endpoint.endpoint.as_ref(),
                (self.api)(&state),
                &context,
            )
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_context_keeps_state_as_the_api() {
        let handler = EndpointHandler::empty().context(|state: &String, parts| {
            Ok::<_, !>(ResolverContext::new(
                (state.len(), parts.method.clone()),
                (),
            ))
        });
        let state = String::from("demo");
        let (parts, _) = Request::new(()).into_parts();
        assert!(std::ptr::eq((handler.api)(&state), &state));
        let context = (handler.context)(&state, &parts).unwrap();
        assert_eq!(context.request, (state.len(), parts.method));
    }
}
