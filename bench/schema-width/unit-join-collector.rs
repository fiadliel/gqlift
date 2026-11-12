//! Compare typed scanning with a shared unit join in one executable.

use std::{
    borrow::Cow,
    future::{Future, poll_fn},
    hint::black_box,
    pin::Pin,
    task::Poll,
    time::{Duration, Instant},
};

use serde_json::json;

#[derive(Clone, Copy)]
enum Mode {
    Ready,
    Yield,
    Staggered,
    Tail,
}

type Value<'a> = Result<Cow<'a, str>, gqlift::ResolverError>;
type Work<'a> = Pin<Box<dyn Future<Output = Value<'a>> + Send + 'a>>;
type Collector = for<'a> fn(&'a [String], Mode) -> Vec<Value<'a>>;

fn work(labels: &[String], mode: Mode) -> impl Iterator<Item = Work<'_>> {
    labels.iter().enumerate().map(move |(index, label)| {
        let mut remaining = match mode {
            Mode::Ready => 0,
            Mode::Yield => 1,
            Mode::Staggered => 1 + index / 16,
            Mode::Tail if index + 1 == labels.len() => 64,
            Mode::Tail => 0,
        };
        Box::pin(async move {
            poll_fn(|cx| {
                if remaining == 0 {
                    Poll::Ready(())
                } else {
                    remaining -= 1;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
            })
            .await;
            Ok(Cow::Borrowed(label.as_str()))
        }) as Work<'_>
    })
}

fn before(labels: &[String], mode: Mode) -> Vec<Value<'_>> {
    futures::executor::block_on(gqlift::wiring::rows_unpin(work(labels, mode)))
}

fn after(labels: &[String], mode: Mode) -> Vec<Value<'_>> {
    let mut slots = work(labels, mode)
        .map(gqlift::wiring::maybe_done)
        .collect::<Vec<_>>();
    {
        let mut poll =
            |row: usize, cx: &mut std::task::Context<'_>| Pin::new(&mut slots[row]).poll(cx);
        futures::executor::block_on(gqlift::wiring::join_tasks(labels.len(), &mut poll));
    }
    slots
        .into_iter()
        .map(|mut slot| Pin::new(&mut slot).take_output().unwrap())
        .collect()
}

fn verify(collector: Collector, labels: &[String], mode: Mode) {
    let values = collector(labels, mode);
    assert_eq!(values.len(), labels.len());
    for (value, label) in values.into_iter().zip(labels) {
        assert_eq!(value.unwrap().as_ref(), label);
    }
}

fn run_for(
    duration: Duration,
    collector: Collector,
    labels: &[String],
    mode: Mode,
) -> serde_json::Value {
    let start = Instant::now();
    let mut iterations = 0_u64;
    loop {
        for _ in 0..64 {
            black_box(collector(black_box(labels), black_box(mode)));
        }
        iterations += 64;
        if start.elapsed() >= duration {
            break;
        }
    }
    let elapsed = start.elapsed();
    json!({
        "iterations": iterations,
        "seconds": elapsed.as_secs_f64(),
        "ns_per_query": elapsed.as_nanos() as f64 / iterations as f64,
        "queries_per_second": iterations as f64 / elapsed.as_secs_f64(),
    })
}

fn main() {
    // Two byte-identical copies select different functions through argv[0].
    let executable = std::env::args().next().unwrap();
    let collector: Collector = if executable.ends_with("before.bin") {
        before
    } else {
        assert!(executable.ends_with("after.bin"));
        after
    };
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    assert_eq!(args.len(), 6, "path query parents mode warmup_ms sample_ms");
    assert_eq!(args[0], "collector");
    assert_eq!(args[1], "rows");
    let rows: usize = args[2].parse().unwrap();
    let mode = match args[3].as_str() {
        "ready" => Mode::Ready,
        "yield" => Mode::Yield,
        "staggered" => Mode::Staggered,
        "tail" => Mode::Tail,
        _ => panic!("unknown mode"),
    };
    let warmup = Duration::from_millis(args[4].parse().unwrap());
    let sample = Duration::from_millis(args[5].parse().unwrap());
    let labels = (0..rows)
        .map(|index| format!("row-{index}"))
        .collect::<Vec<_>>();
    verify(collector, &labels, mode);
    run_for(warmup, collector, &labels, mode);
    verify(collector, &labels, mode);
    let measurement = run_for(sample, collector, &labels, mode);
    verify(collector, &labels, mode);
    println!(
        "{}",
        json!({
            "declared_fields": 0, "path": "collector", "query": "rows", "parents": rows,
            "resolver_mode": args[3], "warmup_ms": warmup.as_millis(),
            "sample_ms": sample.as_millis(), "verified": true, "measurement": measurement,
        })
    );
}
