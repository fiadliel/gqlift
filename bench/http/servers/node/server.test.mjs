import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { createServer, engines } from './server.mjs';

const workload = JSON.parse(readFileSync(new URL('../../workloads/users-posts-small.json', import.meta.url)));

for (const valid of [true, false]) {
  test(`Mercurius cluster preflight with ${valid ? 'correct' : 'incorrect'} expected data`, async t => {
    const dir = mkdtempSync(join(tmpdir(), 'gqlift-node-'));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    writeFileSync(join(dir, 'workload.json'), JSON.stringify(valid ? workload : { ...workload, expected: { data: null } }));
    const child = spawn(process.execPath, [fileURLToPath(new URL('./server.mjs', import.meta.url)), 'mercurius-jit'], {
      env: { ...process.env, GQLIFT_ADDR: '127.0.0.1:0', GQLIFT_SERVER_THREADS: '2',
        BENCH_DOCUMENT_CACHE: 'prepared', BENCH_PREFLIGHT_DIR: dir },
      timeout: 10000, killSignal: 'SIGKILL',
    });
    let errors = '';
    child.stderr.on('data', chunk => { errors += chunk; });
    child.stdout.on('data', () => child.kill('SIGTERM'));
    const [code] = await once(child, 'close');
    const marker = join(dir, 'workers.ready');
    if (valid) {
      assert.equal(code, 0, errors);
      assert.equal(readFileSync(marker, 'utf8'), '2');
    } else {
      assert.equal(code, 1, errors);
      assert.match(errors, /AssertionError/);
      assert.equal(existsSync(marker), false);
    }
  });
}

for (const engine of engines) {
  for (const cache of engine === 'mercurius-jit' ? ['prepared'] : ['none', 'prepared']) {
    test(`${engine}/${cache}: warm execution, fresh state, variables and validation`, async () => {
      const app = await createServer(engine, cache);
      try {
        const send = payload => app.inject({ method: 'POST', url: '/execute', payload,
          headers: { accept: 'application/graphql-response+json' } });
        // Repeat past the Mercurius JIT threshold and Grafast plan-cache miss.
        for (let i = 0; i < 4; i++) {
          const response = await send(workload.request);
          assert.equal(response.statusCode, 200, response.body);
          assert.deepEqual(response.json(), workload.expected);
        }
        const changed = await send({ ...workload.request, pattern: 'z' });
        assert.equal(changed.statusCode, 200, changed.body);
        assert.equal(changed.json().data.people[0].entries[0].title, '00000000zzzzzzzz');
        assert.deepEqual(changed.json().extensions, workload.expected.extensions);

        const query = 'query Limited($first: Int!) { users { id posts(first: $first) { id score active title } } }';
        for (const first of [1, 0, 2]) {
          const response = await send({ ...workload.request, query, variables: { first } });
          assert.equal(response.statusCode, 200, response.body);
          assert.equal(response.json().data.users[0].posts.length, first);
          if (first) assert.deepEqual(response.json().data.users[0].posts[0], {
            id: '0', score: 0, active: true, title: workload.expected.data.people[0].entries[0].title,
          });
        }
        for (const changes of [
          { rows: 0 }, { unique_keys: 11 }, { query: '{ users { missing } }' },
          { query, variables: { first: 'bad' } }, { query, variables: {} },
        ]) {
          const response = await send({ ...workload.request, ...changes });
          assert.equal(response.statusCode, 400, response.body);
          assert.ok(response.json().errors.length);
        }
        const ids = await send({ ...workload.request, query: '{ users { id } }' });
        assert.equal(ids.statusCode, 200);
        assert.equal(ids.json().extensions.loads, 0); // No eager fixture-shaped response.
      } finally {
        await app.close();
      }
    });
  }
}
