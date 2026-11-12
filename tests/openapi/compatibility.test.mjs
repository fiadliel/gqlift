// Unsupported generator behavior stays visible. Only the diagnosed serializer
// failure is TODO; unrelated failures still fail the suite. If an upgrade fixes
// serialization, this test becomes a normal pass without changing its oracle.
import assert from 'node:assert/strict';
import test from 'node:test';
import { transport } from './.generated/sdk/sdk.gen.ts';
import { client } from './.generated/sdk/client.gen.ts';

client.setConfig({ fetch: request => fetch(request, { signal: AbortSignal.timeout(5000) }) });

test('JSON query content is serialized by the generated client', async context => {
  let result;
  try {
    result = await transport({
      baseUrl: process.env.OPENAPI_BASE_URL,
      path: { id: '1' },
      query: { where: { choice: { name: 'Ada' } }, matrix: [[1], null] },
      throwOnError: true,
    });
  } catch (error) {
    if (error instanceof Error && error.message === 'Deeply-nested arrays/objects aren’t supported. Provide your own `querySerializer()` to handle these.') {
      context.todo('@hey-api/openapi-ts 0.99.0 does not serialize content: application/json query parameters automatically');
    }
    throw error;
  }
  assert.equal(result.data.result.filter.choice, 'Ada');
  assert.deepEqual(result.data.result.matrix, [[1], null]);
});
