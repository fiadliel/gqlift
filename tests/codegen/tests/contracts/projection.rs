//! Direct encoding of selected response subtrees.

use super::*;

#[test]
fn projection_encodes_the_same_subtree_with_conditional_children() {
    use schema::operations::people as op;
    for details in [false, true] {
        let variables = json!({"details": details});
        let inputs = op::decode(&variables).unwrap();
        let state = AtomicUsize::new(0);
        let context = ResolverContext::borrowed(&state, &());
        let mut storage = op::Storage::default();
        let response = block_on(op::execute(&Api, context, &inputs, &mut storage));
        let projection = Projection::field(&op::CONTRACT, "result").unwrap();
        let mut bytes = Vec::with_capacity(1024);
        response
            .encode_projected_into(&projection, &mut bytes)
            .unwrap();
        let actual: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        bytes.clear();
        response.encode_into(&mut bytes).unwrap();
        let complete: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(actual, complete["data"]["result"]);
        bytes.clear();
        response.encode_success_into(&mut bytes).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            complete["data"]
        );
        assert_eq!(actual[0].get("note").is_some(), details);
        assert!(Projection::field(&op::CONTRACT, "people").is_err());
        assert!(Projection::field(&op::CONTRACT, "maybe").is_err());
        assert!(Projection::field(&op::CONTRACT, "count").is_ok());
    }
}

#[test]
fn null_and_errors_remain_distinct_and_wrong_operations_do_not_write() {
    use schema::operations::{failed, null};
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut storage = null::Storage::default();
    let variables = json!({});
    let inputs = null::decode(&variables).unwrap();
    let response = block_on(null::execute(&Api, context, &inputs, &mut storage));
    let projection = Projection::field(&null::CONTRACT, "missing").unwrap();
    let mut bytes = Vec::new();
    response
        .encode_projected_into(&projection, &mut bytes)
        .unwrap();
    assert_eq!(bytes, b"null");
    bytes.clear();
    let other = Projection::field(&failed::CONTRACT, "count").unwrap();
    std::assert_matches!(
        response.encode_projected_into(&other, &mut bytes),
        Err(ProjectionError::WrongOperation)
    );
    assert_eq!(bytes, b"");
    let mut storage = failed::Storage::default();
    let response = block_on(failed::execute(&Api, context, &mut storage));
    std::assert_matches!(
        response.encode_projected_into(&other, &mut bytes),
        Err(ProjectionError::Execution)
    );
    assert_eq!(bytes, b"");
    assert_eq!(response.errors().len(), 1);
    let error_storage = response.errors().as_ptr();
    let error = response
        .encode_endpoint_into(
            gqlift::contract::EndpointEncoding::builder(&mut bytes)
                .projection(&other)
                .build(),
        )
        .unwrap_err();
    let gqlift::contract::ExecutionError::Fields { errors } = error else {
        panic!("{error:?}")
    };
    assert_eq!(errors.as_ptr(), error_storage);
    assert_eq!(errors[0].error.code(), Some("test_failure"));

    let rejected: gqlift::Response<failed::Data<'_>> = gqlift::wiring::introspection_disabled();
    std::assert_matches!(
        rejected.encode_projected_into(&other, &mut bytes),
        Err(ProjectionError::Execution)
    );
    assert!(rejected.request_error().is_some());
    let aborted: gqlift::Response<failed::Data<'_>> =
        gqlift::wiring::aborted(gqlift::ResolverError::new("stopped", "test_abort"));
    std::assert_matches!(
        aborted.encode_projected_into(&other, &mut bytes),
        Err(ProjectionError::Execution)
    );
    assert_eq!(bytes, b"");
}

#[test]
fn mutation_projection_preserves_other_root_side_effects() {
    use schema::operations::{conditional_update, update};
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut storage = update::Storage::default();
    let response = block_on(update::execute(&Api, context, &mut storage));
    let projection = Projection::field(&update::CONTRACT, "result").unwrap();
    let mut bytes = Vec::new();
    response
        .encode_projected_into(&projection, &mut bytes)
        .unwrap();
    assert_eq!(state.load(Ordering::Relaxed), 2);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        json!({"id":"1","name":"Ada"})
    );
    let variables = json!({"show":false});
    let inputs = conditional_update::decode(&variables).unwrap();
    let mut storage = conditional_update::Storage::default();
    let response = block_on(conditional_update::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    let projection = Projection::field(&conditional_update::CONTRACT, "result").unwrap();
    bytes.clear();
    response
        .encode_projected_into(&projection, &mut bytes)
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        json!({"id":"1"})
    );
    assert_eq!(state.load(Ordering::Relaxed), 3);
}

#[test]
fn abstract_and_custom_scalar_values_encode_directly() {
    use schema::operations::scalar as op;
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut bytes = Vec::new();
    {
        use schema::operations::r#abstract as op;
        let mut storage = op::Storage::default();
        let response = block_on(op::execute(&Api, context, &mut storage));
        response
            .encode_projected_into(
                &Projection::field(&op::CONTRACT, "node").unwrap(),
                &mut bytes,
            )
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            json!({"kind":"Person","id":"1","name":"Ada"})
        );
    }
    bytes.clear();
    let mut storage = op::Storage::default();
    let response = block_on(op::execute(&Api, context, &mut storage));
    response
        .encode_projected_into(
            &Projection::field(&op::CONTRACT, "score").unwrap(),
            &mut bytes,
        )
        .unwrap();
    assert_eq!(bytes, b"7");
}

#[test]
#[ignore = "Run alone: allocation counters are process-wide"]
fn projection_encoding_allocates_nothing_with_a_reusable_buffer() {
    use schema::operations::people as op;
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let variables = json!({"details":true});
    let inputs = op::decode(&variables).unwrap();
    let mut storage = op::Storage::default();
    let response = block_on(op::execute(&Api, context, &inputs, &mut storage));
    let mut output = Vec::with_capacity(1024);
    let region = stats_alloc::Region::new(ALLOCATOR);
    let projection = Projection::field(&op::CONTRACT, "result").unwrap();
    for _ in 0..1000 {
        output.clear();
        response
            .encode_projected_into(&projection, &mut output)
            .unwrap();
        std::hint::black_box(&output);
    }
    let projected = region.change();
    let region = stats_alloc::Region::new(ALLOCATOR);
    for _ in 0..1000 {
        output.clear();
        response.encode_into(&mut output).unwrap();
        std::hint::black_box(&output);
    }
    let graphql = region.change();
    assert_eq!((projected.allocations, projected.reallocations), (0, 0));
    assert_eq!((graphql.allocations, graphql.reallocations), (0, 0));
}
