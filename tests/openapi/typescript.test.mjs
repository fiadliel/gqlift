import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { createClient } from '@hey-api/openapi-ts';
import ts from 'typescript';
import { gqliftTypeScript } from '../../crates/gqlift-openapi/contrib/hey-api.mjs';

function schemaReferences(schema) {
  if (!schema || typeof schema !== 'object') return [];
  const references = typeof schema.$ref === 'string' ? [schema.$ref] : [];
  for (const key of ['items', 'contains', 'additionalProperties', 'unevaluatedProperties', 'unevaluatedItems',
    'propertyNames', 'contentSchema', 'not', 'if', 'then', 'else']) {
    references.push(...schemaReferences(schema[key]));
  }
  for (const key of ['allOf', 'anyOf', 'oneOf', 'prefixItems']) {
    for (const child of schema[key] ?? []) references.push(...schemaReferences(child));
  }
  for (const key of ['properties', 'patternProperties', '$defs', 'dependentSchemas']) {
    for (const child of Object.values(schema[key] ?? {})) references.push(...schemaReferences(child));
  }
  return references;
}

function assertComponentNames(document, source) {
  const ast = ts.createSourceFile('types.gen.ts', source, ts.ScriptTarget.Latest, true);
  const names = new Set(ast.statements.filter(ts.isTypeAliasDeclaration).map(node => node.name.text));
  const methods = new Set(['get', 'put', 'post', 'delete', 'options', 'head', 'patch', 'trace', 'query']);
  for (const [path, item] of Object.entries(document.paths)) {
    for (const [method, operation] of Object.entries(item)) {
      if (!methods.has(method)) continue;
      const location = `${method.toUpperCase()} ${path}`;
      const id = operation.operationId;
      assert.ok(typeof id === 'string' && id.length, `missing operationId for ${location}`);
      assert.ok(operation.responses, `missing responses for ${location}`);
      const statuses = Object.keys(operation.responses);
      const required = ['Data'];
      if (statuses.some(status => /^2/.test(status))) required.push('Response', 'Responses');
      if (statuses.some(status => /^[45]/.test(status))) required.push('Error', 'Errors');
      for (const suffix of required) assert.ok(names.has(`${id}${suffix}`), `missing ${id}${suffix} for ${location}`);
      for (const suffix of ['Data', 'Error', 'Errors', 'Response', 'Responses', 'ResponseBody', 'RequestBody']) {
        assert.ok(!names.has(`${id}${suffix}2`), `colliding ${id}${suffix} for ${location}`);
      }
      const prefix = `#/components/schemas/${id}.ResponseBody`;
      for (const [status, response] of Object.entries(operation.responses)) {
        const schemas = Object.values(response.content ?? {}).flatMap(media => [media.schema, media.itemSchema])
          .filter(schema => schema !== undefined);
        const references = schemas.flatMap(schemaReferences).filter(ref => ref === prefix || ref.startsWith(`${prefix}.`));
        if (/^2/.test(status) && schemas.length) {
          assert.ok(references.length, `${location} response ${status} must reference ${id}.ResponseBody or a status-specific body`);
        }
        for (const ref of references) {
          const name = ref.slice('#/components/schemas/'.length).replaceAll('.', '');
          assert.ok(names.has(name), `missing ${name} for ${location} response ${status}`);
          assert.ok(!names.has(`${name}2`), `colliding ${name} for ${location} response ${status}`);
        }
      }
      if (operation.requestBody) {
        assert.ok(names.has(`${id}RequestBody`), `missing ${id}RequestBody for ${location}`);
        assert.equal(operation.requestBody.content?.['application/json']?.schema?.$ref,
          `#/components/schemas/${id}.RequestBody`, `request body reference for ${location}`);
      }
    }
  }
}

test('fixture body components do not collide with generated operation types', async () => {
  const document = JSON.parse(await readFile(new URL('.generated/openapi.json', import.meta.url), 'utf8'));
  const source = await readFile(new URL('.generated/sdk/types.gen.ts', import.meta.url), 'utf8');
  assertComponentNames(document, source);
});

test('naming checks handle path metadata, branch responses, SSE, and bodyless success without errors', () => {
  const jsonResponse = name => ({ content: { 'application/json': { schema: { $ref: `#/components/schemas/${name}` } } } });
  const document = { paths: {
    '/created': { summary: 'Create', parameters: [], post: { operationId: 'Create', responses: {
      201: jsonResponse('Create.ResponseBody.201'), 409: jsonResponse('Create.ResponseBody.409'),
    } } },
    '/events': { get: { operationId: 'Stream', responses: {
      200: { content: { 'text/event-stream': { itemSchema: { properties: {
        data: { type: 'string', contentSchema: { $ref: '#/components/schemas/Stream.ResponseBody' } },
      } } } } },
    } } },
    '/empty': { delete: { operationId: 'Empty', responses: { 204: { description: 'No Content' } } } },
  } };
  const source = [
    'CreateData', 'CreateResponse', 'CreateResponses', 'CreateError', 'CreateErrors',
    'CreateResponseBody201', 'CreateResponseBody409',
    'StreamData', 'StreamResponse', 'StreamResponses', 'StreamResponseBody',
    'EmptyData', 'EmptyResponse', 'EmptyResponses',
  ].map(name => `export type ${name} = unknown;`).join('\n');
  assertComponentNames(document, source);
  assert.throws(() => assertComponentNames(document, source.replace('StreamResponseBody', 'StreamResponseBody2')),
    /colliding StreamResponseBody for GET \/events/);
  document.paths['/events'].get.responses[200].content['text/event-stream'].itemSchema = {};
  assert.throws(() => assertComponentNames(document, source), /GET \/events response 200 must reference Stream.ResponseBody/);
});

test('exactly-one configuration preserves closed inputs and leaves other unions alone', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'gqlift-one-of-'));
  const branches = Object.entries({
    id: { type: 'string' },
    name: { type: 'string' },
    filter: { $ref: '#/components/schemas/Filter' },
  }).map(([name, schema]) => ({
    type: 'object', properties: { [name]: schema }, required: [name], additionalProperties: false,
  }));
  try {
    await createClient({
      input: {
        openapi: '3.1.0', info: { title: 'Exactly one', version: '1' }, paths: {},
        components: { schemas: {
          Choice: { oneOf: branches },
          Filter: { type: 'object', properties: {
            choice: { anyOf: [{ $ref: '#/components/schemas/Choice' }, { type: 'null' }] },
          }, additionalProperties: false },
          OpenChoice: { oneOf: branches.map(({ additionalProperties, ...branch }) => branch) },
          Overlapping: { oneOf: [
            { type: 'object', properties: { value: { type: 'string' } }, required: ['value'], additionalProperties: false },
            { type: 'object', properties: { value: { type: 'integer' } }, required: ['value'], additionalProperties: false },
          ] },
        } },
      },
      output: directory,
      plugins: [gqliftTypeScript],
    });
    const path = join(directory, 'usage.ts');
    await writeFile(path, `
import type { Choice, Filter, OpenChoice, Overlapping } from './types.gen.js';
const id: Choice = { id: '1' };
const name: Choice = { name: 'Ada' };
const recursive: Choice = { filter: { choice: { filter: { choice: { name: 'Ada' } } } } };
const nullable: Filter = { choice: null };
const open: OpenChoice = { id: '1', name: 'Ada' };
const overlapping: Overlapping[] = [{ value: '1' }, { value: 1 }];
// @ts-expect-error a member is required
const empty: Choice = {};
// @ts-expect-error id and name are exclusive
const two: Choice = { id: '1', name: 'Ada' };
// @ts-expect-error id and filter are exclusive
const idFilter: Choice = { id: '1', filter: {} };
// @ts-expect-error name and filter are exclusive
const nameFilter: Choice = { name: 'Ada', filter: {} };
// @ts-expect-error all members are exclusive
const all: Choice = { id: '1', name: 'Ada', filter: {} };
const both = { id: '1', name: 'Ada' };
// @ts-expect-error variable assignments must also preserve exclusivity
const indirect: Choice = both;
// @ts-expect-error spreads must also preserve exclusivity
const spread: Choice = { ...id, name: 'Ada' };
// @ts-expect-error recursively nested choices must preserve exclusivity
const nested: Choice = { filter: { choice: both } };
// @ts-expect-error selected values cannot be null
const nullMember: Choice = { name: null };
// @ts-expect-error member types must be preserved
const wrongType: Choice = { name: 1 };
`);
    for (const exactOptionalPropertyTypes of [false, true]) {
      const program = ts.createProgram([path], {
        noEmit: true, strict: true, skipLibCheck: true, types: [],
        target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext,
        moduleResolution: ts.ModuleResolutionKind.Bundler, exactOptionalPropertyTypes,
      });
      const diagnostics = ts.getPreEmitDiagnostics(program);
      assert.equal(diagnostics.length, 0, ts.formatDiagnosticsWithColorAndContext(diagnostics, {
        getCanonicalFileName: path => path, getCurrentDirectory: () => directory, getNewLine: () => '\n',
      }));
    }
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
