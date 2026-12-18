//! Whole-body binding, defaults, and omitted inputs.

use super::*;

#[test]
fn body_root_uses_input_object_schema_and_combines_path_and_query() {
    let endpoint = schema::operations::filter_people::endpoints::search().unwrap();
    let path = [("id", "007")];
    let body = gqlift_server::IndexedJson::parse(
        br#"{"ids":["1"],"next":{"ids":["2"]}}"#.as_slice().into(),
    )
    .unwrap();
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    let response = block_on(
        endpoint
            .run(&Api, &context)
            .path(&path)
            .query(&[("limit", "3")])
            .body(&body)
            .call(),
    )
    .unwrap();
    assert_eq!(response.body, br#"["007"]"#);
    let doc = openapi::document("People", Method::Post, "Search", &endpoint);
    let route = &doc["paths"][endpoint.path()]["post"];
    assert_eq!(route["parameters"].as_array().unwrap().len(), 2);
    assert_eq!(route["requestBody"]["required"], true);
    assert_eq!(
        doc["components"]["schemas"]["Search.RequestBody"],
        json!({
            "$ref":"#/components/schemas/Filter", "description":"Search criteria."
        })
    );
    assert!(
        endpoint
            .bind(&path, &[], Some(&json!({})))
            .unwrap()
            .decode()
            .is_ok()
    );
    let missing = endpoint
        .bind(&path, &[], None)
        .unwrap()
        .decode()
        .unwrap_err();
    let diagnostic = endpoint.input_diagnostic(&missing);
    assert_eq!(diagnostic.detail, "Request body is required.");
    assert_eq!(json!(diagnostic.path), json!(["body"]));
    for (body, code, location) in [
        (
            json!({"input":{}}),
            "input_unknown_field",
            json!(["body", "input"]),
        ),
        (
            json!({"next":{"ids":[1]}}),
            "input_type",
            json!(["body", "next", "ids", 0]),
        ),
        (json!({"ids":"1"}), "input_type", json!(["body", "ids"])),
    ] {
        let error = endpoint
            .bind(&path, &[], Some(&body))
            .unwrap()
            .decode()
            .unwrap_err();
        let diagnostic = endpoint.input_diagnostic(&error);
        assert_eq!(diagnostic.code, code);
        assert_eq!(json!(diagnostic.path), location);
        if location == json!(["body", "next", "ids", 0]) {
            assert_eq!(
                diagnostic.detail,
                r#"Body field "next.ids[0]" must be a string."#
            );
        }
    }
}

#[test]
fn body_root_runtime_registration_handles_omission_and_defaults() {
    use schema::operations::{endpoint_field_defaults, people};
    let root = Binding::BodyRoot { variable: "filter" };
    assert!(Endpoint::<people::Op>::new("/", &[root]).is_err());
    assert!(Endpoint::<people::Op>::new("/", &[Binding::BodyRoot { variable: "limit" }]).is_err());
    let bindings = [
        root,
        Binding::Query {
            variable: "limit",
            name: "limit",
        },
        Binding::QueryJson {
            variable: "score",
            name: "score",
        },
        Binding::Query {
            variable: "details",
            name: "details",
        },
    ];
    let endpoint = Endpoint::<people::Op>::new("/", &bindings).unwrap();
    endpoint.bind(&[], &[], None).unwrap().decode().unwrap();
    for invalid in [json!(null), json!([]), json!("text")] {
        let Err(error) = endpoint.bind(&[], &[], Some(&invalid)) else {
            panic!("expected object error")
        };
        assert_eq!(endpoint.input_diagnostic(&error).code, "body_object");
    }
    let doc = openapi::document("People", Method::Post, "Search", &endpoint);
    assert_eq!(doc["paths"]["/"]["post"]["requestBody"]["required"], false);
    assert_eq!(
        doc["components"]["schemas"]["Search.RequestBody"],
        json!({"$ref":"#/components/schemas/Filter"})
    );
    assert!(
        Endpoint::<people::Op>::builder("/", &bindings)
            .method(Method::Get)
            .build()
            .is_err()
    );

    let defaulted = Endpoint::<endpoint_field_defaults::Op>::new("/", &[root]).unwrap();
    defaulted.bind(&[], &[], None).unwrap().decode().unwrap();
    let doc = openapi::document("People", Method::Post, "Defaulted", &defaulted);
    assert_eq!(doc["paths"]["/"]["post"]["requestBody"]["required"], false);
    assert!(doc["components"]["schemas"]["Defaulted.RequestBody"]["default"].is_object());
}
