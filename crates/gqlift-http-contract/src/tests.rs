use std::collections::BTreeSet;

use super::*;

#[test]
fn location_templates_require_json_and_valid_origin_relative_paths() {
    for template in ["/people/{id}", "/people/{id}/books/{book}", "/fixed"] {
        Response::json(201).location(template).validate().unwrap();
    }
    for template in [
        "people/{id}",
        "//evil.test/{id}",
        "/people/{id}?q=x",
        "/people/{id}#x",
        "/people/prefix-{id}",
        "/people/{id}/{id}",
        "/people/line\r\nbreak",
        "/people/a b",
        "/people/é",
        "/people/\\host",
        "/people/%",
        "/people/%GG",
    ] {
        assert!(
            Response::json(201).location(template).validate().is_err(),
            "{template:?}"
        );
    }
    assert!(
        Response::empty(204)
            .location("/people/{id}")
            .validate()
            .is_err()
    );
    assert!(
        Response::stream(StreamFormat::ServerSentEvents)
            .location("/people/{id}")
            .validate()
            .is_err()
    );
}

#[test]
fn subscription_streams_reject_finite_and_per_event_http_semantics() {
    let stream = Response::stream(StreamFormat::ServerSentEvents);
    validate_streaming(
        OperationKind::Subscription,
        std::slice::from_ref(&stream),
        false,
        false,
    )
    .unwrap();
    for kind in [OperationKind::Query, OperationKind::Mutation] {
        assert!(validate_streaming(kind, std::slice::from_ref(&stream), false, false).is_err());
    }
    for responses in [
        vec![Response::json(200)],
        vec![Response::empty(204)],
        vec![stream.clone(), Response::empty(204)],
    ] {
        assert!(validate_streaming(OperationKind::Subscription, &responses, false, false).is_err());
    }
    assert!(
        validate_streaming(
            OperationKind::Subscription,
            std::slice::from_ref(&stream),
            true,
            false
        )
        .is_err()
    );
    assert!(validate_streaming(OperationKind::Subscription, &[stream], false, true).is_err());
    validate_subscription_method(Method::Get, false).unwrap();
    validate_subscription_method(Method::Post, true).unwrap();
    assert!(validate_subscription_method(Method::Get, true).is_err());
    for method in [Method::Put, Method::Patch, Method::Delete] {
        assert!(validate_subscription_method(method, false).is_err());
    }
}

#[test]
fn vary_fields_normalize_names_and_reject_invalid_values() {
    assert_eq!(
        vary_fields(["Accept-Language", "accept-language", "X-Tenant", "*"]).unwrap(),
        BTreeSet::from(["*".into(), "accept-language".into(), "x-tenant".into()])
    );
    for name in ["", "bad name", "Accept, Origin", ":"] {
        assert!(vary_fields([name]).is_err(), "{name:?}");
    }
}

#[test]
fn method_policy_and_names() {
    for (method, upper, lower, query, mutation) in [
        (Method::Get, "GET", "get", true, false),
        (Method::Post, "POST", "post", true, true),
        (Method::Put, "PUT", "put", false, true),
        (Method::Patch, "PATCH", "patch", false, true),
        (Method::Delete, "DELETE", "delete", false, true),
    ] {
        assert_eq!(method.as_str(), upper);
        assert_eq!(method.to_string(), upper);
        assert_eq!(method.openapi_key(), lower);
        assert_eq!(method.allows_query(), query);
        assert_eq!(method.allows_mutation(), mutation);
    }
}

#[test]
fn shared_path_template_grammar() {
    let cases: &[(&str, Option<&[&str]>)] = &[
        ("/", Some(&[])),
        ("/people", Some(&[])),
        ("/people/", Some(&[])),
        ("//people//", Some(&[])),
        ("/people/{id}", Some(&["id"])),
        ("/{parent}/people/{id}/", Some(&["id", "parent"])),
        ("/{id}/{ID}", Some(&["ID", "id"])),
        ("/{_id}/{id2}/{123}", Some(&["123", "_id", "id2"])),
        ("/cafés/{id}", Some(&["id"])),
        ("/literal%7Bid%7D", Some(&[])),
        ("", None),
        ("people", None),
        ("people/{id}", None),
        ("https://example.com/people", None),
        ("/people?", None),
        ("/people?limit=1", None),
        ("/people#", None),
        ("/people#section", None),
        ("/{}", None),
        ("/{id", None),
        ("/id}", None),
        ("/prefix{id}", None),
        ("/{id}suffix", None),
        ("/{id}{other}", None),
        ("/{{id}}", None),
        ("/{id}}", None),
        ("/{id}/{id}", None),
        ("/{id}/people/{id}", None),
        ("/{person-id}", None),
        ("/{person.id}", None),
        ("/{person id}", None),
        ("/{idé}", None),
        ("/{id/other}", None),
        ("/{%69d}", None),
        ("/{id?}", None),
        ("/{id#}", None),
    ];
    for &(path, expected) in cases {
        let actual = placeholders(path).ok();
        let expected = expected.map(|names| names.iter().copied().collect());
        assert_eq!(actual, expected, "path template: {path:?}");
    }
}

#[test]
fn validate_method_checks_conflicts_operation_kinds_and_get_bodies() {
    std::assert_matches!(
        check_declared_method(Some(Method::Patch), Method::Post),
        Err(Error::MethodConflict {
            declared: Method::Patch,
            requested: Method::Post,
        })
    );
    std::assert_matches!(
        validate_method(Method::Put, OperationKind::Query, false),
        Err(Error::MethodOperation {
            method: Method::Put,
            kind: OperationKind::Query,
        })
    );
    std::assert_matches!(
        validate_method(Method::Post, OperationKind::Subscription, false),
        Err(Error::MethodOperation {
            method: Method::Post,
            kind: OperationKind::Subscription,
        })
    );
    std::assert_matches!(
        validate_method(Method::Get, OperationKind::Query, true),
        Err(Error::GetBody)
    );
    check_declared_method(Some(Method::Get), Method::Get).unwrap();
    validate_method(Method::Get, OperationKind::Query, false).unwrap();
}
