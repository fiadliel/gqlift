# Write Gqlift documentation

Keep user documentation in `docs/`. Use [Diátaxis](https://diataxis.fr/) to
choose a page's purpose and the
[Google developer documentation style guide](https://developers.google.com/style)
for language and formatting.

## Choose a page type

| Directory | Reader's need | Include |
| --- | --- | --- |
| `tutorials/` | Learn through a guided activity. | Prerequisites, one working path, visible results, and a concrete next lesson or task. |
| `how-to/` | Complete a specific task. | Starting conditions, direct steps, and a way to verify success. |
| `reference/` | Look up precise behavior. | API names, defaults, settings, supported features, and limits. |
| `explanation/` | Understand a concept or decision. | Context, relationships, tradeoffs, and rationale. |

Keep current contributor internals in `development/` and tentative work in the
sibling [development archive](../../../gqlift-development-notes/README.md).
Example READMEs can explain their source, but the main user
journey starts at [docs/README.md](../README.md).

Give each user page one primary purpose. Link to related page types when the
reader needs a procedure, definition, or explanation beyond that purpose. Add
new pages to the documentation index; avoid empty category placeholders.

Each crate README introduces its purpose, intended users, dependencies, and
first use. State prerequisites before examples, including any generated code
they need. Link to tutorials for the learning path and to reference pages for
detailed contracts. Support crates should identify their application-facing
alternatives.
Use docs.rs links for published API references. For crates without a verified
published reference, provide local `cargo doc` instructions and label source
links as source rather than API documentation.

## Write actionable pages

- Address the reader as "you" and use active voice.
- Use sentence case for headings and descriptive link text.
- Start procedures with the result and prerequisites. Use numbered steps for
  sequences and put conditions before the instruction they affect.
- State where to run commands and which terminal must stay open. Supply
  copyable commands without shell prompt characters.
- Use fenced code blocks with language identifiers. Show expected responses
  separately from commands.
- Match exact schema, feature, package, and API names. Distinguish example
  configuration from library defaults.
- In tutorials, introduce unfamiliar APIs before their first use. State what
  inputs they take and what they return before combining them in a larger step.
  Keep the context needed for that step in the tutorial and link to explanation
  pages for the broader rationale.
- Give each tutorial one learning goal and a working checkpoint. Continue from
  a named previous lesson, identify which files to keep or replace, and update
  existing entry points when the schema or API type changes. Keep tours of
  complete applications in the example catalog.
- End tutorials with specific next steps. Link how-to guides to relevant
  reference and explanation pages.
- Describe supported behavior as it exists. Label experimental features and
  missing capabilities where they affect the task.

## Validate a documentation change

Check local links and anchors. Follow the documented commands from their stated
directory, then compare responses with the examples. For a server tutorial,
verify startup, queries, mutations, readback, and shutdown. For generated-code
instructions, verify the schema and resolver changes together.

Use the smallest package and feature scope that validates the affected path.
Documentation-only changes don't require a full workspace test suite. When a
command can't be verified, report that limitation in the change description.

### Compile the published snippets

The `gqlift-docs-tests` workspace package includes the Markdown with
`#[doc = include_str!(...)]` in modules gated by `#[cfg(doctest)]`. Its build
script generates the tutorial schemas and application support from the same
Markdown. Keep snippets in the docs rather than maintaining copied Rust examples.
The harness also includes all crate READMEs and the loader API reference.
Examples that need a generated schema use this package's greeting API;
operation contracts are enabled for the OpenAPI and MCP examples.

From the repository root, run:

```sh
cargo test -p gqlift-docs-tests --doc
```

This compiles the CLI, Axum server, static operation, field addition, and
registered-only configuration snippets. CLI examples run; listener and build
script snippets use `no_run` so they compile without starting a server or
writing files. Don't mark Rust examples `ignore` to make failures disappear.

Keep tutorial code copyable from GitHub's Markdown view: show complete files
when asking readers to create or replace a file, and use ordinary Rust for
assertions and surrounding code. GitHub displays rustdoc's hidden `#` lines
literally, so they break pasted code even when doctests pass.

Compile the first-query, HTTP, and compiled-operation tutorials' complete Rust
files verbatim and run their CLI examples with response assertions:

```sh
cargo test -p gqlift-docs-tests --test getting_started
```

This check includes both build scripts and the HTTP server without running
them. The library is compiled directly from its Markdown snippet by the test
package. These checks complement doctests by compiling without rustdoc's
hidden-line processing or automatic `main` wrapper.

### Verify the runtime README's CLI handoff

The shared test package enables several features, so it cannot detect a missing
feature in an application's own manifest. Assemble the runtime README's manifest,
schema, build script, and library with the CLI from the lesson it links to:

```sh
python3 tests/documentation/prepare_readme_handoff.py
```

The preparer also checks that the Axum README and HTTP lesson use the same
dependencies, server, and request. It replaces Git dependency origins with local
workspace paths while preserving features, then creates a separate workspace
under `target/documentation/readme-handoff`. It copies the repository lockfile
and dev profile to retain dependency versions and build settings.

From the repository root, execute that application with the existing target cache:

```sh
cargo run --offline --manifest-path target/documentation/readme-handoff/Cargo.toml --target-dir target -p hello-api --example cli
```

The CLI must print `{"data":{"greeting":"Hello, Ada!"}}` and pass its response
assertion. The manifest's features and the README's actual build script must
supply everything the linked lesson needs.

### Check the other guides

The REST/OpenAPI guide uses tagged snippets for its schema, operations, build
script, resolvers, and server. Run its request checks with:

```sh
cargo test -p gqlift-docs-tests --test rest
```

This test executes the published build script and compares its generated schema
with the fixture used by the server. It sends requests through the published
router to verify reads, mutation readback, input errors, SSE events, and the
automatically served OpenAPI document. It also executes the OpenAPI reference's
registration helper. Both Markdown pages are included in the doctest harness.

The domain-model, first-loader, and nested-loader lessons use successive
replacements in one application. Their snippet markers let the build script
assemble all three checkpoints from the Markdown, including the edits to the
HTTP server. Run their CLI code and HTTP request checks, and compare the lookup
messages with each lesson:

```sh
cargo test -p gqlift-docs-tests --test loading_tutorial -- --nocapture --test-threads=1
```

TOML manifests, shell commands, and HTTP responses also need an end-to-end check;
rustdoc doesn't validate those. Follow the tutorial's stated directories and
verify each stage independently when dependencies or setup instructions change.
