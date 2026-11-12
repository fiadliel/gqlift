"""Schema conformance and independent semantic oracles for the public endpoint API."""
import json

import pytest
import schemathesis
from jsonschema_rs import Draft202012Validator
from schemathesis import checks
from schemathesis.core.failures import FailureGroup

schema = schemathesis.pytest.from_fixture("api_schema")


def expected_filter(value, depth=1):
    if value is None:
        return None
    result = {
        "limit": value.get("limit", 10),
        "ids": [str(item) for item in value.get("ids", ["7"])],
        "choice": next((str(item) for item in (value.get("choice") or {}).values()), None),
    }
    if depth:
        result["next"] = expected_filter(value.get("next"), depth - 1)
    return result


def expected_echo(body):
    return {
        "id": str(body["id"]), "count": body.get("count", 10),
        "ids": [str(item) for item in body.get("ids", ["7"])],
        "role": body.get("role", "ADMIN"), "score": body.get("score", 50),
        "matrix": body.get("matrix"), "filter": expected_filter(body.get("filter")),
    }


@schema.exclude(path="/failure").parametrize()
def test_generated_contract(case, http_session):
    response = case.call_and_validate(session=http_session)
    if response.status_code == 200 and case.path in ("/echo", "/project"):
        data = response.json()
        assert (data["result"] if case.path == "/echo" else data) == expected_echo(case.body)


def call(api, session, path, body=None, *, method="POST", query=None, path_parameters=None, excluded_checks=()):
    operation = api[path][method]
    kwargs = {"query": query, "path_parameters": path_parameters}
    if body is not None:
        kwargs.update(body=body, media_type="application/json")
    case = operation.Case(**kwargs)
    response = case.call(session=session)
    excluded_checks = list(excluded_checks)
    if path == "/failure":
        excluded_checks.append(checks.not_a_server_error)
    case.validate_response(response, excluded_checks=excluded_checks)
    return response


def validator(api, component):
    return Draft202012Validator({**api.raw_schema, "$ref": f"#/components/schemas/{component}"})


@pytest.mark.parametrize("body", [
    {"id": "007"}, {"id": "", "ids": []},
    {"id": "1", "count": -(2**31), "score": 0, "matrix": [None, [], [1, 2]]},
    {"id": "1", "count": 2**31-1, "score": 100, "role": "USER"},
    {"id": "1", "filter": {"next": {"choice": {"id": "2"}}}},
    {"id": "1", "filter": None, "matrix": None},
])
def test_body_roundtrip(api_schema, http_session, body):
    assert validator(api_schema, "Echo.RequestBody").is_valid(body)
    for path in ("/echo", "/project"):
        response = call(api_schema, http_session, path, body)
        assert response.status_code == 200
        data = response.json()
        assert (data["result"] if path == "/echo" else data) == expected_echo(body)


@pytest.mark.parametrize("patch", [
    {"id": None}, {"id": 7}, {"id": 7.0}, {"ids": [7]}, {"filter": {"choice": {"id": 2}}},
    {"count": None}, {"count": 2**31}, {"count": "1"},
    {"score": -1}, {"score": 101}, {"ids": "one"}, {"ids": [None]},
    {"role": "UNKNOWN"}, {"matrix": [1]}, {"matrix": [[None]]},
    {"typo": True}, {"filter": {"typo": True}}, {"filter": {"ids": 7}},
    {"filter": {"next": {"choice": {}}}},
    {"filter": {"choice": {"id": None}}},
    {"filter": {"choice": {"id": "1", "name": "Ada"}}},
])
def test_invalid_inputs_match_schema(api_schema, http_session, patch):
    body = {"id": "1", **patch}
    assert not validator(api_schema, "Echo.RequestBody").is_valid(body)
    assert call(api_schema, http_session, "/echo", body).status_code == 422


@pytest.mark.parametrize("show", [True, False])
def test_abstract_outputs(api_schema, http_session, show):
    response = call(api_schema, http_session, "/search", method="GET", query={"show": str(show).lower()})
    assert response.status_code == 200
    assert response.json() == {"nodes": [
        {"kind": "Person", "id": "1", **({"name": "Ada"} if show else {})},
        {"kind": "Team", "id": "2", "title": "Core"},
    ], "featured": {"kind": "Person", "id": "1", **({"name": "Ada"} if show else {})},
       "missingPerson": None}


def test_null_and_error_are_distinct(api_schema, http_session):
    assert call(api_schema, http_session, "/null", method="GET").json() is None
    response = call(api_schema, http_session, "/failure", method="GET")
    assert response.status_code == 500
    assert response.json() == {"type": "about:blank", "status": 500, "title": "Internal Server Error"}


def test_query_serialization(api_schema, http_session):
    response = call(api_schema, http_session, "/transport/{id}", method="GET",
                    path_parameters={"id": "007"}, query={"tag": ["a,b", "", "c"], "count": 3,
                    "where": json.dumps({"next": {"choice": {"name": "Ada"}}}),
                    "matrix": json.dumps([None, [], [1]])})
    assert response.status_code == 200
    assert response.json()["result"] == expected_echo({
        "id": "007", "count": 3, "ids": ["a,b", "", "c"],
        "filter": {"next": {"choice": {"name": "Ada"}}}, "matrix": [None, [], [1]],
    })


@pytest.mark.parametrize("query,status", [
    ("count=1&count=2", 422), ("typo=1", 422), ("where={", 400), ("score=101", 422),
    ("matrix=1", 422), ("where=%7B%22choice%22%3A%7B%7D%7D", 422),
])
def test_query_rejections(api_schema, http_session, query, status):
    response = http_session.get(api_schema.get_base_url().rstrip("/") + "/transport/1?" + query, timeout=5)
    assert response.status_code == status
    assert response.json()["status"] == status


def test_response_schema_detects_corruption(api_schema, http_session):
    case = api_schema["/echo"]["POST"].Case(body={"id": "1"}, media_type="application/json")
    response = case.call(session=http_session)
    case.validate_response(response)
    body = response.json()
    del body["result"]["id"]
    corrupted = type(response)(status_code=response.status_code, headers=response.headers,
        content=json.dumps(body).encode(), request=response.request, elapsed=response.elapsed, verify=True)
    with pytest.raises(FailureGroup):
        case.validate_response(corrupted, checks=[checks.response_schema_conformance])


@pytest.mark.parametrize("body", [None, {}, {"amount": 17, "filter": {"next": {}}}])
def test_mixed_binding_and_optional_body(api_schema, http_session, body):
    response = call(api_schema, http_session, "/mixed/{id}", body, path_parameters={"id": "007"})
    assert response.status_code == 200
    values = {"id": "007", **(body or {})}
    values["count"] = values.pop("amount", 10)
    assert response.json()["result"] == expected_echo(values)


@pytest.mark.parametrize("payload,content_type,status", [
    (b"{", "application/json", 400),
    (b"[]", "application/json", 422),
    (b'{"id":"1"}', "text/plain", 415),
    (b"", None, 422),
    (b" " * (2 * 1024 * 1024 + 1), "application/json", 413),
])
def test_transport_errors_match_document(api_schema, http_session, payload, content_type, status):
    from schemathesis.core.transport import Response
    response = http_session.post(api_schema.get_base_url().rstrip("/") + "/echo",
        data=payload, headers={} if content_type is None else {"content-type": content_type}, timeout=5)
    assert response.status_code == status
    case = api_schema["/echo"]["POST"].Case(body={}, media_type="application/json")
    case.validate_response(Response.from_requests(response, verify=True))


@pytest.mark.parametrize("method,path,allowed", [
    ("GET", "/echo", {"POST"}),
    ("POST", "/search", {"GET", "HEAD"}),
])
def test_method_rejections_match_document(api_schema, http_session, method, path, allowed):
    response = http_session.request(method, api_schema.get_base_url().rstrip("/") + path,
        data=b"{invalid JSON", headers={"content-type": "application/json"}, timeout=5)
    assert response.status_code == 405
    assert response.headers["content-type"].startswith("application/problem+json")
    assert response.headers["cache-control"] == "no-store"
    assert {value.strip() for value in response.headers["allow"].split(",")} == allowed
    documented_method = "post" if method == "GET" else "get"
    assert "405" not in api_schema.raw_schema["paths"][path][documented_method]["responses"]
    Draft202012Validator({
        "type": "object",
        "required": ["type", "title", "status"],
        "properties": {
            "type": {"type": "string", "format": "uri", "const": "about:blank"},
            "title": {"type": "string", "const": "Method Not Allowed"},
            "status": {"type": "integer", "const": 405},
            "instance": {"type": "string", "format": "uri-reference"},
            "errors": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "required": ["detail"],
                    "properties": {
                        "detail": {"type": "string"},
                        "code": {"type": "string"},
                        "path": {"type": "array", "items": {"oneOf": [{"type": "string"}, {"type": "integer", "minimum": 0}]}},
                    },
                    "additionalProperties": True,
                },
            },
        },
        "additionalProperties": True,
    }).validate(response.json())


def test_documentation_fidelity(api_schema):
    schemas = api_schema.raw_schema["components"]["schemas"]
    variables = schemas["Echo.RequestBody"]["properties"]
    assert variables["count"]["description"] == "Requested row count.\n\nDefaults to ten."
    for name in ["Echo", "Project", "Transport", "Mixed"]:
        definition = schemas["Filter"]
        assert definition["description"] == "Recursive filtering options."
        limit = definition["properties"]["limit"]
        assert limit["description"] == "Maximum rows, including nested filters."
        assert limit["deprecated"] is True
        assert limit["x-deprecation-reason"] == "No longer supported"
        for field in ["ids", "next"]:
            assert definition["properties"][field]["deprecated"] is True
            assert "x-deprecation-reason" not in definition["properties"][field]
        choice = schemas["Choice"]
        assert choice["description"] == "Select one identity."
        branch = next(branch for branch in choice["oneOf"] if branch["required"] == ["id"])
        assert branch["properties"]["id"]["description"] == "Look up by identifier."
        assert branch["properties"]["id"]["x-deprecation-reason"] == "Use name"
    assert variables["role"]["$ref"] == "#/components/schemas/Role"
    role = schemas["Role"]
    assert role["description"] == "Permission assigned to a person."
    assert role["enum"] == ["ADMIN", "USER"]
    assert role["oneOf"] == [
        {"const": "ADMIN", "description": "Administrator access."},
        {"const": "USER", "description": "Legacy member access.", "deprecated": True, "x-deprecation-reason": "Use ADMIN"},
    ]
    output = schemas["Echo.ResponseBody"]["properties"]["result"]["properties"]["role"]
    assert output["$ref"] == "#/components/schemas/Role"
    assert output["x-deprecation-reason"] == "Use permissions"
    parameters = {p["name"]: p for p in api_schema.raw_schema["paths"]["/transport/{id}"]["get"]["parameters"]}
    assert parameters["count"]["description"] == variables["count"]["description"]
    assert parameters["score"]["description"] == "Bounded score."
    assert schemas["Mixed.RequestBody"]["properties"]["amount"]["description"] == variables["count"]["description"]


def test_scalar_contracts_match_codecs():
    from pathlib import Path
    corpus = json.loads((Path(__file__).parent / ".generated/scalar-samples.json").read_text())
    for scalar in corpus:
        input_schema = Draft202012Validator(scalar["input"], validate_formats=True)
        output_schema = Draft202012Validator(scalar["output"], validate_formats=True)
        text_schema = Draft202012Validator(scalar["text"], validate_formats=True)
        for case in scalar["cases"]:
            if scalar["exact"] or case["accepted"]:
                assert input_schema.is_valid(case["value"]) == case["accepted"], (scalar["name"], case)
                assert text_schema.is_valid(case["value"]) == case["accepted"], (scalar["name"], case)
            if case["accepted"]:
                assert output_schema.is_valid(case["output"]), (scalar["name"], case)
        for value in [None, 1, True, [], {}]:
            assert not input_schema.is_valid(value)


SCALARS = {
    "uuid": "550E8400E29B41D4A716446655440000",
    "nonNil": "{550e8400-e29b-41d4-a716-446655440000}",
    "date": "2024-02-29", "time": "12:30", "datetime": "2024-02-29T12:30",
    "timestamp": "2024-02-29T12:30:01.123456789+02:00", "span": "p1d", "label": "Été𐐀^$",
}


@pytest.mark.parametrize("text", [False, True])
@pytest.mark.parametrize("label,excluded_checks", [
    pytest.param("Été^$", (), id="schemathesis"),
    # Schemathesis approximates \p{L} with Latin ranges during response
    # validation. jsonschema-rs below validates the original Unicode schema.
    pytest.param("Été𐐀^$", (checks.response_schema_conformance,), id="unicode"),
])
def test_scalar_operation_roundtrip(api_schema, http_session, text, label, excluded_checks):
    body = {**SCALARS, "label": label}
    assert validator(api_schema, "Scalars.RequestBody").is_valid(body)
    response = (call(api_schema, http_session, "/scalar-text/{uuid}", method="GET",
                     path_parameters={"uuid": body["uuid"]},
                     query={key: value for key, value in body.items() if key != "uuid"},
                     excluded_checks=excluded_checks)
                if text else call(api_schema, http_session, "/scalars", body, excluded_checks=excluded_checks))
    assert response.status_code == 200
    result = response.json()
    validator(api_schema, "Scalars.ResponseBody").validate(result)
    assert result["scalars"] == {
        "uuid": "550e8400-e29b-41d4-a716-446655440000",
        "nonNil": "550e8400-e29b-41d4-a716-446655440000",
        "date": "2024-02-29", "time": "12:30:00", "datetime": "2024-02-29T12:30:00",
        "timestamp": "2024-02-29T10:30:01.123456789Z", "span": "P1D", "label": label,
    }


@pytest.mark.parametrize("patch", [{"nonNil": "00000000-0000-0000-0000-000000000000"}, {"uuid": "bad"}, {"label": "Ada\n"}, {"label": ""}])
def test_scalar_constraints_reject_invalid_values(api_schema, http_session, patch):
    body = {**SCALARS, **patch}
    assert not validator(api_schema, "Scalars.RequestBody").is_valid(body)
    assert call(api_schema, http_session, "/scalars", body).status_code == 422


@pytest.mark.parametrize("patch", [
    {"date": "0000-01-01"}, {"date": "-000001-01-01"},
    {"date": "1900-02-29"}, {"date": "2024-04-31"},
    {"timestamp": "2024-02-29T12:30Z"},
    {"timestamp": "2024-02-29T12:30:00+24:00"},
    {"timestamp": "2024-02-29T12:30:00.1234567890Z"},
    {"timestamp": "2016-12-31T23:59:60Z"},
    {"time": "12:30Z"}, {"datetime": "2024-02-29T12:30:00Z"},
    {"span": "PT0.1234567890S"}, {"span": "PT0,5S"},
])
@pytest.mark.parametrize("text", [False, True])
def test_temporal_schema_and_decoder_reject_the_same_invalid_forms(api_schema, http_session, patch, text):
    body = {**SCALARS, "label": "Ada", **patch}
    assert not validator(api_schema, "Scalars.RequestBody").is_valid(body)
    if text:
        response = call(api_schema, http_session, "/scalar-text/{uuid}", method="GET",
                        path_parameters={"uuid": body["uuid"]},
                        query={key: value for key, value in body.items() if key != "uuid"})
    else:
        response = call(api_schema, http_session, "/scalars", body)
    assert response.status_code == 422


@pytest.mark.parametrize("timestamp", [
    "0001-01-01T00:00:00+00:01", "0001-01-01T00:00:59.5+00:01",
    "0001-01-01T00:00:59.999999999+00:01", "9999-12-31T23:59:59-00:01",
])
def test_timestamp_normalization_enforces_documented_utc_bounds(api_schema, http_session, timestamp):
    response = call(api_schema, http_session, "/standard-scalars",
                    {"date": "2024-02-29", "timestamp": timestamp})
    assert response.status_code == 422
