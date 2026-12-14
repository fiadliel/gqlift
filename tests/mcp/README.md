# MCP client interoperability

Run `mise run test:mcp` from the repository root. The task uses uv to run
the locked MCP Python SDK against the compiled people example. The first
run may download Python and packages.

The ignored Rust test starts an Axum server on an ephemeral loopback port
with a fresh in-memory directory. The SDK lists tools, queries people,
checks a tool error, renames a person, clears a nullable field and reads
the change back. Each HTTP request gets fresh loaders.

After changing the SDK pin, run `uv lock --script tests/mcp/client.py`
and rerun the task.
