# Changelog

## Unreleased

- MCP input errors name tool arguments and list allowed enum values. Use
  `Tool::on_null("Author not found.")` on a nullable projection to return a
  `not_found` tool error when the result is null.

- `gqlift_build::Compiler` now splits generated Rust files by default. Keep the
  `.parts` directory alongside the entry file. Use `.split_files(false)` for the
  previous two-file layout.
- OpenAPI schemas now include object and fragment descriptions. Variables
  without descriptions inherit text from a single directly bound field argument.
  Handwritten `Documentation` literals can set the new `fragments` field to `&[]`.
