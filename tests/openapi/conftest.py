"""Consumers share the live fixture started and stopped by run.mjs."""
import os

import pytest
import requests
import schemathesis
from hypothesis import settings

settings.register_profile("ci", max_examples=100, deadline=None, derandomize=True)
settings.register_profile("deep", max_examples=1000, deadline=None)


@pytest.fixture(scope="session")
def http_session():
    with requests.Session() as session:
        # Local fixture traffic must not be affected by developer proxy settings.
        session.trust_env = False
        yield session


@pytest.fixture(scope="session")
def api_schema():
    base_url = os.environ.get("OPENAPI_BASE_URL")
    if not base_url:
        pytest.fail("Run `mise run test:openapi:contract` to start the fixture")
    config = schemathesis.Config.from_dict({
        "request-timeout": 5,
        "checks": {
            "enabled": False,
            "not_a_server_error": {"enabled": True},
            "status_code_conformance": {"enabled": True},
            "content_type_conformance": {"enabled": True},
            "response_schema_conformance": {"enabled": True, "validate-formats": True},
            "negative_data_rejection": {"enabled": True, "expected-statuses": [400, 413, 415, 422]},
            "positive_data_acceptance": {"enabled": True, "expected-statuses": [200, 413]},
        },
        "generation": {"mode": "all"},
        # The mixed-scalar routes include calendar spans whose per-unit ranges
        # are checked by Jiff, and UTC-normalization bounds for timestamps.
        # Standard date/timestamp syntax is exercised independently too.
        "operations": [{"include-path": "/scalars", "checks": {
            "positive_data_acceptance": {"enabled": False},
        }}, {"include-path": "/scalar-text/{uuid}", "checks": {
            "positive_data_acceptance": {"enabled": False},
        }}],
    })
    return schemathesis.openapi.from_url(f"{base_url}/openapi.json", config=config)
