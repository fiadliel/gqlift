// One fixture and lifecycle for every consumer. No snapshots or copied schemas.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, writeFile } from 'node:fs/promises';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { gqliftTypeScript } from '../../crates/gqlift-openapi/contrib/hey-api.mjs';

const cwd = fileURLToPath(new URL('.', import.meta.url));
const root = fileURLToPath(new URL('../..', import.meta.url));
const mode = process.argv[2] ?? 'all';
const pytestArgs = process.argv.slice(3);
assert.ok(mode !== 'client' || pytestArgs.length === 0, 'pytest arguments require all or contract mode');
assert.ok(['all', 'client', 'contract'].includes(mode), 'usage: node run.mjs [client|contract]');
process.chdir(cwd);
const children = new Set();
const interruption = new AbortController();
async function run(command, args, directory = cwd, capture = false, env = process.env) {
  interruption.signal.throwIfAborted();
  const child = spawn(command, args, { cwd: directory, env, stdio: ['ignore', capture ? 'pipe' : 'inherit', 'inherit'] });
  children.add(child);
  let output = '';
  child.stdout?.on('data', chunk => { output += chunk; });
  try {
    const [code, signal] = await once(child, 'close');
    assert.equal(code, 0, `${command} ${args.join(' ')} failed (${signal ?? code})\n${output}`);
    return output;
  } finally { children.delete(child); }
}
// Let normal unwinding clean up the fixture even when a test child fails.
for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => {
    interruption.abort(new Error(`Interrupted by ${signal}`));
    for (const child of children) {
      child.kill(signal);
      const timer = setTimeout(() => child.kill('SIGKILL'), 5000);
      timer.unref();
      child.once('close', () => clearTimeout(timer));
    }
    process.exitCode = signal === 'SIGINT' ? 130 : 143;
  });
}
async function stop(child, stopped) {
  if (child.exitCode !== null || child.signalCode !== null) return;
  child.kill('SIGTERM');
  const timer = setTimeout(() => child.kill('SIGKILL'), 5000);
  try { await stopped; } finally { clearTimeout(timer); children.delete(child); }
}
let executable = process.env.OPENAPI_FIXTURE_BIN;
if (!executable) {
  const build = await run('cargo', ['build', '-p', 'gqlift-openapi-fixture', '--message-format=json'], root, true);
  executable = build.split('\n').filter(Boolean).map(JSON.parse)
    .find(a => a.reason === 'compiler-artifact' && a.target.name === 'gqlift-openapi-fixture' && a.executable)?.executable;
}
assert.ok(executable, 'Cargo must report the fixture executable');
const server = spawn(executable, [], { cwd: root, stdio: ['ignore', 'pipe', 'inherit'] });
children.add(server);
const stopped = new Promise(resolve => {
  server.once('close', resolve);
});
try {
  const baseUrl = await new Promise((resolve, reject) => {
    const lines = createInterface({ input: server.stdout });
    const timer = setTimeout(() => done(new Error('Fixture startup timed out')), 15000);
    function done(error, url) { clearTimeout(timer); lines.close(); error ? reject(error) : resolve(url); }
    server.once('error', error => done(error));
    server.once('exit', (code, signal) => done(new Error(`Fixture exited: ${signal ?? code}`)));
    lines.once('line', line => /^http:\/\/127\.0\.0\.1:\d+$/.test(line) ? done(null, line) : done(new Error(`Invalid readiness line: ${line}`)));
  });
  const response = await fetch(`${baseUrl}/openapi.json`, { signal: AbortSignal.any([interruption.signal, AbortSignal.timeout(5000)]) });
  assert.equal(response.status, 200);
  const document = await response.json();
  await mkdir('.generated', { recursive: true });
  await writeFile('.generated/openapi.json', JSON.stringify(document, null, 2) + '\n');
  const scalarSamples = JSON.parse(await run(executable, ['--scalar-samples'], root, true));
  await writeFile('.generated/scalar-samples.json', JSON.stringify(scalarSamples, null, 2) + '\n');
  const env = { ...process.env, OPENAPI_BASE_URL: baseUrl };
  if (mode !== 'contract') {
    await run('pnpm', ['exec', 'redocly', 'lint', '.generated/openapi.json', '--config', 'redocly.yaml']);
    interruption.signal.throwIfAborted();
    const { createClient } = await import('@hey-api/openapi-ts');
    await createClient({ input: '.generated/openapi.json', output: '.generated/sdk', plugins: [gqliftTypeScript, '@hey-api/client-fetch', '@hey-api/sdk'] });
    await run(process.execPath, ['--test', 'typescript.test.mjs']);
    const { generateClients } = await import('./generate-clients.mjs');
    await generateClients(baseUrl);
    await run('pnpm', ['exec', 'tsc', '--noEmit']);
    await run('pnpm', ['exec', 'tsc', '--project', 'tsconfig.generators.json']);
    await run(process.execPath, ['--import', 'tsx', 'client.ts'], cwd, false, env);
    await run(process.execPath, ['--import', 'tsx', '--test', 'compatibility.test.mjs'], cwd, false, env);
    await run(process.execPath, ['--import', 'tsx', '--test', 'additional-clients.test.mjs'], cwd, false, env);
    const { validateContract } = await import('./schemas.mjs');
    await validateContract(document, baseUrl, scalarSamples);
    await mkdir('.generated/python', { recursive: true });
    await run('uv', ['run', '--locked', 'openapi-python-client', 'generate',
      '--path', '.generated/openapi.json', '--meta', 'none',
      '--output-path', '.generated/python/gqlift_client', '--config', 'python-client.yaml', '--overwrite']);
    await run('uv', ['run', '--locked', 'python', '-m', 'compileall', '-q', '.generated/python/gqlift_client']);
    await run('uv', ['run', '--locked', 'pytest', '-v', '-rx', 'test_python_client.py'], cwd, false, env);
  }
  if (mode !== 'client') await run('uv', ['run', '--locked', 'pytest', '-v', ...pytestArgs], cwd, false, env);
} finally { await stop(server, stopped); }
