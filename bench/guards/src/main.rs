use std::{
    borrow::Cow,
    future::poll_fn,
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering},
    task::Poll,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

#[allow(dead_code)]
mod schema {
    include!(concat!(env!("OUT_DIR"), "/schema.rs"));
}

const WIDTH: usize = 48;
const DEPTH: usize = 12;

struct Request {
    suspend: bool,
    audit: bool,
    #[allow(dead_code)]
    authorized: bool,
}

#[derive(Default)]
struct Api {
    roots: AtomicUsize,
    next: AtomicUsize,
    values: [AtomicUsize; DEPTH],
}

async fn suspend(request: &Request) {
    let mut pending = request.suspend;
    poll_fn(|cx| {
        if std::mem::take(&mut pending) {
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
}

impl schema::Schema for Api {
    type Request = Request;
    type Loaders = ();

    #[cfg(feature = "guard")]
    fn authorize_field(
        &self,
        request: &Request,
        field: &'static schema::FieldInfo,
    ) -> gqlift::Result<()> {
        #[cfg(feature = "annotations")]
        let protected = field.directives()?.scope.is_some();
        #[cfg(not(feature = "annotations"))]
        let protected = {
            let _ = field;
            true
        };
        if protected && !request.authorized {
            return Err(gqlift::ResolverError::new("Access denied", "forbidden"));
        }
        Ok(())
    }
}

impl schema::Models for Api {
    type Node = usize;
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_node<'a>(
        &'a self,
        cx: schema::objects::query::context::Node<'a, Self>,
    ) -> gqlift::Result<usize> {
        if cx.request.audit {
            self.roots.fetch_add(1, Ordering::Relaxed);
        }
        suspend(cx.request).await;
        Ok(0)
    }
}

impl schema::objects::node::Resolvers for Api {
    async fn resolve_next<'a>(
        &'a self,
        cx: schema::objects::node::context::Next<'a, Self>,
    ) -> gqlift::Result<usize> {
        if cx.request.audit {
            self.next.fetch_add(1, Ordering::Relaxed);
        }
        suspend(cx.request).await;
        Ok(*cx.parent + 1)
    }

    async fn resolve_value<'a>(
        &'a self,
        cx: schema::objects::node::context::Value<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        if cx.request.audit {
            self.values[*cx.parent].fetch_add(1, Ordering::Relaxed);
        }
        suspend(cx.request).await;
        Ok(Cow::Borrowed(cx.args.text))
    }
}

impl Api {
    fn check(&self, query: &str) {
        assert_eq!(self.roots.load(Ordering::Relaxed), 1);
        assert_eq!(
            self.next.load(Ordering::Relaxed),
            if query == "deep" { DEPTH - 1 } else { 0 }
        );
        for (depth, calls) in self.values.iter().enumerate() {
            let expected = match query {
                "deep" => 1,
                "wide" if depth == 0 => WIDTH,
                "conditional" if depth == 0 => WIDTH / 2,
                "control" if depth == 0 => 1,
                _ => 0,
            };
            assert_eq!(calls.load(Ordering::Relaxed), expected, "depth {depth}");
        }
    }
}

// Amortize clock reads over batches, matching the existing throughput harness.
fn run_for(duration: Duration, bytes: &mut Vec<u8>, run: &mut impl FnMut(&mut Vec<u8>)) -> Value {
    let start = Instant::now();
    let mut iterations = 0_u64;
    let mut checksum = 0_usize;
    loop {
        for _ in 0..64 {
            run(bytes);
            checksum = checksum.wrapping_add(black_box(bytes.as_slice()).len());
        }
        iterations += 64;
        if start.elapsed() >= duration {
            break;
        }
    }
    let elapsed = start.elapsed();
    black_box(checksum);
    json!({"iterations": iterations, "seconds": elapsed.as_secs_f64(),
        "ns_per_query": elapsed.as_nanos() as f64 / iterations as f64,
        "queries_per_second": iterations as f64 / elapsed.as_secs_f64(), "checksum": checksum})
}

fn measure(
    warmup: Duration,
    sample: Duration,
    expected: &[u8],
    mut run: impl FnMut(&mut Vec<u8>),
) -> Value {
    let mut bytes = Vec::new();
    run(&mut bytes);
    assert_eq!(bytes, expected);
    run_for(warmup, &mut bytes, &mut run);
    assert_eq!(bytes, expected);
    let result = run_for(sample, &mut bytes, &mut run);
    assert_eq!(bytes, expected);
    result
}

fn expected(query: &str) -> Vec<u8> {
    let node = match query {
        "control" => r#"{"value":"control"}"#.to_owned(),
        "wide" | "conditional" => format!(
            "{{{}}}",
            (0..WIDTH)
                .filter(|index| query == "wide" || index % 2 == 0)
                .map(|index| format!("\"field{index}\":\"borrowed\""))
                .collect::<Vec<_>>()
                .join(",")
        ),
        "deep" => {
            let mut node = r#"{"value":"borrowed"}"#.to_owned();
            for _ in 1..DEPTH {
                node = format!("{{\"value\":\"borrowed\",\"next\":{node}}}");
            }
            node
        }
        _ => panic!("unknown query"),
    };
    format!("{{\"data\":{{\"node\":{node}}}}}").into_bytes()
}

#[inline(never)]
fn benchmark(
    query: &str,
    api: &Api,
    audit: &Request,
    request: &Request,
    warmup: Duration,
    sample: Duration,
    expected: &[u8],
) -> Value {
    let variables = json!({"text": "borrowed", "even": true, "odd": false});
    macro_rules! execute {
        ($operation:ident) => {{
            let inputs = schema::operations::$operation::decode(&variables).unwrap();
            let mut storage = schema::operations::$operation::Storage::default();
            let context = gqlift::ResolverContext::borrowed(audit, &());
            {
                let response = futures::executor::block_on(
                    schema::operations::$operation::execute(api, context, &inputs, &mut storage),
                );
                assert!(response.errors().is_empty());
                let mut bytes = Vec::new();
                response.encode_into(&mut bytes).unwrap();
                assert_eq!(bytes, expected);
            }
            api.check(query);
            let context = gqlift::ResolverContext::borrowed(request, &());
            measure(warmup, sample, expected, |bytes| {
                let response =
                    futures::executor::block_on(schema::operations::$operation::execute(
                        black_box(api),
                        black_box(context),
                        &inputs,
                        &mut storage,
                    ));
                assert!(response.errors().is_empty());
                bytes.clear();
                response.encode_into(bytes).unwrap();
            })
        }};
    }
    match query {
        "control" => execute!(control),
        "wide" => execute!(wide),
        "conditional" => execute!(conditional),
        "deep" => execute!(deep),
        _ => unreachable!(),
    }
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    assert_eq!(
        args.len(),
        6,
        "path query parents suspend warmup_ms sample_ms"
    );
    std::assert_matches!(
        args[0].as_str(),
        "registered" | "interpreted" | "registered-budgeted" | "interpreted-budgeted"
    );
    assert_eq!(args[2], "1");
    let suspend = match args[3].as_str() {
        "ready" => false,
        "yield" => true,
        _ => panic!("unknown resolver mode"),
    };
    let query = args[1].as_str();
    let warmup = Duration::from_millis(args[4].parse().unwrap());
    let sample = Duration::from_millis(args[5].parse().unwrap());
    let api = Api::default();
    let audit = Request {
        suspend,
        audit: true,
        authorized: black_box(true),
    };
    let request = Request {
        suspend,
        audit: false,
        authorized: black_box(true),
    };
    let expected = expected(query);
    // Initialize the thread-local executor outside measured regions.
    futures::executor::block_on(std::future::ready(()));
    let result = if args[0] == "registered-budgeted" {
        benchmark_budgeted(query, &api, &audit, &request, warmup, sample, &expected)
    } else if args[0] == "interpreted-budgeted" {
        benchmark_dynamic_budgeted(query, &api, &audit, &request, warmup, sample, &expected)
    } else if args[0] == "registered" {
        benchmark(query, &api, &audit, &request, warmup, sample, &expected)
    } else {
        benchmark_dynamic(query, &api, &audit, &request, warmup, sample, &expected)
    };
    api.check(query);
    println!(
        "{}",
        json!({"declared_fields": WIDTH, "path": args[0], "query": query,
        "parents": 1, "resolver_mode": args[3], "warmup_ms": warmup.as_millis(),
        "sample_ms": sample.as_millis(), "response_bytes": expected.len(),
        "verified": true, "measurement": result})
    );
}

#[inline(never)]
fn benchmark_dynamic(
    query: &str,
    api: &Api,
    audit: &Request,
    request: &Request,
    warmup: Duration,
    sample: Duration,
    expected: &[u8],
) -> Value {
    use gqlift::operation::Registered;
    let name = match query {
        "control" => "Control",
        "wide" => "Wide",
        "conditional" => "Conditional",
        "deep" => "Deep",
        _ => unreachable!(),
    };
    let document = schema::registered::Operation::by_name(name)
        .unwrap()
        .document();
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare(document, Some(name)).unwrap();
    let variables = json!({"text":"borrowed", "even":true, "odd":false});
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut storage = schema::dynamic::Storage::default();
    let context = gqlift::ResolverContext::borrowed(audit, &());
    let mut bytes = Vec::new();
    futures::executor::block_on(schema::dynamic::execute(
        api,
        context,
        &inputs,
        &mut storage,
    ))
    .encode_into(&mut bytes)
    .unwrap();
    assert_eq!(bytes, expected);
    api.check(query);
    let context = gqlift::ResolverContext::borrowed(request, &());
    measure(warmup, sample, expected, |bytes| {
        let response = futures::executor::block_on(schema::dynamic::execute(
            black_box(api),
            black_box(context),
            &inputs,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        bytes.clear();
        response.encode_into(bytes).unwrap();
    })
}

#[inline(never)]
fn benchmark_budgeted(
    query: &str,
    api: &Api,
    audit: &Request,
    request: &Request,
    warmup: Duration,
    sample: Duration,
    expected: &[u8],
) -> Value {
    let variables = json!({"text": "borrowed", "even": true, "odd": false});
    macro_rules! execute {
        ($operation:ident) => {{
            let inputs = schema::operations::$operation::decode(&variables).unwrap();
            let mut storage = schema::operations::$operation::Storage::default();
            let context = gqlift::ResolverContext::borrowed(audit, &());
            let budget = gqlift::execution::ExecutionBudget::new(Default::default());
            {
                let response =
                    futures::executor::block_on(schema::operations::$operation::execute(
                        api,
                        context.with_budget(&budget),
                        &inputs,
                        &mut storage,
                    ));
                assert!(response.errors().is_empty());
                let mut bytes = Vec::new();
                response.encode_into(&mut bytes).unwrap();
                assert_eq!(bytes, expected);
            }
            api.check(query);
            let context = gqlift::ResolverContext::borrowed(request, &());
            measure(warmup, sample, expected, |bytes| {
                let budget = gqlift::execution::ExecutionBudget::new(Default::default());
                let response =
                    futures::executor::block_on(schema::operations::$operation::execute(
                        black_box(api),
                        black_box(context.with_budget(&budget)),
                        &inputs,
                        &mut storage,
                    ));
                assert!(response.errors().is_empty());
                bytes.clear();
                response.encode_into(bytes).unwrap();
            })
        }};
    }
    match query {
        "control" => execute!(control),
        "wide" => execute!(wide),
        "conditional" => execute!(conditional),
        "deep" => execute!(deep),
        _ => unreachable!(),
    }
}

#[inline(never)]
fn benchmark_dynamic_budgeted(
    query: &str,
    api: &Api,
    audit: &Request,
    request: &Request,
    warmup: Duration,
    sample: Duration,
    expected: &[u8],
) -> Value {
    use gqlift::operation::Registered;
    let name = match query {
        "control" => "Control",
        "wide" => "Wide",
        "conditional" => "Conditional",
        "deep" => "Deep",
        _ => unreachable!(),
    };
    let document = schema::registered::Operation::by_name(name)
        .unwrap()
        .document();
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare(document, Some(name)).unwrap();
    let variables = json!({"text":"borrowed", "even":true, "odd":false});
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut storage = schema::dynamic::Storage::default();
    let context = gqlift::ResolverContext::borrowed(audit, &());
    let budget = gqlift::execution::ExecutionBudget::new(Default::default());
    let mut bytes = Vec::new();
    futures::executor::block_on(schema::dynamic::execute(
        api,
        context.with_budget(&budget),
        &inputs,
        &mut storage,
    ))
    .encode_into(&mut bytes)
    .unwrap();
    assert_eq!(bytes, expected);
    api.check(query);
    let context = gqlift::ResolverContext::borrowed(request, &());
    measure(warmup, sample, expected, |bytes| {
        let budget = gqlift::execution::ExecutionBudget::new(Default::default());
        let response = futures::executor::block_on(schema::dynamic::execute(
            black_box(api),
            black_box(context.with_budget(&budget)),
            &inputs,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        bytes.clear();
        response.encode_into(bytes).unwrap();
    })
}
