//! Measure strict decoding and output encoding independently.
use std::hint::black_box;

use criterion::Criterion;
use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    contract::{
        EncodedEndpoint, EndpointEncoding, EndpointInput, Execute, ExecutionError, Operation,
        OperationType, ResponseFields,
    },
    wiring::{
        Completed,
        output::{Aborted, Buffer, CompletionStatus},
    },
};
use gqlift_mcp::{JsonRpcOutcome, McpServer, Tool};
use gqlift_server::JsonVariables;

use super::rest_width::Wide;

impl<const N: usize> ResponseFields for Wide<N> {
    type Op = Self;
    const CONTRACT: &'static Operation = <Self as OperationType>::CONTRACT;
    fn encode_field(&self, _: &str, _: &mut Buffer<'_>) -> Option<Result<(), Aborted>> {
        None
    }
}

impl<const N: usize> Completed<'_> for Wide<N> {
    fn encode_data(&self, out: &mut Buffer<'_>) -> Result<(), Aborted> {
        out.extend_from_slice(b"{}")
    }
    fn take_errors(
        &mut self,
        _: &mut Vec<gqlift::FieldError>,
        _: gqlift::execution::ErrorBehavior,
    ) -> CompletionStatus {
        CompletionStatus::Complete
    }
}

impl<const N: usize> Execute<Vec<u8>> for Wide<N> {
    type Request = ();
    type Loaders = ();
    type Storage = ();
    type Data<'a> = Self;

    fn run_into<'a>(
        api: &'a Vec<u8>,
        _: gqlift::wiring::ResolverContext<'a, (), ()>,
        variables: &'a (impl EndpointInput + ?Sized),
        encoding: EndpointEncoding<'a>,
    ) -> impl Future<Output = Result<EncodedEndpoint, ExecutionError>> + Send + 'a
    where
        Vec<u8>: 'a,
    {
        std::future::ready(
            Self::decode(variables)
                .map(|values| {
                    black_box(values);
                    encoding.output.extend_from_slice(api);
                    EncodedEndpoint {
                        cache_policy: gqlift::CachePolicy::Unspecified,
                        vary: gqlift::Vary::new(),
                        typename: None,
                        is_null: false,
                    }
                })
                .map_err(|source| ExecutionError::Input { source }),
        )
    }
    fn execute<'a>(
        _: &'a Vec<u8>,
        _: gqlift::wiring::ResolverContext<'a, (), ()>,
        _: &'a Self::Inputs<'a>,
        _: &'a mut (),
    ) -> impl Future<Output = gqlift::Response<Self>> + Send + 'a
    where
        Vec<u8>: 'a,
    {
        std::future::pending()
    }
}

fn width<const N: usize>(c: &mut Criterion) {
    let mut server = McpServer::new("bench", "1");
    server.register(Tool::<Wide<N>>::new()).unwrap();
    let context = ResolverContext::new((), ());
    let api = b"{}".to_vec();
    let fields = <Wide<N> as OperationType>::CONTRACT
        .variables
        .iter()
        .rev()
        .map(|v| format!(r#""{}":42"#, v.name))
        .collect::<Vec<_>>()
        .join(",");
    let raw = format!("{{{fields}}}");
    let args: JsonVariables<'_> = serde_json::from_str(&raw).unwrap();
    c.bench_function(&format!("mcp-width/direct/{N}"), |b| {
        b.iter(|| {
            block_on(server.call_tool("Wide", black_box(&args), &api, &context, None)).unwrap()
        });
    });

    for (case, shadow) in [("rpc", ""), ("duplicate", r#""arguments":false,"#)] {
        let request = [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"Wide","#,
            shadow, r#""arguments":"#, &raw,
            r#","_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        ].concat();
        let rpc =
            || block_on(server.handle_jsonrpc(black_box(request.as_bytes()), &api, &context, None));
        let JsonRpcOutcome::Response(body) = rpc() else {
            panic!("failed to dispatch")
        };
        assert_eq!(
            body["result"]["structuredContent"],
            serde_json::json!({}),
            "{body}"
        );
        c.bench_function(&format!("mcp-width/{case}/{N}"), |b| b.iter(rpc));
    }
}

fn output(c: &mut Criterion) {
    let mut server = McpServer::new("bench", "1");
    server.register(Tool::<Wide<1>>::new()).unwrap();
    let context = ResolverContext::new((), ());
    let request = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"Wide","arguments":{"arg000":42},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#;
    let metadata = gqlift_mcp::RequestMetadata::default();
    for count in [1, 128, 1024] {
        let rows = (0..count)
            .map(|i| serde_json::json!({"id":i,"name":"test","values":[1,2,3]}))
            .collect::<Vec<_>>();
        let value = serde_json::json!({"rows":rows});
        let api = serde_json::to_vec(&value).unwrap();
        let encode = || {
            let JsonRpcOutcome::Response(body) = block_on(server.encode_jsonrpc_with_metadata(
                black_box(request),
                &metadata,
                &api,
                &context,
                None,
            )) else {
                panic!("failed to dispatch")
            };
            body
        };
        let via_value = || {
            let JsonRpcOutcome::Response(body) = block_on(server.handle_jsonrpc_with_metadata(
                black_box(request),
                &metadata,
                &api,
                &context,
                None,
            )) else {
                panic!("failed to dispatch")
            };
            serde_json::to_vec(&body).unwrap()
        };
        let response: serde_json::Value = serde_json::from_slice(&encode()).unwrap();
        assert_eq!(
            response,
            serde_json::from_slice::<serde_json::Value>(&via_value()).unwrap()
        );
        assert_eq!(response["result"]["structuredContent"], value);
        assert_eq!(
            response["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .as_bytes(),
            api
        );
        c.bench_function(&format!("mcp-output/value/{count}"), |b| b.iter(via_value));
        c.bench_function(&format!("mcp-output/rows/{count}"), |b| b.iter(encode));
    }
}

pub(super) fn measure(c: &mut Criterion) {
    output(c);
    width::<1>(c);
    width::<8>(c);
    width::<32>(c);
    width::<128>(c);
}
