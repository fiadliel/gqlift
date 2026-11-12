# OpenAPI conformance harness

Run from the repository root:

```sh
mise run test:openapi
```

Mise installs the pinned Node.js, pnpm, Python, and uv versions and installs
packages using the committed pnpm and uv lockfiles. The first run needs network
access. Tests require a loopback listener; no external service is contacted by
the tests themselves.

This ports the reference implementation's external checks to the current typed
endpoint API. It uses one live fixture and one generated document for all
consumers. It has no runtime dependency on the reference checkout.

## Workflow

`run.mjs` builds `gqlift-openapi-fixture` with default features using Cargo's
existing toolchain, profile, and target directory. It reads the executable path
from Cargo's JSON output, starts it on an OS-assigned loopback port, and waits for
an explicit readiness line. The server is terminated after success, failure, or
interruption, with a bounded shutdown wait. Tests use request timeouts.

Set `OPENAPI_FIXTURE_BIN` to an absolute executable path to reuse a fixture built
with an existing workspace feature configuration, avoiding a separate Cargo build.

TypeScript 7 provides `tsc` through the `@typescript/native` alias. The
`typescript` dependency aliases `@typescript/typescript6` because Hey API 0.99.0
and the AST tests require the TypeScript 6 compiler API.

The client stage:

1. Fetches the live document into `.generated/openapi.json`.
2. Lints OpenAPI structure and references with Redocly's `spec` ruleset.
3. Generates a TypeScript SDK with `@hey-api/openapi-ts` and the documented
   exactly-one resolver configuration; generated files and dependencies are unmodified.
4. Checks that body component names do not collide with SDK operation types,
   and typechecks accepted inputs, rejected inputs, and abstract-output narrowing.
5. Calls the fixture using the generated client.
   Kubb and Orval also generate fetch clients from the same document, typecheck
   accepted/rejected inputs and union narrowing, and exercise actual requests.
6. Compiles every schema component with Ajv and validates actual response bodies
   and deterministic accepted/rejected input cases in the complete document scope.
7. Generates an unmodified Python SDK with pinned `openapi-python-client`, compiles
   every generated module, and exercises actual HTTP requests and model decoding.
   Checks cover named fragments, dotted operation component names, discriminated
   unions, nullable references, omitted fields, request serialization, and null responses.

The contract stage uses Schemathesis to generate positive and negative requests
for each non-failing operation. It checks statuses, media types, response schemas,
and input acceptance/rejection. Independent value assertions verify that echo
responses reflect decoded inputs, including defaults; a schema-shaped constant
response is insufficient. Deterministic regressions cover boundary values,
invalid inputs, query serialization, optional bodies, transport errors, and
corrupted response payloads. The intentional `/failure` endpoint is checked
separately against its documented 500 response. Mixed temporal scalar routes disable
only generated positive-data acceptance: Span per-unit bounds and Timestamp UTC
normalization bounds remain codec checks. Patterns describe calendar validity,
syntax, precision and canonical output; standard Date/Timestamp mappings are
also exercised by `/standard-scalars`. Deterministic valid values exercise successful requests on
both body and textual bindings.

`fixture/` is a workspace member, so normal Rust workspace checks compile it.
The external suites are opt-in and do not run during ordinary Cargo tests.
The fixture uses a generic typed handler and `gqlift_axum::EndpointRequest` for
HTTP extraction through projection/encoding, including RFC 9457 problems and
default status mapping. `EndpointRouter` registers each typed endpoint once for
routing and documentation. It binds the endpoint to the handler, attaches options,
and supplies shared problem schemas. The registry also owns method filtering
and the matching 405 fallback. JavaScript and Python checks validate actual
method rejections against the exported schema.
Generated documents, SDKs, environments, and caches are ignored.

## Focused runs

```sh
mise run test:openapi:client
mise run test:openapi:contract
```

Pass pytest filters or a larger Hypothesis profile through the runner:

```sh
mise -C tests/openapi exec -- node run.mjs contract -k test_query_rejections
mise -C tests/openapi exec -- node run.mjs contract --hypothesis-profile=deep
```

The default `ci` profile is deterministic with up to 100 examples per generated
operation test. `deep` uses up to 1,000 examples. Hypothesis's generated workload
is not a guarantee of exhaustive combinations; deterministic boundary cases are
kept alongside it.

## Fixture coverage

| Route | Purpose |
| --- | --- |
| POST `/echo` | Required/defaulted variables, numeric and string IDs, enum, bounded scalar, nested lists, recursive input, `@oneOf` |
| POST `/project` | Same compiled operation and inputs, projected response |
| GET `/transport/{id}` | Path binding, repeated query arrays, primitive query conversion, JSON query objects/lists |
| POST `/mixed/{id}` | Path plus renamed body property, optional/absent body |
| GET `/search` | Named concrete interface branches, aliased typename, conditional field, nullable fragment references |
| GET `/null` | Successful projected null |
| GET `/failure` | Masked execution failure rather than successful partial data |
| POST `/rename` | Mutation with supplied values reflected in output |
| POST `/scalars` | UUID/Jiff/regexp codecs and normalized outputs |
| POST `/standard-scalars` | Standard date/date-time mappings and generated native client types |
| GET `/scalar-text/{uuid}` | The same codecs through path and query bindings |

A single route declaration feeds both Axum and `Document::route`, and the same
`Endpoint<Op>` instance binds, executes, and encodes requests. The fixture owns
JSON parsing, a 2 MiB body limit, and its small error response format. Those are
application policies, not new gqlift-openapi behavior. Error bodies use four shared
components registered with `Document::component`, preserving each status constant. It is not a production
server or a duplicate HTTP framework. In particular, it consumes parsed JSON;
raw duplicate-key handling is outside this harness's endpoint-contract checks.

The fixture's `--scalar-samples` mode exports a test corpus from real codecs,
including their input/output/text schemas, acceptance results, and serialized
outputs. The runner saves it under `.generated/` for both Ajv and jsonschema-rs.
UUID, regexp, Date, LocalTime, LocalDateTime and Timestamp acceptance in the
shared corpus must match the schemas. Span schemas must accept every successful
codec value, while per-unit bounds remain Jiff checks. Separate regressions check
the documented Timestamp UTC normalization bounds. Metadata assertions also cover input descriptions, enum-member docs,
deprecation defaults/empty reasons, and renamed bindings.

## Known compatibility limits

Schemathesis 4.34.1 rewrites Unicode property escapes to approximate Python
character ranges, including during response validation. Its `\p{L}` replacement
covers only a subset of Latin letters. Scalar roundtrips use `Été^$` with all
Schemathesis checks enabled. Separate Unicode boundary cases use `Été𐐀^$` and
replace only Schemathesis's response-schema check with jsonschema-rs validation
against the original exported schema; status and content-type checks stay enabled.
Both cases cover body and textual bindings, check normalized output values, and
validate responses with jsonschema-rs. The shared corpus also exercises Unicode
with Ajv. Generated cases passing does not establish full Unicode coverage with
this Schemathesis version.

Endpoint bodies use `.RequestBody` and `.ResponseBody` component suffixes so
generated model names stay distinct from operation input/result aliases. Checks
cover the actual generated declarations for every fixture endpoint and import
`EchoData`, `EchoRequestBody`, and `EchoResponseBody` with their intended roles.

The pinned TypeScript generator accepts ordinary body/path/query bindings and
narrows discriminated `oneOf` abstract outputs using typename constants.
The fixture also shares a named fragment across endpoints; schema checks verify
references and discriminator mappings, and TypeScript checks import the generated
fragment and concrete branch types. The
`@oneOf` empty-input regression requires explicit complete object alternatives;
property-count constraints alone were lost in generated TypeScript.

The default TypeScript generator still accepts objects containing members from
multiple alternatives. The reusable
[`gqliftTypeScript` configuration](../../crates/gqlift-openapi/contrib/hey-api.mjs)
adds optional `never` properties for the excluded members of closed single-property
alternatives. Compile-time regressions reject multiple members in literals,
variables, and spreads. This is an explicit generator configuration requirement,
not a guarantee made by the OpenAPI document for every client generator. See the
[configuration guide](../../docs/reference/openapi.md#typescript-exactly-one-inputs).

`@hey-api/openapi-ts` 0.99.0 does **not** automatically serialize query parameters
with `content: application/json`. The live document is valid and the contract
suite exercises that wire format independently. `compatibility.test.mjs` runs
an actual generated-client request and reports only its recognized serializer
exception as a visible Node test TODO. Any other failure fails the test. A
future generator fix turns it into a normal pass. No handwritten serializer or
SDK patch hides the limitation. This harness does not claim universal client
compatibility.

The Python client uses `openapi-python-client` 0.29.1. Its generated `PersonResult`
and `TeamResult` models correctly decode the live discriminated union; nullable
references preserve `None`, and omitted conditional fields preserve `UNSET`.
`python-client.yaml` sets only the package name, without renaming schema types or
patching templates. All generators consume the same complete exported document.

The additional TypeScript trials use Kubb 5.29.0 with `@kubb/plugin-ts` 6.0.4
and `@kubb/plugin-fetch` 6.7.5, and Orval 8.50.0 with its fetch client.
`generate-clients.mjs` sets their base URLs to the live fixture. Orval's
`operationName` option names the `Null` operation `nullValue` to avoid an invalid
`export const null` declaration. Generated code and the input document are
unmodified. Kubb emits extensionless imports, so `tsconfig.generators.json` uses
TypeScript's bundler module resolution for these clients and their callers.

`additional-clients.ts` checks required fields, string IDs, arrays, enums,
unknown input fields, temporal strings, and discriminated output narrowing.
`additional-clients.test.mjs` verifies every operation is generated and exercises
defaults, recursive inputs, projections, conditional fields, nullable references,
mutations, mixed bindings, null responses, nanosecond timestamps, documented
400/500 errors, and query serialization through both generated clients.

Kubb passes repeated-array and JSON query-content serialization. Orval passes
repeated arrays but uses string conversion for JSON query content; its specific
malformed query and `invalid_json` response are a visible test TODO. Both
generators accept multiple members of exactly-one inputs. Compile-time tests
keep the literal and variable-assignment failures visible as TODOs, while
requiring empty inputs to be rejected. Unrecognized failures fail normally;
generator fixes turn these checks into passes without changing their assertions.

The Python trial also calls `/echo` with the shared `Filter` input model and
checks its shared `Role` enum and primitive `Score` output. Redundant scalar
`allOf` wrappers are omitted, so the former expected decoding failure now passes.
A completeness check ensures every fixture endpoint was generated: this generator
can exit successfully with warnings while omitting endpoints. This trial still
does not establish full codec validation or universal generator compatibility.

## Extending and upgrading

Add operations to `fixture/operations.graphql`, register them once in the fixture,
and add semantic assertions for their successful results. Prefer real generated
contracts over hand-written schema fragments. Keep negative type assertions in
`client.ts` and `additional-clients.ts`, and schema-invalid cases in `test_contract.py`; test actual wire
behavior as well as exported JSON structure.

Update tool versions and their lockfiles together, then run the full task. Review
changes to accepted/rejected client types, serialization, and TODO results.
Do not rewrite snapshots or suppress a validator failure to make an upgrade pass.
