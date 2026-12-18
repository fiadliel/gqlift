//! Authorization of built-in fields and introspection.

use super::*;

#[test]
fn builtin_fields_are_guarded_after_coarse_introspection_policy() {
    for dynamic in [false, true] {
        let api = Api::default();
        let output = execute(
            &api,
            &Request::default(),
            "Meta",
            dynamic,
            false,
            &json!({}),
        );
        assert_eq!(
            output["errors"][0]["extensions"]["code"],
            "introspection_disabled"
        );
        assert_eq!(api.checked(), [] as [&str; 0]);
        let request = Request {
            introspection: true,
            deny: Some("Query.__type"),
            ..Request::default()
        };
        let output = execute(&api, &request, "Meta", dynamic, false, &json!({}));
        assert_eq!(output["data"]["__typename"], "Query");
        assert_eq!(output["data"]["__type"], Value::Null);
        assert_eq!(output["errors"][0]["path"], json!(["__type"]));
        assert!(api.checked().contains(&"__Schema.queryType"));
        assert!(api.checked().contains(&"__Type.name"));
    }
}

#[test]
fn full_introspection_with_guards_uses_the_default_stack() {
    let request = Request {
        introspection: true,
        ..Request::default()
    };
    let api = Api::default();
    let operation = schema::registered::Operation::by_name("IntrospectionQuery").unwrap();
    let context = ResolverContext::borrowed(&request, &());
    let mut plain = Vec::new();
    block_on(operation.run_into(&api, context, &json!({}), &mut plain)).unwrap();
    let value: Value = serde_json::from_slice(&plain).unwrap();
    assert!(value.get("errors").is_none());
    assert!(value["data"]["__schema"]["types"].as_array().unwrap().len() > 10);
    let mut budgeted = Vec::new();
    let budget = ExecutionBudget::new(
        ExecutionLimits::builder()
            .max_resolver_calls(1_000_000)
            .max_list_items(1_000_000)
            .build(),
    );
    block_on(operation.run_into(
        &api,
        context.with_budget(&budget),
        &json!({}),
        &mut budgeted,
    ))
    .unwrap();
    assert_eq!(plain, budgeted);
}
