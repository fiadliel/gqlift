# Changelog

## Unreleased

- `gqlift_build::Compiler` now splits generated Rust files by default. Keep the
  `.parts` directory alongside the entry file. Use `.split_files(false)` for the
  previous two-file layout.
- OpenAPI schemas now include object and fragment descriptions. Variables
  without descriptions inherit text from a single directly bound field argument.
  Handwritten `Documentation` literals can set the new `fragments` field to `&[]`.
