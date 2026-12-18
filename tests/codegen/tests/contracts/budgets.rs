//! Execution and response limits across GraphQL, REST, and MCP.

use super::*;

#[test]
fn projected_rest_and_mcp_charge_the_same_execution_work_as_graphql() {
    use gqlift::{
        contract::ExecutionError,
        execution::{ExecutionBudget, ExecutionLimits},
    };
    use gqlift_mcp::{CallError, McpServer, Tool};
    use schema::operations::shared_cards;

    // Three aliases return one person each. Only the first list is exposed
    // by the endpoint and tool, but all three contribute to execution cost.
    let endpoint = gqlift_openapi::Endpoint::<shared_cards::Op>::builder("/cards", &[])
        .project("first")
        .build()
        .unwrap();
    let mut server = McpServer::new("cards", "1");
    server
        .register(
            Tool::<shared_cards::Op>::builder()
                .name("cards")
                .project("first")
                .build()
                .unwrap(),
        )
        .unwrap();
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    // Three root calls plus two, two and one child calls respectively.
    for (items, calls, failure) in [
        (3, 8, None),
        (2, 8, Some("list_items")),
        (0, 8, Some("list_items")),
        (3, 7, Some("resolver_calls")),
        (3, 0, Some("resolver_calls")),
    ] {
        let limits = ExecutionLimits::builder()
            .max_list_items(items)
            .max_resolver_calls(calls)
            .build();
        let graphql = ExecutionBudget::new(limits);
        let rest = ExecutionBudget::new(limits);
        let mcp = ExecutionBudget::new(limits);
        let response = block_on(shared_cards::run(
            &Api,
            context.with_budget(&graphql),
            &json!({}),
        ))
        .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        let endpoint_result = block_on(endpoint.run(&Api, context.with_budget(&rest)).call());
        let tool_result =
            block_on(server.call_tool("cards", &json!({}), &Api, context.with_budget(&mcp)));
        for stats in [graphql.stats(), rest.stats(), mcp.stats()] {
            assert_eq!(stats.stopped, failure.is_some());
            assert_eq!(stats.list_items, graphql.stats().list_items);
            assert_eq!(stats.resolver_calls, graphql.stats().resolver_calls);
            if failure != Some("resolver_calls") {
                assert_eq!(stats.list_items, items);
            }
            if failure != Some("list_items") {
                assert_eq!(stats.resolver_calls, calls);
            }
        }
        let Some(resource) = failure else {
            let expected = json!([{"id":"1","label":"Ada"}]);
            assert_eq!(body["data"]["first"], expected);
            for bytes in [endpoint_result.unwrap().body, tool_result.unwrap().body] {
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                    expected
                );
            }
            continue;
        };
        assert_eq!(body.get("data"), Some(&serde_json::Value::Null));
        assert_eq!(body["errors"][0]["extensions"]["resource"], resource);
        let Err(CallError::Execution { source }) = tool_result else {
            panic!("expected tool execution failure");
        };
        for error in [endpoint_result.unwrap_err(), source] {
            let ExecutionError::Fields { errors } = error else {
                panic!("{error:?}");
            };
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].error.code(), Some("execution_limit"));
            assert_eq!(errors[0].error.extensions()["resource"], resource.into());
        }
    }
}

#[test]
fn budget_follows_response_into_projection_and_success_encoding() {
    use gqlift::execution::{ExecutionBudget, ExecutionLimits};
    use schema::operations::scalar;
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    let projection = Projection::field(&scalar::CONTRACT, "score").unwrap();
    for projected in [false, true] {
        let mut storage = scalar::Storage::default();
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(0).build());
        let response = block_on(scalar::execute(
            &Api,
            context.with_budget(&budget),
            &mut storage,
        ));
        let mut output = b"prefix".to_vec();
        let result = if projected {
            response.encode_projected_into(&projection, &mut output)
        } else {
            response.encode_success_into(&mut output)
        };
        assert!(matches!(result, Err(ProjectionError::ResponseLimit)));
        assert_eq!(output, b"prefix");
        assert!(budget.stats().stopped);
    }
}

#[test]
fn endpoint_encoding_counts_only_appended_bytes_against_the_execution_budget() {
    use gqlift::{
        contract::EndpointEncoding,
        execution::{ExecutionBudget, ExecutionLimits},
    };
    use schema::operations::scalar;

    let context = ResolverContext::new(AtomicUsize::new(0), ());
    let projection = Projection::field(&scalar::CONTRACT, "score").unwrap();
    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(1).build());
    let fallback = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(0).build());
    let mut storage = scalar::Storage::default();
    let response = block_on(scalar::execute(
        &Api,
        context.with_budget(&budget),
        &mut storage,
    ));
    let mut output = b"prefix".to_vec();
    response
        .encode_endpoint_into(
            EndpointEncoding::builder(&mut output)
                .projection(&projection)
                .encoding_budget(&fallback)
                .build(),
        )
        .unwrap();
    assert_eq!(output, b"prefix7");
    assert_eq!(budget.stats().response_bytes, 1);
    assert!(!budget.stats().stopped);
    assert!(!fallback.stats().stopped);
    assert_eq!(fallback.stats().response_bytes, 0);
}
