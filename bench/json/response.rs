//! Encode completed columns and errors with the runtime's JSON writers.

use std::hint::black_box;

use criterion::{
    BenchmarkGroup, Criterion, Throughput, criterion_group, criterion_main, measurement::WallTime,
};
use gqlift::{
    ExtensionValue, ResolverError,
    wiring::output::{
        Buffer, Codec, Int, List, Nullable, Object, ObjectWriter, Scalar, Text, Value, cell,
        publish,
    },
};
use serde_json::json;

fn measure(
    group: &mut BenchmarkGroup<'_, WallTime>,
    name: &str,
    expected: &serde_json::Value,
    mut encode: impl FnMut(&mut Vec<u8>),
) {
    let mut output = Vec::new();
    encode(&mut output);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        *expected,
        "{name}"
    );
    group.throughput(Throughput::Bytes(output.len() as u64));
    group.bench_function(name, |b| {
        b.iter(|| {
            output.clear();
            encode(black_box(&mut output));
            black_box(&output);
        });
    });
}

fn scalar_cases(group: &mut BenchmarkGroup<'_, WallTime>) {
    let one = cell::<Scalar<Int>>(Ok(12345)).into_scalar_response();
    measure(group, "integer", &json!(12345), |out| {
        black_box(&one)
            .write(0, &mut Buffer::unbounded(out))
            .unwrap();
    });

    let values: Vec<i32> = (0..256).collect();
    let expected = json!(values);
    let limit = expected.to_string().len();
    let list = publish::<List<Scalar<Int>>>([Ok(values)], &mut ()).into_scalar_response();
    measure(group, "list", &expected, |out| {
        black_box(&list)
            .write(0, &mut Buffer::unbounded(out))
            .unwrap();
    });
    measure(group, "list_at_limit", &expected, |out| {
        black_box(&list)
            .write(0, &mut Buffer::bounded(out, limit))
            .unwrap();
    });

    let values = vec![vec![Some(10), None, Some(12), Some(17)]; 32];
    let expected = json!(values);
    let typed = publish::<List<List<Nullable<Scalar<Int>>>>>([Ok(values)], &mut ());
    measure(group, "nested_typed", &expected, |out| {
        black_box(&typed)
            .write(0, &mut Buffer::unbounded(out), |_, _| unreachable!())
            .unwrap();
    });
    let nested = typed.into_scalar_response();
    measure(group, "nested_scalar", &expected, |out| {
        black_box(&nested)
            .write(0, &mut Buffer::unbounded(out))
            .unwrap();
    });
}

fn column_cases(group: &mut BenchmarkGroup<'_, WallTime>) {
    let rows: Vec<i32> = (0..64).collect();
    let ids = publish::<Scalar<Int>>(rows.iter().copied().map(Ok), &mut ()).into_scalar_response();
    measure(group, "scalar_column", &json!(rows), |out| {
        let ids = black_box(&ids);
        let mut buffer = Buffer::unbounded(out);
        buffer.push(b'[').unwrap();
        for row in 0..rows.len() {
            if row > 0 {
                buffer.push(b',').unwrap();
            }
            ids.write(row, &mut buffer).unwrap();
        }
        buffer.push(b']').unwrap();
    });

    let names = publish::<Scalar<Text>>(rows.iter().map(|_| Ok("Ada Lovelace".into())), &mut ())
        .into_scalar_response();
    let expected: Vec<_> = rows
        .iter()
        .map(|id| json!({"id": id, "name": "Ada Lovelace"}))
        .collect();
    let objects = publish::<List<Object<i32>>>([Ok(rows)], &mut Vec::new());
    measure(group, "object_rows", &json!(expected), |out| {
        black_box(&objects)
            .write(0, &mut Buffer::unbounded(out), |row, buffer| {
                let mut object = ObjectWriter::new(buffer);
                object.field_literal(br#""id":"#, |buffer| ids.write(row.0, buffer))?;
                object.field_literal(br#""name":"#, |buffer| names.write(row.0, buffer))?;
                object.finish()
            })
            .unwrap();
    });
}

// Model a custom scalar after normalization so timing only includes encoding.
struct Normalized;
impl Codec for Normalized {
    type Input<'a> = Value<'a>;
    fn normalize(value: Self::Input<'_>) -> Result<Value<'_>, ResolverError> {
        Ok(value)
    }
}

fn structured_cases(group: &mut BenchmarkGroup<'_, WallTime>) {
    let fields = (0..32)
        .map(|id| {
            Value::Object(vec![
                ("id".into(), Value::Int(id)),
                ("name".into(), Value::Text("Ada\nLovelace".into())),
                (
                    "values".into(),
                    Value::List(vec![Value::Boolean(true), Value::Null]),
                ),
            ])
        })
        .collect();
    let custom = cell::<Scalar<Normalized>>(Ok(Value::List(fields))).into_scalar_response();
    let expected: Vec<_> = (0..32)
        .map(|id| json!({"id": id, "name": "Ada\nLovelace", "values": [true, null]}))
        .collect();
    measure(group, "custom_scalar", &json!(expected), |out| {
        black_box(&custom)
            .write(0, &mut Buffer::unbounded(out))
            .unwrap();
    });

    let info = (0..12)
        .map(|id| {
            ExtensionValue::Map(
                [
                    ("id".into(), ExtensionValue::Int(id)),
                    ("ok".into(), ExtensionValue::Boolean(false)),
                ]
                .into(),
            )
        })
        .collect();
    let error = ResolverError::builder()
        .message("invalid input")
        .code("ERROR")
        .extension("info", ExtensionValue::List(info))
        .build();
    let info: Vec<_> = (0..12).map(|id| json!({"id": id, "ok": false})).collect();
    let expected =
        json!({"message": "invalid input", "extensions": {"code": "ERROR", "info": info}});
    measure(group, "error_extensions", &expected, |out| {
        black_box(&error).encode_into(out);
    });
}

fn benchmarks(c: &mut Criterion) {
    let mut group = c.benchmark_group("response-encoding");
    scalar_cases(&mut group);
    column_cases(&mut group);
    structured_cases(&mut group);
    group.finish();
}

criterion_group!(benches, benchmarks);
criterion_main!(benches);
