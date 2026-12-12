//! Compare execution paths with their intentionally different source metadata.

use std::collections::BTreeMap;

use serde_json::value::RawValue;

#[allow(dead_code, reason = "Fixtures use different response representations.")]
pub fn encode<'a>(response: &gqlift::Response<impl gqlift::execution::Completed<'a>>) -> Vec<u8> {
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    bytes
}

#[allow(dead_code, reason = "Fixtures use different response representations.")]
pub fn json<'a>(
    response: &gqlift::Response<impl gqlift::execution::Completed<'a>>,
) -> serde_json::Value {
    serde_json::from_slice(&encode(response)).unwrap()
}

#[allow(dead_code, reason = "Some fixtures only need response encoding.")]
pub fn assert_equivalent(registered: &[u8], interpreted: &[u8]) {
    assert_eq!(
        registered,
        without_locations(interpreted),
        "response bytes differ after removing interpreted error locations"
    );
}

fn without_locations(response: &[u8]) -> Vec<u8> {
    // RawValue borrows the original bytes, preserving every other member's order,
    // whitespace, escaping, and numeric spelling. Only direct error locations count.
    type Object<'a> = BTreeMap<&'a str, &'a RawValue>;
    let root: Object<'_> = serde_json::from_slice(response).unwrap();
    let mut normalized = Vec::new();
    let mut cursor = 0;
    if let Some(errors) = root.get("errors") {
        let errors: Vec<Object<'_>> = serde_json::from_str(errors.get()).unwrap();
        for error in errors {
            let locations = error.get("locations").unwrap().get();
            assert_ne!(
                serde_json::from_str::<Vec<serde_json::Value>>(locations).unwrap(),
                [] as [serde_json::Value; 0]
            );
            let value_start = locations.as_ptr().addr() - response.as_ptr().addr();
            // gqlift's compact error encoder writes this member after "message".
            let member = b",\"locations\":";
            let start = value_start - member.len();
            assert_eq!(&response[start..value_start], member);
            normalized.extend_from_slice(&response[cursor..start]);
            cursor = value_start + locations.len();
        }
    }
    normalized.extend_from_slice(&response[cursor..]);
    normalized
}

#[allow(dead_code, reason = "Only budget tests inspect execution limits.")]
pub fn assert_limit(bytes: &[u8], resource: &str, limit: usize) {
    use serde_json::Value;
    let body: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(body.get("data"), Some(&Value::Null), "{body}");
    let errors = body["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].get("path").is_none());
    let extensions = &errors[0]["extensions"];
    assert_eq!(extensions["code"], "execution_limit");
    assert_eq!(extensions["resource"], resource);
    assert_eq!(extensions["limit"], limit.to_string());
}
