//! Location header templates and validation.

use super::*;

#[test]
fn location_templates_use_completed_fields_without_decoding_the_body() {
    use gqlift_openapi::{Endpoint, Response};
    use schema::operations::update;

    let endpoint = Endpoint::<update::Op>::new("/people", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .with_responses(vec![Response::json(201).location("/people/{id}")])
        .unwrap();
    assert!(endpoint.has_automatic_response());
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut output = block_on(endpoint.run(&Api, context).call()).unwrap();
    assert_eq!(output.fields["id"].as_deref(), Some("1"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.body).unwrap(),
        json!({"id":"1", "name":"Ada"})
    );
    // Header construction uses captured columns, independent of JSON encoding.
    output.body = b"opaque bytes".to_vec();
    let response = endpoint.respond(output).call().unwrap();
    assert_eq!(response.status().as_u16(), 201);
    assert_eq!(response.headers()["location"], "/people/1");
    assert_eq!(response.body(), b"opaque bytes");
}

#[test]
fn location_capture_respects_response_size_limits() {
    use gqlift::{
        contract::ResponseFieldValues,
        execution::{ExecutionBudget, ExecutionLimits},
    };
    use gqlift_openapi::{Endpoint, Response};
    use schema::operations::update;

    let endpoint = Endpoint::<update::Op>::new("/people", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .with_responses(vec![Response::json(201).location("/people/{id}")])
        .unwrap();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(4).build());
    let mut fields = ResponseFieldValues::from_iter([("id".into(), None)]);
    let mut bytes = b"prefix:".to_vec();
    assert!(
        block_on(
            endpoint
                .run_into(&Api, context.with_budget(&budget), &mut bytes)
                .fields(&mut fields)
                .call()
        )
        .is_err()
    );
    assert_eq!(bytes, b"prefix:");
    assert_eq!(fields["id"], None);
}

#[test]
fn location_templates_support_response_aliases_and_abstract_branches() {
    use gqlift_openapi::{Endpoint, Response};
    use schema::operations::{create_person, named_branch};
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let endpoint = Endpoint::<named_branch::Op>::new("/person", &[])
        .unwrap()
        .project("node")
        .unwrap()
        .with_responses(vec![Response::json(200).location("/people/{label}")])
        .unwrap();
    endpoint.validate_http().unwrap();
    let output = block_on(endpoint.run(&Api, context).call()).unwrap();
    assert_eq!(
        endpoint.respond(output).call().unwrap().headers()["location"],
        "/people/Ada"
    );

    let endpoint = Endpoint::<create_person::Op>::new("/people", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .branch("Person", Response::json(201).location("/people/{id}"))
        .unwrap()
        .branch("PersonExists", Response::json(409))
        .unwrap()
        .branch("ValidationError", Response::json(422))
        .unwrap();
    assert!(endpoint.has_automatic_response());
    for (name, status, location) in [("Ada", 201, Some("/people/2")), ("exists", 409, None)] {
        let body = json!({"name":name});
        let output = block_on(endpoint.run(&Api, context).body(&body).call()).unwrap();
        let response = endpoint.respond(output).call().unwrap();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(
            response
                .headers()
                .get("location")
                .map(|value| value.to_str().unwrap()),
            location
        );
    }
}

#[test]
fn location_templates_reject_unselected_nullable_and_non_object_fields() {
    use gqlift_openapi::{Endpoint, Response};
    use schema::operations::{conditional_update, scalar, update};
    for name in ["missing", "note", "result"] {
        let endpoint = Endpoint::<update::Op>::new("/people", &[])
            .unwrap()
            .project("result")
            .unwrap()
            .with_responses(vec![
                Response::json(201).location(format!("/people/{{{name}}}")),
            ])
            .unwrap();
        assert!(endpoint.validate_http().is_err());
    }
    let endpoint = Endpoint::<conditional_update::Op>::new("/people", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .with_responses(vec![Response::json(201).location("/people/{name}")])
        .unwrap();
    assert!(endpoint.validate_http().is_err());
    let endpoint = Endpoint::<scalar::Op>::new("/scalar", &[])
        .unwrap()
        .project("score")
        .unwrap()
        .with_responses(vec![Response::json(200).location("/people/{id}")])
        .unwrap();
    assert!(endpoint.validate_http().is_err());
}
