//! Runtime Vary merging preserves every dependency and validates atomically.

use gqlift::Vary;
use gqlift_server::http::merge_vary;
use http::{HeaderMap, HeaderValue, header::VARY};

#[test]
fn vary_merges_every_wire_field_and_wildcards_from_either_source() {
    for (dependency, wire, expected) in [
        (
            "Accept-Language",
            "X-Tenant",
            "accept, accept-language, x-tenant",
        ),
        ("*", "X-Tenant", "*"),
        ("Accept-Language", "*", "*"),
    ] {
        let mut dependencies = Vary::new();
        dependencies.insert(dependency).unwrap();
        let mut headers = HeaderMap::new();
        headers.append(VARY, HeaderValue::from_static("Accept, , ACCEPT\t"));
        headers.append(VARY, HeaderValue::from_static(wire));
        merge_vary(&mut headers, &dependencies).unwrap();
        assert_eq!(headers[VARY], expected);
        assert_eq!(headers.get_all(VARY).iter().count(), 1);
        merge_vary(&mut headers, &dependencies).unwrap();
        assert_eq!(headers[VARY], expected);
    }
}

#[test]
fn invalid_wire_fields_leave_the_headers_untouched() {
    let mut dependencies = Vary::new();
    dependencies.insert("*").unwrap();
    for value in [
        HeaderValue::from_static("bad name"),
        HeaderValue::from_bytes(b"\xff").unwrap(),
    ] {
        let mut headers = HeaderMap::new();
        headers.append(VARY, HeaderValue::from_static("Accept"));
        headers.append(VARY, value);
        let original = headers.clone();
        assert!(merge_vary(&mut headers, &dependencies).is_err());
        assert_eq!(headers, original);
    }
}
