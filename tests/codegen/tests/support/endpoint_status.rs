//! One success declaration drives runtime status and the generated response metadata.

use std::{assert_matches, collections::BTreeMap};

use gqlift_openapi::{
    ContractError, Document, Endpoint, EndpointMetadata, EndpointOutput, Error, Method, Response,
};
use serde_json::json;

use super::{openapi, schema::operations::update};

#[path = "../../../support/http_response_cases.rs"]
mod response_cases;

#[test]
fn runtime_success_statuses_reject_bodyless_reserved_and_non_success_responses() {
    for &status in response_cases::INVALID_JSON_SUCCESS_STATUSES {
        assert_matches!(Endpoint::<update::Op>::new("/status", &[]).unwrap().with_responses(vec![gqlift_openapi::Response::json(status)]).err(),
            Some(Error::Contract { source: ContractError::ResponseStatus { status: rejected } }) if rejected == status);
    }
    assert_matches!(
        Endpoint::<super::schema::operations::null::Op>::new("/query", &[])
            .unwrap()
            .with_responses(vec![gqlift_openapi::Response::json(294)])
            .err(),
        Some(Error::Contract {
            source: ContractError::ResponseStatus { status: 294 }
        })
    );
    for &status in response_cases::VALID_JSON_SUCCESS_STATUSES {
        let endpoint = Endpoint::<update::Op>::new("/status", &[])
            .unwrap()
            .with_responses(vec![gqlift_openapi::Response::json(status)])
            .unwrap();
        assert_eq!(endpoint.responses()[0].status, status);
    }
}

#[test]
fn success_status_moves_the_schema_examples_and_headers_together() {
    for status in [200, 201, 202, 203] {
        let endpoint = Endpoint::<update::Op>::new("/status", &[])
            .unwrap()
            .with_responses(vec![gqlift_openapi::Response::json(status)])
            .unwrap()
            .project("result")
            .unwrap();
        let endpoint = endpoint
            .with_responses(vec![
                gqlift_openapi::Response::json(status)
                    .example("person", json!({"value":{"id":"1","name":"Ada"}}))
                    .header(
                        "Location",
                        json!({"schema":{"type":"string","format":"uri-reference"}}),
                    ),
            ])
            .unwrap();
        let metadata = EndpointMetadata::default();
        let mut document = Document::new("Statuses", "1");
        document
            .route(Method::Post, "Success", &endpoint, metadata)
            .unwrap();
        let document = document.into_json().unwrap();
        let responses = &document["paths"]["/status"]["post"]["responses"];
        assert_eq!(responses.as_object().unwrap().len(), 1);
        let response = &responses[status.to_string()];
        assert_eq!(
            response["content"]["application/json"]["examples"]["person"]["value"]["id"],
            "1"
        );
        assert_eq!(
            response["headers"]["Location"]["schema"]["format"],
            "uri-reference"
        );
        let reference = response["content"]["application/json"]["schema"]["$ref"]
            .as_str()
            .unwrap();
        let schema = document
            .pointer(reference.strip_prefix('#').unwrap())
            .unwrap();
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["id"].is_object());
    }
}

#[test]
fn error_metadata_cannot_claim_success_responses_and_rejection_is_atomic() {
    for status in ["200", "201", "202", "204", "2XX", "2xx"] {
        let endpoint = Endpoint::<update::Op>::new("/status", &[])
            .unwrap()
            .with_responses(vec![gqlift_openapi::Response::json(201)])
            .unwrap();
        let mut document = Document::new("Statuses", "1");
        let result = document.route(
            Method::Post,
            "Success",
            &endpoint,
            EndpointMetadata {
                responses: serde_json::Map::from_iter([(
                    status.into(),
                    json!({"description":"Override"}),
                )]),
                ..EndpointMetadata::default()
            },
        );
        assert_matches!(result, Err(Error::ResponseOverride { status: rejected }) if rejected == status);
        document
            .route(
                Method::Post,
                "Success",
                &endpoint,
                EndpointMetadata::default(),
            )
            .unwrap();
        let value = document.into_json().unwrap();
        let responses = &value["paths"]["/status"]["post"]["responses"];
        assert_eq!(responses.as_object().unwrap().len(), 1);
        assert_eq!(responses["201"]["description"], "Successful operation data");
    }
}

fn output() -> EndpointOutput {
    EndpointOutput {
        fields: BTreeMap::default(),
        body: br#"{"id":"1","name":"Ada"}"#.to_vec(),
        cache_policy: gqlift::CachePolicy::NoStore,
        vary: gqlift::Vary::new(),
        typename: None,
        is_null: false,
    }
}

#[test]
fn response_alternatives_share_the_projection_but_own_their_headers_and_examples() {
    let endpoint = Endpoint::<update::Op>::new("/upsert", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .with_responses(vec![
            Response::json(200).example("updated", json!({"value":{"id":"1","name":"Ada"}})),
            Response::json(201).header(
                "Location",
                json!({"required":true,"schema":{"type":"string"}}),
            ),
            Response::empty(204),
        ])
        .unwrap();
    let document = openapi::document("Upsert", Method::Put, "Upsert", &endpoint);
    let responses = &document["paths"]["/upsert"]["put"]["responses"];
    assert_eq!(responses.as_object().unwrap().len(), 3);
    assert_eq!(
        responses["200"]["content"]["application/json"]["schema"],
        responses["201"]["content"]["application/json"]["schema"]
    );
    assert!(responses["200"]["headers"].get("Location").is_none());
    assert_eq!(
        responses["200"]["headers"]["Cache-Control"]["required"],
        true
    );
    assert!(
        responses["201"]["content"]["application/json"]
            .get("examples")
            .is_none()
    );
    assert!(responses["204"].get("content").is_none());
    assert_matches!(
        endpoint.respond(output()).call(),
        Err(Error::ResponseSelection)
    );
    assert_matches!(
        endpoint.respond(output()).status(202).call(),
        Err(Error::UndeclaredResponse { status: 202 })
    );
    assert_matches!(
        endpoint.respond(output()).status(201).call(),
        Err(Error::MissingResponseHeader { status: 201, .. })
    );
    let headers = [("location".parse().unwrap(), "/people/1".parse().unwrap())]
        .into_iter()
        .collect();
    let created = endpoint
        .respond(output())
        .status(201)
        .headers(headers)
        .call()
        .unwrap();
    assert_eq!(created.status().as_u16(), 201);
    assert_eq!(created.body(), output().body);
    assert_eq!(created.headers()["Location"], "/people/1");
    let empty = endpoint.respond(output()).status(204).call().unwrap();
    assert_eq!(empty.body(), b"");
    assert!(!empty.headers().contains_key("content-type"));
    assert_eq!(empty.headers()["cache-control"], "no-store");
    let mut unconstrained = output();
    unconstrained.cache_policy = gqlift::CachePolicy::public(std::time::Duration::from_secs(60));
    assert_eq!(
        endpoint
            .respond(unconstrained)
            .status(200)
            .call()
            .unwrap()
            .headers()["cache-control"],
        "no-store"
    );
}

#[test]
fn response_contracts_reject_ambiguous_and_invalid_declarations() {
    let endpoint = || Endpoint::<update::Op>::new("/upsert", &[]).unwrap();
    for (case, responses) in response_cases::invalid_response_contracts() {
        assert!(endpoint().with_responses(responses).is_err(), "{case}");
    }
    for &status in response_cases::VALID_EMPTY_GET_STATUSES {
        let endpoint = Endpoint::<super::schema::operations::null::Op>::new("/empty", &[])
            .unwrap()
            .with_method(Method::Get)
            .unwrap()
            .with_responses(vec![Response::empty(status)])
            .unwrap();
        assert_eq!(endpoint.respond(output()).call().unwrap().body(), b"");
    }
}

#[test]
fn manual_not_modified_requires_get_and_a_200_alternative() {
    let endpoint = |method, responses| {
        Endpoint::<super::schema::operations::null::Op>::new("/conditional", &[])
            .unwrap()
            .with_method(method)
            .unwrap()
            .with_responses(responses)
            .unwrap()
    };
    for responses in response_cases::not_modified_without_ok() {
        let invalid = endpoint(Method::Get, responses);
        assert!(!invalid.has_automatic_response());
        assert_matches!(
            invalid.respond(output()).call(),
            Err(Error::Contract {
                source: ContractError::NotModifiedRequiresOk
            })
        );
    }
    let responses = vec![Response::json(200), Response::empty(304)];
    assert_matches!(
        endpoint(Method::Post, responses.clone()).validate_http(),
        Err(Error::Contract {
            source: ContractError::NotModifiedRequiresGet
        })
    );
    let manual = endpoint(Method::Get, responses);
    assert_matches!(
        manual.respond(output()).call(),
        Err(Error::ResponseSelection)
    );
    let response = manual.respond(output()).status(304).call().unwrap();
    assert_eq!(response.status().as_u16(), 304);
    assert_eq!(response.body(), b"");
}

#[test]
fn protocol_request_headers_are_described_without_graphql_variables() {
    let endpoint = Endpoint::<super::schema::operations::null::Op>::new("/conditional", &[]).unwrap()
        .with_method(Method::Get).unwrap()
        .with_responses(vec![Response::json(200), Response::empty(304)]).unwrap()
        .with_request_headers(serde_json::Map::from_iter([("If-None-Match".into(), json!({"description":"Cached representation validators", "required":false, "schema":{"type":"string"}}))])).unwrap();
    let document = openapi::document("Conditional", Method::Get, "Conditional", &endpoint);
    let operation = &document["paths"]["/conditional"]["get"];
    assert_eq!(operation["parameters"][0]["in"], "header");
    assert_eq!(operation["parameters"][0]["name"], "If-None-Match");
    assert!(operation.get("requestBody").is_none());
    assert!(operation["responses"]["304"].get("content").is_none());
}

#[test]
fn generated_response_alternatives_preserve_headers_examples_and_request_parameters() {
    let endpoint = update::endpoints::upsert().unwrap();
    assert_eq!(
        endpoint
            .responses()
            .iter()
            .map(|response| response.status)
            .collect::<Vec<_>>(),
        [200, 201, 204]
    );
    let document = openapi::document("Generated", Method::Patch, "Upsert", &endpoint);
    let operation = &document["paths"]["/people"]["patch"];
    assert_eq!(operation["parameters"][0]["name"], "X-Client");
    assert_eq!(operation["parameters"][0]["in"], "header");
    assert_eq!(
        operation["responses"]["201"]["headers"]["Location"]["required"],
        true
    );
    assert_eq!(
        operation["responses"]["200"]["content"]["application/json"]["examples"]["updated"]["value"]
            ["id"],
        "1"
    );
    assert_eq!(
        operation["responses"]["200"]["content"]["application/json"]["examples"]["literals"]["value"],
        json!([
            u64::MAX,
            i64::MIN,
            1.5,
            true,
            null,
            "quote \" and newline\n✓"
        ])
    );
    assert!(operation["responses"]["204"].get("content").is_none());
}

#[test]
fn generated_wide_metadata_preserves_headers_and_examples_without_macro_recursion() {
    let endpoint = super::schema::operations::null::endpoints::wide_metadata().unwrap();
    let document = openapi::document("Wide metadata", Method::Get, "Wide", &endpoint);
    let operation = &document["paths"]["/wide"]["get"];
    let response = &operation["responses"]["200"];
    let examples = &response["content"]["application/json"]["examples"];
    let record = &examples["wide"]["value"];
    assert_eq!(record.as_object().unwrap().len(), 128);
    for index in 0..128 {
        assert_eq!(record[format!("field_{index}")], index);
    }
    let header = &response["headers"]["X-Wide"];
    assert_eq!(header["example"], *record);
    assert_eq!(
        header["schema"]["properties"].as_object().unwrap().len(),
        128
    );
    assert_eq!(operation["parameters"][0]["example"], *record);
    assert_eq!(operation["parameters"][0]["schema"], header["schema"]);
    assert_eq!(
        examples["wide_array"]["value"],
        json!((0..128).collect::<Vec<_>>())
    );
    assert_eq!(examples["empty"]["value"], json!({"object":{},"array":[]}));
}

#[test]
fn transport_headers_keep_custom_metadata_and_require_only_guaranteed_values() {
    let custom = json!({
        "description": "Custom header",
        "schema": {"type": "string", "minLength": 1},
        "required": false
    });
    let response = Response::json(200)
        .header("cache-control", custom.clone())
        .header("eTag", custom.clone())
        .header("VaRy", custom.clone());
    for conditional in [false, true] {
        let endpoint = Endpoint::<super::schema::operations::null::Op>::new("/headers", &[])
            .unwrap()
            .with_method(Method::Get)
            .unwrap()
            .with_responses(vec![response.clone()])
            .unwrap();
        let endpoint = if conditional {
            endpoint
                .with_vary(&["Accept-Language"])
                .unwrap()
                .with_conditional_get()
        } else {
            endpoint
        };
        assert!(endpoint.has_automatic_response());
        let actual = endpoint.respond(output()).call().unwrap();
        let document = openapi::document("Headers", Method::Get, "Headers", &endpoint);
        let headers = &document["paths"]["/headers"]["get"]["responses"]["200"]["headers"];
        assert_eq!(headers.as_object().unwrap().len(), 3);
        for name in ["cache-control", "eTag", "VaRy"] {
            let required = name == "cache-control" || conditional;
            assert_eq!(actual.headers().contains_key(name), required);
            let mut expected = custom.clone();
            expected["required"] = json!(required);
            assert_eq!(headers[name], expected);
        }
    }
}

#[test]
fn generated_conditional_get_drives_runtime_and_documentation() {
    let endpoint = super::schema::operations::null::endpoints::conditional().unwrap();
    assert!(endpoint.has_automatic_response());
    let first = endpoint.respond(output()).call().unwrap();
    assert_eq!(first.status().as_u16(), 200);
    assert_eq!(first.headers()["vary"], "accept-language");
    let headers = [(
        "if-none-match".parse().unwrap(),
        first.headers()["etag"].clone(),
    )]
    .into_iter()
    .collect();
    let cached = endpoint
        .respond(output())
        .request_headers(&headers)
        .call()
        .unwrap();
    assert_eq!(cached.status().as_u16(), 304);
    assert_eq!(cached.body(), b"");
    for name in ["etag", "vary", "cache-control"] {
        assert_eq!(first.headers()[name], cached.headers()[name]);
    }
    assert!(!cached.headers().contains_key("content-type"));
    let document = openapi::document("Conditional", Method::Get, "Conditional", &endpoint);
    let operation = &document["paths"]["/conditional"]["get"];
    assert_eq!(operation["parameters"][0]["name"], "If-None-Match");
    for status in ["200", "304"] {
        assert_eq!(
            operation["responses"][status]["headers"]["ETag"]["required"],
            true
        );
        assert_eq!(
            operation["responses"][status]["headers"]["Vary"]["required"],
            true
        );
    }
    assert!(operation["responses"]["304"].get("content").is_none());
}

#[test]
fn execution_vary_merges_with_endpoint_and_application_headers_on_200_and_304() {
    let endpoint = Endpoint::<super::schema::operations::null::Op>::new("/ids", &[])
        .unwrap()
        .with_method(Method::Get)
        .unwrap()
        .with_vary(&["X-Tenant"])
        .unwrap()
        .with_conditional_get();
    let context = super::ResolverContext::new(super::AtomicUsize::new(0), ());
    let output = super::block_on(endpoint.run(&super::Api, &context).call()).unwrap();
    assert_eq!(output.vary.iter().collect::<Vec<_>>(), ["x-missing"]);
    let mut application = axum::http::HeaderMap::new();
    application.append("vary", "Accept-Encoding".parse().unwrap());
    application.append("vary", "ACCEPT-LANGUAGE".parse().unwrap());
    let first = endpoint
        .respond(output.clone())
        .headers(application.clone())
        .call()
        .unwrap();
    assert_eq!(first.status().as_u16(), 200);
    assert_eq!(
        first.headers()["vary"],
        "accept-encoding, accept-language, x-missing, x-tenant"
    );
    let mut request = axum::http::HeaderMap::new();
    request.insert("if-none-match", first.headers()["etag"].clone());
    let hit = endpoint
        .respond(output)
        .headers(application)
        .request_headers(&request)
        .call()
        .unwrap();
    assert_eq!(hit.status().as_u16(), 304);
    assert_eq!(hit.headers()["vary"], first.headers()["vary"]);
    assert_eq!(hit.body(), b"");

    // Schema contributions alone must emit Vary, without endpoint configuration.
    let endpoint = Endpoint::<super::schema::operations::null::Op>::new("/ids", &[]).unwrap();
    let output = super::block_on(endpoint.run(&super::Api, &context).call()).unwrap();
    assert_eq!(
        endpoint.respond(output).call().unwrap().headers()["vary"],
        "x-missing"
    );
}

#[test]
fn plain_endpoint_normalizes_and_validates_application_vary_headers() {
    let endpoint = Endpoint::<update::Op>::new("/upsert", &[]).unwrap();
    assert!(
        !endpoint
            .respond(output())
            .call()
            .unwrap()
            .headers()
            .contains_key("vary")
    );

    let mut headers = axum::http::HeaderMap::new();
    headers.append("vary", "X-Tenant, ACCEPT".parse().unwrap());
    headers.append("vary", "x-tenant".parse().unwrap());
    let response = endpoint.respond(output()).headers(headers).call().unwrap();
    assert_eq!(response.headers()["vary"], "accept, x-tenant");
    assert_eq!(response.headers().get_all("vary").iter().count(), 1);

    for value in [
        axum::http::HeaderValue::from_static("Accept, bad name"),
        axum::http::HeaderValue::from_bytes(b"\xff").unwrap(),
    ] {
        let mut headers = axum::http::HeaderMap::new();
        headers.append("vary", value);
        assert!(endpoint.respond(output()).headers(headers).call().is_err());
    }
}

#[test]
fn vary_merges_repeated_fields_and_preserves_wildcards() {
    let endpoint = Endpoint::<update::Op>::new("/upsert", &[])
        .unwrap()
        .with_vary(&["Accept-Language"])
        .unwrap()
        .with_vary(&["accept-language", "X-Tenant"])
        .unwrap();
    // HeaderMap preserves repeated wire fields; every value must participate.
    let mut wire = endpoint.respond(output()).call().unwrap().into_parts().1;
    wire.clear();
    wire.append("vary", "Accept-Encoding".parse().unwrap());
    wire.append("vary", "X-Tenant".parse().unwrap());
    let selected = endpoint.respond(output()).headers(wire).call().unwrap();
    assert_eq!(
        selected.headers()["vary"],
        "accept-encoding, accept-language, x-tenant"
    );
    let wire = [("vary".parse().unwrap(), "*".parse().unwrap())]
        .into_iter()
        .collect();
    assert_eq!(
        endpoint
            .respond(output())
            .headers(wire)
            .call()
            .unwrap()
            .headers()["vary"],
        "*"
    );
}

#[test]
fn conditional_get_configuration_order_preserves_declared_and_effective_contracts() {
    let mut baseline = None;
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut endpoint =
            Endpoint::<super::schema::operations::null::Op>::new("/conditional", &[]).unwrap();
        for step in order {
            endpoint = match step {
                0 => endpoint.with_conditional_get(),
                1 => endpoint.with_method(Method::Get).unwrap(),
                2 => endpoint
                    .with_responses(vec![
                        Response::json(200).description("Current representation"),
                    ])
                    .unwrap(),
                _ => unreachable!(),
            };
        }
        let endpoint = endpoint
            .with_request_headers(serde_json::Map::from_iter([(
                "X-Client".into(),
                json!({"schema":{"type":"string"}}),
            )]))
            .unwrap()
            .with_vary(&["Accept-Language"])
            .unwrap();
        endpoint.validate_http().unwrap();
        assert_eq!(endpoint.responses().len(), 1);
        assert!(endpoint.responses()[0].headers.is_empty());
        let document = openapi::document("Order", Method::Get, "Conditional", &endpoint);
        let operation = &document["paths"]["/conditional"]["get"];
        assert_eq!(operation["responses"].as_object().unwrap().len(), 2);
        assert_eq!(
            operation["responses"]["304"]["headers"]["ETag"]["required"],
            true
        );
        if let Some(baseline) = &baseline {
            assert_eq!(&document, baseline);
        } else {
            baseline = Some(document);
        }
        assert_eq!(
            endpoint.respond(output()).call().unwrap().status().as_u16(),
            200
        );
    }
}

#[test]
fn invalid_conditional_policies_fail_on_use_and_cannot_override_derived_responses() {
    let endpoint = Endpoint::<super::schema::operations::null::Op>::new("/conditional", &[])
        .unwrap()
        .with_conditional_get()
        .with_method(Method::Get)
        .unwrap()
        .with_responses(vec![Response::json(201)])
        .unwrap();
    assert!(endpoint.respond(output()).call().is_err());
    let mut document = Document::new("Invalid", "1");
    assert!(
        document
            .route(
                Method::Get,
                "Conditional",
                &endpoint,
                EndpointMetadata::default()
            )
            .is_err()
    );
    let endpoint = endpoint.with_responses(vec![Response::json(200)]).unwrap();
    let metadata = EndpointMetadata {
        responses: serde_json::Map::from_iter([("304".into(), json!({"description":"Override"}))]),
        ..EndpointMetadata::default()
    };
    assert_matches!(document.route(Method::Get, "Conditional", &endpoint, metadata),
        Err(Error::ResponseOverride { status }) if status == "304");
    document
        .route(
            Method::Get,
            "Conditional",
            &endpoint,
            EndpointMetadata::default(),
        )
        .unwrap();
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "End-to-end union branch dispatch and OpenAPI schema assertions."
)]
fn union_branch_endpoint_dispatches_statuses_and_emits_per_status_openapi_schemas() {
    let endpoint =
        Endpoint::<super::schema::operations::create_person::Op>::new("/people/create", &[])
            .unwrap()
            .project("result")
            .unwrap()
            .with_method(Method::Post)
            .unwrap()
            .branch("Person", Response::json(201).description("Created"))
            .unwrap()
            .branch(
                "PersonExists",
                Response::json(409).description("Already exists"),
            )
            .unwrap()
            .branch(
                "ValidationError",
                Response::json(422).description("Invalid input"),
            )
            .unwrap();
    assert!(endpoint.has_automatic_response());

    let run = |name: &str| {
        let context = super::ResolverContext::new(super::AtomicUsize::new(0), ());
        let body = json!({"name": name});
        let output =
            super::block_on(endpoint.run(&super::Api, &context).body(&body).call()).unwrap();
        let response = endpoint.respond(output).call().unwrap();
        let body: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
        (response.status().as_u16(), body)
    };

    assert_eq!(run("Grace"), (201, json!({"id": "2", "name": "Grace"})));
    assert_eq!(run("exists"), (409, json!({"existingId": "1"})));
    assert_eq!(
        run(""),
        (422, json!({"field": "name", "reason": "must not be empty"}))
    );

    // Explicit status override is rejected on branch-mapped endpoints.
    let context = super::ResolverContext::new(super::AtomicUsize::new(0), ());
    let body = json!({"name": "Grace"});
    let output = super::block_on(endpoint.run(&super::Api, &context).body(&body).call()).unwrap();
    assert_eq!(output.typename, Some("Person"));
    assert_matches!(
        endpoint.respond(output).status(200).call(),
        Err(Error::BranchResponseSelection)
    );

    // OpenAPI document assigns each branch's exact schema to its HTTP status.
    let mut document = Document::new("Branches", "1");
    let conflict_meta = EndpointMetadata {
        responses: serde_json::Map::from_iter([("409".into(), json!({"description":"Override"}))]),
        ..EndpointMetadata::default()
    };
    assert_matches!(
        document.route(Method::Post, "CreatePerson", &endpoint, conflict_meta),
        Err(Error::ResponseOverride { status }) if status == "409"
    );
    document
        .route(
            Method::Post,
            "CreatePerson",
            &endpoint,
            EndpointMetadata::default(),
        )
        .unwrap();
    let spec = document.into_json().unwrap();
    let responses = &spec["paths"]["/people/create"]["post"]["responses"];
    assert_eq!(
        responses["201"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/CreatePerson.ResponseBody.201"
    );
    assert_eq!(
        responses["409"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/CreatePerson.ResponseBody.409"
    );
    assert_eq!(
        responses["422"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/CreatePerson.ResponseBody.422"
    );
    let schemas = &spec["components"]["schemas"];
    assert_eq!(
        schemas["CreatePerson.ResponseBody.201"]["required"],
        json!(["id", "name"])
    );
    assert_eq!(
        schemas["CreatePerson.ResponseBody.409"]["required"],
        json!(["existingId"])
    );
    assert_eq!(
        schemas["CreatePerson.ResponseBody.422"]["required"],
        json!(["field", "reason"])
    );

    // Two branches sharing the same status produce an anyOf schema, join distinct
    // descriptions, and downgrade headers not required by every branch to optional.
    let shared_endpoint =
        Endpoint::<super::schema::operations::create_person::Op>::new("/people/shared", &[])
            .unwrap()
            .project("result")
            .unwrap()
            .with_method(Method::Post)
            .unwrap()
            .branch("Person", Response::json(201).description("Created"))
            .unwrap()
            .branch(
                "PersonExists",
                Response::json(409)
                    .description("Already exists")
                    .header(
                        "X-Existing-Id",
                        json!({"required": true, "schema": {"type": "string"}}),
                    )
                    .header(
                        "X-Always",
                        json!({"required": true, "schema": {"type": "string"}}),
                    )
                    .example("exists", json!({"value": {"existingId": "1"}})),
            )
            .unwrap()
            .branch(
                "ValidationError",
                Response::json(409)
                    .description("Invalid input")
                    .header(
                        "X-Always",
                        json!({"required": true, "schema": {"type": "string"}}),
                    )
                    .example(
                        "invalid",
                        json!({"value": {"field": "name", "reason": "empty"}}),
                    ),
            )
            .unwrap();
    let mut shared_doc = Document::new("SharedBranches", "1");
    shared_doc
        .route(
            Method::Post,
            "CreatePersonShared",
            &shared_endpoint,
            EndpointMetadata::default(),
        )
        .unwrap();
    let shared_spec = shared_doc.into_json().unwrap();
    let shared_409 = &shared_spec["components"]["schemas"]["CreatePersonShared.ResponseBody.409"];
    assert_eq!(shared_409["anyOf"].as_array().map(Vec::len), Some(2));
    let r409 = &shared_spec["paths"]["/people/shared"]["post"]["responses"]["409"];
    assert_eq!(r409["description"], "Already exists; Invalid input");
    assert_eq!(r409["headers"]["X-Existing-Id"]["required"], false);
    assert_eq!(r409["headers"]["X-Always"]["required"], true);
    let examples = r409["content"]["application/json"]["examples"]
        .as_object()
        .unwrap();
    assert!(examples.contains_key("exists"));
    assert!(examples.contains_key("invalid"));
}

#[test]
fn conditional_get_owns_etag_even_when_the_projection_is_null() {
    let endpoint = super::schema::operations::null::endpoints::missing().unwrap();
    let context = super::ResolverContext::new(super::AtomicUsize::new(0), ());
    let null = super::block_on(endpoint.run(&super::Api, &context).call()).unwrap();
    let mut request = axum::http::HeaderMap::new();
    request.insert("if-none-match", "*".parse().unwrap());
    let missing = endpoint
        .respond(null.clone())
        .request_headers(&request)
        .call()
        .unwrap();
    assert_eq!(missing.status(), 404);
    assert!(!missing.headers().contains_key("etag"));

    let mut headers = axum::http::HeaderMap::new();
    headers.insert("etag", "\"custom\"".parse().unwrap());
    assert!(
        endpoint
            .respond(null.clone())
            .headers(headers.clone())
            .call()
            .is_err()
    );
    let required =
        Response::empty(404).header("eTaG", json!({"required":true,"schema":{"type":"string"}}));
    let plain = Endpoint::<super::schema::operations::null::Op>::new("/missing", &[])
        .unwrap()
        .with_method(Method::Get)
        .unwrap()
        .project("missing")
        .unwrap()
        .with_on_null(required.clone())
        .unwrap();
    let response = plain.respond(null).headers(headers).call().unwrap();
    assert_eq!(response.headers()["etag"], "\"custom\"");
    for invalid in [
        plain.with_conditional_get(),
        endpoint.with_on_null(required).unwrap(),
    ] {
        assert_matches!(
            invalid.validate_http(),
            Err(Error::Contract {
                source: ContractError::OnNullEtagConflict
            })
        );
    }
}

#[test]
fn branch_selection_distinguishes_objects_from_single_member_interfaces() {
    let concrete = Endpoint::<update::Op>::new("/people", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .branch("Person", Response::empty(204))
        .unwrap();
    assert_matches!(
        concrete.validate_http(),
        Err(Error::BranchRequiresProjection)
    );
    assert!(!concrete.has_automatic_response());
    let mut document = Document::new("People", "1");
    assert_matches!(
        document.route(
            Method::Post,
            "Update",
            &concrete,
            EndpointMetadata::default()
        ),
        Err(Error::BranchRequiresProjection)
    );

    // Node has only one implementation, but still supplies a runtime type name.
    let interface = Endpoint::<super::schema::operations::named_branch::Op>::new("/node", &[])
        .unwrap()
        .project("node")
        .unwrap()
        .branch("Person", Response::empty(204))
        .unwrap();
    assert!(interface.has_automatic_response());
    document
        .route(Method::Get, "Read", &interface, EndpointMetadata::default())
        .unwrap();
    let spec = document.into_json().unwrap();
    let declared = &spec["paths"]["/node"]["get"]["responses"]["204"];
    assert!(declared.is_object() && declared.get("content").is_none());
    let context = super::ResolverContext::new(super::AtomicUsize::new(0), ());
    let output = super::block_on(interface.run(&super::Api, &context).call()).unwrap();
    assert_eq!(output.typename, Some("Person"));
    let response = interface.respond(output).call().unwrap();
    assert_eq!(response.status(), 204);
    assert_eq!(response.body(), b"");
}

#[test]
fn error_statuses_override_public_query_caching() {
    let public = gqlift::CachePolicy::public(std::time::Duration::from_secs(60));
    let missing = super::schema::operations::null::endpoints::missing().unwrap();
    let null = EndpointOutput {
        is_null: true,
        cache_policy: public,
        ..output()
    };
    let branch = Endpoint::<super::schema::operations::named_branch::Op>::new("/node", &[])
        .unwrap()
        .project("node")
        .unwrap()
        .branch("Person", Response::json(409))
        .unwrap();
    let conflict = EndpointOutput {
        typename: Some("Person"),
        cache_policy: public,
        ..output()
    };
    for (response, status) in [
        (missing.respond(null).call().unwrap(), 404),
        (branch.respond(conflict).call().unwrap(), 409),
    ] {
        assert_eq!(response.status(), status);
        assert_eq!(response.cache_policy(), gqlift::CachePolicy::NoStore);
        assert_eq!(response.headers()["cache-control"], "no-store");
    }
}

#[test]
fn on_null_maps_error_free_null_to_empty_response_and_strips_null_from_openapi_schema() {
    // Error-free null projection triggers on_null (404 empty, no ETag even with conditional GET).
    let endpoint = super::schema::operations::null::endpoints::missing().unwrap();
    assert!(endpoint.has_automatic_response());

    let context = super::ResolverContext::new(super::AtomicUsize::new(0), ());
    let output = super::block_on(endpoint.run(&super::Api, &context).call()).unwrap();
    assert!(output.is_null);
    let response = endpoint.respond(output).call().unwrap();
    assert_eq!(response.status().as_u16(), 404);
    assert_eq!(response.headers()["vary"], "x-missing");
    assert_eq!(response.body(), b"");
    assert!(!response.headers().contains_key("etag"));
    assert!(!response.headers().contains_key("content-type"));

    // OpenAPI strips top-level null from 200 schema and documents 404 without ETag.
    let mut document = Document::new("OnNull", "1");
    let conflict_meta = EndpointMetadata {
        responses: serde_json::Map::from_iter([("404".into(), json!({"description":"Override"}))]),
        ..EndpointMetadata::default()
    };
    assert_matches!(
        document.route(Method::Get, "GetMissing", &endpoint, conflict_meta),
        Err(Error::ResponseOverride { status }) if status == "404"
    );
    document
        .route(
            Method::Get,
            "GetMissing",
            &endpoint,
            EndpointMetadata::default(),
        )
        .unwrap();
    let spec = document.into_json().unwrap();
    assert_eq!(
        spec["components"]["schemas"]["GetMissing.ResponseBody"],
        json!({"type": "string"})
    );
    let r404 = &spec["paths"]["/missing"]["get"]["responses"]["404"];
    assert_eq!(r404["description"], "Not found");
    assert!(r404.get("content").is_none());
    assert!(r404["headers"].get("ETag").is_none());
    assert!(
        spec["paths"]["/missing"]["get"]["responses"]["200"]["headers"]
            .get("ETag")
            .is_some()
    );

    // A resolver error on a nullable projected field returns ExecutionError::Fields, NEVER on_null.
    let failed_endpoint = Endpoint::<super::schema::operations::failed::Op>::new("/failed", &[])
        .unwrap()
        .project("fail")
        .unwrap()
        .with_method(Method::Get)
        .unwrap()
        .with_on_null(Response::empty(404).description("Not found"))
        .unwrap();
    let err = super::block_on(failed_endpoint.run(&super::Api, &context).call()).unwrap_err();
    assert_matches!(err, gqlift_openapi::ExecutionError::Fields { .. });
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Exercises branch and on_null validation rules in the OpenAPI layer."
)]
fn branch_and_on_null_validation_enforced_in_openapi_layer() {
    // Missing projection fails for branches.
    let unprojected = Endpoint::<super::schema::operations::create_person::Op>::new("/people", &[])
        .unwrap()
        .branch("Person", Response::json(201))
        .unwrap()
        .branch("PersonExists", Response::json(409))
        .unwrap()
        .branch("ValidationError", Response::json(422))
        .unwrap();
    assert_matches!(
        unprojected.validate_http(),
        Err(Error::BranchRequiresProjection)
    );

    // Missing branch fails with MissingBranch.
    let incomplete = Endpoint::<super::schema::operations::create_person::Op>::new("/people", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .branch("Person", Response::json(201))
        .unwrap()
        .branch("PersonExists", Response::json(409))
        .unwrap();
    assert_matches!(
        incomplete.validate_http(),
        Err(Error::MissingBranch { type_name }) if type_name == "ValidationError"
    );

    // Unknown branch fails with UnknownBranch.
    let unknown = incomplete
        .branch("ValidationError", Response::json(422))
        .unwrap()
        .branch("Ghost", Response::json(404))
        .unwrap();
    assert_matches!(
        unknown.validate_http(),
        Err(Error::UnknownBranch { type_name }) if type_name == "Ghost"
    );

    // Duplicate branch, 500 status, and conflicting shared-status body fail immediately on .branch().
    let dup = Endpoint::<super::schema::operations::create_person::Op>::new("/people", &[])
        .unwrap()
        .branch("Person", Response::json(201))
        .unwrap()
        .branch("Person", Response::json(200))
        .err();
    assert_matches!(
        dup,
        Some(Error::Contract {
            source: ContractError::DuplicateBranch { type_name }
        }) if type_name == "Person"
    );

    let server_err = Endpoint::<super::schema::operations::create_person::Op>::new("/people", &[])
        .unwrap()
        .branch("Person", Response::json(500))
        .err();
    assert_matches!(
        server_err,
        Some(Error::Contract {
            source: ContractError::ResponseStatus { status: 500 }
        })
    );

    let body_conflict =
        Endpoint::<super::schema::operations::create_person::Op>::new("/people", &[])
            .unwrap()
            .branch("PersonExists", Response::json(409))
            .unwrap()
            .branch("ValidationError", Response::empty(409))
            .err();
    assert_matches!(
        body_conflict,
        Some(Error::Contract {
            source: ContractError::BranchStatusBodyConflict { status: 409 }
        })
    );

    let example_conflict =
        Endpoint::<super::schema::operations::create_person::Op>::new("/people", &[])
            .unwrap()
            .branch(
                "PersonExists",
                Response::json(409).example("dup", json!({"value": {"existingId": "1"}})),
            )
            .unwrap()
            .branch(
                "ValidationError",
                Response::json(409)
                    .example("dup", json!({"value": {"field": "name", "reason": "bad"}})),
            )
            .err();
    assert_matches!(
        example_conflict,
        Some(Error::Contract {
            source: ContractError::BranchExampleConflict { status: 409, name }
        }) if name == "dup"
    );

    // on_null rejects non-empty body, missing projection, non-null projection, and status collisions.
    let non_empty = Endpoint::<super::schema::operations::null::Op>::new("/missing", &[])
        .unwrap()
        .with_on_null(Response::json(404))
        .err();
    assert_matches!(
        non_empty,
        Some(Error::Contract {
            source: ContractError::OnNullRequiresEmptyBody { status: 404 }
        })
    );

    assert_matches!(
        super::schema::operations::null::endpoints::missing()
            .unwrap()
            .with_on_null(Response::empty(304))
            .err(),
        Some(Error::Contract {
            source: ContractError::ResponseStatus { status: 304 }
        })
    );

    let no_proj = Endpoint::<super::schema::operations::null::Op>::new("/missing", &[])
        .unwrap()
        .with_on_null(Response::empty(404))
        .unwrap();
    assert_matches!(
        no_proj.validate_http(),
        Err(Error::OnNullRequiresNullableProjection)
    );

    let non_null_proj = Endpoint::<update::Op>::new("/update", &[])
        .unwrap()
        .project("result")
        .unwrap()
        .with_on_null(Response::empty(404))
        .unwrap();
    assert_matches!(
        non_null_proj.validate_http(),
        Err(Error::OnNullRequiresNullableProjection)
    );

    let status_collision = Endpoint::<super::schema::operations::null::Op>::new("/missing", &[])
        .unwrap()
        .project("missing")
        .unwrap()
        .with_on_null(Response::empty(200))
        .unwrap();
    assert_matches!(
        status_collision.validate_http(),
        Err(Error::Contract {
            source: ContractError::DuplicateResponseStatus { status: 200 }
        })
    );
}
