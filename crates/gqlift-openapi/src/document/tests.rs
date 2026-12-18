use serde_json::{Value, json};

use super::{Document, EndpointMetadata, references::rewrite};

#[test]
fn metadata_builder_accumulates_entries_and_distinguishes_public_security() {
    let defaults = EndpointMetadata::default();
    assert!(defaults.security.is_none());
    assert!(defaults.description.is_none());
    assert!(!defaults.deprecated);
    let metadata = EndpointMetadata::builder()
        .tag("one")
        .response("401", json!({"description": "old"}))
        .request_example("first", json!({"value": 1}))
        .security(vec![])
        .description("")
        .tags(["two", "three"])
        .tag("four")
        .responses([("403", json!({"description": "denied"}))])
        .response("401", json!({"description": "updated"}))
        .request_examples([("second", json!({"value": 2}))])
        .request_example("first", json!({"value": 3}))
        .build();
    assert_eq!(metadata.security, Some(vec![]));
    assert_eq!(metadata.description.as_deref(), Some(""));
    assert_eq!(metadata.tags, ["one", "two", "three", "four"]);
    assert_eq!(metadata.responses["403"]["description"], "denied");
    assert_eq!(metadata.responses["401"]["description"], "updated");
    assert_eq!(metadata.request_examples["first"]["value"], 3);
    assert_eq!(metadata.request_examples["second"]["value"], 2);
}

#[test]
fn checked_export_allows_forward_recursive_and_external_references() {
    let mut document = Document::new("Test", "1");
    document
        .component(
            "First",
            json!({
                "properties": {
                    "next": {"$ref":"#/components/schemas/%53econd"},
                    "external": {"$ref":"https://example.test/schema.json"}
                },
                "default":{"$ref":"#/components/schemas/Literal"},
                "examples":[{"$ref":"#/components/schemas/Literal"}]
            }),
        )
        .unwrap();
    document
        .component("Second", json!({"$ref":"#/components/schemas/First"}))
        .unwrap();
    assert!(document.into_json().is_ok());
}

#[test]
fn checked_export_resolves_complete_nested_pointers() {
    let target = json!({
        "properties": {"a/b~c": {"type":"string"}, "café": false},
        "oneOf": [{"type":"string"}, {"type":"integer"}]
    });
    for suffix in ["properties/a~1b~0c", "properties/caf%C3%A9", "oneOf/1"] {
        let mut document = Document::new("Test", "1");
        document.component("Target", target.clone()).unwrap();
        document
            .component(
                "Source",
                json!({
                    "$ref":format!("#/components/schemas/Target/{suffix}")
                }),
            )
            .unwrap();
        assert!(document.into_json().is_ok(), "{suffix}");
    }
    for suffix in [
        "properties/missing",
        "oneOf/2",
        "oneOf/01",
        "properties/%GG",
        "properties/%FF",
    ] {
        let mut document = Document::new("Test", "1");
        document.component("Target", target.clone()).unwrap();
        let reference = format!("#/components/schemas/Target/{suffix}");
        document
            .component("Source", json!({"$ref":reference}))
            .unwrap();
        assert_eq!(
            document.into_json().unwrap_err().to_string(),
            format!("Unresolved schema component reference: {reference}")
        );
    }
}

#[test]
fn checked_export_rejects_missing_components_in_schemas_and_routes() {
    let missing = json!({"$ref":"#/components/schemas/Missing"});
    for schema in [
        missing.clone(),
        json!({"items":missing}),
        json!({"discriminator":{"mapping":{"Missing":"#/components/schemas/Missing"}}}),
    ] {
        let mut document = Document::new("Test", "1");
        document.component("Root", schema).unwrap();
        assert_eq!(
            document.into_json().unwrap_err().to_string(),
            "Unresolved schema component reference: #/components/schemas/Missing"
        );
    }
    for operation in [
        json!({"responses":{"200":{"content":{"text/event-stream":{"itemSchema":{"properties":{"data":{"contentSchema":missing}}}}}}}}),
        json!({"responses":{"400":{"content":{"application/json":{"schema":missing}}}}}),
        json!({"responses":{"200":{"headers":{"X-Request-Id":{"schema":missing}}}}}),
        json!({"requestBody":{"content":{"application/json":{"schema":missing}}}}),
        json!({"parameters":[{"schema":missing}]}),
    ] {
        let mut document = Document::new("Test", "1");
        document.value["paths"] = json!({"/test":{"post":operation}});
        assert_eq!(
            document.into_json().unwrap_err().to_string(),
            "Unresolved schema component reference: #/components/schemas/Missing"
        );
    }
    let mut document = Document::new("Test", "1");
    document.value["paths"] = json!({"/test":{"post":{"responses":{"200":{
        "content":{"application/json":{"schema":{"type":"object"},
            "example":{"schema":missing}, "examples":{"a":{"value":missing}}}},
        "x-custom":{"schema":missing}
    }}}}});
    assert!(document.into_json().is_ok());
}

#[test]
fn schema_positions_are_distinct_from_literal_data_and_property_names() {
    let mut schema = json!({
        "properties": {"default": {"$ref": "#/$defs/Filter"}},
        "default": {"$ref": "#/$defs/literal"}
    });
    rewrite(&mut schema, "#/components/schemas/Input.");
    assert_eq!(
        schema["properties"]["default"]["$ref"],
        "#/components/schemas/Input.Filter"
    );
    assert_eq!(schema["default"]["$ref"], "#/$defs/literal");
    let mut scalars = crate::ScalarSchemas::default();
    let literal = json!({"type":"object", "properties":{"$ref":{"type":"string"}},
        "default":{"$ref":"ordinary data"}});
    scalars.insert("Literal", literal.clone(), literal).unwrap();
    assert!(
        scalars
            .insert("Reference", schema, Value::Bool(true))
            .is_err()
    );
}

#[test]
fn response_components_validate_names_conflicts_and_references() {
    let mut document = Document::new("Test", "1");
    assert!(
        document
            .response_component("", json!({"description": "Empty"}))
            .is_err()
    );
    assert!(
        document
            .response_component("bad/name", json!({"description": "Slash"}))
            .is_err()
    );
    assert!(
        document
            .response_component("NotObject", json!(true))
            .is_err()
    );

    let response = json!({
        "description": "Unauthorized",
        "content": {
            "application/problem+json": {
                "schema": {"$ref": "#/components/schemas/Problem401"}
            }
        }
    });
    document
        .response_component("Unauthorized", response.clone())
        .unwrap();
    // Registering the same definition again succeeds.
    document
        .response_component("Unauthorized", response)
        .unwrap();
    // Registering a different definition with the same name fails.
    assert!(
        document
            .response_component("Unauthorized", json!({"description": "Different"}))
            .is_err()
    );

    // Export fails if a response component references a missing schema.
    let missing_schema = document.clone();
    assert_eq!(
        missing_schema.into_json().unwrap_err().to_string(),
        "Unresolved schema component reference: #/components/schemas/Problem401"
    );

    // Export succeeds after registering the missing schema.
    document
        .component("Problem401", json!({"type": "object"}))
        .unwrap();
    document.value["paths"] = json!({
        "/items": {
            "get": {
                "responses": {
                    "401": {"$ref": "#/components/responses/Unauthorized"}
                }
            }
        }
    });
    assert!(document.clone().into_json().is_ok());

    // Export fails if a route references a missing response component.
    document.value["paths"]["/items"]["get"]["responses"]["429"] =
        json!({"$ref": "#/components/responses/MissingResponse"});
    assert_eq!(
        document.into_json().unwrap_err().to_string(),
        "Unresolved response component reference: #/components/responses/MissingResponse"
    );
}
