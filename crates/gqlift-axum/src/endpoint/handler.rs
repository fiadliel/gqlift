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
    A: Sync + 'static,
    C: Send + Sync + 'static,
    L: Serve<C> + Send + 'static,
{
    pub(super) fn new<O>(endpoint: Endpoint<O>) -> Self
    where
        O: Execute<A, Request = C, Loaders = L>,
        O::Storage: 'static,
    {
        fn run<'a, A, C, L, O>(
            request: &'a EndpointRequest,
            endpoint: &'a (dyn Any + Send + Sync),
            api: &'a A,
            context: &'a ResolverContext<C, L>,
        ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>>
        where
            A: Sync + 'static,
            C: Send + Sync + 'static,
            L: Serve<C> + Send + 'static,
            O: Execute<A, Request = C, Loaders = L>,
            O::Storage: 'static,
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

impl<GetApi, Context> EndpointHandler<GetApi, Context> {
    /// Share an API accessor and a fallible synchronous context factory.
    pub fn new<S, A, C, L, E>(api: GetApi, context: Context) -> Self
    where
        GetApi: for<'a> Fn(&'a S) -> &'a A,
        Context: Fn(&S, &Parts) -> Result<ResolverContext<C, L>, E>,
    {
        Self { api, context }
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
