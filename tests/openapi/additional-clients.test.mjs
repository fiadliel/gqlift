import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import test from 'node:test';
import ts from 'typescript';
import { clients } from './additional-clients.ts';
import * as kubb from './.generated/kubb/clients/index.ts';
import * as orval from './.generated/orval/client.ts';

for (const [name, client] of Object.entries(clients)) {
  test(`${name}: all fixture operations are generated`, async () => {
    const document = JSON.parse(await readFile(new URL('.generated/openapi.json', import.meta.url), 'utf8'));
    const sdk = name === 'Kubb' ? kubb : orval;
    for (const item of Object.values(document.paths)) for (const operation of Object.values(item)) {
      const id = operation.operationId;
      const method = id === 'Null' ? (name === 'Kubb' ? '_null' : 'nullValue')
        : id[0].toLowerCase() + id.slice(1);
      assert.equal(typeof sdk[method], 'function', `${name}: missing ${id}`);
    }
  });

  test(`${name}: inputs, defaults, recursive filters, and projections`, async () => {
    const result = await client.echo({ id: '007', filter: { choice: { name: 'Ada' } } });
    assert.equal(result.status, 200);
    assert.equal(result.data.result.id, '007');
    assert.equal(result.data.result.count, 10);
    assert.equal(result.data.result.filter.choice, 'Ada');
    assert.deepEqual(result.data.result.filter.ids, ['7']);
    const projected = await client.project();
    assert.equal(projected.status, 200);
    assert.deepEqual(projected.data.ids, []);
  });

  test(`${name}: discriminated unions, conditional fields, and nullable references`, async () => {
    const result = await client.search();
    assert.equal(result.status, 200);
    assert.deepEqual(result.data.nodes, [{ kind: 'Person', id: '1' }, { kind: 'Team', id: '2', title: 'Core' }]);
    assert.equal(result.data.missingPerson, null);
    assert.equal(result.data.featured.kind, 'Person');
  });

  test(`${name}: mixed bindings, mutations, and null responses`, async () => {
    const mixed = await client.mixed();
    assert.equal(mixed.status, 200);
    assert.equal(mixed.data.result.id, '3');
    assert.equal(mixed.data.result.count, 17);
    const renamed = await client.rename();
    assert.equal(renamed.status, 200);
    assert.deepEqual(renamed.data.person, { id: '9', name: 'Grace' });
    const empty = await client.nullValue();
    assert.equal(empty.status, 200);
    assert.equal(empty.data, null);
  });

  test(`${name}: standard temporal scalars preserve nanosecond precision`, async () => {
    const result = await client.temporal();
    assert.equal(result.status, 200);
    assert.deepEqual(result.data.scalars, {
      date: '2024-02-29', timestamp: '2024-02-29T10:30:01.123456789Z',
    });
  });

  test(`${name}: documented validation and internal errors`, async () => {
    for (const [invoke, status, title] of [[client.invalid, 422, 'Unprocessable Entity'], [client.failure, 500, 'Internal Server Error']]) {
      const result = await invoke();
      assert.equal(result.status, status);
      const problem = name === 'Kubb' ? result.error : result.data;
      assert.equal(problem.type, 'about:blank');
      assert.equal(problem.status, status);
      assert.equal(problem.title, title);
    }
  });

  test(`${name}: repeated query arrays preserve commas`, async () => {
    const result = await client.transport({ tag: ['a,b', 'c'], count: 3 });
    assert.equal(result.status, 200);
    assert.equal(result.data.result.id, '007');
    assert.equal(result.data.result.count, 3);
    assert.deepEqual(result.data.result.ids, ['a,b', 'c']);
  });

  test(`${name}: JSON query content preserves objects and nested arrays`, async context => {
    const query = { where: { choice: { name: 'Ada' } }, matrix: [[1], null] };
    const result = await client.transport(query);
    if (name === 'Orval') {
      const params = new URL(orval.getTransportUrl('007', query)).searchParams;
      if (params.get('where') === '[object Object]' && params.get('matrix') === '1,' && result.status === 400
        && result.data.type === 'about:blank' && result.data.status === 400 && result.data.errors?.length === 1
        && result.data.errors[0].code === 'invalid_json' && result.data.errors[0].path?.length === 2
        && result.data.errors[0].path[0] === 'query' && result.data.errors[0].path[1] === 'matrix') {
        context.todo('Orval 8.50.0 stringifies JSON query content instead of JSON-encoding it');
      }
    }
    assert.equal(result.status, 200);
    assert.equal(result.data.result.filter.choice, 'Ada');
    assert.deepEqual(result.data.result.matrix, [[1], null]);
  });

  test(`${name}: exactly-one inputs reject multiple members`, async context => {
    const module = name === 'Kubb' ? './kubb/types/Choice.js' : './orval/client.js';
    const path = new URL(`.generated/${name.toLowerCase()}-oneof.ts`, import.meta.url);
    await writeFile(path, `
import type { Choice } from '${module}';
const id: Choice = { id: '1' };
const name: Choice = { name: 'Ada' };
// @ts-expect-error a member is required
const empty: Choice = {};
// @ts-expect-error members are exclusive
const both: Choice = { id: '1', name: 'Ada' };
const value = { id: '1', name: 'Ada' };
// @ts-expect-error variable assignments must preserve exclusivity
const indirect: Choice = value;
`);
    const program = ts.createProgram([path.pathname], {
      strict: true, noEmit: true, skipLibCheck: true,
      target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext,
      moduleResolution: ts.ModuleResolutionKind.Bundler,
    });
    const diagnostics = ts.getPreEmitDiagnostics(program);
    // Only unused negative assertions for the two multiple-member assignments
    // are diagnosed limitations. Other type errors must fail normally.
    if (diagnostics.length === 2 && diagnostics.every(d => d.code === 2578 && d.file?.fileName === path.pathname
      && [6, 9].includes(d.file.getLineAndCharacterOfPosition(d.start).line))) {
      context.todo(`${name} emits a union for oneOf without forbidding the other branch's fields`);
    }
    assert.equal(diagnostics.length, 0, ts.formatDiagnosticsWithColorAndContext(diagnostics, {
      getCanonicalFileName: file => file, getCurrentDirectory: () => process.cwd(), getNewLine: () => '\n',
    }));
  });
}
