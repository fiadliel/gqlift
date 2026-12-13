//! Response declarations shared by build-time and runtime endpoint tests.
//!
//! Each consumer imports the shared HTTP contract's `Response` type. Assertions
//! stay at each API boundary so validation and error wrapping are tested there.

use super::Response;

pub const INVALID_JSON_SUCCESS_STATUSES: &[u16] =
    &[0, 100, 199, 204, 205, 294, 300, 400, 500, 999, u16::MAX];
pub const VALID_JSON_SUCCESS_STATUSES: &[u16] = &[200, 201, 202, 203, 206, 207, 208, 226, 299];
pub const VALID_EMPTY_GET_STATUSES: &[u16] = &[204, 205];

pub fn not_modified_without_ok() -> [Vec<Response>; 2] {
    [
        vec![Response::empty(304)],
        vec![Response::json(202), Response::empty(304)],
    ]
}

pub fn invalid_response_contracts() -> [(&'static str, Vec<Response>); 9] {
    use serde_json::json;

    [
        ("empty alternatives", vec![]),
        (
            "duplicate JSON status",
            vec![Response::json(200), Response::json(200)],
        ),
        (
            "duplicate status with different bodies",
            vec![Response::json(200), Response::empty(200)],
        ),
        (
            "bodyless example",
            vec![Response::empty(204).example("invalid", json!({"value":null}))],
        ),
        (
            "case-insensitive duplicate header",
            vec![
                Response::json(200)
                    .header("ETag", json!({"schema":{"type":"string"}}))
                    .header("etag", json!({"schema":{"type":"string"}})),
            ],
        ),
        (
            "invalid header name",
            vec![Response::json(200).header("bad header", json!({"schema":true}))],
        ),
        (
            "reserved Content-Type header",
            vec![Response::json(200).header("Content-Type", json!({"schema":true}))],
        ),
        (
            "reserved Content-Length header",
            vec![Response::json(200).header("Content-Length", json!({"schema":true}))],
        ),
        (
            "non-boolean required header flag",
            vec![Response::json(200).header("ETag", json!({"required":"yes","schema":true}))],
        ),
    ]
}
