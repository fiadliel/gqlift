//! Schema coordinates for aliases, conditions, and abstract types.

use super::*;

#[test]
fn contracts_keep_schema_coordinates_across_aliases_and_projection() {
    use gqlift::contract::Type;
    use schema::operations::{named_branch, people};

    let endpoint = gqlift_openapi::Endpoint::<people::Op>::builder("/people", &[])
        .project("result")
        .build()
        .unwrap();
    let roots = endpoint.contract().fields;
    assert_eq!(
        roots
            .iter()
            .map(|f| (f.name, f.coordinate, f.conditional))
            .collect::<Vec<_>>(),
        [
            ("result", "Query.people", false),
            ("count", "Query.count", false),
            ("maybe", "Query.missing", true),
        ]
    );

    let Type::Abstract(variants) = named_branch::CONTRACT.fields[0].ty else {
        panic!("expected Node variants");
    };
    let person = variants.iter().find(|v| v.name == "Person").unwrap();
    let label = person.fields.iter().find(|f| f.name == "label").unwrap();
    assert_eq!(label.coordinate, "Person.name");
}

#[test]
fn coordinates_preserve_aliases_and_propagate_selection_conditions() {
    use schema::operations::{correlated_card, people, skip_parent};

    assert_eq!(
        people::CONTRACT.coordinates().collect::<Vec<_>>(),
        [
            ("Query.people", false),
            ("Person.id", false),
            ("Person.name", false),
            ("Person.note", true),
            ("Query.count", false),
            ("Query.missing", true),
        ]
    );
    assert_eq!(
        correlated_card::CONTRACT.coordinates().collect::<Vec<_>>(),
        [
            ("Query.people", false),
            ("Person.id", false),
            ("Person.name", true),
            ("Query.people", true),
            ("Person.id", true),
            ("Person.name", true),
        ]
    );
    assert_eq!(
        skip_parent::CONTRACT.coordinates().collect::<Vec<_>>(),
        [("Query.people", true), ("Person.name", true)]
    );
}

#[test]
fn coordinates_visit_each_concrete_variant_in_contract_order() {
    use schema::operations::{r#abstract, create_person};

    assert_eq!(
        r#abstract::CONTRACT.coordinates().collect::<Vec<_>>(),
        [
            ("Query.node", false),
            ("Person.__typename", false),
            ("Person.id", false),
            ("Person.name", false),
        ]
    );
    assert_eq!(
        create_person::CONTRACT.coordinates().collect::<Vec<_>>(),
        [
            ("Mutation.createPerson", false),
            ("Person.id", false),
            ("Person.name", false),
            ("PersonExists.existingId", false),
            ("ValidationError.field", false),
            ("ValidationError.reason", false),
        ]
    );
}

#[test]
fn interface_selections_use_concrete_coordinates() {
    use gqlift::contract::Type;
    use schema::operations::r#abstract;

    let Type::Abstract(variants) = r#abstract::CONTRACT.fields[0].ty else {
        panic!("expected Node variants");
    };
    let person = variants.iter().find(|v| v.name == "Person").unwrap();
    let coordinate = |key| {
        person
            .fields
            .iter()
            .find(|f| f.name == key)
            .unwrap()
            .coordinate
    };
    assert_eq!(coordinate("id"), "Person.id");
    assert_eq!(coordinate("kind"), "Person.__typename");
}
