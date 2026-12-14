import type { EchoData, EchoRequestBody, EchoResponseBody, FilterView, FilterLeaf, PersonResult, TeamResult } from './.generated/sdk/types.gen.js';
import { byHeader, echo, project, transport, search, rename, mixed, standardScalars } from './.generated/sdk/sdk.gen.js';

import { client } from './.generated/sdk/client.gen.js';
client.setConfig({ fetch: request => fetch(request, { signal: AbortSignal.timeout(5000) }) });

declare const process: { env: Record<string, string | undefined> };
const baseUrl = process.env.OPENAPI_BASE_URL!;
function check(value: unknown, message: string): asserts value { if (!value) throw new Error(message); }
const full = await echo({ baseUrl, body: { id: '007', filter: { choice: { name: 'Ada' } } }, throwOnError: true });
const echoBody: EchoRequestBody = { id: '007' };
const echoRequest: EchoData = { body: echoBody, url: '/echo' };
const echoResponse: EchoResponseBody = full.data;
void [echoRequest, echoResponse];
check(full.data.result.id === '007', 'string IDs preserve leading zeros');
check(full.data.result.count === 10, 'operation defaults');
check(full.data.result.filter?.ids[0] === '7', 'recursive input defaults');
const filterView: FilterView | null = full.data.result.filter;
void filterView;
const leaf: FilterLeaf | null | undefined = full.data.result.filter?.next;
void leaf;
const projected = await project({ baseUrl, body: { id: '1', ids: [] }, throwOnError: true });
check(projected.data.ids.length === 0, 'projection returns the selected root value');
const http = await transport({ baseUrl, path: { id: '007' }, query: { tag: ['a,b', 'c'], count: 3 }, throwOnError: true });
check(http.data.result.ids.join('|') === 'a,b|c', 'repeated query arrays preserve commas');
check(http.data.result.count === 3, 'numeric query conversion');
const bound = await byHeader({
  baseUrl, path: { id: '007' }, query: { count: 3 }, body: { ids: ['abc'] },
  headers: { 'X-Role': 'USER', 'X-Score': 42 }, throwOnError: true,
});
check(bound.data.result.role === 'USER' && bound.data.result.score === 42, 'typed request headers');
check(bound.data.result.id === '007' && bound.data.result.count === 3 && bound.data.result.ids[0] === 'abc',
  'header bindings preserve path, query and body');
const renamedBody = await mixed({ baseUrl, path: { id: '3' }, body: { amount: 17 }, throwOnError: true });
check(renamedBody.data.result.count === 17, 'explicit body binding uses the external property name');
const results = await search({ baseUrl, query: { show: false }, throwOnError: true });
for (const node of results.data.nodes) {
  if (node.kind === 'Person') {
    const person: PersonResult = node;
    void person;
    const name: string | undefined = node.name;
    check(name === undefined, 'conditional field absent');
    // @ts-expect-error a Team-only field is not a known string on the Person branch
    const title: string = node.title;
    void title;
  } else {
    const team: TeamResult = node;
    const title: string = team.title;
    check(title === 'Core', 'abstract Team branch');
  }
}
const updated = await rename({ baseUrl, body: { id: '9', name: 'Grace' }, throwOnError: true });
check(updated.data.person.name === 'Grace', 'mutation uses decoded inputs');
const invalid = await echo({ baseUrl, body: { id: '1', score: 101 } });
check(invalid.error?.status === 422, 'generated client exposes fixture error contract');

const temporal = await standardScalars({ baseUrl, body: {
  date: '2024-02-29', timestamp: '2024-02-29T12:30:01.123456789+02:00',
}, throwOnError: true });
check(temporal.data.scalars.date === '2024-02-29', 'standard calendar date');
check(temporal.data.scalars.timestamp === '2024-02-29T10:30:01.123456789Z',
  'standard timestamp remains an exact string through the generated client');

// Compile-only negative assertions must remain rejected after generator upgrades.
function rejected() {
  // Keep literal and variable integration checks here; typescript.test.mjs
  // covers the full exactly-one matrix, including recursion and spreads.
  // @ts-expect-error OneOf forbids selecting both members
  void echo({ baseUrl, body: { id: '1', filter: { choice: { id: '2', name: 'Ada' } } } });
  const both = { id: '2', name: 'Ada' };
  // @ts-expect-error OneOf exclusivity also applies to values held in variables
  void echo({ baseUrl, body: { id: '1', filter: { choice: both } } });
  // @ts-expect-error HTTP endpoints require JSON strings for ID inputs.
  void echo({ baseUrl, body: { id: 7 } });
  // @ts-expect-error timestamps use the standard string wire representation
  void standardScalars({ baseUrl, body: { date: '2024-02-29', timestamp: 123 } });
  // @ts-expect-error ID is required
  void echo({ baseUrl, body: {} });
  // @ts-expect-error unknown input fields
  void echo({ baseUrl, body: { id: '1', typo: true } });
  // @ts-expect-error lists cannot use singleton coercion on the endpoint wire
  void echo({ baseUrl, body: { id: '1', ids: 'one' } });
  // @ts-expect-error enum values are closed
  void echo({ baseUrl, body: { id: '1', role: 'UNKNOWN' } });
}
void rejected;
console.log('PASS generated client: inputs, projections, abstract outputs, GET bindings, mutations, errors');
