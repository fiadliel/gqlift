//! Optional fixed-endpoint extraction, policy, and overridable HTTP defaults.
#![cfg(feature = "openapi")]

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, State},
    http::{Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, post},
};
use gqlift::{
    CachePolicy, ResolverContext,
    contract::{EndpointInput, Execute, ExecutionError, Operation, OperationType, ResponseFields},
    execution::{ExecutionBudget, ExecutionLimits},
    input::{InputError, InputErrorKind},
};
use gqlift_axum::{
    EndpointError, EndpointErrorDetails, EndpointErrorFormat, EndpointErrorKind,
    EndpointErrorPolicy, EndpointErrorPolicyExt, EndpointProblem, EndpointRequest,
    EndpointResponse, RouteOptions,
};
use gqlift_openapi::Endpoint;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn inspect(request: EndpointRequest) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        json!({
            "path": request.path(), "query": request.query(),
            "body": request.body().map(|bytes| gqlift::input::parse_json(bytes).unwrap()),
            "method": request.parts().method.as_str(),
        })
        .to_string(),
    )
        .into_response()
}

async fn custom(request: Result<EndpointRequest, EndpointError>) -> Response {
    match request {
        Ok(_) => StatusCode::OK.into_response(),
        Err(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"original":error.status().as_u16()}).to_string(),
        )
            .into_response(),
    }
}

async fn response(
    app: Router,
    request: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let response = app.oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    (
        parts.status,
        parts.headers,
        if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        },
    )
}

const QUERY: Operation = Operation {
    name: "Fixed",
    description: None,
    kind: gqlift::operation::Kind::Query,
    request_policy: false,
    variables: &[],
    documentation: gqlift::contract::Documentation::EMPTY,
    scalars: &[],
    fields: &[],
};
const MUTATION: Operation = Operation {
    kind: gqlift::operation::Kind::Mutation,
    ..QUERY
};
struct Fixed<const MUTATION: bool>;
struct Data<const MUTATION: bool>;
#[derive(Default)]
struct Api {
    calls: AtomicUsize,
    dropped: AtomicUsize,
    pending: bool,
    vary: gqlift::Vary,
}
impl<const MUT: bool> OperationType for Fixed<MUT> {
    const CONTRACT: &'static Operation = if MUT { &MUTATION } else { &QUERY };
    type Inputs<'a> = ();
    fn decode(variables: &(impl EndpointInput + ?Sized)) -> Result<(), InputError> {
        variables.validate_for(Self::CONTRACT.variables)
    }
}
impl<const MUT: bool> ResponseFields for Data<MUT> {
    type Op = Fixed<MUT>;
    const CONTRACT: &'static Operation = <Fixed<MUT> as OperationType>::CONTRACT;
    fn encode_field(
        &self,
        _: &str,
        _: &mut gqlift::wiring::output::Buffer<'_>,
    ) -> Option<Result<(), gqlift::wiring::output::Aborted>> {
        None
    }
}
impl<const MUT: bool> gqlift::execution::Completed<'_> for Data<MUT> {
    fn encode_data(
        &self,
        output: &mut gqlift::wiring::output::Buffer<'_>,
    ) -> Result<(), gqlift::wiring::output::Aborted> {
        output.extend_from_slice(b"null")
    }
    fn take_errors(
        &mut self,
        _: &mut Vec<gqlift::FieldError>,
        _on_error: gqlift::execution::ErrorBehavior,
    ) -> gqlift::wiring::output::CompletionStatus {
        gqlift::wiring::output::CompletionStatus::Complete
    }
}
impl<const MUT: bool> Execute<Api> for Fixed<MUT> {
    type Request = ();
    type Loaders = ();
    type Storage = ();
    type Data<'a> = Data<MUT>;
    fn execute<'a>(
        _: &'a Api,
        _: gqlift::BorrowedResolverContext<'a, (), ()>,
        (): &'a (),
        (): &'a mut (),
    ) -> impl Future<Output = gqlift::Response<'a, Self::Data<'a>>> + Send + 'a
    where
        Api: 'a,
        Self::Request: 'a,
        Self::Loaders: 'a,
        Self::Storage: 'a,
    {
        std::future::ready(gqlift::wiring::completed(
            Data::<MUT>,
            Vec::new(),
            gqlift::wiring::output::CompletionStatus::Complete,
        ))
    }
    #[allow(
        clippy::manual_async_fn,
        reason = "Match the generated execution bridge's lifetime and Send contract."
    )]
    fn run_into<'a>(
        api: &'a Api,
        context: gqlift::BorrowedResolverContext<'a, (), ()>,
        variables: &'a (impl EndpointInput + ?Sized),
        encoding: gqlift::contract::EndpointEncoding<'a>,
    ) -> impl Future<Output = Result<gqlift::contract::EncodedEndpoint, ExecutionError>> + Send + 'a
    where
        Api: 'a,
        Self::Request: 'a,
        Self::Loaders: 'a,
    {
        let budget = context.options.budget;
        let output = encoding.output;
        async move {
            variables
                .validate_for(Self::CONTRACT.variables)
                .map_err(|source| ExecutionError::Input { source })?;
            api.calls.fetch_add(1, Ordering::Relaxed);
            if api.pending {
                let _guard = std::mem::DropGuard::new(&api.dropped, |dropped| {
                    dropped.fetch_add(1, Ordering::Relaxed);
                });
                std::future::pending::<()>().await;
            }
            if budget.is_some_and(|budget| !budget.list_items(1)) {
                return Err(ExecutionError::Fields {
                    errors: vec![gqlift::FieldError {
                        error: gqlift::ResolverError::from_code("execution_limit"),
                        path: Vec::new(),
                        locations: Vec::new(),
                    }],
                });
            }
            output.extend_from_slice(b"{\"ok\":true}");
            Ok(gqlift::contract::EncodedEndpoint {
                cache_policy: CachePolicy::public(Duration::from_secs(60)),
                vary: api.vary.clone(),
                typename: None,
                is_null: false,
            })
        }
    }
}

async fn execute<const MUT: bool>(
    State(api): State<Arc<Api>>,
    request: EndpointRequest,
) -> Result<EndpointResponse, EndpointError> {
    let endpoint = Endpoint::<Fixed<MUT>>::new("/fixed", &[]).unwrap();
    let context: ResolverContext = ResolverContext::default();
    request.execute(&endpoint, &*api, &context).await
}

async fn execute_declared<const MUT: bool>(
    State(state): State<Arc<(Api, gqlift_openapi::Method)>>,
    request: EndpointRequest,
) -> Result<EndpointResponse, EndpointError> {
    let endpoint = Endpoint::<Fixed<MUT>>::new("/fixed", &[])
        .unwrap()
        .with_method(state.1)
        .unwrap();
    request
        .execute(&endpoint, &state.0, &ResolverContext::<(), ()>::default())
        .await
}

#[derive(Clone, Default)]
struct Logs(Arc<std::sync::Mutex<Vec<String>>>);
impl tracing::Subscriber for Logs {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Fields(String);
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                use std::fmt::Write;
                write!(&mut self.0, "{}={value:?};", field.name()).unwrap();
            }
        }
        let mut fields = Fields(String::new());
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields.0);
    }
}

fn field_failure(codes: &[&str]) -> EndpointErrorKind {
    EndpointErrorKind::Execution(ExecutionError::Fields {
        errors: codes
            .iter()
            .map(|code| gqlift::FieldError {
                error: gqlift::ResolverError::builder()
                    .message("public resolver diagnostic")
                    .code((*code).to_owned())
                    .source(std::io::Error::other("private backend cause"))
                    .build(),
                path: vec![gqlift::PathSegment::Field("person")],
                locations: Vec::new(),
            })
            .collect(),
    })
}

fn problem(status: StatusCode) -> EndpointProblem {
    EndpointProblem::builder().status(status).build().unwrap()
}

#[path = "endpoints/caching.rs"]
mod caching;
#[path = "endpoints/errors.rs"]
mod errors;
#[path = "endpoints/execution.rs"]
mod execution;
#[path = "endpoints/extraction.rs"]
mod extraction;
#[path = "endpoints/methods.rs"]
mod methods;
#[path = "endpoints/problems.rs"]
mod problems;
#[path = "endpoints/responses.rs"]
mod responses;
