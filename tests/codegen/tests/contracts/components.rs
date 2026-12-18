//! OpenAPI components, fragments, and namespace conflicts.

use super::*;

#[test]
fn response_components_preserve_fragments_and_selected_shapes() {
    use schema::operations::{
        ineligible_cards, named_card_again, named_cards, shared_cards, shared_cards_with_extra,
    };
    let named = OperationSchema::new(&named_cards::CONTRACT).unwrap().data;
    assert_eq!(
        named["properties"]["first"]["items"]["$ref"],
        "#/$defs/PersonCard"
    );
    assert_eq!(
        named["properties"]["second"]["items"]["$ref"],
        "#/$defs/PersonCard"
    );
    let fragment = &named["$defs"]["PersonCard"];
    assert_eq!(fragment["x-graphql-type"], "Person");
    assert_eq!(fragment["required"], json!(["id", "label"]));
    assert_eq!(
        fragment["properties"]["label"]["x-deprecation-reason"],
        "Use displayName"
    );
    let shared = OperationSchema::new(&shared_cards::CONTRACT).unwrap().data;
    let extra = OperationSchema::new(&shared_cards_with_extra::CONTRACT)
        .unwrap()
        .data;
    assert!(shared.get("$defs").is_none());
    assert!(extra.get("$defs").is_none());
    for name in ["first", "second", "different"] {
        assert_eq!(shared["properties"][name], extra["properties"][name]);
    }
    assert_eq!(
        shared["properties"]["first"]["items"]["required"],
        json!(["id", "label"])
    );
    assert_eq!(
        shared["properties"]["second"]["items"],
        shared["properties"]["first"]["items"]
    );
    assert_eq!(
        shared["properties"]["different"]["items"]["required"],
        json!(["id"])
    );
    let ineligible = OperationSchema::new(&ineligible_cards::CONTRACT)
        .unwrap()
        .data;
    assert!(
        ineligible
            .get("$defs")
            .is_none_or(|defs| defs.get("PersonCard").is_none())
    );
    assert_eq!(
        ineligible["properties"]["directed"]["items"]["required"],
        json!([])
    );
    let projection = Projection::field(&named_cards::CONTRACT, "first").unwrap();
    let projected = OperationSchema::with_projection(&named_cards::CONTRACT, Some(&projection))
        .unwrap()
        .data;
    assert_eq!(projected["items"]["$ref"], "#/$defs/PersonCard");
    assert_eq!(projected["$defs"], named["$defs"]);
    let mut document = gqlift_openapi::Document::new("Cards", "1");
    document
        .route(
            gqlift_openapi::Method::Post,
            "Cards",
            &gqlift_openapi::Endpoint::<named_cards::Op>::new("/cards", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    document
        .route(
            gqlift_openapi::Method::Post,
            "Again",
            &gqlift_openapi::Endpoint::<named_card_again::Op>::new("/again", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    let value = document.into_json().unwrap();
    assert_eq!(value["components"]["schemas"]["PersonCard"], *fragment);
    assert_eq!(
        value["components"]["schemas"]["Again.ResponseBody"]["properties"]["people"]["items"]["$ref"],
        "#/components/schemas/PersonCard"
    );
}

#[test]
fn fragment_names_do_not_collide_with_endpoint_component_names() {
    use gqlift_openapi::{Document, Endpoint, Method};
    use schema::operations::named_data;
    let mut document = Document::new("Cards", "1");
    document
        .route(
            Method::Post,
            "Fragment",
            &Endpoint::<named_data::Op>::new("/cards", &[]).unwrap(),
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    let value = document.into_json().unwrap();
    let schemas = &value["components"]["schemas"];
    assert_eq!(
        schemas["Fragment.ResponseBody"]["properties"]["people"]["items"]["$ref"],
        "#/components/schemas/Data"
    );
    assert_eq!(schemas["Data"]["required"], json!(["id"]));
}

#[test]
fn concrete_branch_fragments_supply_public_type_names() {
    use schema::operations::{ineligible_branches, named_branch};
    let data = OperationSchema::new(&named_branch::CONTRACT).unwrap().data;
    assert_eq!(data["properties"]["node"]["$ref"], "#/$defs/PersonCard");
    assert_eq!(data["$defs"]["PersonCard"]["description"], "A person.");
    let data = OperationSchema::new(&ineligible_branches::CONTRACT)
        .unwrap()
        .data;
    assert_eq!(data["properties"]["wrapped"]["$ref"], "#/$defs/PersonCard");
    assert!(data["properties"]["extra"].get("$ref").is_none());
    assert_eq!(
        data["properties"]["extra"]["required"],
        json!(["id", "label"])
    );
    assert!(data["properties"]["directed"].get("$ref").is_none());
    assert_eq!(data["properties"]["directed"]["required"], json!([]));
}

#[test]
fn fragment_sharing_does_not_erase_inherited_conditions() {
    use schema::operations::correlated_card;
    let data = OperationSchema::new(&correlated_card::CONTRACT)
        .unwrap()
        .data;
    assert_eq!(
        data["properties"]["ordinary"]["items"]["$ref"],
        "#/$defs/ConditionalCard"
    );
    assert_eq!(data["$defs"]["ConditionalCard"]["required"], json!(["id"]));
    assert_eq!(
        data["properties"]["guarded"]["items"]["required"],
        json!(["id", "label"])
    );
    assert_eq!(data["required"], json!(["ordinary"]));
}

#[test]
fn discriminators_require_a_common_required_key_and_distinct_constants() {
    use gqlift::contract::{Documentation, Field, Operation, Type, Variant};
    for (name, constant, conditional, exclusive) in [
        ("kind", Some("Team"), false, true),
        ("kind", Some("Team"), true, false),
        ("other", Some("Team"), false, false),
        ("kind", Some("Person"), false, false),
        ("kind", None, false, false),
    ] {
        let variants = Box::leak(Box::new([
            Variant {
                name: "Person",
                fragment: None,
                fields: Box::leak(Box::new([Field {
                    constant: Some("Person"),
                    ..Field::new("kind", "Person.__typename", Type::Scalar("String"))
                }])),
            },
            Variant {
                name: "Team",
                fragment: None,
                fields: Box::leak(Box::new([Field {
                    constant,
                    conditional,
                    ..Field::new(name, "Team.__typename", Type::Scalar("String"))
                }])),
            },
        ]));
        let operation = Box::leak(Box::new(Operation {
            name: "Union",
            description: None,
            kind: gqlift::operation::Kind::Query,
            request_policy: false,
            variables: &[],
            scalars: &[],
            documentation: Documentation::EMPTY,
            fields: Box::leak(Box::new([Field::new(
                "node",
                "Query.node",
                Type::Abstract(variants),
            )])),
        }));
        let data = OperationSchema::new(operation).unwrap().data;
        let node = &data["properties"]["node"];
        if exclusive {
            assert_eq!(node["discriminator"]["propertyName"], "kind");
            assert_eq!(node["oneOf"].as_array().unwrap().len(), 2);
            for native in ["Person", "Team"] {
                let reference = format!("#/$defs/Variant.{native}");
                assert_eq!(node["discriminator"]["mapping"][native], reference);
                assert_eq!(
                    data["$defs"][format!("Variant.{native}")]["properties"]["kind"]["const"],
                    native
                );
            }
        } else {
            assert!(node.get("discriminator").is_none());
            assert_eq!(node["anyOf"].as_array().unwrap().len(), 2);
        }
    }
}

#[test]
fn openapi_composition_relocates_recursive_references() {
    use schema::operations::people;
    let projection = Projection::field(&people::CONTRACT, "result").unwrap();
    let mut document = gqlift_openapi::Document::new("People", "1");
    let errors = serde_json::Map::from_iter([(
        "default".into(),
        json!({"description":"Application error"}),
    )]);
    document
        .route(
            gqlift_openapi::Method::Post,
            people::CONTRACT.name,
            &gqlift_openapi::Endpoint::<people::Op>::new("/people", &[])
                .unwrap()
                .project(projection.descriptor().name)
                .unwrap(),
            gqlift_openapi::EndpointMetadata {
                responses: errors,
                ..gqlift_openapi::EndpointMetadata::default()
            },
        )
        .unwrap();
    assert!(
        document
            .route(
                gqlift_openapi::Method::Post,
                people::CONTRACT.name,
                &gqlift_openapi::Endpoint::<people::Op>::new("/people", &[]).unwrap(),
                gqlift_openapi::EndpointMetadata {
                    responses: serde_json::Map::new(),
                    ..gqlift_openapi::EndpointMetadata::default()
                },
            )
            .is_err()
    );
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
        document["components"]["schemas"]["Filter"]["properties"]["next"]["anyOf"][0]["$ref"],
        "#/components/schemas/Filter"
    );
    assert_eq!(
        document["components"]["schemas"]["People.ResponseBody"]["type"],
        "array"
    );
}

mod fragment_namespace {
    use gqlift::contract::{Documentation, Field, Operation, OperationType, Type, Variant};
    use gqlift_openapi::{Document, Endpoint, Method};
    use serde_json::json;

    const PERSON_TAG: Field = Field {
        constant: Some("Person"),
        ..Field::new("kind", "Person.__typename", Type::Scalar("String"))
    };
    const TEAM_TAG: Field = Field {
        constant: Some("Team"),
        ..Field::new("kind", "Team.__typename", Type::Scalar("String"))
    };
    const INNER: Type = Type::Abstract(&[
        Variant {
            name: "Person",
            fragment: None,
            fields: &[PERSON_TAG],
        },
        Variant {
            name: "Team",
            fragment: None,
            fields: &[TEAM_TAG],
        },
    ]);
    static NAMED_FIELDS: &[Field] = &[Field::new(
        "result",
        "Query.result",
        Type::Object(&Variant {
            name: "Wrapper",
            fragment: Some("Search"),
            fields: &[Field::new("node", "Wrapper.node", INNER)],
        }),
    )];
    static ANONYMOUS_FIELDS: &[Field] = &[Field::new(
        "node",
        "Query.node",
        Type::Abstract(&[
            Variant {
                name: "Person",
                fragment: None,
                fields: &[
                    PERSON_TAG,
                    Field::new("id", "Person.id", Type::Scalar("String")),
                ],
            },
            Variant {
                name: "Team",
                fragment: None,
                fields: &[
                    TEAM_TAG,
                    Field::new("id", "Team.id", Type::Scalar("String")),
                ],
            },
        ]),
    )];
    struct Op<const NAMED: bool>;
    impl<const NAMED: bool> OperationType for Op<NAMED> {
        const CONTRACT: &'static Operation = &Operation {
            name: "Search",
            description: None,
            kind: gqlift::operation::Kind::Query,
            request_policy: false,
            variables: &[],
            scalars: &[],
            documentation: Documentation::EMPTY,
            fields: if NAMED {
                NAMED_FIELDS
            } else {
                ANONYMOUS_FIELDS
            },
        };
        type Inputs<'a> = ();
        fn decode(
            variables: &(impl gqlift::contract::EndpointInput + ?Sized),
        ) -> Result<(), gqlift::input::InputError> {
            variables.validate_for(Self::CONTRACT.variables)
        }
    }

    #[test]
    fn fragment_internal_discriminators_do_not_collide_with_endpoint_names() {
        for fragment_first in [false, true] {
            let mut document = Document::new("Names", "1");
            let named = Endpoint::<Op<true>>::new("/fragment", &[]).unwrap();
            let anonymous = Endpoint::<Op<false>>::new("/search", &[]).unwrap();
            if fragment_first {
                document
                    .route(
                        Method::Get,
                        "Named",
                        &named,
                        gqlift_openapi::EndpointMetadata::default(),
                    )
                    .unwrap();
            }
            document
                .route(
                    Method::Get,
                    "Search",
                    &anonymous,
                    gqlift_openapi::EndpointMetadata::default(),
                )
                .unwrap();
            if !fragment_first {
                document
                    .route(
                        Method::Get,
                        "Named",
                        &named,
                        gqlift_openapi::EndpointMetadata::default(),
                    )
                    .unwrap();
            }
            let value = document.into_json().unwrap();
            let schemas = &value["components"]["schemas"];
            let nested = &schemas["Search"]["properties"]["node"];
            let direct = &schemas["Search.ResponseBody"]["properties"]["node"];
            for native in ["Person", "Team"] {
                let nested_name = format!("Search.Fragment.Variant.{native}");
                let direct_name = format!("Search.Variant.{native}");
                let nested_ref = format!("#/components/schemas/{nested_name}");
                let direct_ref = format!("#/components/schemas/{direct_name}");
                assert_eq!(nested["discriminator"]["mapping"][native], nested_ref);
                assert_eq!(direct["discriminator"]["mapping"][native], direct_ref);
                assert!(
                    nested["oneOf"]
                        .as_array()
                        .unwrap()
                        .contains(&json!({"$ref":nested_ref}))
                );
                assert!(
                    direct["oneOf"]
                        .as_array()
                        .unwrap()
                        .contains(&json!({"$ref":direct_ref}))
                );
                assert_eq!(schemas[&nested_name]["required"], json!(["kind"]));
                assert_eq!(schemas[&direct_name]["required"], json!(["kind", "id"]));
            }
        }
    }
}

#[test]
fn application_components_validate_names_and_preserve_conflicts() {
    use gqlift_openapi::{Document, Endpoint, Method};
    use schema::operations::named_cards;
    let mut document = Document::new("Cards", "1");
    for name in ["", "bad/name", "bad name"] {
        assert_eq!(
            document
                .component(name, json!({}))
                .err()
                .unwrap()
                .to_string(),
            "Schema component names must match [A-Za-z0-9._-]+"
        );
    }
    assert_eq!(
        document
            .component("Bad", json!(1))
            .err()
            .unwrap()
            .to_string(),
        "Schema components must be objects or booleans"
    );
    document
        .component("Error", json!({"type":"object"}))
        .unwrap();
    document
        .component("Error", json!({"type":"object"}))
        .unwrap();
    document.component("Never", json!(false)).unwrap();
    assert_eq!(
        document
            .component("Error", json!(true))
            .err()
            .unwrap()
            .to_string(),
        "Conflicting schema component: Error"
    );
    document.component("PersonCard", json!(false)).unwrap();
    let endpoint = Endpoint::<named_cards::Op>::new("/cards", &[]).unwrap();
    assert_eq!(
        document
            .route(
                Method::Post,
                "Cards",
                &endpoint,
                gqlift_openapi::EndpointMetadata::default(),
            )
            .unwrap_err()
            .to_string(),
        "Conflicting schema component PersonCard between application component and endpoint Cards"
    );
    let value = document.into_json().unwrap();
    assert_eq!(
        value["components"]["schemas"]["Error"],
        json!({"type":"object"})
    );
    assert_eq!(value["paths"], json!({}));

    let mut document = Document::new("Cards", "1");
    document
        .route(
            Method::Post,
            "Cards",
            &endpoint,
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    assert_eq!(
        document
            .component("PersonCard", json!(false))
            .err()
            .unwrap()
            .to_string(),
        "Conflicting schema component: PersonCard"
    );
    assert_eq!(
        document.into_json().unwrap()["components"]["schemas"]["PersonCard"]["type"],
        "object"
    );
}
