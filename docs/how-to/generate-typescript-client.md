# Generate a TypeScript client with exactly-one inputs

Keep GraphQL `@oneOf` input constraints in a generated TypeScript client.
Start with an exported OpenAPI document and a client project using
`@hey-api/openapi-ts` 0.99.0.

GraphQL `@oneOf` input objects are exported as closed `oneOf` alternatives with
one required, non-null member each. JSON Schema validators reject inputs with
zero or multiple members. TypeScript's ordinary object unions can accept an
object containing members from several alternatives, even when the OpenAPI
schema disallows it.

For `@hey-api/openapi-ts` 0.99.0, copy the reusable
[`contrib/hey-api.mjs`](../../crates/gqlift-openapi/contrib/hey-api.mjs) module into
your client project and use its TypeScript plugin configuration:

```js
import { createClient } from '@hey-api/openapi-ts';
import { gqliftTypeScript } from './hey-api.mjs';

await createClient({
  input: './openapi.json',
  output: './sdk',
  plugins: [gqliftTypeScript, '@hey-api/client-fetch', '@hey-api/sdk'],
});
```

The resolver gives excluded members optional `never` types, so `{ id: '1' }`
and `{ name: 'Ada' }` are accepted while `{ id: '1', name: 'Ada' }` is rejected,
including when passed through a variable or spread. It preserves member types
and documentation and leaves other union shapes to the generator. Enable
TypeScript `strict` mode. Without `exactOptionalPropertyTypes`, an excluded member
may be explicitly `undefined`; JSON serialization omits that member.

The OpenAPI schema, generator package, and generated SDK files need no patches.
Other generators may need their own configuration to preserve this constraint.

This configuration targets version 0.99.0's `$resolvers` API and intermediate
schema representation. The conformance harness pins that version and checks the
generated types in `tests/openapi/typescript.test.mjs`; run the client checks
when upgrading. An input with N members generates N(N − 1) optional `never`
properties, so very wide `@oneOf` inputs increase SDK type size quadratically.

## Check the generated types

Run your client's TypeScript check. An input containing one allowed member
should compile; an input containing two members should fail type checking.
Also validate serialized requests against the OpenAPI schema: TypeScript
checking doesn't replace runtime validation.

See the [external client tests](../../tests/openapi/README.md) for executable
checks using this configuration.
