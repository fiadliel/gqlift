//! Accepted GraphQL depth does not require deeper compiler limits or boxed tasks.

use std::{future::Future, pin::pin, sync::atomic::Ordering, task::Context};

mod schema {
    gqlift::include_schema!("depth-probe.rs");
}

#[path = "support/depth.rs"]
mod fixture;
use fixture::{Api, expected};

#[test]
fn wide_abstract_and_list_groups_publish_the_correct_parent_slices() {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    let api = Api {
        pending: true,
        ..Api::default()
    };
    let object = |value: u32| {
        let mut fields = (0..40)
            .map(|index| (format!("field{index}"), serde_json::json!(value)))
            .collect::<serde_json::Map<_, _>>();
        fields.insert("next".into(), serde_json::json!({"value":value+1}));
        serde_json::Value::Object(fields)
    };
    macro_rules! check {
        ($operation:ident,$data:expr) => {
            let mut storage=schema::operations::$operation::Storage::default();
            let response=futures::executor::block_on(schema::operations::$operation::execute(
                &api,&execution_context,&mut storage));
            assert!(response.errors().is_empty());
            let mut bytes=Vec::new();response.encode_into(&mut bytes).unwrap();
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                serde_json::json!({"data":$data}));
        };
    }
    check!(abstract_width, serde_json::json!({"link":object(0)}));
    check!(
        list_width,
        serde_json::json!({"roots":[object(0),object(10)]})
    );
}

#[test]
fn cancelling_wide_flat_work_releases_pending_resolvers_and_reuses_storage() {
    let context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    let api = Api {
        pending: true,
        ..Api::default()
    };
    let mut storage = schema::operations::abstract_width::Storage::default();
    {
        let mut future = pin!(schema::operations::abstract_width::execute(
            &api,
            &context,
            &mut storage
        ));
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(futures::task::noop_waker_ref()))
                .is_pending()
        );
        assert_eq!(api.started.load(Ordering::Relaxed), 1);
        assert_eq!(api.dropped.load(Ordering::Relaxed), 0);
    }
    assert_eq!(api.dropped.load(Ordering::Relaxed), 1);
    let response = futures::executor::block_on(schema::operations::abstract_width::execute(
        &api,
        &context,
        &mut storage,
    ));
    assert!(response.errors().is_empty());
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    for index in 0..40 {
        assert_eq!(value["data"]["link"][format!("field{index}")], 0);
    }
    assert_eq!(value["data"]["link"]["next"]["value"], 1);
    assert_eq!(api.started.load(Ordering::Relaxed), 2);
    assert_eq!(api.dropped.load(Ordering::Relaxed), 2);
}
// Debug builds reserve stack space for every generated future in a function,
// even when the operations execute sequentially. Keep each operation in its own
// test frame so completion runs with the ordinary test-thread stack available.
macro_rules! depth_case {
    ($test:ident, $depth:literal, $operation:ident) => {
        #[test]
        fn $test() {
            fn send(_: &impl Send) {}
            let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
            for pending in [false, true] {
                let api = Api {
                    pending,
                    ..Api::default()
                };
                let mut storage = schema::operations::$operation::Storage::default();
                // Keep the generated future in this frame; block_on only needs
                // a pinned borrow, not another large by-value stack argument.
                let future = pin!(schema::operations::$operation::execute(
                    &api,
                    &execution_context,
                    &mut storage
                ));
                send(&future);
                assert_eq!(api.started.load(Ordering::Relaxed), 0);
                let response = futures::executor::block_on(future);
                assert!(response.errors().is_empty());
                let mut bytes = Vec::new();
                response.encode_into(&mut bytes).unwrap();
                assert_eq!(bytes, expected($depth).as_bytes());
                assert_eq!(api.started.load(Ordering::Relaxed), $depth - 1);
                assert_eq!(api.dropped.load(Ordering::Relaxed), $depth - 1);
            }
        }
    };
}

depth_case!(accepted_query_depth1, 1, depth1);
depth_case!(accepted_query_depth50, 50, depth50);
depth_case!(accepted_query_depth128, 128, depth128);
depth_case!(accepted_mutation_depth128, 128, mutation_depth128);

#[test]
fn cancellation_drops_active_work_and_allows_storage_reuse_at_full_depth() {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    let api = Api {
        pending: true,
        ..Api::default()
    };
    let mut storage = schema::operations::depth128::Storage::default();
    {
        let mut future = pin!(schema::operations::depth128::execute(
            &api,
            &execution_context,
            &mut storage
        ));
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(futures::task::noop_waker_ref()))
                .is_pending()
        );
        assert_eq!(api.started.load(Ordering::Relaxed), 1);
        assert_eq!(api.dropped.load(Ordering::Relaxed), 0);
    }
    assert_eq!(api.dropped.load(Ordering::Relaxed), 1);
    let response = futures::executor::block_on(schema::operations::depth128::execute(
        &api,
        &execution_context,
        &mut storage,
    ));
    assert!(response.errors().is_empty());
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    assert_eq!(bytes, expected(128).as_bytes());
}

#[test]
fn deep_completion_keeps_the_full_error_path_and_required_null_bubbling() {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    let api = Api {
        failed: Some(42),
        ..Api::default()
    };
    let mut storage = schema::operations::depth128::Storage::default();
    let response = futures::executor::block_on(schema::operations::depth128::execute(
        &api,
        &execution_context,
        &mut storage,
    ));
    assert_eq!(response.errors().len(), 1);
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(value["data"].is_null());
    let path = value["errors"][0]["path"].as_array().unwrap();
    assert_eq!(path.len(), 44);
    assert_eq!(path[0], "root");
    assert_eq!(path[43], "value");
    assert!(path[1..43].iter().all(|part| part == "next"));
}
