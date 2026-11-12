// Run the People server, then `npm install && npm test` in this directory.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createClient } from 'graphql-ws';

const query = await readFile(new URL('../operations.graphql', import.meta.url), 'utf8');
const client = createClient({
  url: process.env.GQLIFT_WS_URL ?? 'ws://127.0.0.1:3000/graphql/ws',
  webSocketImpl: WebSocket,
  retryAttempts: 0,
});
const single = (operationName, variables) => new Promise((resolve, reject) => {
  let result;
  client.subscribe({ query, operationName, variables }, {
    next(value) { result = value; },
    error: reject,
    complete() { resolve(result); },
  });
});

let stop = () => {};
const deadline = setTimeout(() => {
  console.error('WebSocket example timed out');
  process.exitCode = 1;
  stop();
  void client.dispose();
}, 10_000);

try {
  const name = `WebSocket demo ${Date.now()}`;
  const changed = new Promise((resolve, reject) => {
    stop = client.subscribe({ query, operationName: 'PersonChanged', variables: { id: '1' } }, {
      next(value) {
        if (value.errors) reject(value.errors);
        else if (value.data.personChanged.person.name === name) resolve(value);
      },
      error: reject,
      complete() { reject(new Error('Subscription ended before the change')); },
    });
  });
  // These operations share the subscription's socket. The query also lets the
  // server finish synchronous subscription setup before the mutation is sent.
  const before = await single('GetPerson', { id: '1' });
  assert.equal(before.errors, undefined);
  const renamed = await single('RenamePerson', { id: '1', name });
  assert.equal(renamed.errors, undefined);
  assert.equal(renamed.data.renamePerson.name, name);
  const event = await changed;
  assert.equal(event.data.personChanged.person.id, '1');
  console.log(JSON.stringify({ before, renamed, event }, null, 2));
  console.log('graphql-ws query, mutation, and subscription passed on one socket.');
} finally {
  clearTimeout(deadline);
  stop();
  await client.dispose();
}
