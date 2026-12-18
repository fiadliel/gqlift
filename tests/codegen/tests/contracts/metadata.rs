//! Operation descriptions, defaults, and security overrides.

use super::*;

#[test]
fn operation_descriptions_come_only_from_graphql() {
    use schema::operations::{null, people};
    let expected =
        "List people in display order.\n\nIncludes each person's selected profile fields.";
    assert_eq!(people::CONTRACT.description, Some(expected));
    let projection = Projection::field(&people::CONTRACT, "result").unwrap();
    let mut document = gqlift_openapi::Document::new("People", "1");
    document
        .route(
            gqlift_openapi::Method::Post,
            people::CONTRACT.name,
            &gqlift_openapi::Endpoint::<people::Op>::new("/people", &[])
                .unwrap()
                .project(projection.descriptor().name)
                .unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    document
        .route(
            gqlift_openapi::Method::Post,
            "FullPeople",
            &gqlift_openapi::Endpoint::<people::Op>::new("/people/full", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    document
        .route(
            gqlift_openapi::Method::Post,
            null::CONTRACT.name,
            &gqlift_openapi::Endpoint::<null::Op>::new("/null", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    let document = document.into_json().unwrap();
    for component in document["components"]["schemas"]
        .as_object()
        .unwrap()
        .values()
    {
        assert!(component.get("$schema").is_none());
    }
    assert_eq!(
        document["paths"]["/people"]["post"]["description"],
        expected
    );
    assert_eq!(
        document["paths"]["/people/full"]["post"]["description"],
        expected
    );
    assert!(
        document["paths"]["/null"]["post"]
            .get("description")
            .is_none()
    );
    // SDL field documentation remains on the selected output schema, rather
    // than replacing the operation description on a projected endpoint.
    assert_eq!(
        document["components"]["schemas"]["People.ResponseBody"]["description"],
        "People in display order."
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Verify metadata and inheritance together on one document."
)]
fn endpoint_metadata_preserves_defaults_and_security_overrides() {
    use gqlift_openapi::{Document, Endpoint, EndpointMetadata, Method, SecurityRequirements};
    use schema::operations::{null, people};

    let mut document = Document::new("People", "1");
    let people = Endpoint::<people::Op>::new("/people", &[]).unwrap();
    document
        .route(
            Method::Post,
            "Inherited",
            &people,
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    document
        .description("People API")
        .server("/api")
        .tag("people", "Old")
        .tag("people", "People");
    document
        .security_scheme("bearer", json!({"type":"http", "scheme":"bearer"}))
        .unwrap();
    document
        .security_scheme(
            "key",
            json!({"type":"apiKey", "in":"header", "name":"X-Key"}),
        )
        .unwrap();
    let requirements: SecurityRequirements = vec![
        std::collections::BTreeMap::from([("bearer".into(), vec![]), ("key".into(), vec![])]),
        std::collections::BTreeMap::new(),
    ];
    document.security(&requirements).unwrap();

    let metadata = EndpointMetadata {
        responses: serde_json::Map::new(),
        summary: Some("List people".into()),
        description: Some(String::new()),
        tags: vec!["people".into()],
        deprecated: true,
        security: Some(vec![]),
        request_examples: serde_json::Map::from_iter([(
            "page".into(),
            json!({"value":{"limit":1}}),
        )]),
    };
    let public = Endpoint::<people::Op>::new("/public", &[])
        .unwrap()
        .with_responses(vec![
            gqlift_openapi::Response::json(200)
                .example("empty", json!({"value":{"result":[], "count":0}}))
                .header("X-Request-Id", json!({"schema":{"type":"string"}})),
        ])
        .unwrap();
    document
        .route(Method::Post, "Public", &public, metadata)
        .unwrap();
    let private = Endpoint::<null::Op>::new("/private", &[]).unwrap();
    document
        .route(
            Method::Get,
            "Private",
            &private,
            EndpointMetadata {
                security: Some(requirements.clone()),
                ..EndpointMetadata::default()
            },
        )
        .unwrap();
    // Changing defaults after registration must preserve both kinds of override.
    document.security(&[]).unwrap();
    let value = document.into_json().unwrap();
    assert_eq!(value["info"]["description"], "People API");
    assert_eq!(value["servers"], json!([{"url":"/api"}]));
    assert_eq!(
        value["tags"],
        json!([{"name":"people", "description":"People"}])
    );
    assert_eq!(value["security"], json!([]));
    let inherited = &value["paths"]["/people"]["post"];
    assert!(inherited.get("security").is_none());
    assert_eq!(
        inherited["description"],
        people::CONTRACT.description.unwrap()
    );
    assert!(inherited.get("summary").is_none());
    let public = &value["paths"]["/public"]["post"];
    assert_eq!(public["security"], json!([]));
    assert_eq!(public["summary"], "List people");
    assert_eq!(public["description"], "");
    assert_eq!(public["tags"], json!(["people"]));
    assert_eq!(public["deprecated"], true);
    assert_eq!(
        public["requestBody"]["content"]["application/json"]["examples"]["page"]["value"],
        json!({"limit":1})
    );
    assert_eq!(
        public["responses"]["200"]["content"]["application/json"]["examples"]["empty"]["value"],
        json!({"result":[], "count":0})
    );
    assert_eq!(
        public["responses"]["200"]["headers"]["X-Request-Id"]["schema"],
        json!({"type":"string"})
    );
    assert_eq!(
        value["paths"]["/private"]["get"]["security"],
        json!(requirements)
    );
}

#[test]
fn endpoint_metadata_errors_leave_registration_available() {
    use gqlift_openapi::{Document, Endpoint, EndpointMetadata, Method};
    use schema::operations::null;
    let mut document = Document::new("People", "1");
    let unknown = vec![std::collections::BTreeMap::from([(
        "missing".into(),
        vec![],
    )])];
    assert_eq!(
        document.security(&unknown).err().unwrap().to_string(),
        "Unknown security scheme: missing"
    );
    assert_eq!(
        document
            .security_scheme("missing", json!(false))
            .err()
            .unwrap()
            .to_string(),
        "Security schemes require a name and an object"
    );
    let endpoint = Endpoint::<null::Op>::new("/null", &[]).unwrap();
    assert_eq!(
        document
            .route(
                Method::Get,
                "Null",
                &endpoint,
                EndpointMetadata {
                    security: Some(unknown),
                    ..EndpointMetadata::default()
                },
            )
            .unwrap_err()
            .to_string(),
        "Unknown security scheme: missing"
    );
    assert_eq!(
        document
            .route(
                Method::Get,
                "Null",
                &endpoint,
                EndpointMetadata {
                    request_examples: serde_json::Map::from_iter([(
                        "body".into(),
                        json!({"value":{}})
                    )]),
                    ..EndpointMetadata::default()
                },
            )
            .unwrap_err()
            .to_string(),
        "Request body examples require a body binding"
    );
    document
        .route(
            Method::Get,
            "Null",
            &endpoint,
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    let value = document.into_json().unwrap();
    assert!(value.get("security").is_none());
    assert!(value["components"].get("securitySchemes").is_none());
    assert_eq!(value["paths"].as_object().unwrap().len(), 1);
}
