import assert from 'node:assert/strict';
import Ajv from 'ajv/dist/2020.js';

// Validate in the complete document scope: local refs must resolve after export.
export async function validateContract(document, baseUrl, scalarSamples) {
  const ajv = new Ajv({ strict: false, formats: { uuid: true, date: true, 'date-time': true, int32: true, double: true, uri: true, "uri-reference": true } });
  // Numeric formats select client types; explicit bounds validate Int values.
  // UUID output has an explicit canonical pattern; jsonschema-rs additionally
  // asserts standard UUID/date/date-time formats. Ajv checks the generated
  // patterns, including calendar validity and the stricter UTC output shape.
  for (const scalar of scalarSamples) {
    const input = ajv.compile(scalar.input);
    const output = ajv.compile(scalar.output);
    const text = ajv.compile(scalar.text);
    for (const sample of scalar.cases) {
      if (scalar.exact || sample.accepted) {
        assert.equal(input(sample.value), sample.accepted, `${scalar.name}: ${JSON.stringify(sample.value)}`);
        assert.equal(text(sample.value), sample.accepted, `${scalar.name} textual input`);
      }
      if (sample.accepted) assert.ok(output(sample.output), `${scalar.name} output: ${JSON.stringify(output.errors)}`);
    }
    for (const value of [null, 1, true, [], {}]) assert.equal(input(value), false, scalar.name);
  }
  ajv.addSchema(document, 'api');
  const components = document.components.schemas;
  assert.equal(components.Date.format, 'date');
  assert.equal(components['Timestamp.Input'].format, 'date-time');
  assert.equal(components['Timestamp.Output'].format, 'date-time');
  for (const name of ['LocalTime.Input', 'LocalTime.Output', 'LocalDateTime.Input', 'LocalDateTime.Output', 'Span.Input', 'Span.Output']) {
    assert.equal(components[name].format, undefined, `${name} must not claim offset/duration semantics`);
  }
  assert.equal(components['Echo.RequestBody'].properties.count.format, 'int32');
  const matrix = components['Echo.RequestBody'].properties.matrix;
  assert.deepEqual(matrix.type, ['array', 'null']);
  assert.deepEqual(matrix.items.type, ['array', 'null']);
  assert.equal(matrix.items.items.format, 'int32');
  assert.equal(components.EndpointError405, undefined);
  const methodError = ajv.compile({
    type: 'object',
    required: ['type', 'title', 'status'],
    properties: {
      type: { type: 'string', format: 'uri', const: 'about:blank' },
      title: { type: 'string', const: 'Method Not Allowed' },
      status: { type: 'integer', const: 405 },
      instance: { type: 'string', format: 'uri-reference' },
      errors: {
        type: 'array',
        minItems: 1,
        items: {
          type: 'object',
          required: ['detail'],
          properties: {
            detail: { type: 'string' },
            code: { type: 'string' },
            path: { type: 'array', items: { oneOf: [{ type: 'string' }, { type: 'integer', minimum: 0 }] } },
          },
          additionalProperties: true,
        },
      },
    },
    additionalProperties: true,
  });
  for (const [path, item] of Object.entries(document.paths)) {
    for (const [method, operation] of Object.entries(item)) {
      assert.equal(operation.responses[405], undefined);
      // The fixture has no request policies (403); body limits (413/415) need a JSON body.
      assert.equal(operation.responses[403], undefined);
      const bodyCodes = operation.requestBody ? [413, 415] : [];
      for (const code of [400, 422, 500, 504, 413, 415]) {
        if (!bodyCodes.includes(code) && (code === 413 || code === 415)) {
          assert.equal(operation.responses[code], undefined);
          continue;
        }
        assert.deepEqual(operation.responses[code],
          { $ref: `#/components/responses/EndpointError${code}` });
        assert.deepEqual(document.components.responses[`EndpointError${code}`].content['application/problem+json'].schema,
          { $ref: `#/components/schemas/EndpointError${code}` });
      }
      const unsupported = method === 'post' ? 'GET' : 'POST';
      const rejected = await fetch(`${baseUrl}${path.replace(/\{[^}]+\}/g, 'unused')}`, {
        method: unsupported,
        ...(unsupported === 'POST' ? { headers: { 'content-type': 'application/json' }, body: '{invalid JSON' } : {}),
        signal: AbortSignal.timeout(5000),
      });
      assert.equal(rejected.status, 405, `${unsupported} ${path}`);
      assert.match(rejected.headers.get('content-type'), /^application\/problem\+json/);
      assert.equal(rejected.headers.get('cache-control'), 'no-store');
      assert.deepEqual(rejected.headers.get('allow').split(',').map(value => value.trim()).sort(), method === 'post' ? ['POST'] : ['GET', 'HEAD']);
      const error = await rejected.json();
      assert.ok(methodError(error), JSON.stringify(methodError.errors));
    }
  }
  assert.equal(components.Score.type, 'integer');
  assert.equal(components.Score.allOf, undefined);
  assert.equal(components.Filter.properties.next.anyOf[0].$ref, '#/components/schemas/Filter');
  for (const endpoint of ['Echo', 'Project', 'Mixed']) {
    const variables = components[`${endpoint}.RequestBody`];
    assert.equal(variables.properties.role.$ref, '#/components/schemas/Role');
    assert.equal(variables.properties.score.$ref, '#/components/schemas/Score');
    assert.equal(variables.properties.filter.anyOf[0].$ref, '#/components/schemas/Filter');
  }
  assert.equal(Object.keys(components).some(name => name.endsWith('.Input.Filter')), false);
  assert.notDeepEqual(components['UUID.Input'], components['UUID.Output']);
  assert.equal(components['UUID.Input'].minLength, 32);
  assert.equal(components['UUID.Output'].minLength, 36);
  const uuidParameter = document.paths['/scalar-text/{uuid}'].get.parameters.find(p => p.in === 'path');
  assert.deepEqual(uuidParameter.schema, { $ref: '#/components/schemas/UUID.Input' });
  const nodes = components['Search.ResponseBody'].properties.nodes.items;
  assert.equal(nodes.discriminator.propertyName, 'kind');
  assert.equal(nodes.oneOf.length, 2);
  for (const native of ['Person', 'Team']) {
    const reference = nodes.discriminator.mapping[native];
    assert.equal(reference, `#/components/schemas/${native}Result`);
    assert.ok(nodes.oneOf.some(branch => branch.$ref === reference));
    assert.equal(components[reference.split('/').at(-1)].properties.kind.const, native);
  }
  assert.equal(Object.keys(components).some(name => name.startsWith('Search.Variant.') || name.startsWith('Search.Shape.')), false);
  assert.equal(components['FilterLeaf']['x-graphql-type'], 'FilterResult');
  assert.equal(components.FilterView.properties.next.anyOf[0].$ref, '#/components/schemas/FilterLeaf');
  for (const endpoint of ['Echo', 'Project', 'Transport', 'Mixed']) {
    assert.ok(JSON.stringify(components[`${endpoint}.ResponseBody`]).includes('#/components/schemas/FilterView'));
  }
  for (const name of Object.keys(document.components.schemas)) {
    ajv.compile({ $ref: `api#/components/schemas/${name}` });
  }
  const input = ajv.compile({ $ref: 'api#/components/schemas/Echo.RequestBody' });
  for (const body of [{ id: '1' }, { id: '1', ids: [], filter: { next: { choice: { id: '2' } } } }]) assert.ok(input(body), JSON.stringify(input.errors));
  for (const patch of [{ id: null }, { id: 7 }, { ids: [7] }, { filter: { choice: { id: 2 } } }, { ids: 'one' }, { typo: 1 }, { count: 2147483648 }, { score: 101 }, { filter: { choice: {} } }, { filter: { choice: { id: '1', name: 'Ada' } } }, { filter: { choice: { id: null } } }]) {
    assert.equal(input({ id: '1', ...patch }), false, JSON.stringify(patch));
  }
  for (const [path, method, body, status = 200] of [
    ['/echo', 'post', { id: '7', filter: { next: {} } }],
    ['/project', 'post', { id: '1' }], ['/search?show=false', 'get'], ['/null', 'get'], ['/failure', 'get', undefined, 500],
    ['/rename', 'post', { id: '1', name: 'Ada' }],
    ['/echo', 'post', { id: '1', score: 101 }, 422],
    ['/echo', 'post', { id: 7 }, 422],
  ]) {
    const response = await fetch(baseUrl + path, { method, ...(body ? { headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) } : {}), signal: AbortSignal.timeout(5000) });
    assert.equal(response.status, status, `${method} ${path}`);
    const payload = await response.json();
    // The generated $ref is document-relative, so use a pointer into api instead.
    const routePath = path.split('?')[0];
    const media = status === 200 ? 'application~1json' : 'application~1problem+json';
    const responseEntry = document.paths[routePath][method].responses[response.status];
    const responsePointer = responseEntry.$ref
      ? responseEntry.$ref.slice(1)
      : `/paths/${routePath.replaceAll('~', '~0').replaceAll('/', '~1')}/${method}/responses/${response.status}`;
    const scoped = ajv.compile({ $ref: `api#${responsePointer}/content/${media}/schema` });
    assert.ok(scoped(payload), JSON.stringify(scoped.errors));
  }
  const output = ajv.compile({ $ref: 'api#/components/schemas/Echo.ResponseBody' });
  assert.equal(output({ result: { id: '1' } }), false, 'missing required response fields');
  const search = ajv.compile({ $ref: 'api#/components/schemas/Search.ResponseBody' });
  assert.equal(search({ nodes: [{ kind: 'Team', id: '2', name: 'wrong branch' }], featured: null, missingPerson: null }), false);
  assert.ok(search({
    nodes: [{ kind: 'Team', id: '2', title: 'Team', futureField: true }],
    featured: null, missingPerson: null, futureField: 'accepted',
  }), JSON.stringify(search.errors));
  console.log('PASS JSON Schema: complete components, accepted/rejected inputs, actual successes/errors');
}
