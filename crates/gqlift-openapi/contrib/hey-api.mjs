// @hey-api/openapi-ts 0.99.0 configuration for Gqlift's closed @oneOf inputs.
// Keep this in generator configuration; do not patch the generated SDK.
// The resolver API and IR shape are version-specific; the conformance harness
// pins this version and tests generated types before accepting upgrades.
export const gqliftTypeScript = {
  name: '@hey-api/typescript',
  $resolvers: {
    union({ $, schemas, childResults }) {
      // Each alternative must require its sole property and reject other keys.
      // Leave nullable, open, referenced, and other union shapes to the generator.
      if (schemas.length < 2 || !schemas.every(schema =>
        schema.type === 'object'
        && schema.additionalProperties?.type === 'never'
        && !schema.patternProperties
        && Object.keys(schema.properties ?? {}).length === 1
        && schema.required?.length === 1
        && Object.hasOwn(schema.properties, schema.required[0]))) return;

      const names = schemas.map(schema => schema.required[0]);
      if (new Set(names).size !== names.length) return;

      // TypeScript otherwise accepts properties from several union members,
      // even though additionalProperties: false forbids them on the wire.
      // N alternatives add N(N - 1) optional never properties to the SDK types.
      return $.type.or(...childResults.map((child, index) => {
        const excluded = $.type.object();
        for (const name of names) {
          if (name !== names[index]) excluded.prop(name, property => property.optional().type('never'));
        }
        return $.type.and(child.type, excluded);
      }));
    },
  },
};
