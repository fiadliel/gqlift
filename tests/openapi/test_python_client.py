"""Exercise the unmodified Python SDK against the same live document as TypeScript."""
import json
import importlib
import os
from pathlib import Path
import sys
import datetime as dt

import httpx
import pytest

sys.path.insert(0, str(Path(__file__).parent / ".generated/python"))

from gqlift_client import Client
from gqlift_client.api.bindings import by_header, echo
from gqlift_client.api.responses import failure, null, rename, search
from gqlift_client.api.scalars import standard_scalars
from gqlift_client.models.echo_request_body import EchoRequestBody
from gqlift_client.models.endpoint_error_422 import EndpointError422
from gqlift_client.models.endpoint_error_500 import EndpointError500
from gqlift_client.models.filter_ import Filter
from gqlift_client.models.filter_view import FilterView
from gqlift_client.models.role import Role
from gqlift_client.models.person_result import PersonResult
from gqlift_client.models.rename_response_body import RenameResponseBody
from gqlift_client.models.rename_request_body import RenameRequestBody
from gqlift_client.models.search_response_body import SearchResponseBody
from gqlift_client.models.team_result import TeamResult
from gqlift_client.models.standard_scalars_request_body import StandardScalarsRequestBody
from gqlift_client.types import UNSET


@pytest.fixture
def client():
    with Client(base_url=os.environ["OPENAPI_BASE_URL"], timeout=httpx.Timeout(5),
                httpx_args={"trust_env": False}, raise_on_unexpected_status=True) as client:
        yield client


@pytest.mark.parametrize("show", [True, False])
def test_discriminators_nullable_references_and_optional_fields(client, show):
    response = search.sync_detailed(client=client, show=show)
    assert response.status_code == 200
    result = response.parsed
    assert isinstance(result, SearchResponseBody)
    person, team = result.nodes
    assert isinstance(person, PersonResult)
    assert isinstance(team, TeamResult)
    assert person.kind == "Person" and person.id == "1"
    assert person.name == "Ada" if show else person.name is UNSET
    assert team.kind == "Team" and team.title == "Core"
    assert isinstance(result.featured, PersonResult)
    assert result.featured.to_dict() == person.to_dict()
    assert result.missing_person is None
    assert result.to_dict() == json.loads(response.content)


def test_unknown_discriminator_is_not_decoded_as_a_known_branch():
    with pytest.raises(ValueError, match="kind must match const"):
        SearchResponseBody.from_dict({
            "nodes": [{"kind": "Unknown", "id": "1", "title": "Wrong"}],
            "featured": None, "missingPerson": None,
        })


def test_generated_request_serialization_and_null_response(client):
    response = rename.sync_detailed(client=client, body=RenameRequestBody(id="007", name="Grace"))
    assert response.status_code == 200
    assert isinstance(response.parsed, RenameResponseBody)
    assert response.parsed.person.id == "007"
    assert response.parsed.person.name == "Grace"
    response = null.sync_detailed(client=client)
    assert response.status_code == 200
    assert response.parsed is None and json.loads(response.content) is None


def test_primitive_scalar_allof_compatibility(client):
    response = echo.sync_detailed(client=client, body=EchoRequestBody(id="007", filter_=Filter(limit=3)))
    assert response.status_code == 200
    assert response.parsed.result.id == "007"
    assert response.parsed.result.score == 50
    assert response.parsed.result.role is Role.ADMIN
    assert isinstance(response.parsed.result.filter_, FilterView)
    assert response.parsed.result.filter_.limit == 3


def test_typed_header_bindings(client):
    response = by_header.sync_detailed("007", client=client, x_role=Role.USER, x_score=42)
    assert response.status_code == 200
    assert response.parsed.result.role == Role.USER
    assert response.parsed.result.score == 42
    assert response.headers["vary"] == "x-role, x-score"


def test_all_fixture_endpoints_are_generated():
    # The generator can report warnings and exit successfully while omitting an
    # endpoint. Do not let compilation of the remaining files hide that loss.
    for tag, name in [
        ("bindings", "by_header"),
        ("bindings", "echo"),
        ("bindings", "project"),
        ("bindings", "mixed"),
        ("bindings", "transport"),
        ("responses", "search"),
        ("responses", "null"),
        ("responses", "failure"),
        ("responses", "rename"),
        ("scalars", "scalars"),
        ("scalars", "scalar_text"),
        ("scalars", "standard_scalars"),
    ]:
        module = importlib.import_module(f"gqlift_client.api.{tag}.{name}")
        assert callable(module.sync_detailed)


def test_standard_formats_generate_native_date_and_datetime_types(client):
    timestamp = dt.datetime(2024, 2, 29, 12, 30, 1, 123456,
                            tzinfo=dt.timezone(dt.timedelta(hours=2)))
    body = StandardScalarsRequestBody(date=dt.date(2024, 2, 29), timestamp=timestamp)
    assert body.to_dict() == {"date": "2024-02-29", "timestamp": timestamp.isoformat()}
    response = standard_scalars.sync_detailed(client=client, body=body)
    assert response.status_code == 200
    result = response.parsed.scalars
    assert isinstance(result.date, dt.date) and not isinstance(result.date, dt.datetime)
    assert isinstance(result.timestamp, dt.datetime)
    assert result.date == body.date
    assert result.timestamp == timestamp.astimezone(dt.timezone.utc)
    assert result.timestamp.utcoffset() == dt.timedelta(0)
    assert json.loads(response.content)["scalars"]["timestamp"] == "2024-02-29T10:30:01.123456Z"


def test_shared_error_models(client):
    response = echo.sync_detailed(client=client, body=EchoRequestBody(id="1", score=101))
    assert response.status_code == 422
    assert isinstance(response.parsed, EndpointError422)
    assert response.parsed.status == 422
    assert response.parsed.title == "Unprocessable Entity"
    assert response.parsed.errors
    assert response.parsed.errors[0].code
    response = failure.sync_detailed(client=client)
    assert response.status_code == 500
    assert isinstance(response.parsed, EndpointError500)
    assert response.parsed.status == 500
    assert response.parsed.title == "Internal Server Error"


def test_response_extensions_survive_client_decoding():
    payload = {"nodes": [{"kind": "Team", "id": "2", "title": "Core", "newField": 7}],
               "featured": None, "missingPerson": None, "newRootField": True}
    assert SearchResponseBody.from_dict(payload).to_dict() == payload
