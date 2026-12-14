# /// script
# requires-python = ">=3.11"
# dependencies = ["mcp==2.3.0"]
# ///
"""Exercise compiled people tools using the MCP Python SDK."""

import asyncio
import sys

from mcp import Client


async def main(url: str) -> None:
    async with asyncio.timeout(30), Client(url) as client:
        listing = await client.list_tools()
        tools = {tool.name: tool for tool in listing.tools}
        assert set(tools) == {"get_person", "list_people", "rename_person", "update_person"}
        assert tools["update_person"].input_schema["required"] == ["id"]

        people = await client.call_tool("list_people", {"first": 5})
        assert not people.is_error and people.structured_content["nodes"]

        invalid = await client.call_tool("rename_person", {"id": "1"})
        assert invalid.is_error and invalid.structured_content is None

        name = "SDK test"
        renamed = await client.call_tool("rename_person", {"id": "1", "name": name})
        assert not renamed.is_error and renamed.structured_content["name"] == name

        updated = await client.call_tool("update_person", {"id": "1", "note": None})
        assert not updated.is_error and updated.structured_content["note"] is None
        person = await client.call_tool("get_person", {"id": "1"})
        assert not person.is_error and person.structured_content["name"] == name


if __name__ == "__main__":
    asyncio.run(main(sys.argv[1]))
