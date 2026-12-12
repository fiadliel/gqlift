//! Fixed-endpoint binding uses the existing coercer with arrays required.

use super::{Api, AtomicUsize, Ordering, ResolverContext, block_on, schema};
use gqlift_openapi::OperationSchema;
use serde_json::{Value, json};

#[test]
fn endpoint_lists_reject_singletons_at_every_boundary() {
    use schema::operations::endpoint_lists as op;
    for (patch, path) in [
        (json!({"ids":7}), json!(["ids"])),
        (json!({"matrix":1}), json!(["matrix"])),
        (json!({"matrix":[1]}), json!(["matrix", 0])),
        (json!({"matrix":[[1], 2]}), json!(["matrix", 1])),
        (json!({"filter":{"ids":7}}), json!(["filter", "ids"])),
        (
            json!({"filter":{"next":{"ids":"7"}}}),
            json!(["filter", "next", "ids"]),
        ),
        (json!({"filters":{"ids":["7"]}}), json!(["filters"])),
        (json!({"filters":[{"ids":7}]}), json!(["filters", 0, "ids"])),
        (json!({"choice":{"ids":7}}), json!(["choice", "ids"])),
        (json!({"jsons":{"ids":7}}), json!(["jsons"])),
    ] {
        let mut variables = json!({"ids":["1", "2"]});
        variables
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        // GraphQL accepts the same singleton inputs, including nested shorthand.
        op::decode(&variables).unwrap();
        let error = op::decode_endpoint(&variables).unwrap_err();
        assert_eq!(error.code(), "input_type", "{variables}");
        assert_eq!(
            serde_json::to_value(error.path()).unwrap(),
            path,
            "{variables}"
        );
        // The borrowed HTTP variable provider must apply the identical policy.
        let body = variables.to_string();
        let raw: gqlift_server::JsonVariables<'_> = serde_json::from_str(&body).unwrap();
        op::decode(&raw).unwrap();
        let error = op::decode_endpoint(&raw).unwrap_err();
        assert_eq!(error.code(), "input_type");
        assert_eq!(serde_json::to_value(error.path()).unwrap(), path);
    }
}

#[test]
fn endpoint_lists_preserve_nullability_scalar_rules_and_opaque_values() {
    use schema::operations::endpoint_lists as op;
    for variables in [
        json!({"ids":[]}),
        json!({"ids":["1","2"], "matrix":[[1,2],null,[]], "filter":null}),
        json!({"ids":["1","2"], "matrix":null, "filter":{"ids":null, "next":{}}}),
        json!({"ids":["1","2"], "json":{"ids":7,"nested":[1,[2],null]}, "jsons":[7,[1,2],{"ids":3}]}),
        json!({"ids":["1","2"], "json":[1,[2],null], "choice":{"ids":["3","4"]}}),
    ] {
        let inputs = op::decode_endpoint(&variables).unwrap();
        let state = AtomicUsize::new(0);
        let context = ResolverContext::borrowed(&state, &());
        let mut storage = op::Storage::default();
        let response = block_on(op::execute(&Api, context, &inputs, &mut storage));
        let mut output = Vec::new();
        response.encode_success_into(&mut output).unwrap();
        let expected = if variables["ids"] == json!([]) {
            json!([])
        } else {
            json!(["1", "2"])
        };
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap(),
            json!({"ids":expected})
        );
        assert_eq!(state.load(Ordering::Relaxed), 1);
    }
    for (variables, code, path) in [
        (json!({}), "input_required", json!(["ids"])),
        (json!({"ids":null}), "input_non_null", json!(["ids"])),
        (json!({"ids":[null]}), "input_non_null", json!(["ids", 0])),
        (json!({"ids":[1.5]}), "input_type", json!(["ids", 0])),
        (
            json!({"ids":[],"matrix":[[null]]}),
            "input_non_null",
            json!(["matrix", 0, 0]),
        ),
        (
            json!({"ids":[],"choice":{"ids":null}}),
            "input_non_null",
            json!(["choice", "ids"]),
        ),
    ] {
        let error = op::decode_endpoint(&variables).unwrap_err();
        assert_eq!(error.code(), code);
        assert_eq!(serde_json::to_value(error.path()).unwrap(), path);
        assert!(op::decode(&variables).is_err());
    }
    // GraphQL accepts integer IDs. Endpoint ID inputs require JSON strings.
    for (variables, path) in [
        (json!({"ids":[2]}), json!(["ids", 0])),
        (json!({"ids":[2.0]}), json!(["ids", 0])),
        (
            json!({"ids":[],"choice":{"ids":[3]}}),
            json!(["choice", "ids", 0]),
        ),
    ] {
        op::decode(&variables).unwrap();
        let error = op::decode_endpoint(&variables).unwrap_err();
        assert_eq!(error.code(), "input_type", "{variables}");
        assert_eq!(serde_json::to_value(error.path()).unwrap(), path);
    }
}

#[test]
fn endpoint_defaults_and_literals_keep_graphql_coercion() {
    use schema::operations::{endpoint_defaults as op, endpoint_field_defaults};
    for variables in [
        json!({}),
        json!({"filter":{}}),
        json!({"filter":{"next":{}}}),
    ] {
        let inputs = op::decode_endpoint(&variables).unwrap();
        let state = AtomicUsize::new(0);
        let context = ResolverContext::borrowed(&state, &());
        let mut storage = op::Storage::default();
        let response = block_on(op::execute(&Api, context, &inputs, &mut storage));
        let mut output = Vec::new();
        response.encode_success_into(&mut output).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap(),
            json!({"ids":["7"]})
        );
    }
    assert!(op::decode_endpoint(&json!({"ids":7})).is_err());
    assert!(op::decode_endpoint(&json!({"matrix":[1,2]})).is_err());
    assert!(op::decode_endpoint(&json!({"filter":{"ids":9}})).is_err());
    // Literal argument shorthand remains valid even on the strict decoder path.
    let variables = json!({"filter":{}});
    let inputs = endpoint_field_defaults::decode_endpoint(&variables).unwrap();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut storage = endpoint_field_defaults::Storage::default();
    let response = block_on(endpoint_field_defaults::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    let mut output = Vec::new();
    response.encode_success_into(&mut output).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap(),
        json!({"ids":["9"]})
    );
}

#[test]
fn endpoint_schemas_require_arrays_and_normalize_authored_defaults() {
    use schema::operations::{endpoint_defaults, endpoint_lists};
    let schema = OperationSchema::new(&endpoint_lists::CONTRACT).unwrap();
    assert_eq!(schema.variables["required"], json!(["ids"]));
    assert_eq!(schema.variables["additionalProperties"], false);
    assert_eq!(
        schema.variables["properties"]["ids"],
        json!({"type":"array","items":{"type":"string"}})
    );
    assert_eq!(
        schema.variables["properties"]["matrix"]["type"],
        json!(["array", "null"])
    );
    assert_eq!(
        schema.variables["properties"]["matrix"]["items"]["type"],
        json!(["array", "null"])
    );
    let schema = OperationSchema::new(&endpoint_defaults::CONTRACT).unwrap();
    assert_eq!(schema.variables["required"], json!([]));
    let properties = &schema.variables["properties"];
    assert_eq!(properties["ids"]["default"], json!(["7"]));
    assert_eq!(properties["matrix"]["default"], json!([[1], [2]]));
    assert_eq!(
        properties["filter"]["default"],
        json!({"ids":["9"],"matrix":[[3]]})
    );
    assert_eq!(
        properties["json"]["default"],
        json!({"ids":1,"matrix":[1,2]})
    );
    assert_eq!(properties["jsons"]["default"], json!([{"ids":1}]));
    let fields = &schema.variables["$defs"]["Filter"]["properties"];
    assert_eq!(fields["ids"]["default"], json!(["8"]));
    assert_eq!(fields["matrix"]["default"], json!([[1]]));
    assert_eq!(fields["weights"]["default"], json!([1e20]));
    // Exported defaults are accepted when explicitly sent back to the endpoint.
    let variables = json!({"ids":properties["ids"]["default"], "matrix":properties["matrix"]["default"], "filter":properties["filter"]["default"]});
    endpoint_defaults::decode_endpoint(&variables).unwrap();
}

#[test]
fn endpoint_decoder_validates_variable_objects_even_without_inputs() {
    use schema::operations::{endpoint_lists, null};
    null::decode_endpoint(&json!({})).unwrap();
    assert!(null::decode_endpoint(&json!({"ignored":1})).is_err());
    for value in [json!(null), json!([]), json!(1)] {
        assert!(null::decode_endpoint(&value).is_err());
        assert!(endpoint_lists::decode_endpoint(&value).is_err());
    }
}

#[test]
fn endpoint_rejects_unknown_variables_even_with_defaults() {
    use schema::operations::{endpoint_defaults as op, null};
    for variables in [json!({"idz":[7]}), json!({"ids":[7],"extra":null})] {
        let unknown = if variables.get("idz").is_some() {
            "idz"
        } else {
            "extra"
        };
        op::decode(&variables).unwrap();
        let error = op::decode_endpoint(&variables).unwrap_err();
        assert_eq!(error.code(), "input_unknown_variable");
        assert_eq!(
            serde_json::to_value(error.path()).unwrap(),
            json!([unknown])
        );
        let body = variables.to_string();
        let raw: gqlift_server::JsonVariables<'_> = serde_json::from_str(&body).unwrap();
        op::decode(&raw).unwrap();
        let error = op::decode_endpoint(&raw).unwrap_err();
        assert_eq!(error.code(), "input_unknown_variable");
        assert_eq!(
            serde_json::to_value(error.path()).unwrap(),
            json!([unknown])
        );
    }
    let body = r#"{"extra":null}"#;
    let raw: gqlift_server::JsonVariables<'_> = serde_json::from_str(body).unwrap();
    assert_eq!(
        null::decode_endpoint(&raw).unwrap_err().code(),
        "input_unknown_variable"
    );
    let schema = OperationSchema::new(&null::CONTRACT).unwrap();
    assert_eq!(schema.variables["additionalProperties"], false);
}

#[test]
fn endpoint_unknown_variable_path_is_independent_of_provider_order() {
    use gqlift::input::{Input, InputError, Value, VariableValues};
    use schema::operations::{endpoint_defaults as op, null};

    struct Names<'a>(&'a [&'a str]);
    impl VariableValues for Names<'_> {
        fn validate(&self) -> Result<(), InputError> {
            Ok(())
        }
        fn visit_names(
            &self,
            visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
        ) -> Result<(), InputError> {
            self.0.iter().try_for_each(|name| visit(name))
        }
        fn get(&self, _: &str) -> Result<Input<Value<'_>>, InputError> {
            panic!("unknown names must be rejected before reading values")
        }
    }
    let check = |variables: &dyn VariableValues| {
        for error in [
            op::decode_endpoint(variables).unwrap_err(),
            null::decode_endpoint(variables).unwrap_err(),
        ] {
            assert_eq!(error.code(), "input_unknown_variable");
            assert_eq!(serde_json::to_value(error.path()).unwrap(), json!(["aaa"]));
        }
    };
    // Explicit visitor order makes this regression deterministic, independent of
    // HashMap seeds. Known names must not influence the minimum unknown name.
    check(&Names(&["zzz", "ids", "aaa", "middle"]));
    check(&Names(&["aaa", "middle", "ids", "zzz"]));
    for body in [
        r#"{"zzz":1,"ids":[7],"aaa":null,"middle":2}"#,
        r#"{"aaa":null,"middle":2,"ids":[7],"zzz":1}"#,
    ] {
        let value: serde_json::Value = serde_json::from_str(body).unwrap();
        check(&value);
        let raw: gqlift_server::JsonVariables<'_> = serde_json::from_str(body).unwrap();
        check(&raw);
    }
}

#[test]
#[ignore = "Run alone: allocation counters are process-wide"]
fn endpoint_binding_allocations_match_graphql_for_array_inputs() {
    use schema::operations::endpoint_lists as op;
    let variables = json!({"ids":["1","2"], "matrix":[[1,2]], "filter":{"ids":["3"]}});
    let graphql = {
        let region = stats_alloc::Region::new(super::ALLOCATOR);
        drop(op::decode(&variables).unwrap());
        region.change()
    };
    let endpoint = {
        let region = stats_alloc::Region::new(super::ALLOCATOR);
        drop(op::decode_endpoint(&variables).unwrap());
        region.change()
    };
    assert_eq!(endpoint, graphql);
}
