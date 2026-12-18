//! Atomic endpoint registration and naming conflicts.

use super::*;

static CONFLICTING_VARIANT: gqlift::contract::Variant = gqlift::contract::Variant {
    name: "Person",
    fragment: Some("PersonCard"),
    fields: OTHER_PEOPLE.fields,
};

struct ConflictingCard;
impl gqlift::contract::OperationType for ConflictingCard {
    const CONTRACT: &'static gqlift::contract::Operation = &gqlift::contract::Operation {
        name: "Conflict",
        description: None,
        kind: gqlift::operation::Kind::Query,
        request_policy: false,
        variables: &[],
        scalars: &[],
        documentation: gqlift::contract::Documentation::EMPTY,
        fields: &[gqlift::contract::Field::new(
            "card",
            "Query.card",
            gqlift::contract::Type::Object(&CONFLICTING_VARIANT),
        )],
    };
    type Inputs<'a> = ();
    fn decode(
        variables: &(impl gqlift::contract::EndpointInput + ?Sized),
    ) -> Result<(), gqlift::input::InputError> {
        variables.validate_for(Self::CONTRACT.variables)
    }
}

#[test]
fn conflicting_shared_fragments_reject_registration_atomically() {
    use gqlift_openapi::{Document, Endpoint, Method};
    use schema::operations::named_cards;
    let mut document = Document::new("Cards", "1");
    document
        .route(
            Method::Post,
            "Original",
            &Endpoint::<named_cards::Op>::new("/original", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    let error = document
        .route(
            Method::Post,
            "Other",
            &Endpoint::<ConflictingCard>::new("/other", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Conflicting schema component PersonCard between endpoint Original and endpoint Other"
    );
    document
        .route(
            Method::Post,
            "Other",
            &Endpoint::<named_cards::Op>::new("/other", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    let value = document.into_json().unwrap();
    assert_eq!(
        value["components"]["schemas"]["PersonCard"]["required"],
        json!(["id", "label"])
    );
    assert_eq!(value["paths"].as_object().unwrap().len(), 2);
}

struct OtherOp;
impl gqlift::contract::OperationType for OtherOp {
    const CONTRACT: &'static gqlift::contract::Operation = &OTHER_PEOPLE;
    type Inputs<'a> = ();
    fn decode(
        variables: &(impl gqlift::contract::EndpointInput + ?Sized),
    ) -> Result<(), gqlift::input::InputError> {
        variables.validate_for(Self::CONTRACT.variables)
    }
}

static OTHER_PEOPLE: gqlift::contract::Operation = gqlift::contract::Operation {
    name: "People",
    description: Some("People from another schema."),
    kind: gqlift::operation::Kind::Query,
    request_policy: false,
    variables: &[],
    scalars: &[],
    documentation: gqlift::contract::Documentation::EMPTY,
    fields: &[gqlift::contract::Field::new(
        "version",
        "Query.version",
        gqlift::contract::Type::Scalar("String"),
    )],
};

#[test]
fn explicit_endpoint_ids_allow_shared_operations_and_colliding_schema_names() {
    use schema::operations::people;
    let projection = Projection::field(&people::CONTRACT, "result").unwrap();
    let mut document = gqlift_openapi::Document::new("People", "1");
    document
        .route(
            gqlift_openapi::Method::Post,
            people::CONTRACT.name,
            &gqlift_openapi::Endpoint::<people::Op>::builder("/people", &[])
                .project(projection.descriptor().name)
                .build()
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
            "OtherPeople",
            &gqlift_openapi::Endpoint::<OtherOp>::new("/other", &[]).unwrap(),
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
        document["paths"]["/people"]["post"]["operationId"],
        "People"
    );
    assert_eq!(
        document["paths"]["/people/full"]["post"]["operationId"],
        "FullPeople"
    );
    assert_eq!(
        document["paths"]["/other"]["post"]["operationId"],
        "OtherPeople"
    );
    let schemas = &document["components"]["schemas"];
    assert_eq!(schemas["People.ResponseBody"]["type"], "array");
    assert_eq!(
        schemas["FullPeople.ResponseBody"]["properties"]["result"]["type"],
        "array"
    );
    assert_eq!(
        schemas["OtherPeople.ResponseBody"]["properties"]["version"]["type"],
        "string"
    );
    assert_eq!(
        schemas["Filter"]["properties"]["next"]["anyOf"][0]["$ref"],
        "#/components/schemas/Filter"
    );
    // The exact same validated value also works in the runtime encoder.
    let variables = json!({});
    let inputs = people::decode(&variables).unwrap();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut storage = people::Storage::default();
    let response = block_on(people::execute(&Api, context, &inputs, &mut storage));
    let mut output = Vec::new();
    response
        .encode_projected_into(&projection, &mut output)
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        json!([{"id":"1","name":"Ada"}])
    );
}

#[test]
fn endpoint_registration_failures_preserve_ids_paths_and_component_namespaces() {
    use schema::operations::people;
    let mut document = gqlift_openapi::Document::new("People", "1");
    document
        .route(
            gqlift_openapi::Method::Post,
            "FullPeople",
            &gqlift_openapi::Endpoint::<people::Op>::new("/people", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    document
        .route(
            gqlift_openapi::Method::Post,
            "OtherPeople",
            &gqlift_openapi::Endpoint::<OtherOp>::new("/other", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    assert!(
        document
            .route(
                gqlift_openapi::Method::Post,
                "FullPeople",
                &gqlift_openapi::Endpoint::<OtherOp>::new("/duplicate-id", &[]).unwrap(),
                gqlift_openapi::EndpointMetadata::default(),
            )
            .is_err()
    );
    assert!(
        document
            .route(
                gqlift_openapi::Method::Post,
                "Unused",
                &gqlift_openapi::Endpoint::<OtherOp>::new("/people", &[]).unwrap(),
                gqlift_openapi::EndpointMetadata::default(),
            )
            .is_err()
    );
    for id in ["", "People.Input", "bad/name", "bad~name"] {
        assert!(
            document
                .route(
                    gqlift_openapi::Method::Post,
                    id,
                    &gqlift_openapi::Endpoint::<OtherOp>::new("/invalid", &[]).unwrap(),
                    gqlift_openapi::EndpointMetadata::default(),
                )
                .is_err()
        );
    }
    assert_eq!(
        document.into_json().unwrap()["paths"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
}
