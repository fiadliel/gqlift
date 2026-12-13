use http::StatusCode;
use serde_json::{Map, json};

use super::{EndpointErrorFormat, EndpointErrorPolicy, EndpointProblem};
use crate::Document;

#[test]
fn combined_406_responses_preserve_metadata_and_use_distinct_names() {
    let mut document = Document::new("Custom responses", "1");
    let policy = EndpointErrorPolicy::builder()
        .resolver_error(
            "other_406",
            EndpointProblem::default_for(StatusCode::NOT_ACCEPTABLE),
        )
        .build()
        .unwrap();
    for name in ["First406", "Second406"] {
        let custom_schema = json!({"type": "object", "title": name});
        let original = json!({
            "description": format!("Custom response for {name}"),
            "headers": {"X-Reason": {"schema": {"type": "string"}}},
            "content": {
                "application/problem+json": {
                    "schema": custom_schema,
                    "example": {"detail": "Custom failure"}
                },
                "text/plain": {"schema": {"type": "string"}}
            },
            "x-custom": {"keep": true}
        });
        document.response_component(name, original.clone()).unwrap();
        let mut responses = Map::from_iter([(
            "406".into(),
            json!({"$ref": format!("#/components/responses/{name}")}),
        )]);
        if name == "Second406" {
            responses["406"]["description"] = json!("Description from the reference");
        }
        policy
            .include_not_acceptable(&mut document, &mut responses)
            .unwrap();
        let combined_name = format!("{name}NotAcceptable");
        assert_eq!(
            responses["406"],
            json!({"$ref": format!("#/components/responses/{combined_name}")})
        );
        let spec = document.clone().into_json().unwrap();
        let combined = &spec["components"]["responses"][&combined_name];
        assert_eq!(spec["components"]["responses"][name], original);
        assert_eq!(combined["headers"], original["headers"]);
        assert_eq!(
            combined["content"]["text/plain"],
            original["content"]["text/plain"]
        );
        assert_eq!(combined["x-custom"], original["x-custom"]);
        assert_eq!(
            combined["description"],
            if name == "Second406" {
                json!("Description from the reference")
            } else {
                original["description"].clone()
            }
        );
        assert_eq!(
            combined["content"]["application/problem+json"],
            json!({
                "schema": {"anyOf": [
                    custom_schema,
                    {"$ref": "#/components/schemas/EndpointNotAcceptable"}
                ]},
                "example": {"detail": "Custom failure"}
            })
        );

        // Reusing an augmented response must not create another component.
        let saved_responses = responses.clone();
        policy
            .include_not_acceptable(&mut document, &mut responses)
            .unwrap();
        assert_eq!(responses, saved_responses);
        assert_eq!(document.clone().into_json().unwrap(), spec);
    }
}

#[test]
fn invalid_406_references_fail_without_changing_the_document_or_responses() {
    for format in [
        EndpointErrorFormat::ProblemDetails,
        EndpointErrorFormat::StatusOnly,
    ] {
        let policy = EndpointErrorPolicy::builder()
            .format(format)
            .build()
            .unwrap();
        let mut document = Document::new("Invalid references", "1");
        document
            .response_component("Original", json!({"description": "Custom response"}))
            .unwrap();
        document
            .response_component("Alias", json!({"$ref": "#/components/responses/Original"}))
            .unwrap();
        let original_document = document.clone().into_json().unwrap();
        for (entry, diagnostic) in [
            (
                json!({"$ref": "#/components/responses/Missing"}),
                "Unresolved response component reference",
            ),
            (
                json!({"$ref": "https://example.com/openapi.json#/components/responses/Custom"}),
                "Unsupported HTTP 406 response reference",
            ),
            (
                json!({"$ref": "#/components/schemas/Custom"}),
                "Unsupported HTTP 406 response reference",
            ),
            (
                json!({"$ref": "#/components/responses/"}),
                "Unsupported HTTP 406 response reference",
            ),
            (
                json!({"$ref": "#/components/responses/Alias"}),
                "must target a response object directly",
            ),
            (json!({"$ref": 7}), "references must be strings"),
            (json!("invalid response"), "responses must be objects"),
        ] {
            let mut responses = Map::from_iter([("406".into(), entry)]);
            let original_responses = responses.clone();
            let error = policy
                .include_not_acceptable(&mut document, &mut responses)
                .unwrap_err();
            assert!(error.to_string().contains(diagnostic), "{error}");
            assert_eq!(responses, original_responses);
            assert_eq!(document.clone().into_json().unwrap(), original_document);
        }
    }
}

#[test]
fn unresolved_406_reference_can_be_retried_after_registration() {
    let policy = EndpointErrorPolicy::default();
    let mut document = Document::new("Forward reference", "1");
    let mut responses = Map::from_iter([(
        "406".into(),
        json!({"$ref": "#/components/responses/Later"}),
    )]);
    assert!(
        policy
            .include_not_acceptable(&mut document, &mut responses)
            .is_err()
    );
    document
        .response_component("Later", json!({"description": "Registered later"}))
        .unwrap();
    policy
        .include_not_acceptable(&mut document, &mut responses)
        .unwrap();
    assert_eq!(
        responses["406"],
        json!({"$ref": "#/components/responses/LaterNotAcceptable"})
    );
    let spec = document.into_json().unwrap();
    assert_eq!(
        spec["components"]["responses"]["LaterNotAcceptable"]["description"],
        "Registered later"
    );
}

#[test]
fn inline_406_responses_preserve_metadata_and_do_not_duplicate_negotiation() {
    let policy = EndpointErrorPolicy::default();
    let mut document = Document::new("Inline response", "1");
    let mut responses = Map::from_iter([(
        "406".into(),
        json!({
            "description": "Custom inline response",
            "headers": {"X-Reason": {"schema": {"type": "string"}}},
            "content": {"application/problem+json": {"schema": {"type": "object"}}}
        }),
    )]);
    policy
        .include_not_acceptable(&mut document, &mut responses)
        .unwrap();
    assert_eq!(responses["406"]["description"], "Custom inline response");
    assert!(responses["406"]["headers"].get("X-Reason").is_some());
    assert_eq!(
        responses["406"]["content"]["application/problem+json"]["schema"]["anyOf"][1],
        json!({"$ref": "#/components/schemas/EndpointNotAcceptable"})
    );
    let original_responses = responses.clone();
    policy
        .include_not_acceptable(&mut document, &mut responses)
        .unwrap();
    assert_eq!(responses, original_responses);

    let mut responses = Map::new();
    policy
        .include_not_acceptable(&mut document, &mut responses)
        .unwrap();
    let original_responses = responses.clone();
    let original_document = document.clone().into_json().unwrap();
    policy
        .include_not_acceptable(&mut document, &mut responses)
        .unwrap();
    assert_eq!(responses, original_responses);
    assert_eq!(document.into_json().unwrap(), original_document);
}

#[test]
fn conflicting_derived_406_component_fails_registration() {
    let policy = EndpointErrorPolicy::default();
    let mut document = Document::new("Conflicting component", "1");
    document
        .response_component("Custom406", json!({"description": "Custom response"}))
        .unwrap();
    document
        .response_component(
            "Custom406NotAcceptable",
            json!({"description": "Existing component"}),
        )
        .unwrap();
    let mut responses = Map::from_iter([(
        "406".into(),
        json!({"$ref": "#/components/responses/Custom406"}),
    )]);
    let original_responses = responses.clone();
    let error = policy
        .include_not_acceptable(&mut document, &mut responses)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Conflicting response component: Custom406NotAcceptable"),
        "{error}"
    );
    assert_eq!(responses, original_responses);
}
