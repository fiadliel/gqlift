//! Shared HTTP fixture for transport correctness, allocations and latency.
use std::{
    borrow::Cow,
    convert::Infallible,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, request::Parts},
    routing::post,
};
use gqlift::{ResolverContext, input::Input, operation::Registered};
use gqlift_axum::{EndpointHandler, EndpointRouter, GraphqlRequest, McpRequest};
use gqlift_mcp::{McpServer, Tool};
use gqlift_openapi::{Document, Endpoint, Method};

pub(super) mod schema {
    gqlift::include_schema!("transport-inputs.rs");
}
pub(super) use schema::operations::inspect::Op;

#[derive(Default)]
pub(super) struct Api(pub(super) Mutex<Vec<String>>);

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::objects::query::Resolvers for Api {
    #[expect(
        clippy::unused_async_trait_impl,
        reason = "Exercise the generated async resolver."
    )]
    async fn resolve_inspect<'a>(
        &'a self,
        cx: schema::objects::query::context::Inspect<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        let args = cx.args;
        // A string keeps marker-shaped objects opaque to the response parser.
        let data = match args.data {
            Input::Missing => "missing".to_owned(),
            Input::Null => "null".to_owned(),
            Input::Value(value) => value.to_string(),
        };
        let observed = format!(
            "{}|{}|{}|{data}",
            serde_json::to_string(args.ids).unwrap(),
            args.number,
            args.weight
        );
        self.0.lock().unwrap().push(observed.clone());
        Ok(observed.into())
    }
}

pub(super) fn mcp_server() -> McpServer<Api, (), ()> {
    let mut server = McpServer::new("inputs", "1");
    server.register(Tool::<Op>::new()).unwrap();
    server
}

pub(super) fn app(api: &Arc<Api>) -> Router {
    app_with_options(api, None)
}

pub(super) fn app_with_options(
    api: &Arc<Api>,
    options: Option<gqlift_axum::RouteOptions>,
) -> Router {
    let handler = EndpointHandler::new(
        |api: &Arc<Api>| api.as_ref(),
        |_: &Arc<Api>, _: &Parts| Ok::<_, Infallible>(ResolverContext::new((), ())),
    );
    let mut endpoints = EndpointRouter::builder()
        .document(Document::new("Inputs", "1"))
        .options(options.clone().unwrap_or_default())
        .build()
        .unwrap();
    let endpoint = Endpoint::<Op>::new("/rest", &[])
        .unwrap()
        .with_method(Method::Post)
        .unwrap();
    endpoints.route_with(endpoint, &handler).call().unwrap();
    let resolver = Arc::new(
        gqlift_server::Resolver::<schema::Definition>::builder()
            .build()
            .unwrap(),
    );
    let server = Arc::new(mcp_server());
    let router = endpoints
        .into_router()
        .unwrap()
        .route(
            "/graphql",
            post(
                move |State(api): State<Arc<Api>>, request: GraphqlRequest| {
                    let resolver = resolver.clone();
                    async move {
                        request
                            .execute(&resolver, &*api, &ResolverContext::new((), ()))
                            .await
                    }
                },
            ),
        )
        .route(
            "/mcp",
            post(move |State(api): State<Arc<Api>>, request: McpRequest| {
                let server = server.clone();
                async move {
                    request
                        .execute(&server, &*api, &ResolverContext::new((), ()))
                        .await
                }
            }),
        )
        .with_state(api.clone());
    match options {
        Some(options) => router.layer(axum::Extension(options)),
        None => router,
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Transport {
    Graphql,
    Rest,
    Mcp,
}

use Transport::{Graphql, Mcp, Rest};

impl Transport {
    // Interpolate the original JSON directly to preserve duplicate keys and number spelling.
    pub(super) fn request(self, raw: &str) -> Request<Body> {
        let (builder, body) = match self {
            Graphql => {
                let query = schema::registered::Operation::by_name("Inspect")
                    .unwrap()
                    .document();
                let query = serde_json::to_string(query).unwrap();
                (
                    Request::post("/graphql"),
                    format!(r#"{{"query":{query},"variables":{raw}}}"#),
                )
            }
            Rest => (Request::post("/rest"), raw.to_owned()),
            Mcp => (
                Request::post("/mcp")
                    .header("mcp-protocol-version", "2026-07-28")
                    .header("mcp-method", "tools/call")
                    .header("mcp-name", "Inspect"),
                [
                    r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"Inspect","arguments":"#,
                    raw,
                    r#","_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
                ].concat(),
            ),
        };
        builder
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    }
}

pub(super) fn string_ids() -> String {
    (0..100)
        .map(|i| format!(r#""id-{i}""#))
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn cases() -> [(&'static str, String); 3] {
    let ids = string_ids();
    let rows = (0..16)
        .map(|i| format!(r#"{{"name":"test","values":[{i},1.25,3]}}"#))
        .collect::<Vec<_>>()
        .join(",");
    [
        ("small", r#"{"number":42}"#.to_owned()),
        ("ids", format!(r#"{{"ids":[{ids}]}}"#)),
        ("nested", format!(r#"{{"data":[{rows}]}}"#)),
    ]
}

pub(super) fn parameters_app(api: &Arc<Api>) -> Router {
    use gqlift_openapi::Binding;
    let handler = EndpointHandler::new(
        |api: &Arc<Api>| api.as_ref(),
        |_: &Arc<Api>, _: &Parts| Ok::<_, Infallible>(ResolverContext::new((), ())),
    );
    let mut routes = EndpointRouter::builder()
        .document(Document::new("Parameters", "1"))
        .build()
        .unwrap();
    let endpoint = Endpoint::<Op>::new(
        "/inspect/{number}",
        &[
            Binding::Query {
                variable: "ids",
                name: "id",
            },
            Binding::Query {
                variable: "weight",
                name: "weight",
            },
            Binding::QueryJson {
                variable: "data",
                name: "data",
            },
        ],
    )
    .unwrap()
    .with_method(Method::Get)
    .unwrap();
    routes.route_with(endpoint, &handler).call().unwrap();
    routes.into_router().unwrap().with_state(api.clone())
}

pub(super) const PARAMETER_CASES: [(usize, &str); 3] = [
    (1, "/inspect/42"),
    (4, "/inspect/42?id=a&weight=2&data=null"),
    (8, "/inspect/42?id=a&weight=2&id=b&data=null&id=c&id=d&id=e"),
];

pub(super) fn parameters_request(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).unwrap()
}
