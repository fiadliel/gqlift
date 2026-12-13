//! Output publication, completion, and encoding regressions.

use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use super::*;
use crate::{Location, PathSegment};

#[test]
fn completion_collects_all_sibling_errors_and_stops_null_at_nullable_boundaries() {
    for nullable in [false, true] {
        let mut errors = Vec::new();
        let mut children = publish::<Scalar<Float>>([Ok(f64::NAN), Ok(f64::NAN)], &mut ());
        let mut complete_children = |_: &mut RowId, cx: &mut Completion<'_>| {
            let mut status = CompletionStatus::Complete;
            for (row, key) in ["first", "second"].into_iter().enumerate() {
                status.merge(cx.field(key, |cx| {
                    children.complete(row, cx, |_, _| CompletionStatus::Complete)
                }));
            }
            status
        };
        let mut cx = Completion::builder().errors(&mut errors).build();
        let status = cx.field("parent", |cx| {
            if nullable {
                let mut parent = publish::<Nullable<Object<()>>>([Ok(Some(()))], &mut Vec::new());
                let status = parent.complete(0, cx, &mut complete_children);
                assert!(parent.is_null(0));
                status
            } else {
                let mut parent = publish::<Object<()>>([Ok(())], &mut Vec::new());
                let status = parent.complete(0, cx, &mut complete_children);
                assert!(parent.is_null(0));
                status
            }
        });
        assert_eq!(
            status,
            if nullable {
                CompletionStatus::Complete
            } else {
                CompletionStatus::PropagateNull
            }
        );
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].path, ["parent", "first"]);
        assert_eq!(errors[1].path, ["parent", "second"]);
    }
}

#[test]
fn response_writer_preserves_separators_between_literal_and_runtime_keys() {
    let mut output = Vec::new();
    let mut buffer = Buffer::unbounded(&mut output);
    let mut writer = ObjectWriter::new(&mut buffer);
    writer
        .field_literal(br#""__typename":"#, |bytes| bytes.write_str("Person"))
        .unwrap();
    writer
        .field("runtime\"key", |bytes| bytes.write_str("line\nvalue"))
        .unwrap();
    writer
        .field_literal(br#""nested":"#, |bytes| {
            let mut nested = ObjectWriter::new(bytes);
            nested.field_literal(br#""value_3":"#, |bytes| bytes.extend_from_slice(b"null"))?;
            nested.finish()
        })
        .unwrap();
    writer.finish().unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        serde_json::json!({"__typename":"Person", "runtime\"key":"line\nvalue", "nested":{"value_3":null}})
    );
}

#[test]
fn bounded_buffer_rejects_oversized_strings_before_allocating() {
    let mut output = Vec::new();
    let mut buffer = Buffer::bounded(&mut output, 1024);
    let huge = "a".repeat(1024 * 1024);
    let error = buffer.write_str(&huge).unwrap_err();
    assert_eq!(error, Aborted);
    assert!(matches!(
        buffer.take_error(),
        Some(WriteError::LimitExceeded)
    ));
    assert_eq!(output.len(), 0);
    assert_eq!(output.capacity(), 0);
}

#[test]
fn bounded_buffer_handles_chunked_escaping_at_exact_boundary() {
    // 100 NUL bytes escape to 600 bytes (`\u0000` * 100) + 2 quotes = 602 bytes.
    let value = "\0".repeat(100);
    let mut exact = Vec::new();
    let mut buffer = Buffer::bounded(&mut exact, 602);
    buffer.write_str(&value).unwrap();
    assert_eq!(exact.len(), 602);
    assert_eq!(serde_json::from_slice::<String>(&exact).unwrap(), value);

    let mut too_small = Vec::new();
    let mut buffer = Buffer::bounded(&mut too_small, 601);
    assert_eq!(buffer.write_str(&value).unwrap_err(), Aborted);
    assert!(matches!(
        buffer.take_error(),
        Some(WriteError::LimitExceeded)
    ));
    assert!(too_small.len() <= 601);

    // Tight limit: 100 NUL bytes expand to 602 bytes; destination must never exceed 102 bytes.
    let mut tight = Vec::new();
    let mut buffer = Buffer::bounded(&mut tight, 102);
    assert_eq!(buffer.write_str(&value).unwrap_err(), Aborted);
    assert!(matches!(
        buffer.take_error(),
        Some(WriteError::LimitExceeded)
    ));
    assert!(tight.len() <= 102);
}

#[test]
fn response_shapes_remove_model_types_without_copying_topology_buffers() {
    type Input = List<Nullable<Object<u32>>>;
    struct Layout;
    impl AbstractLayout for Layout {
        type Input = u32;
        type Store = Vec<u32>;
        fn clear(store: &mut Self::Store) {
            store.clear();
        }
        fn publish(value: u32, store: &mut Self::Store) -> ObjectRow {
            let index = store.len();
            store.push(value);
            ObjectRow { object: 23, index }
        }
    }
    let mut models = Vec::new();
    let published = publish::<Input>([Ok(vec![Some(4), None, Some(7)])], &mut models);
    let rows = published.rows.as_ptr();
    let items = published.items.as_ptr();
    let mut response: Column<'_, List<Nullable<Object<()>>>> = published.into_response();
    assert_eq!(response.rows.as_ptr(), rows);
    assert_eq!(response.items.as_ptr(), items);
    assert_eq!(models, [4, 7]);
    let mut errors = Vec::new();
    assert_eq!(
        response.complete(
            0,
            &mut Completion::builder().errors(&mut errors).build(),
            |_, _| { CompletionStatus::Complete }
        ),
        CompletionStatus::Complete
    );
    assert!(errors.is_empty());
    let mut bytes = Vec::new();
    response
        .write(0, &mut Buffer::unbounded(&mut bytes), |row, bytes| {
            bytes.extend_from_slice(format!("{{\"value\":{}}}", models[row.0]).as_bytes())
        })
        .unwrap();
    assert_eq!(bytes, br#"[{"value":4},null,{"value":7}]"#);

    let published = publish::<Abstract<Layout>>([Ok(9)], &mut models);
    let rows = published.rows.as_ptr();
    let response: Column<'_, Abstract<ResponseLayout>> = published.into_response();
    assert_eq!(response.rows.as_ptr(), rows);
    std::assert_matches!(
        &response.rows[0],
        Node::Value(ObjectRow {
            object: 23,
            index: 0
        })
    );
    assert_eq!(models, [9]);
}

#[test]
fn parent_rows_wake_waiting_descendants_and_preserve_the_borrowed_slice() {
    use std::{
        pin::pin,
        sync::atomic::{AtomicUsize, Ordering},
        task::{Context, Wake, Waker},
    };
    struct Counter(AtomicUsize);
    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let counter = Arc::new(Counter(AtomicUsize::new(0)));
    let waker = Waker::from(Arc::clone(&counter));
    let mut cx = Context::from_waker(&waker);
    let values = [1, 2];
    let parents = ParentRows::new();
    let mut first = pin!(parents.wait());
    let mut second = pin!(parents.wait());
    assert!(first.as_mut().poll(&mut cx).is_pending());
    assert!(second.as_mut().poll(&mut cx).is_pending());
    parents.publish(&values);
    assert_eq!(counter.0.load(Ordering::Relaxed), 1);
    std::assert_matches!(
        first.as_mut().poll(&mut cx),
        std::task::Poll::Ready(rows) if std::ptr::eq(rows.as_ptr(), values.as_ptr())
    );
    std::assert_matches!(
        second.as_mut().poll(&mut cx),
        std::task::Poll::Ready(rows) if rows == values
    );
    assert!(catch_unwind(AssertUnwindSafe(|| parents.publish(&[]))).is_err());
    let empty = ParentRows::<u32>::new();
    empty.publish(&[]);
    std::assert_matches!(
        pin!(empty.wait()).as_mut().poll(&mut cx),
        std::task::Poll::Ready([])
    );
    let single = ParentValue::<Option<&u32>>::new();
    let mut waiter = pin!(single.wait());
    assert!(waiter.as_mut().poll(&mut cx).is_pending());
    single.publish(Some(&values[0]));
    std::assert_matches!(
        waiter.as_mut().poll(&mut cx),
        std::task::Poll::Ready(Some(value)) if std::ptr::eq(value, &raw const values[0])
    );
    let absent = ParentValue::<Option<&u32>>::new();
    absent.publish(None);
    std::assert_matches!(
        pin!(absent.wait()).as_mut().poll(&mut cx),
        std::task::Poll::Ready(None)
    );
}

#[test]
fn singular_publication_clears_stale_models_for_missing_null_and_failed_parents() {
    type Person = Nullable<Object<String>>;
    let mut store = None;
    let column = publish_single::<Person>(Some(Ok(Some("person".into()))), &mut store);
    assert_eq!(store.as_deref(), Some("person"));
    std::assert_matches!(column.rows.as_slice(), [Node::Value(RowId(0))]);

    let column = publish_single::<Person>(None, &mut store);
    assert!(store.is_none());
    assert!(column.rows.is_empty());

    store = Some("stale".into());
    let column = publish_single::<Person>(Some(Ok(None)), &mut store);
    assert!(store.is_none());
    std::assert_matches!(column.rows.as_slice(), [Node::Null]);

    store = Some("stale".into());
    let column =
        publish_single::<Person>(Some(Err(ResolverError::new("failed", "test"))), &mut store);
    assert!(store.is_none());
    std::assert_matches!(column.rows.as_slice(), [Node::Error(Some(_))]);
}

#[test]
fn completion_restores_field_path_and_locations_after_unwind() {
    let mut errors = Vec::new();
    let mut cx = Completion::builder().errors(&mut errors).build();
    let outer = Location { line: 1, column: 2 };
    let inner = Location { line: 3, column: 4 };
    cx.field_at("outer", Some(Arc::from([outer])), |cx| {
        let result = catch_unwind(AssertUnwindSafe(|| {
            cx.field_at("inner", Some(Arc::from([inner])), |_| {
                panic!("completion callback failed")
            });
        }));
        assert!(result.is_err());
        cx.error(ResolverError::from_code("outer_failure"));
        CompletionStatus::Complete
    });
    cx.field("sibling", |cx| {
        cx.error(ResolverError::from_code("sibling_failure"));
        CompletionStatus::Complete
    });
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0].path, ["outer"]);
    assert_eq!(errors[0].locations, [outer]);
    assert_eq!(errors[1].path, ["sibling"]);
    assert_eq!(errors[1].locations, []);
}

#[test]
fn completion_restores_list_path_after_unwind() {
    let mut errors = Vec::new();
    let mut cx = Completion::builder().errors(&mut errors).build();
    let location = Location { line: 1, column: 2 };
    cx.field_at("people", Some(Arc::from([location])), |cx| {
        let result = catch_unwind(AssertUnwindSafe(|| {
            cx.index(3, |_| panic!("list item completion failed"));
        }));
        assert!(result.is_err());
        cx.index(4, |cx| {
            cx.error(ResolverError::from_code("item_failure"));
            CompletionStatus::Complete
        })
    });
    cx.field("sibling", |cx| {
        cx.error(ResolverError::from_code("sibling_failure"));
        CompletionStatus::Complete
    });
    assert_eq!(errors.len(), 2);
    assert_eq!(
        errors[0].path,
        [PathSegment::Field("people"), PathSegment::Index(4)]
    );
    assert_eq!(errors[0].locations, [location]);
    assert_eq!(errors[1].path, ["sibling"]);
    assert_eq!(errors[1].locations, []);
}

#[test]
fn clean_flag_tracks_errors_nulls_and_nullable_codecs() {
    struct NullCodec;
    impl Codec for NullCodec {
        type Input<'a> = ();
        fn normalize((): Self::Input<'_>) -> crate::Result<Value<'_>> {
            Ok(Value::Null)
        }
    }

    // Nullable scalar whose codec normalizes to Value::Null: conservatively
    // falls back to completion, which still produces no error and encodes null.
    let mut column = publish::<Nullable<Scalar<NullCodec>>>([Ok(Some(()))], &mut ());
    assert!(!column.is_clean());
    let mut errors = Vec::new();
    assert_eq!(
        column.complete(
            0,
            &mut Completion::builder().errors(&mut errors).build(),
            |_, _| { CompletionStatus::Complete }
        ),
        CompletionStatus::Complete
    );
    assert!(errors.is_empty());
    let mut bytes = Vec::new();
    column
        .write(0, &mut Buffer::unbounded(&mut bytes), |_, _| Ok(()))
        .unwrap();
    assert_eq!(bytes, b"null");

    // Explicit None at a nullable boundary is clean, including inside lists.
    let clean_nullable = publish::<Nullable<Scalar<Int>>>([Ok(None)], &mut ());
    assert!(clean_nullable.is_clean());
    assert!(clean_nullable.into_scalar_response().is_clean());

    let clean_list =
        publish::<List<Nullable<Scalar<Int>>>>([Ok(vec![Some(1), None, Some(2)])], &mut ());
    assert!(clean_list.is_clean());
    assert!(clean_list.into_scalar_response().is_clean());

    // Nonfinite float inside a nullable list item marks the column dirty.
    let dirty_list =
        publish::<List<Nullable<Scalar<Float>>>>([Ok(vec![Some(1.0), Some(f64::NAN)])], &mut ());
    assert!(!dirty_list.is_clean());
    assert!(!dirty_list.into_scalar_response().is_clean());

    // ScalarCell derives cleanliness directly from its node and layout, and
    // absent-parent cells stay clean even for required scalars without growing ScalarCell.
    assert!(scalar_cell::<Scalar<Int>>(Ok(7)).is_clean());
    assert!(scalar_cell::<Nullable<Scalar<Int>>>(Ok(None)).is_clean());
    assert!(scalar_cell_rows::<Scalar<Int>>([]).is_clean());
    assert!(!scalar_cell::<Scalar<Float>>(Ok(f64::NAN)).is_clean());
    assert!(
        !scalar_cell::<Nullable<Scalar<Int>>>(Err(ResolverError::from_code("boom"))).is_clean()
    );
    assert!(!ScalarCell::aborted::<Scalar<Int>>(None).is_clean());
    assert_eq!(
        std::mem::size_of::<ScalarCell<'_>>(),
        std::mem::size_of::<Node<Value<'_>>>() + std::mem::size_of::<&'static ScalarLayout>()
    );

    // Aborted root columns are dirty; aborted descendants have no rows and stay clean.
    assert!(!Column::<Scalar<Int>>::aborted(None, true).is_clean());
    assert!(Column::<Scalar<Int>>::aborted(None, false).is_clean());
    assert!(!ScalarColumn::aborted::<Scalar<Int>>(None, true).is_clean());
    assert!(ScalarColumn::aborted::<Scalar<Int>>(None, false).is_clean());
}

#[test]
fn semantic_non_null_accepts_non_option_inputs_and_catches_errors_without_bubbling() {
    // ScalarCell: non-Option input, clean on value, dirty on error, catches without bubbling.
    let cell = scalar_cell::<SemanticNonNull<Scalar<Int>>>(Ok(42));
    assert!(cell.is_clean());
    let mut bytes = Vec::new();
    cell.write(0, &mut Buffer::unbounded(&mut bytes)).unwrap();
    assert_eq!(bytes, b"42");

    let mut failed_cell =
        scalar_cell::<SemanticNonNull<Scalar<Int>>>(Err(ResolverError::from_code("boom")));
    assert!(!failed_cell.is_clean());
    let mut errors = Vec::new();
    assert_eq!(
        failed_cell.complete(0, &mut Completion::builder().errors(&mut errors).build()),
        CompletionStatus::Complete
    );
    assert_eq!(errors.len(), 1);
    assert!(failed_cell.is_null(0));
    bytes.clear();
    failed_cell
        .write(0, &mut Buffer::unbounded(&mut bytes))
        .unwrap();
    assert_eq!(bytes, b"null");

    // List of semantically non-null floats: NaN turns the item null without nulling the list.
    let mut column = publish::<SemanticNonNull<List<SemanticNonNull<Scalar<Float>>>>>(
        [Ok(vec![1.5, f64::NAN, 2.5])],
        &mut (),
    )
    .into_scalar_response();
    assert!(!column.is_clean());
    errors.clear();
    assert_eq!(
        column.complete(0, &mut Completion::builder().errors(&mut errors).build()),
        CompletionStatus::Complete
    );
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].path, [PathSegment::Index(1)]);
    bytes.clear();
    column.write(0, &mut Buffer::unbounded(&mut bytes)).unwrap();
    assert_eq!(bytes, b"[1.5,null,2.5]");

    // SingleObject: child failure bubbles to SemanticNonNull and stops there.
    let mut model = None;
    let mut column: Column<'_, Nullable<Object<()>>> =
        publish_single::<SemanticNonNull<Object<u32>>>(Some(Ok(7)), &mut model);
    assert_eq!(model, Some(7));
    assert!(column.is_clean());
    errors.clear();
    assert_eq!(
        column.complete(
            0,
            &mut Completion::builder().errors(&mut errors).build(),
            |_, cx| {
                cx.field("child", |cx| {
                    cx.error(ResolverError::from_code("child_fail"));
                    CompletionStatus::PropagateNull
                })
            }
        ),
        CompletionStatus::Complete,
    );
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].path, ["child"]);
    assert!(column.is_null(0));
    bytes.clear();
    column
        .write(0, &mut Buffer::unbounded(&mut bytes), |_, _| Ok(()))
        .unwrap();
    assert_eq!(bytes, b"null");
}

#[test]
fn response_writer_keeps_serialization_errors_distinct_from_limit_failures() {
    use crate::execution::{ExecutionBudget, ExecutionLimits};

    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(1).build());
    let mut output = b"prefix".to_vec();
    let mut writer = ResponseWriter::new(&mut output, Some(&budget));
    writer.buffer().push(b'{').unwrap();
    let error = serde_json::Error::io(std::io::Error::other("serialization failed"));
    let aborted = writer.buffer().fail(error);
    assert!(matches!(
        writer.finish::<()>(Err(aborted)),
        Err(EncodingError::Json(_))
    ));
    assert_eq!(output, b"prefix");
    assert!(!budget.stats().stopped);
    assert_eq!(budget.stats().response_bytes, 0);

    let mut retry = ResponseWriter::new(&mut output, Some(&budget));
    let result = retry.buffer().push(b'1');
    assert!(retry.finish(result).is_ok());
    assert_eq!(output, b"prefix1");
    assert_eq!(budget.stats().response_bytes, 1);
}

#[test]
fn response_writer_does_not_infer_overflow_from_an_unexplained_abort() {
    use crate::execution::{ExecutionBudget, ExecutionLimits};

    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(8).build());
    for limit in [None, Some(&budget)] {
        let mut output = b"prefix".to_vec();
        let mut writer = ResponseWriter::new(&mut output, limit);
        writer.buffer().push(b'{').unwrap();
        assert!(matches!(
            writer.finish::<()>(Err(Aborted)),
            Err(EncodingError::Json(_))
        ));
        assert_eq!(output, b"prefix");
    }
    assert!(!budget.stats().stopped);

    let mut output = Vec::new();
    let mut writer = ResponseWriter::new(&mut output, None);
    let aborted = writer.buffer().fail(WriteError::LimitExceeded);
    assert!(matches!(
        writer.finish::<()>(Err(aborted)),
        Err(EncodingError::Json(_))
    ));
}

#[test]
fn response_writer_rejects_success_after_an_ignored_write_failure() {
    use crate::execution::{ExecutionBudget, ExecutionLimits};

    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(1).build());
    let mut output = b"prefix".to_vec();
    let mut writer = ResponseWriter::new(&mut output, Some(&budget));
    writer.buffer().push(b'[').unwrap();
    let _ = writer.buffer().push(b']');
    assert!(matches!(
        writer.finish(Ok(())),
        Err(EncodingError::Limit(_))
    ));
    assert_eq!(output, b"prefix");
    assert!(budget.stats().stopped);
    assert_eq!(budget.stats().response_bytes, 0);

    let mut writer = ResponseWriter::new(&mut output, None);
    writer.buffer().push(b'[').unwrap();
    let error = serde_json::Error::io(std::io::Error::other("original"));
    writer.buffer().fail(error);
    assert!(
        matches!(writer.finish(Ok(())), Err(EncodingError::Json(error)) if error.to_string() == "original")
    );
    assert_eq!(output, b"prefix");
}
