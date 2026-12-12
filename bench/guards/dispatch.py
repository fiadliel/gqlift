#!/usr/bin/env python3
"""Compare dispatcher implementations using one shared width fixture and Cargo cache."""

import argparse
import importlib.util
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BASE = ROOT / "target/guard-dispatch-review"
spec = importlib.util.spec_from_file_location("guard_compile", Path(__file__).with_name("compile.py"))
width = importlib.util.module_from_spec(spec)
spec.loader.exec_module(width)

THROUGHPUT = r'''
static RESOLVER_YIELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

fn timed(
    api: &Api, selected: &[usize], expected: &[u8],
    mut execute: impl FnMut(&mut Vec<u8>), warmup_ms: u64, sample_ms: u64,
) -> Value {
    let mut bytes = Vec::new();
    let start = std::time::Instant::now();
    while start.elapsed().as_millis() < u128::from(warmup_ms) { execute(&mut bytes); }
    assert_eq!(bytes, expected);
    api.reset();
    let mut iterations = 0;
    let start = std::time::Instant::now();
    while start.elapsed().as_millis() < u128::from(sample_ms) {
        for _ in 0..64 { execute(&mut bytes); }
        iterations += 64;
    }
    let elapsed_ns = start.elapsed().as_nanos();
    assert_eq!(bytes, expected);
    for (index, calls) in api.calls.iter().enumerate() {
        assert_eq!(calls.load(Ordering::Relaxed), if selected.contains(&index) { iterations } else { 0 });
    }
    json!({"iterations":iterations,"elapsed_ns":elapsed_ns,
        "ns_per_query":elapsed_ns as f64 / iterations as f64,"verified":true})
}

fn throughput() {
    let args = std::env::args().collect::<Vec<_>>();
    let path = args[2].as_str();
    let query = args[3].as_str();
    RESOLVER_YIELD.store(args[4] == "yield", Ordering::Relaxed);
    let warmup_ms = args[5].parse().unwrap();
    let sample_ms = args[6].parse().unwrap();
    assert!(warmup_ms > 0 && sample_ms > 0);
    let api = Api::new();
    let context = gqlift::ResolverContext::new(&(), &());
    let (text, expected, selected): (_, &[u8], &[usize]) = match query {
        "one" => (ONE, ONE_RESPONSE, &[0]),
        "few" => (FEW, FEW_RESPONSE, &[0, FIELD_COUNT / 2, FIELD_COUNT - 1]),
        _ => panic!("query"),
    };
    macro_rules! encode {
        ($future:expr, $bytes:expr) => {{
            let response = futures::executor::block_on($future);
            assert!(response.errors().is_empty());
            $bytes.clear();
            response.encode_into($bytes).unwrap();
        }};
    }
    macro_rules! registered {
        ($operation:ident) => {{
            let mut storage = schema::operations::$operation::Storage::default();
            timed(&api, selected, expected, |bytes| {
                if path == "registered-budgeted" {
                    let budget = gqlift::execution::ExecutionBudget::new(gqlift::execution::ExecutionLimits::default());
                    encode!(schema::operations::$operation::execute(&api, context.with_budget(&budget), &mut storage), bytes);
                } else {
                    encode!(schema::operations::$operation::execute(&api, &context, &mut storage), bytes);
                }
            }, warmup_ms, sample_ms)
        }};
    }
    let measurement = match path {
        "registered" | "registered-budgeted" => match query {
            "one" => registered!(one), "few" => registered!(few), _ => unreachable!(),
        },
        "interpreted" | "interpreted-budgeted" => {
            let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
            let plan = interpreter.prepare(text, None).unwrap();
            let variables = json!({});
            let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
            let mut storage = schema::dynamic::Storage::default();
            timed(&api, selected, expected, |bytes| {
                if path == "interpreted-budgeted" {
                    let budget = gqlift::execution::ExecutionBudget::new(gqlift::execution::ExecutionLimits::default());
                    encode!(schema::dynamic::execute(&api, context.with_budget(&budget), &inputs, &mut storage), bytes);
                } else {
                    encode!(schema::dynamic::execute(&api, &context, &inputs, &mut storage), bytes);
                }
            }, warmup_ms, sample_ms)
        },
        _ => panic!("path"),
    };
    println!("{}", json!({"path":path,"query":query,"resolver_mode":args[4],"measurement":measurement}));
}
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--phase", required=True)
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("prepare")
    p = sub.add_parser("select")
    p.add_argument("--fields", required=True, type=int, choices=[18, 1800])
    p.add_argument("--guards", required=True, choices=["off", "on"])
    sub.add_parser("build").add_argument("--label", required=True)
    args = parser.parse_args()
    assert args.phase.replace("-", "").isalnum(), "phase must be a directory name"
    width.BASE = BASE / args.phase
    width.FIXTURE = BASE / "fixture"
    width.CARGO[3] = str(width.FIXTURE / "Cargo.toml")
    if args.action == "prepare":
        width.prepare(argparse.Namespace(fields=[18, 1800]))
        for count in [18, 1800]:
            path = width.BASE / "inputs" / str(count) / "main.rs"
            source = path.read_text().replace("let mut pending = true;", "let mut pending = RESOLVER_YIELD.load(Ordering::Relaxed);")
            source = source.replace("fn main() {", 'fn main() {\n    if std::env::args().nth(1).as_deref() == Some("bench") { return throughput(); }', 1)
            path.write_text(source + THROUGHPUT)
        state = width.state()
        state["source_sha256"][str(Path(__file__).relative_to(ROOT))] = width.digest(Path(__file__))
        width.write_json(width.BASE / "state.json", state)
    elif args.action == "select":
        width.select(argparse.Namespace(fields=args.fields, guards=args.guards, policy="annotations"))
    else:
        width.build(args)


if __name__ == "__main__":
    main()
