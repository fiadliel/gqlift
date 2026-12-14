//! Fixed-operation contracts and direct projection from completed columns.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "Test resolvers use the application API."
)]

use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    contract::{Projection, ProjectionError},
};
use gqlift_openapi::OperationSchema;
use serde_json::json;

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;
use std::{
    borrow::Cow,
    sync::atomic::{AtomicUsize, Ordering},
};

mod schema {
    gqlift::include_schema!("contracts.rs");
}

struct Person {
    id: String,
    name: String,
    note: Option<String>,
}
struct PersonExists {
    existing_id: String,
}
struct ValidationError {
    field: String,
    reason: String,
}
fn person() -> Person {
    Person {
        id: "1".into(),
        name: "Ada".into(),
        note: None,
    }
}
struct Api;
impl schema::Schema for Api {
    type Request = AtomicUsize;
    type Loaders = ();
    type ModelPerson = Person;
    type ModelPersonExists = PersonExists;
    type ModelValidationError = ValidationError;
}
impl schema::objects::person::Resolvers for Api {
    schema::objects::person::fields!(id, name, note);
}
impl schema::objects::person_exists::Resolvers for Api {
    schema::objects::person_exists::fields!(existing_id);
}
impl schema::objects::validation_error::Resolvers for Api {
    schema::objects::validation_error::fields!(field, reason);
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_echo_ids<'a>(
        &'a self,
        cx: schema::objects::query::context::EchoIds<'a, Self>,
    ) -> gqlift::Result<Vec<Cow<'a, str>>> {
        cx.response.vary("Accept-Language")?;
        cx.request.fetch_add(1, Ordering::Relaxed);
        cx.response
            .constrain_cache(gqlift::CachePolicy::public(std::time::Duration::from_secs(
                30,
            )));
        Ok(cx.args.ids.to_vec())
    }

    async fn resolve_people(
        &self,
        _cx: schema::objects::query::context::People<'_, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        Ok(vec![person()])
    }
    async fn resolve_node(
        &self,
        _cx: schema::objects::query::context::Node<'_, Self>,
    ) -> gqlift::Result<schema::interfaces::Node<Self>> {
        Ok(schema::interfaces::Node::Person(person()))
    }
    async fn resolve_count(
        &self,
        _cx: schema::objects::query::context::Count<'_, Self>,
    ) -> gqlift::Result<i32> {
        Ok(7)
    }
    async fn resolve_missing(
        &self,
        cx: schema::objects::query::context::Missing<'_, Self>,
    ) -> gqlift::Result<Option<Cow<'_, str>>> {
        cx.response.vary("X-Missing")?;
        Ok(None)
    }
    async fn resolve_fail(
        &self,
        _cx: schema::objects::query::context::Fail<'_, Self>,
    ) -> gqlift::Result<Option<Cow<'_, str>>> {
        Err(gqlift::ResolverError::builder()
            .message("failure")
            .code("test_failure")
            .source(std::io::Error::other("private backend failure"))
            .build())
    }
    async fn resolve_score(
        &self,
        _cx: schema::objects::query::context::Score<'_, Self>,
    ) -> gqlift::Result<gqlift::scalars::BoundedU32<1, 10>> {
        Ok(gqlift::scalars::BoundedU32::new(7).unwrap())
    }
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_update(
        &self,
        cx: schema::objects::mutation::context::Update<'_, Self>,
    ) -> gqlift::Result<Person> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(person())
    }
    async fn resolve_audit(
        &self,
        cx: schema::objects::mutation::context::Audit<'_, Self>,
    ) -> gqlift::Result<i32> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(1)
    }
    async fn resolve_create_person(
        &self,
        cx: schema::objects::mutation::context::CreatePerson<'_, Self>,
    ) -> gqlift::Result<schema::unions::CreatePersonResult<Self>> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(match cx.args.name {
            "exists" => schema::unions::CreatePersonResult::PersonExists(PersonExists {
                existing_id: "1".into(),
            }),
            "" => schema::unions::CreatePersonResult::ValidationError(ValidationError {
                field: "name".into(),
                reason: "must not be empty".into(),
            }),
            name => schema::unions::CreatePersonResult::Person(Person {
                id: "2".into(),
                name: name.to_owned(),
                note: None,
            }),
        })
    }
}

#[path = "support/openapi.rs"]
mod openapi;

#[path = "support/scalar_parameters.rs"]
mod scalar_parameters;
pub use scalar_parameters::Codec;

#[path = "support/http_bindings.rs"]
mod http_bindings;

#[path = "support/endpoint_inputs.rs"]
mod endpoint_inputs;

#[path = "support/endpoint_status.rs"]
mod endpoint_status;

#[test]
fn contracts_keep_schema_coordinates_across_aliases_and_projection() {
    use gqlift::contract::Type;
    use schema::operations::{named_branch, people};

    let endpoint = gqlift_openapi::Endpoint::<people::Op>::new("/people", &[])
        .unwrap()
        .project("result")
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

#[test]
fn projection_encodes_the_same_subtree_with_conditional_children() {
    use schema::operations::people as op;
    for details in [false, true] {
        let variables = json!({"details": details});
        let inputs = op::decode(&variables).unwrap();
        let state = AtomicUsize::new(0);
        let context = ResolverContext::borrowed(&state, &());
        let mut storage = op::Storage::default();
        let response = block_on(op::execute(&Api, context, &inputs, &mut storage));
        let projection = Projection::field(&op::CONTRACT, "result").unwrap();
        let mut bytes = Vec::with_capacity(1024);
        response
            .encode_projected_into(&projection, &mut bytes)
            .unwrap();
        let actual: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        bytes.clear();
        response.encode_into(&mut bytes).unwrap();
        let complete: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(actual, complete["data"]["result"]);
        bytes.clear();
        response.encode_success_into(&mut bytes).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            complete["data"]
        );
        assert_eq!(actual[0].get("note").is_some(), details);
        assert!(Projection::field(&op::CONTRACT, "people").is_err());
        assert!(Projection::field(&op::CONTRACT, "maybe").is_err());
        assert!(Projection::field(&op::CONTRACT, "count").is_ok());
    }
}

#[test]
fn null_and_errors_remain_distinct_and_wrong_operations_do_not_write() {
    use schema::operations::{failed, null};
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut storage = null::Storage::default();
    let variables = json!({});
    let inputs = null::decode(&variables).unwrap();
    let response = block_on(null::execute(&Api, context, &inputs, &mut storage));
    let projection = Projection::field(&null::CONTRACT, "missing").unwrap();
    let mut bytes = Vec::new();
    response
        .encode_projected_into(&projection, &mut bytes)
        .unwrap();
    assert_eq!(bytes, b"null");
    bytes.clear();
    let other = Projection::field(&failed::CONTRACT, "count").unwrap();
    std::assert_matches!(
        response.encode_projected_into(&other, &mut bytes),
        Err(ProjectionError::WrongOperation)
    );
    assert_eq!(bytes, b"");
    let mut storage = failed::Storage::default();
    let response = block_on(failed::execute(&Api, context, &mut storage));
    std::assert_matches!(
        response.encode_projected_into(&other, &mut bytes),
        Err(ProjectionError::Execution)
    );
    assert_eq!(bytes, b"");
    assert_eq!(response.errors().len(), 1);
    let error_storage = response.errors().as_ptr();
    let error = response
        .encode_endpoint_into(
            gqlift::contract::EndpointEncoding::builder(&mut bytes)
                .projection(&other)
                .build(),
        )
        .unwrap_err();
    let gqlift::contract::ExecutionError::Fields { errors } = error else {
        panic!("{error:?}")
    };
    assert_eq!(errors.as_ptr(), error_storage);
    assert_eq!(errors[0].error.code(), Some("test_failure"));

    let rejected: gqlift::Response<failed::Data<'_>> = gqlift::wiring::introspection_disabled();
    std::assert_matches!(
        rejected.encode_projected_into(&other, &mut bytes),
        Err(ProjectionError::Execution)
    );
    assert!(rejected.request_error().is_some());
    let aborted: gqlift::Response<failed::Data<'_>> =
        gqlift::wiring::aborted(gqlift::ResolverError::new("stopped", "test_abort"));
    std::assert_matches!(
        aborted.encode_projected_into(&other, &mut bytes),
        Err(ProjectionError::Execution)
    );
    assert_eq!(bytes, b"");
}

#[test]
fn mutation_projection_preserves_other_root_side_effects() {
    use schema::operations::{conditional_update, update};
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut storage = update::Storage::default();
    let response = block_on(update::execute(&Api, context, &mut storage));
    let projection = Projection::field(&update::CONTRACT, "result").unwrap();
    let mut bytes = Vec::new();
    response
        .encode_projected_into(&projection, &mut bytes)
        .unwrap();
    assert_eq!(state.load(Ordering::Relaxed), 2);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        json!({"id":"1","name":"Ada"})
    );
    let variables = json!({"show":false});
    let inputs = conditional_update::decode(&variables).unwrap();
    let mut storage = conditional_update::Storage::default();
    let response = block_on(conditional_update::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    let projection = Projection::field(&conditional_update::CONTRACT, "result").unwrap();
    bytes.clear();
    response
        .encode_projected_into(&projection, &mut bytes)
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        json!({"id":"1"})
    );
    assert_eq!(state.load(Ordering::Relaxed), 3);
}

#[test]
fn abstract_and_custom_scalar_values_encode_directly() {
    use schema::operations::scalar as op;
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut bytes = Vec::new();
    {
        use schema::operations::r#abstract as op;
        let mut storage = op::Storage::default();
        let response = block_on(op::execute(&Api, context, &mut storage));
        response
            .encode_projected_into(
                &Projection::field(&op::CONTRACT, "node").unwrap(),
                &mut bytes,
            )
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            json!({"kind":"Person","id":"1","name":"Ada"})
        );
    }
    bytes.clear();
    let mut storage = op::Storage::default();
    let response = block_on(op::execute(&Api, context, &mut storage));
    response
        .encode_projected_into(
            &Projection::field(&op::CONTRACT, "score").unwrap(),
            &mut bytes,
        )
        .unwrap();
    assert_eq!(bytes, b"7");
}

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
fn location_templates_use_completed_fields_without_decoding_the_body() {
    use gqlift_openapi::{Endpoint, Response};
    use schema::operations::update;

    let endpoint = Endpoint::<update::Op>::new("/people", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .with_responses(vec![Response::json(201).location("/people/{id}")])
        .unwrap();
    assert!(endpoint.has_automatic_response());
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut output = block_on(endpoint.run(&Api, context).call()).unwrap();
    assert_eq!(output.fields["id"].as_deref(), Some("1"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.body).unwrap(),
        json!({"id":"1", "name":"Ada"})
    );
    // Header construction uses captured columns, independent of JSON encoding.
    output.body = b"opaque bytes".to_vec();
    let response = endpoint.respond(output).call().unwrap();
    assert_eq!(response.status().as_u16(), 201);
    assert_eq!(response.headers()["location"], "/people/1");
    assert_eq!(response.body(), b"opaque bytes");
}

#[test]
fn location_capture_respects_response_size_limits() {
    use gqlift::{
        contract::ResponseFieldValues,
        execution::{ExecutionBudget, ExecutionLimits},
    };
    use gqlift_openapi::{Endpoint, Response};
    use schema::operations::update;

    let endpoint = Endpoint::<update::Op>::new("/people", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .with_responses(vec![Response::json(201).location("/people/{id}")])
        .unwrap();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(4).build());
    let mut fields = ResponseFieldValues::from_iter([("id".into(), None)]);
    let mut bytes = b"prefix:".to_vec();
    assert!(
        block_on(
            endpoint
                .run_into(&Api, context.with_budget(&budget), &mut bytes)
                .fields(&mut fields)
                .call()
        )
        .is_err()
    );
    assert_eq!(bytes, b"prefix:");
    assert_eq!(fields["id"], None);
}

#[test]
fn location_templates_support_response_aliases_and_abstract_branches() {
    use gqlift_openapi::{Endpoint, Response};
    use schema::operations::{create_person, named_branch};
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let endpoint = Endpoint::<named_branch::Op>::new("/person", &[])
        .unwrap()
        .project("node")
        .unwrap()
        .with_responses(vec![Response::json(200).location("/people/{label}")])
        .unwrap();
    endpoint.validate_http().unwrap();
    let output = block_on(endpoint.run(&Api, context).call()).unwrap();
    assert_eq!(
        endpoint.respond(output).call().unwrap().headers()["location"],
        "/people/Ada"
    );

    let endpoint = Endpoint::<create_person::Op>::new("/people", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .branch("Person", Response::json(201).location("/people/{id}"))
        .unwrap()
        .branch("PersonExists", Response::json(409))
        .unwrap()
        .branch("ValidationError", Response::json(422))
        .unwrap();
    assert!(endpoint.has_automatic_response());
    for (name, status, location) in [("Ada", 201, Some("/people/2")), ("exists", 409, None)] {
        let body = json!({"name":name});
        let output = block_on(endpoint.run(&Api, context).body(&body).call()).unwrap();
        let response = endpoint.respond(output).call().unwrap();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(
            response
                .headers()
                .get("location")
                .map(|value| value.to_str().unwrap()),
            location
        );
    }
}

#[test]
fn location_templates_reject_unselected_nullable_and_non_object_fields() {
    use gqlift_openapi::{Endpoint, Response};
    use schema::operations::{conditional_update, scalar, update};
    for name in ["missing", "note", "result"] {
        let endpoint = Endpoint::<update::Op>::new("/people", &[])
            .unwrap()
            .project("result")
            .unwrap()
            .with_responses(vec![
                Response::json(201).location(format!("/people/{{{name}}}")),
            ])
            .unwrap();
        assert!(endpoint.validate_http().is_err());
    }
    let endpoint = Endpoint::<conditional_update::Op>::new("/people", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .with_responses(vec![Response::json(201).location("/people/{name}")])
        .unwrap();
    assert!(endpoint.validate_http().is_err());
    let endpoint = Endpoint::<scalar::Op>::new("/scalar", &[])
        .unwrap()
        .project("score")
        .unwrap()
        .with_responses(vec![Response::json(200).location("/people/{id}")])
        .unwrap();
    assert!(endpoint.validate_http().is_err());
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
fn schemas_share_projection_and_coercion_semantics() {
    use schema::operations::{r#abstract, people, scalar};
    let projection = Projection::field(&people::CONTRACT, "result").unwrap();
    let schema = OperationSchema::with_projection(&people::CONTRACT, Some(&projection)).unwrap();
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
    let other = Projection::field(&scalar::CONTRACT, "score").unwrap();
    assert!(OperationSchema::with_projection(&people::CONTRACT, Some(&other)).is_err());
    let scalar_schema = OperationSchema::new(&scalar::CONTRACT).unwrap();
    assert_eq!(scalar_schema.data["$defs"]["Score"]["maximum"], 10);
    let projection = Projection::field(&r#abstract::CONTRACT, "node").unwrap();
    let schema =
        OperationSchema::with_projection(&r#abstract::CONTRACT, Some(&projection)).unwrap();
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

#[test]
#[ignore = "Run alone: allocation counters are process-wide"]
fn projection_encoding_allocates_nothing_with_a_reusable_buffer() {
    use schema::operations::people as op;
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let variables = json!({"details":true});
    let inputs = op::decode(&variables).unwrap();
    let mut storage = op::Storage::default();
    let response = block_on(op::execute(&Api, context, &inputs, &mut storage));
    let mut output = Vec::with_capacity(1024);
    let region = stats_alloc::Region::new(ALLOCATOR);
    let projection = Projection::field(&op::CONTRACT, "result").unwrap();
    for _ in 0..1000 {
        output.clear();
        response
            .encode_projected_into(&projection, &mut output)
            .unwrap();
        std::hint::black_box(&output);
    }
    let projected = region.change();
    let region = stats_alloc::Region::new(ALLOCATOR);
    for _ in 0..1000 {
        output.clear();
        response.encode_into(&mut output).unwrap();
        std::hint::black_box(&output);
    }
    let graphql = region.change();
    assert_eq!((projected.allocations, projected.reallocations), (0, 0));
    assert_eq!((graphql.allocations, graphql.reallocations), (0, 0));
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
    let endpoint = gqlift_openapi::Endpoint::<shared_cards::Op>::new("/cards", &[])
        .unwrap()
        .project("first")
        .unwrap();
    let mut server = McpServer::new("cards", "1");
    server
        .register(
            Tool::<shared_cards::Op>::new()
                .name("cards")
                .project("first")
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

fn mcp_rpc(
    server: &gqlift_mcp::McpServer<Api, AtomicUsize, ()>,
) -> impl Fn(&str, serde_json::Value) -> serde_json::Value + '_ {
    use gqlift_mcp::JsonRpcOutcome;
    use serde_json::Value;
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    move |method: &str, mut params: Value| {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": gqlift_mcp::PROTOCOL_VERSION,
            "io.modelcontextprotocol/clientCapabilities": {}
        });
        let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        let JsonRpcOutcome::Response(mut response) =
            block_on(server.handle_jsonrpc(body.to_string().as_bytes(), &Api, &context))
        else {
            panic!("expected JSON-RPC response");
        };
        response["result"].take()
    }
}

struct McpErrorReply {
    bytes: Vec<u8>,
    limited: bool,
    allocated: usize,
}

fn mcp_error_call(
    missing: &str,
    name: &str,
    arguments: &serde_json::Value,
) -> impl Fn(bool, usize) -> McpErrorReply + use<> {
    use gqlift::execution::{ExecutionBudget, ExecutionLimits};
    use gqlift_mcp::{JsonRpcOutcome, McpServer, Tool};
    use schema::operations::{failed, find};

    let mut server = McpServer::new("contracts", "1");
    server
        .register(
            Tool::<find::Op>::new()
                .project("missing")
                .unwrap()
                .name("find")
                .on_null(missing),
        )
        .unwrap();
    server
        .register(Tool::<failed::Op>::new().name("fail"))
        .unwrap();
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    let id = "a\n\"\\🦀";
    let body = serde_json::to_vec(&json!({
        "jsonrpc":"2.0", "id":id, "method":"tools/call",
        "params":{"name":name, "arguments":arguments, "_meta":{
            "io.modelcontextprotocol/protocolVersion":gqlift_mcp::PROTOCOL_VERSION,
            "io.modelcontextprotocol/clientCapabilities":{}
        }}
    }))
    .unwrap();
    move |direct, cap| {
        let budget =
            ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(cap).build());
        let region = stats_alloc::Region::new(ALLOCATOR);
        let bytes = if direct {
            let JsonRpcOutcome::Response(bytes) = block_on(server.encode_jsonrpc_with_metadata(
                &body,
                &gqlift_mcp::RequestMetadata::default(),
                &Api,
                context.with_budget(&budget),
            )) else {
                panic!("expected encoded tool error")
            };
            bytes
        } else {
            let JsonRpcOutcome::Response(value) =
                block_on(server.handle_jsonrpc(&body, &Api, context.with_budget(&budget)))
            else {
                panic!("expected tool error")
            };
            serde_json::to_vec(&value).unwrap()
        };
        let allocated = region.change().bytes_allocated;
        let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["isError"], true);
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        let payload: serde_json::Value = serde_json::from_str(text).unwrap();
        let limited = payload["errors"][0]["extensions"]["resource"] == "response_bytes";
        assert_eq!(budget.stats().stopped, limited);
        assert_eq!(
            budget.stats().response_bytes,
            if limited { 0 } else { bytes.len() }
        );
        McpErrorReply {
            bytes,
            limited,
            allocated,
        }
    }
}

#[test]
fn mcp_error_budget_counts_escaped_text_and_id() {
    for call in [
        mcp_error_call("\0\"\\🌱", "find", &json!({"state":"ACTIVE"})),
        mcp_error_call("", "find", &json!({"unexpected\n":"BAD"})),
        mcp_error_call("", "fail", &json!({})),
    ] {
        for direct in [true, false] {
            let baseline = call(direct, usize::MAX);
            assert!(!baseline.limited);
            let size = baseline.bytes.len();
            assert_eq!(call(direct, size).bytes, baseline.bytes);
            assert!(call(direct, size - 1).limited);
            assert!(call(direct, 0).limited);
        }
    }
}

#[test]
#[ignore = "Run alone: allocation counters are process-wide"]
fn mcp_error_budget_bounds_diagnostic_allocations() {
    let large = "\0".repeat(65536);
    let missing = mcp_error_call(&large, "find", &json!({"state":"ACTIVE"}));
    let unknown = mcp_error_call("", "find", &json!({(large): 1}));
    for direct in [true, false] {
        let reply = missing(direct, 128);
        assert!(reply.limited);
        let allocated = reply.allocated;
        assert!(allocated < 32768, "not found allocated {allocated} bytes");
        // Parsing and retaining the unknown key still costs input-sized storage.
        let reply = unknown(direct, 128);
        assert!(reply.limited);
        let allocated = reply.allocated;
        assert!(
            allocated < 1024 * 1024,
            "unknown argument allocated {allocated} bytes"
        );
    }
}

#[test]
fn mcp_input_root_matches_discovery_execution_and_diagnostics() {
    use gqlift_mcp::{McpServer, Tool};
    use schema::operations::{find, people, search_by_title};
    use serde_json::Value;

    let mut server = McpServer::new("contracts", "1");
    assert!(Tool::<find::Op>::new().input_root("state").is_err());
    assert!(Tool::<people::Op>::new().input_root("filter").is_err());
    let search = || Tool::<search_by_title::Op>::new().name("search");
    assert!(search().input_root("wrong").is_err());
    server
        .register(search().input_root("input").unwrap())
        .unwrap();

    let rpc = mcp_rpc(&server);
    let list = rpc("tools/list", json!({}));
    let flat = &list["tools"][0]["inputSchema"];
    assert_eq!(flat["type"], "object");
    assert_eq!(flat["required"], json!(["title"]));
    assert_eq!(flat["properties"]["title"]["description"], "Display title.");
    assert!(flat["properties"].get("input").is_none());
    assert_eq!(
        flat["$defs"]["Lookup"]["properties"]["next"],
        flat["properties"]["next"]
    );
    assert!(
        flat["properties"]["next"]
            .to_string()
            .contains("#/$defs/Lookup")
    );
    let call = |arguments: Value| rpc("tools/call", json!({"name":"search","arguments":arguments}));
    assert!(call(json!({"title":"Ada"}))["structuredContent"]["people"].is_array());
    for (arguments, field, message) in [
        (
            json!({"input":{"title":"Ada"}}),
            "input",
            r#"Argument "input" is not allowed."#,
        ),
        (json!({}), "title", r#"Argument "title" is required."#),
        (
            json!({"title":"Ada","status":"INVALID"}),
            "status",
            r#"Argument "status" must be one of "ACTIVE", "ARCHIVED"."#,
        ),
    ] {
        let response = call(arguments);
        assert_eq!(response["isError"], true);
        let payload: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["errors"][0]["message"], message);
        assert_eq!(
            payload["errors"][0]["extensions"]["inputPath"],
            json!([field])
        );
    }
}

#[test]
fn mcp_argument_descriptions_diagnostics_and_nullable_results() {
    use gqlift_mcp::{McpServer, Tool};
    use schema::operations::{find, people};
    use serde_json::Value;

    let mut server = McpServer::new("contracts", "1");
    assert!(
        server
            .register(Tool::<find::Op>::new().on_null("Missing"))
            .is_err()
    );
    assert!(
        server
            .register(
                Tool::<people::Op>::new()
                    .project("count")
                    .unwrap()
                    .on_null("Missing")
            )
            .is_err()
    );
    let tool = || Tool::<find::Op>::new().project("missing").unwrap();
    server
        .register(tool().name("find").on_null("No match."))
        .unwrap();
    server.register(tool().name("optional")).unwrap();
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    assert!(matches!(
        block_on(server.call_tool("find", &json!({"state":"ACTIVE"}), &Api, &context)),
        Err(gqlift_mcp::CallError::NotFound { message }) if message == "No match."
    ));
    let rpc = mcp_rpc(&server);
    let list = rpc("tools/list", json!({}));
    let tools = &list["tools"];
    assert_eq!(
        tools[0]["inputSchema"]["properties"]["state"]["description"],
        "Status to find."
    );
    assert_eq!(tools[0]["outputSchema"]["type"], "string");
    assert_eq!(tools[1]["outputSchema"]["type"], json!(["string", "null"]));

    let error = |arguments: Value| {
        let result = rpc("tools/call", json!({"name":"find","arguments":arguments}));
        assert_eq!(result["isError"], true);
        assert!(result.get("structuredContent").is_none());
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let invalid = error(json!({"state":"BAD"}));
    assert_eq!(invalid["error"], "invalid_input");
    assert_eq!(
        invalid["errors"][0],
        json!({
            "message": r#"Argument "state" must be one of "ACTIVE", "ARCHIVED"."#,
            "extensions":{"code":"input_enum_value","inputPath":["state"]}
        })
    );
    let missing = error(json!({"state":"ACTIVE"}));
    assert_eq!(missing["error"], "not_found");
    assert_eq!(missing["errors"][0]["message"], "No match.");
    let optional = rpc("tools/call", json!({"name":"optional","arguments":{}}));
    assert_eq!(optional.get("structuredContent"), Some(&Value::Null));
    assert_ne!(optional["isError"], true);
}

#[test]
fn body_root_reports_unknown_wrapper_before_missing_required_fields() {
    use gqlift_openapi::{Binding, Endpoint};
    let endpoint = Endpoint::<schema::operations::search_by_title::Op>::new(
        "/",
        &[Binding::BodyRoot { variable: "input" }],
    )
    .unwrap();
    let body = json!({"input":{"title":"Ada"}});
    let error = endpoint
        .bind(&[], &[], Some(&body))
        .unwrap()
        .decode()
        .unwrap_err();
    let diagnostic = endpoint.input_diagnostic(&error);
    assert_eq!(diagnostic.code, "input_unknown_field");
    assert_eq!(diagnostic.detail, r#"Body field "input" is not allowed."#);
    assert_eq!(json!(diagnostic.path), json!(["body", "input"]));
}

#[test]
fn flat_tool_schema_preserves_one_of_descriptions_and_named_definitions() {
    use gqlift_mcp::{McpServer, Tool};
    use schema::operations::pick_person;
    let mut server: McpServer<Api, AtomicUsize, ()> = McpServer::new("contracts", "1");
    server
        .register(Tool::<pick_person::Op>::new().input_root("input").unwrap())
        .unwrap();
    let schema = &server.tools().next().unwrap().input_schema;
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["description"], "How to find a person.");
    assert_eq!(
        schema["$defs"]["Choice"]["description"],
        "Choose one lookup key."
    );
    assert_eq!(schema["oneOf"].as_array().unwrap().len(), 3);
    assert_eq!(schema["oneOf"], schema["$defs"]["Choice"]["oneOf"]);
}

#[test]
fn flat_tool_schema_rejects_a_foreign_descriptor_with_matching_names() {
    use gqlift::wiring::input::{Expr, Object, Type, Variable};
    use gqlift_openapi::ObjectInput;
    use schema::operations::search_by_title;

    static FOREIGN: Variable = Variable {
        name: "input",
        ty: Type::Object(|| &Object {
            name: "Lookup",
            fields: &[],
            one_of: false,
        }),
        default: Expr::Missing,
    };
    let root = ObjectInput::new(&FOREIGN).unwrap();
    let result = OperationSchema::for_tool(&search_by_title::CONTRACT, None, Some(root), false);
    assert!(
        matches!(result, Err(error) if error.to_string().contains("Input root does not match"))
    );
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
