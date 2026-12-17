//! Differential HTTP binding tests. The oracle scans pairs in declaration
//! order and feeds one JSON variable at a time to the shared schema coercer.
use compact_str::CompactString;
use gqlift::{
    contract::{Documentation, EndpointInput, Operation, OperationType},
    input::{InputError, VariableValues},
    operation::Kind,
    wiring::input::{Expr, NoCache, Scalar, Type, Variable, decode_endpoint_variables_cached},
};
use gqlift_server::IndexedJson;
use proptest::{prelude::*, test_runner::FileFailurePersistence};
use serde_json::{Value as Json, json};

use super::{Binding, Endpoint, ParameterPairs};

const INT: Type = Type::Scalar(Scalar::Int);
const LIST: Type = Type::Nullable(&Type::List(&INT));
const fn variable(name: &'static str, ty: Type) -> Variable {
    Variable {
        name,
        ty,
        default: Expr::Missing,
    }
}
const ID: Variable = variable("id", INT);
const LIMIT: Variable = Variable {
    default: Expr::Int("10"),
    ..variable("limit", INT)
};
const OFFSET: Variable = variable("offset", Type::Nullable(&INT));
const TAGS: Variable = variable("tags", LIST);
const SCORE: Variable = variable("score", Type::Nullable(&INT));
const ITEMS: Variable = variable("items", LIST);
const FLAG: Variable = variable("flag", Type::Nullable(&Type::Scalar(Scalar::Boolean)));

struct Route<const WIDE: bool>;
impl<const WIDE: bool> OperationType for Route<WIDE> {
    const CONTRACT: &'static Operation = &Operation {
        name: "Lookup",
        description: None,
        kind: Kind::Query,
        request_policy: false,
        variables: if WIDE {
            &[ID, LIMIT, OFFSET, TAGS, SCORE, ITEMS, FLAG]
        } else {
            &[ID, LIMIT, TAGS, SCORE]
        },
        documentation: Documentation::EMPTY,
        scalars: &[],
        fields: &[],
    };
    type Inputs<'a> = Vec<String>;
    fn decode(provider: &(impl EndpointInput + ?Sized)) -> Result<Vec<String>, InputError> {
        let vars = Self::CONTRACT.variables;
        for (i, var) in vars.iter().enumerate() {
            let expected = format!("{:?}", provider.get_at(i, var.name));
            for hint in [(i + 1) % vars.len(), usize::MAX] {
                assert_eq!(format!("{:?}", provider.get_at(hint, var.name)), expected);
            }
        }
        decode_endpoint_variables_cached(vars, provider, &mut NoCache)
            .map(|values| values.iter().map(|value| format!("{value:?}")).collect())
    }
}

type Pair<'a> = (&'a str, &'a str);
type Failure = (&'static str, Json);
type Outcome = Result<Vec<String>, Failure>;

fn failure(error: &InputError) -> Failure {
    (error.code(), json!(error.path()))
}

fn check_unknown<const WIDE: bool>(
    path: &[Pair<'_>],
    query: &[Pair<'_>],
    fields: &serde_json::Map<String, Json>,
) -> Result<(), Failure> {
    let allowed = if WIDE {
        &["id", "tag", "json", "on"][..]
    } else {
        &["id", "tag"][..]
    };
    for (location, unknown) in [
        (
            "path",
            path.iter().map(|p| p.0).filter(|k| *k != "id").min(),
        ),
        (
            "query",
            query
                .iter()
                .map(|p| p.0)
                .filter(|k| !allowed.contains(k))
                .min(),
        ),
        (
            "body",
            fields
                .keys()
                .map(String::as_str)
                .filter(|k| *k != "id")
                .min(),
        ),
    ] {
        if let Some(key) = unknown {
            return Err(("input_unknown_parameter", json!([location, key])));
        }
    }
    Ok(())
}

fn reference<const WIDE: bool>(
    path: &[Pair<'_>],
    query: &[Pair<'_>],
    headers: &[Pair<'_>],
    body: &Json,
) -> Outcome {
    let Some(fields) = body.as_object() else {
        return Err(("variables_object", json!(["body"])));
    };
    check_unknown::<WIDE>(path, query, fields)?;
    if path.is_empty() {
        return Err(("input_required", json!(["id"])));
    }
    if path.iter().any(|p| p.1.is_empty()) {
        return Err(("input_type", json!(["id"])));
    }
    if path.len() > 1 {
        return Err(("input_duplicate_parameter", json!(["id"])));
    }
    let all = |key| query.iter().filter(move |p| p.0 == key).map(|p| p.1);
    if all("id").count() > 1 {
        return Err(("input_duplicate_parameter", json!(["limit"])));
    }
    let mut offsets = headers
        .iter()
        .filter(|(k, _)| WIDE && k.eq_ignore_ascii_case("id"));
    let offset = offsets.next().map(|(_, v)| *v);
    if offsets.next().is_some() {
        return Err(("input_duplicate_parameter", json!(["offset"])));
    }
    if offset.is_some_and(|s| !s.bytes().all(|b| matches!(b, b' '..=b'~' | b'\t'))) {
        return Err(("input_type", json!(["offset"])));
    }
    for (key, var) in [("json", "items"), ("on", "flag")] {
        if all(key).count() > 1 {
            return Err(("input_duplicate_parameter", json!([var])));
        }
    }

    // Decode in declaration order, so an earlier coercion failure also wins
    // over a later malformed JSON parameter or invalid text value.
    let number = |text: &str, path| {
        text.parse::<i32>()
            .map(Json::from)
            .map_err(|_| ("input_type", path))
    };
    let mut result = Vec::new();
    for var in Route::<WIDE>::CONTRACT.variables {
        let value = match var.name {
            "id" => Some(number(path[0].1, json!(["id"]))?),
            "limit" => all("id")
                .next()
                .map(|v| number(v, json!(["limit"])))
                .transpose()?,
            "offset" => offset.map(|v| number(v, json!(["offset"]))).transpose()?,
            "tags" => {
                let tags = all("tag")
                    .enumerate()
                    .map(|(i, v)| number(v, json!(["tags", i])))
                    .collect::<Result<Vec<_>, _>>()?;
                (!tags.is_empty()).then_some(Json::Array(tags))
            }
            "score" => fields.get("id").cloned(),
            "items" => all("json")
                .next()
                .map(|v| serde_json::from_str(v).map_err(|_| ("invalid_json", json!(["items"]))))
                .transpose()?,
            "flag" => all("on")
                .next()
                .map(|v| {
                    v.parse::<bool>()
                        .map(Json::from)
                        .map_err(|_| ("input_type", json!(["flag"])))
                })
                .transpose()?,
            _ => unreachable!(),
        };
        let mut object = json!({});
        if let Some(value) = value {
            object[var.name] = value;
        }
        let decoded =
            decode_endpoint_variables_cached(std::slice::from_ref(var), &object, &mut NoCache)
                .map_err(|e| failure(&e))?;
        result.push(format!("{:?}", decoded[0]));
    }
    Ok(result)
}

fn check<const WIDE: bool>(
    path: &[Pair<'_>],
    query: &[Pair<'_>],
    headers: &[Pair<'_>],
    body: &Json,
) {
    // Reuse "id" across namespaces and register bindings out of declaration order.
    let mut bindings = vec![
        Binding::Body {
            variable: "score",
            name: "id",
        },
        Binding::Query {
            variable: "tags",
            name: "tag",
        },
        Binding::Query {
            variable: "limit",
            name: "id",
        },
        Binding::Path {
            variable: "id",
            name: "id",
        },
    ];
    if WIDE {
        bindings.push(Binding::Header {
            variable: "offset",
            name: "Id",
        });
        bindings.push(Binding::Query {
            variable: "flag",
            name: "on",
        });
        bindings.push(Binding::QueryJson {
            variable: "items",
            name: "json",
        });
    }
    let endpoint = Endpoint::<Route<WIDE>>::new("/items/{id}", &bindings).unwrap();
    let expected = reference::<WIDE>(path, query, headers, body);
    let mut map = http::HeaderMap::new();
    for &(key, value) in headers {
        map.append(
            http::HeaderName::from_bytes(key.as_bytes()).unwrap(),
            http::HeaderValue::from_bytes(value.as_bytes()).unwrap(),
        );
    }
    let compact = |pairs: &[Pair<'_>]| {
        pairs
            .iter()
            .map(|&(k, v)| (CompactString::from(k), CompactString::from(v)))
            .collect::<Vec<_>>()
    };
    let (p, q) = (compact(path), compact(query));
    let indexed = IndexedJson::parse(serde_json::to_vec(body).unwrap().into()).unwrap();
    for (path, query, body) in [
        (
            ParameterPairs::Borrowed(path),
            ParameterPairs::Borrowed(query),
            body as &dyn VariableValues,
        ),
        (
            ParameterPairs::Strings(&p),
            ParameterPairs::Strings(&q),
            &indexed,
        ),
    ] {
        let actual = endpoint
            .bind_with_headers(path, query, Some(&map), Some(body))
            .and_then(|bound| bound.decode().map(|d| d.inputs));
        if let (Err(error), Err(expected_error)) = (&actual, &expected) {
            let diagnostic = endpoint.input_diagnostic(error);
            assert_eq!(
                (diagnostic.code, json!(diagnostic.path)),
                http_failure(expected_error.clone())
            );
        }
        assert_eq!(actual.map_err(|e| failure(&e)), expected);
    }
}

fn http_failure((code, mut path): Failure) -> Failure {
    let expected_code = if code == "variables_object" {
        "body_object"
    } else {
        code
    };
    if !matches!(code, "variables_object" | "input_unknown_parameter") {
        let (location, key) = match path[0].as_str().unwrap() {
            "id" => ("path", "id"),
            "limit" => ("query", "id"),
            "offset" => ("header", "Id"),
            "tags" => ("query", "tag"),
            "score" => ("body", "id"),
            "items" => ("query", "json"),
            "flag" => ("query", "on"),
            _ => unreachable!(),
        };
        path[0] = json!(key);
        path.as_array_mut().unwrap().insert(0, json!(location));
    }
    (expected_code, path)
}

fn scalar() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "0",
        "1",
        "-2",
        "+3",
        "004",
        "2147483647",
        "-2147483648",
        "2147483648",
        "",
        " 1",
        "1.0",
        "🦀",
        "123456789012345678901234567890",
    ])
}

fn pairs() -> impl Strategy<Value = Vec<Pair<'static>>> {
    let json_values = prop::sample::select(vec![
        "null",
        "[]",
        "[1,-2]",
        "[0,null]",
        "[1,false]",
        "[2147483648]",
        "false",
        "{",
        "",
    ]);
    let flags = prop::sample::select(vec!["true", "false", "0", "True"]);
    prop::collection::vec(
        prop_oneof![
            4 => scalar().prop_map(|s| ("tag", s)),
            2 => scalar().prop_map(|s| ("id", s)),
            2 => json_values.prop_map(|s| ("json", s)),
            1 => flags.prop_map(|s| ("on", s)),
        ],
        0..10,
    )
}

fn header_pairs() -> impl Strategy<Value = Vec<Pair<'static>>> {
    prop::collection::vec(
        (
            prop::sample::select(vec!["ID", "id", "X-Unbound"]),
            scalar(),
        ),
        0..4,
    )
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    // Keep an all-valid stream so early rejection never starves the later
    // variables, and exercise list growth with interleaved scalar keys.
    #[test]
    fn ordered_lists(
        tags in prop::collection::vec(any::<i32>(), 0..32),
        id in any::<i32>(), limit in any::<i32>(), score in any::<i32>(), flag in any::<bool>(),
    ) {
        let id = id.to_string();
        let limit = limit.to_string();
        let items = serde_json::to_string(&tags).unwrap();
        let tags = tags.iter().map(i32::to_string).collect::<Vec<_>>();
        let mut query = tags.iter().map(|v| ("tag", v.as_str())).collect::<Vec<_>>();
        query.insert(tags.len() / 2, ("id", &limit));
        let path = [("id", id.as_str())];
        let body = json!({"id": score});
        let headers = [("ID", limit.as_str())];
        check::<false>(&path, &query, &headers, &body);
        query.insert(0, ("on", if flag { "true" } else { "false" }));
        query.insert(query.len() / 2, ("json", &items));
        check::<true>(&path, &query, &headers, &body);
    }

    #[test]
    fn values(
        id in scalar(),
        query in pairs(),
        headers in header_pairs(),
        body in prop::sample::select(vec![
            json!({}), json!({"id": 7}), json!({"id": null}),
            json!({"id": false}), json!({"id": 2_147_483_648_i64}),
        ]),
    ) {
        let path = [("id", id)];
        check::<true>(&path, &query, &headers, &body);
        let narrow = query.into_iter().filter(|(k, _)| matches!(*k, "tag" | "id")).collect::<Vec<_>>();
        check::<false>(&path, &narrow, &headers, &body);
    }

    #[test]
    fn precedence(
        path in prop::collection::vec(
            (prop::sample::select(vec!["id", "id", "id", "aaa", "zzz"]), scalar()), 0..5,
        ),
        mut query in pairs(),
        headers in header_pairs(),
        extras in prop::collection::vec(
            prop::sample::select(vec!["aaa", "zzz", "id", "tag", "limit", ""]), 0..4,
        ),
        body in prop::sample::select(vec![json!({}), json!({"extra": 1, "aaa": 2}), json!([]), json!(null)]),
    ) {
        query.extend(extras.into_iter().map(|k| (k, "")));
        check::<true>(&path, &query, &headers, &body);
        check::<false>(&path, &query, &headers, &body);
    }
}
