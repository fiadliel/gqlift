//! Contract schemas, nullability, coercion, and documentation.

use super::*;

#[test]
fn shared_inputs_keep_endpoint_defaults_at_the_use_site() {
    use gqlift_openapi::{Document, Endpoint, Method};
    use schema::operations::{large_float_defaults, people};
    let mut document = Document::new("Shared", "1");
    document
        .route(
            Method::Post,
            "People",
            &Endpoint::<people::Op>::new("/people", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    document
        .route(
            Method::Post,
            "Defaults",
            &Endpoint::<large_float_defaults::Op>::new("/defaults", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    let value = document.into_json().unwrap();
    let schemas = &value["components"]["schemas"];
    let plain = &schemas["People.RequestBody"]["properties"]["filter"];
    let defaulted = &schemas["Defaults.RequestBody"]["properties"]["filter"];
    assert_eq!(plain["anyOf"][0]["$ref"], "#/components/schemas/Filter");
    assert_eq!(plain["anyOf"], defaulted["anyOf"]);
    assert!(plain.get("default").is_none());
    assert!(defaulted.get("default").is_some());
    assert!(schemas["Filter"].get("default").is_none());
    assert_eq!(
        schemas["Filter"]["properties"]["ids"]["default"],
        json!(["8"])
    );
    assert!(
        schemas
            .as_object()
            .unwrap()
            .keys()
            .all(|name| !name.ends_with(".Filter"))
    );
}

#[test]
fn scalar_null_exclusion_only_wraps_schemas_that_may_accept_null() {
    use gqlift::contract::{Documentation, Field, Operation, Scalar, Type};
    type SchemaFn = fn() -> serde_json::Value;
    let cases: [(SchemaFn, bool); 4] = [
        (|| json!({"type":"integer", "minimum":1}), false),
        (|| json!({"type":["integer","string"]}), false),
        (|| json!({"type":["string","null"]}), true),
        (|| json!(true), true),
    ];
    for (schema, wrapped) in cases {
        let operation = Box::leak(Box::new(Operation {
            name: "Scalar",
            description: None,
            kind: gqlift::operation::Kind::Query,
            request_policy: false,
            variables: &[],
            documentation: Documentation::EMPTY,
            scalars: Box::leak(Box::new([Scalar {
                name: "Custom",
                json_input: schema,
                json_output: schema,
                text: || None,
            }])),
            fields: const { &[Field::new("value", "Query.value", Type::Scalar("Custom"))] },
        }));
        let data = OperationSchema::new(operation).unwrap().data;
        assert_eq!(data["properties"]["value"]["$ref"], "#/$defs/Custom");
        let definition = &data["$defs"]["Custom"];
        if wrapped {
            assert_eq!(definition["allOf"][0], schema());
            assert_eq!(definition["allOf"][1], json!({"not":{"type":"null"}}));
        } else {
            assert_eq!(*definition, schema());
        }
    }
}

#[test]
fn schema_null_handling_requires_a_nullable_projection() {
    use schema::operations::{find, people};
    let missing = Projection::field(&find::CONTRACT, "missing").unwrap();
    let schema = OperationSchema::builder(&find::CONTRACT)
        .on_null(true)
        .projection(&missing)
        .build()
        .unwrap();
    assert_eq!(schema.data["type"], "string");
    let count = Projection::field(&people::CONTRACT, "count").unwrap();
    for projection in [None, Some(&count)] {
        assert!(matches!(
            OperationSchema::builder(&people::CONTRACT)
                .maybe_projection(projection)
                .on_null(true)
                .build(),
            Err(gqlift_openapi::Error::OnNullRequiresNullableProjection)
        ));
    }
}

#[test]
fn openapi_builders_preserve_projection_errors() {
    use gqlift_openapi::{Endpoint, Error, ProjectionError};
    use schema::operations::{people, scalar};

    assert!(matches!(
        Endpoint::<people::Op>::builder("/people", &[])
            .project("unknown")
            .build(),
        Err(Error::Projection {
            source: ProjectionError::InvalidField
        })
    ));
    let other = Projection::field(&scalar::CONTRACT, "score").unwrap();
    assert!(matches!(
        OperationSchema::builder(&people::CONTRACT)
            .projection(&other)
            .build(),
        Err(Error::Projection {
            source: ProjectionError::WrongOperation
        })
    ));
}

#[test]
fn schemas_share_projection_and_coercion_semantics() {
    use schema::operations::{r#abstract, people, scalar};
    let projection = Projection::field(&people::CONTRACT, "result").unwrap();
    let schema = OperationSchema::builder(&people::CONTRACT)
        .projection(&projection)
        .build()
        .unwrap();
    assert_eq!(schema.data["type"], "array");
    assert_eq!(schema.data["items"]["required"], json!(["id", "name"]));
    assert_eq!(schema.variables["properties"]["limit"]["default"], 2);
    assert_eq!(schema.variables["required"], json!([]));
    assert_eq!(
        schema.variables["$defs"]["Filter"]["properties"]["next"]["anyOf"][0]["$ref"],
        "#/$defs/Filter"
    );
    let alternatives = schema.variables["$defs"]["Choice"]["oneOf"]
        .as_array()
        .unwrap();
    assert_eq!(alternatives.len(), 3);
    let id = alternatives
        .iter()
        .find(|branch| branch["required"] == json!(["id"]))
        .unwrap();
    assert_eq!(id["properties"]["id"]["type"], "string");
    for branch in alternatives {
        assert_eq!(branch["additionalProperties"], false);
        assert_eq!(branch["properties"].as_object().unwrap().len(), 1);
        assert_eq!(branch["required"].as_array().unwrap().len(), 1);
    }
    let scalar_schema = OperationSchema::new(&scalar::CONTRACT).unwrap();
    assert_eq!(scalar_schema.data["$defs"]["Score"]["maximum"], 10);
    let projection = Projection::field(&r#abstract::CONTRACT, "node").unwrap();
    let schema = OperationSchema::builder(&r#abstract::CONTRACT)
        .projection(&projection)
        .build()
        .unwrap();
    assert_eq!(schema.data["properties"]["kind"]["const"], "Person");
}

#[test]
fn children_are_required_relative_to_each_parent_occurrence() {
    use schema::operations::{conditional_abstract, empty_projection, merged_parent, skip_parent};
    let contract = &skip_parent::CONTRACT;
    assert!(contract.fields[0].conditional);
    assert!(Projection::field(contract, "people").is_err());
    let exported = OperationSchema::new(contract).unwrap();
    assert_eq!(exported.data["required"], json!([]));
    assert_eq!(
        exported.data["properties"]["people"]["items"]["required"],
        json!(["name"])
    );
    // With every root conditional, generated encode_field must compile cleanly
    // under clippy::match_single_binding as well as encode either actual result.
    for skip in [false, true] {
        let variables = json!({"skip":skip});
        let inputs = skip_parent::decode(&variables).unwrap();
        let state = AtomicUsize::new(0);
        let context = ResolverContext::borrowed(&state, &());
        let mut storage = skip_parent::Storage::default();
        let response = block_on(skip_parent::execute(&Api, context, &inputs, &mut storage));
        let mut output = Vec::new();
        response.encode_success_into(&mut output).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
            if skip {
                json!({})
            } else {
                json!({"people":[{"name":"Ada"}]})
            }
        );
    }
    // id is selected by both parent occurrences; name/note each need more guards.
    let exported = OperationSchema::new(&merged_parent::CONTRACT).unwrap();
    assert_eq!(
        exported.data["properties"]["people"]["items"]["required"],
        json!(["id"])
    );
    let exported = OperationSchema::new(&conditional_abstract::CONTRACT).unwrap();
    assert_eq!(
        exported.data["properties"]["node"]["required"],
        json!(["id", "name"])
    );
    assert!(Projection::field(&empty_projection::CONTRACT, "count").is_err());
    assert_eq!(
        OperationSchema::new(&empty_projection::CONTRACT)
            .unwrap()
            .data["properties"],
        json!({})
    );
}

#[test]
fn large_integer_float_defaults_match_runtime_coercion() {
    use schema::operations::large_float_defaults as op;
    let variables = json!({});
    let inputs = op::decode(&variables).unwrap();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut storage = op::Storage::default();
    let response = block_on(op::execute(&Api, context, &inputs, &mut storage));
    response.encode_success_into(&mut Vec::new()).unwrap();
    let schema = OperationSchema::new(&op::CONTRACT).unwrap();
    let properties = &schema.variables["properties"];
    assert_eq!(properties["value"]["default"].as_f64(), Some(1e20));
    assert_eq!(properties["values"]["default"][0].as_f64(), Some(1e20));
    assert_eq!(properties["singleton"]["default"][0].as_f64(), Some(1e20));
    assert_eq!(
        properties["filter"]["default"]["weight"].as_f64(),
        Some(1e20)
    );
    let fields = &schema.variables["$defs"]["Filter"]["properties"];
    assert_eq!(fields["weight"]["default"].as_f64(), Some(1e20));
    assert_eq!(fields["weights"]["default"][0].as_f64(), Some(1e20));
}

#[test]
fn contract_declarations_are_opt_in() {
    // The disabled build must not pay for generated contracts or projection.
    let enabled = include_str!(concat!(env!("OUT_DIR"), "/contracts.rs"));
    let disabled = include_str!(concat!(env!("OUT_DIR"), "/contracts-disabled.rs"));
    assert!(enabled.contains("pub static CONTRACT"));
    assert!(!disabled.contains("pub static CONTRACT"));
    // Full token-level comparison lives in the generator unit test.
    assert!(!disabled.contains("ResponseFields"));
    assert!(enabled.contains("pub fn decode_endpoint"));
    assert!(!disabled.contains("decode_endpoint"));
}

#[test]
fn contract_documentation_preserves_inputs_and_deprecation_reasons() {
    use schema::operations::people;
    let schema = OperationSchema::new(&people::CONTRACT).unwrap();
    assert_eq!(
        schema.variables["properties"]["limit"]["description"],
        "Page size."
    );
    let filter = &schema.variables["$defs"]["Filter"];
    assert_eq!(filter["description"], "Recursive people filter.");
    assert_eq!(
        filter["properties"]["ids"]["description"],
        "Selected identifiers."
    );
    assert_eq!(filter["properties"]["ids"]["deprecated"], true);
    assert!(
        filter["properties"]["ids"]
            .get("x-deprecation-reason")
            .is_none()
    );
    let choice = &schema.variables["$defs"]["Choice"];
    assert_eq!(choice["description"], "Choose one lookup key.");
    let id = choice["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["required"] == json!(["id"]))
        .unwrap();
    assert_eq!(id["properties"]["id"]["x-deprecation-reason"], "Use name");
    let name = &schema.data["properties"]["result"]["items"]["properties"]["name"];
    assert_eq!(name["description"], "Display name.");
    assert_eq!(name["deprecated"], true);
    assert_eq!(name["x-deprecation-reason"], "Use displayName");
}
