//! Compare interchangeable string writers in the same direct response traversal.
//! Run with `cargo bench -p gqlift-server --bench json-escaping --offline`.

use std::hint::black_box;

use criterion::{
    BenchmarkGroup, Criterion, Throughput, criterion_group, criterion_main, measurement::WallTime,
};
use sonic_rs::format::{CompactFormatter, Formatter};

trait Strings {
    fn write(output: &mut Vec<u8>, text: &str);
}
struct Extracted;
impl Strings for Extracted {
    #[inline]
    fn write(output: &mut Vec<u8>, text: &str) {
        json_escape_simd::escape_into(text, output);
    }
}
struct SonicFormatter;
impl Strings for SonicFormatter {
    #[inline]
    fn write(output: &mut Vec<u8>, text: &str) {
        CompactFormatter
            .write_string_fast(output, text, true)
            .unwrap();
    }
}
struct SonicSerializer;
impl Strings for SonicSerializer {
    #[inline]
    fn write(output: &mut Vec<u8>, text: &str) {
        sonic_rs::to_writer(output, text).unwrap();
    }
}

fn encode<W: Strings>(output: &mut Vec<u8>, text: &str, rows: usize) {
    output.extend_from_slice(b"{\"data\":{\"people\":[");
    for row in 0..rows {
        if row != 0 {
            output.push(b',');
        }
        output.push(b'{');
        W::write(output, "id");
        output.push(b':');
        W::write(output, "42");
        output.push(b',');
        W::write(output, "name");
        output.push(b':');
        W::write(output, text);
        output.push(b',');
        W::write(output, "status");
        output.push(b':');
        W::write(output, "ACTIVE");
        output.extend_from_slice(b",\"enabled\":true,\"score\":42.5}");
    }
    output.extend_from_slice(b"]}}");
}

fn writer<W: Strings>(
    group: &mut BenchmarkGroup<'_, WallTime>,
    name: &str,
    text: &str,
    rows: usize,
    mut output: Vec<u8>,
) {
    group.bench_function(name, |b| {
        b.iter(|| {
            output.clear();
            encode::<W>(black_box(&mut output), black_box(text), black_box(rows));
            black_box(&output);
        });
    });
}

fn benchmarks(c: &mut Criterion) {
    let long = "A longer biography with Unicode 🦀 and a quoted \"name\".\n".repeat(40);
    for (name, text, rows) in [
        ("tiny", "Ada", 1),
        ("short strings", "Ada Lovelace", 32),
        ("escaped strings", "Ada\n\"Lovelace\"\t\\ 🦀 \u{0000}", 32),
        ("long strings", long.as_str(), 16),
    ] {
        let mut extracted = Vec::new();
        let mut formatter = Vec::new();
        let mut serializer = Vec::new();
        encode::<Extracted>(&mut extracted, text, rows);
        encode::<SonicFormatter>(&mut formatter, text, rows);
        encode::<SonicSerializer>(&mut serializer, text, rows);
        assert_eq!(extracted, formatter);
        assert_eq!(extracted, serializer);
        let _: serde_json::Value = serde_json::from_slice(&extracted).unwrap();
        let bytes = extracted.len();
        let mut group = c.benchmark_group(format!("json-escaping/{name}"));
        group.throughput(Throughput::Bytes(bytes as u64));
        writer::<Extracted>(&mut group, "extracted", text, rows, extracted);
        writer::<SonicFormatter>(&mut group, "sonic_formatter", text, rows, formatter);
        writer::<SonicSerializer>(&mut group, "sonic_serializer", text, rows, serializer);
        group.finish();
    }
}

criterion_group!(benches, benchmarks);
criterion_main!(benches);
