// Thin HTTP adapters: fresh rows and request-local loads on every execution.
import assert from 'node:assert/strict';
import cluster from 'node:cluster';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { setImmediate as yieldOnce } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import Fastify from 'fastify';
import DataLoader from 'dataloader';
import { buildSchema, execute, parse, validate } from 'graphql';
import { context, get, lambda, loadMany, loadOne, makeGrafastSchema, execute as grafastExecute } from 'grafast';
import mercurius from 'mercurius';
import { createSchema, createYoga } from 'graphql-yoga';

const typeDefs = readFileSync(new URL('../rust/users-posts/schema.graphql', import.meta.url), 'utf8');
export const engines = ['grafast', 'mercurius-jit', 'graphql-js', 'graphql-yoga'];

export function fixture(body) {
  if (!body || typeof body !== 'object' || Array.isArray(body)) throw Error('request must be an object');
  const integer = (name, min, max) => {
    const value = body[name];
    if (!Number.isSafeInteger(value) || value < min || value > max) throw Error(`invalid ${name}`);
    return value;
  };
  const rows = integer('rows', 1, 1000);
  const unique = integer('unique_keys', 1, rows);
  const length = integer('string_bytes', 16, 4096);
  for (const name of ['operation', 'query', 'pattern']) {
    if (typeof body[name] !== 'string' || !body[name].length) throw Error(`invalid ${name}`);
  }
  if (body.delay_index !== undefined && (!Number.isSafeInteger(body.delay_index) || body.delay_index < 0)) {
    throw Error('invalid delay_index');
  }
  const pattern = Array.from(body.pattern);
  const suffix = Array.from({ length: length - 8 }, (_, i) => pattern[i % pattern.length]).join('');
  return {
    users: Array.from({ length: rows }, (_, i) => ({ key: i % unique })),
    names: Array.from({ length: unique }, (_, i) => i.toString(16).padStart(8, '0') + suffix),
    posts: Array.from({ length: unique }, (_, i) => [{ key: i }, { key: (i + 1) % unique }, { key: i }]),
    stats: { post_delay_ms: 0, title_delay_ms: 0, loads: 0, post_keys: 0, title_keys: 0 },
  };
}

async function fetchPosts(keys, state) {
  state.stats.loads++;
  state.stats.post_keys += keys.length;
  await yieldOnce();
  return keys.map(key => state.posts[key]);
}

async function fetchTitles(keys, state) {
  state.stats.loads++;
  state.stats.title_keys += keys.length;
  await yieldOnce();
  return keys.map(key => state.names[key]);
}

const resolvers = {
  Query: { users: (_, args, state) => state.users },
  User: {
    id: user => String(user.key),
    posts: async (user, { first }, state) => (await state.postLoader.load(user.key)).slice(0, Math.max(0, first)),
  },
  Post: {
    id: post => String(post.key),
    score: post => post.key % 100,
    active: post => post.key % 2 === 0,
    title: (post, args, state) => state.titleLoader.load(post.key),
    subtitle: (post, args, state) => state.titleLoader.load(post.key),
  },
};

// Stable loader identities let Grafast deduplicate title/subtitle/alias demands.
const postsLoader = { shared: () => context(), load: (keys, info) => fetchPosts(keys, info.shared) };
const titlesLoader = { shared: () => context(), load: (keys, info) => fetchTitles(keys, info.shared) };
const grafastPlans = {
  Query: { users: () => context().get('users') },
  User: {
    id: $user => lambda(get($user, 'key'), String),
    posts: ($user, { $first }) => lambda(
      [loadMany(get($user, 'key'), postsLoader), $first],
      ([posts, first]) => posts.slice(0, Math.max(0, first)),
    ),
  },
  Post: {
    id: $post => lambda(get($post, 'key'), String),
    score: $post => lambda(get($post, 'key'), key => key % 100),
    active: $post => lambda(get($post, 'key'), key => key % 2 === 0),
    title: $post => loadOne(get($post, 'key'), titlesLoader),
    subtitle: $post => loadOne(get($post, 'key'), titlesLoader),
  },
};

// Node scales across cores with one single-threaded process per execution thread.
export function executionThreads() {
  const threads = Number(process.env.GQLIFT_SERVER_THREADS || '1');
  if (!Number.isSafeInteger(threads) || threads < 1) throw Error('GQLIFT_SERVER_THREADS must be a positive integer');
  return threads;
}

export function benchmarkInfo(engine, cache) {
  return {
    engine, runtime: process.version,
    packages: Object.fromEntries(['graphql', 'graphql-yoga', 'grafast', 'mercurius', 'fastify', 'dataloader'].map(
      name => [name, JSON.parse(readFileSync(new URL(`node_modules/${name}/package.json`, import.meta.url))).version])),
    document_cache: cache,
    preparation: engine === 'mercurius-jit' ? 'mercurius-jit-1' : engine === 'grafast' ? 'grafast-plan' : engine === 'graphql-yoga' ? 'yoga-parser-validation-cache' : 'graphql-js-execute',
    loader: engine === 'grafast' ? 'grafast-loadMany-loadOne' : 'dataloader-default-nextTick',
    execution_threads: executionThreads(), process_model: executionThreads() > 1 ? 'cluster-workers' : 'single-process',
    source_wait: 'setImmediate-per-batch', fixture: 'fresh-per-request',
    cache_capacity: cache === 'none' ? 0 : 1024, response_cache: false,
  };
}

export async function createServer(engine, cache = engine === 'graphql-js' ? 'none' : 'prepared') {
  if (!engines.includes(engine)) throw Error('unknown engine');
  if (!['none', 'prepared'].includes(cache) || (engine === 'mercurius-jit' && cache !== 'prepared')) {
    throw Error('mercurius-jit requires prepared caching; other engines accept none or prepared');
  }
  const app = Fastify({ logger: false, bodyLimit: 2 * 1024 * 1024 });
  if (engine === 'graphql-yoga') {
    const store = () => {
      const entries = new Map();
      return {
        get: key => entries.get(key),
        set(key, value) {
          if (!entries.has(key) && entries.size === 1024) entries.delete(entries.keys().next().value);
          entries.set(key, value);
        },
      };
    };
    const yoga = createYoga({
      schema: createSchema({ typeDefs, resolvers }),
      graphqlEndpoint: '/execute', graphiql: false, landingPage: false, logging: false,
      maskedErrors: false, cors: false,
      parserAndValidationCache: cache === 'none' ? false : {
        documentCache: store(), validationCache: store(), errorCache: store(),
      },
      context: ({ state }) => state,
      plugins: [{ onExecute() {
        return { onExecuteDone({ args, result, setResult }) {
          setResult({ ...result, extensions: args.contextValue.stats });
        } };
      } }],
    });
    app.post('/execute', async (request, reply) => {
      try {
        const state = fixture(request.body);
        state.postLoader = new DataLoader(keys => fetchPosts(keys, state));
        state.titleLoader = new DataLoader(keys => fetchTitles(keys, state));
        request.body = Object.fromEntries(['query', 'variables', 'operationName', 'extensions']
          .filter(key => request.body[key] !== undefined).map(key => [key, request.body[key]]));
        return await yoga.handleNodeRequestAndResponse(request, reply, { state });
      } catch (error) {
        return reply.code(400).send({ errors: [{ message: error.message }] });
      }
    });
    return app;
  }
  let schema;
  if (engine === 'mercurius-jit') {
    await app.register(mercurius, { schema: typeDefs, resolvers, routes: false, jit: 1, cache: 1024 });
  } else if (engine === 'grafast') {
    schema = makeGrafastSchema({ typeDefs, plans: grafastPlans });
  } else {
    schema = buildSchema(typeDefs);
    for (const [type, fields] of Object.entries(resolvers)) {
      for (const [name, resolve] of Object.entries(fields)) schema.getType(type).getFields()[name].resolve = resolve;
    }
  }
  const documents = new Map();
  app.post('/execute', async (request, reply) => {
    try {
      const state = fixture(request.body);
      if (engine !== 'grafast') {
        state.postLoader = new DataLoader(keys => fetchPosts(keys, state));
        state.titleLoader = new DataLoader(keys => fetchTitles(keys, state));
      }
      const { query, variables, operationName } = request.body;
      let result;
      if (engine === 'mercurius-jit') {
        result = await app.graphql(query, state, variables, operationName);
      } else {
        let document = documents.get(query);
        if (!document) {
          document = parse(query);
          const errors = validate(schema, document);
          if (errors.length) return reply.code(400).send({ errors });
          if (cache === 'prepared') {
            if (documents.size === 1024) documents.delete(documents.keys().next().value);
            documents.set(query, document);
          }
        }
        result = await (engine === 'grafast' ? grafastExecute : execute)({
          schema, document, contextValue: state, variableValues: variables, operationName,
        });
      }
      if (result.errors?.length) reply.code(400);
      return { ...result, extensions: state.stats };
    } catch (error) {
      return reply.code(400).send({ errors: [{ message: error.message }] });
    }
  });
  return app;
}

async function preflight(app, { request, expected }) {
  // Mercurius with jit: 1 compiles on the second execution in each process.
  for (let i = 0; i < 2; i++) {
    const response = await app.inject({
      method: 'POST', url: '/execute', payload: request,
      headers: { accept: 'application/graphql-response+json' },
    });
    assert.equal(response.statusCode, 200, response.body);
    assert.deepEqual(response.json(), expected);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const engine = process.argv[2];
  const cache = process.env.BENCH_DOCUMENT_CACHE || (engine === 'graphql-js' ? 'none' : 'prepared');
  if (process.argv.includes('--benchmark-info')) {
    console.log(JSON.stringify(benchmarkInfo(engine, cache)));
  } else {
    const workers = executionThreads();
    const preflightDir = process.env.BENCH_PREFLIGHT_DIR;
    const address = new URL(`http://${process.env.GQLIFT_ADDR || '127.0.0.1:3000'}`);
    if (workers > 1 && cluster.isPrimary) {
      // One event loop per worker process. The primary only hands accepted
      // connections to workers, so keep-alive load runs entirely in workers.
      let listening = 0;
      let running = workers;
      let stopping = false;
      cluster.on('listening', () => {
        if (++listening !== workers) return;
        if (preflightDir) writeFileSync(join(preflightDir, 'workers.ready'), String(workers));
        console.log(`${engine}: ${address.origin}/execute (${workers} workers)`);
      });
      cluster.on('exit', (worker, code, signal) => {
        if (!stopping) {
          console.error(`worker ${worker.process.pid} exited (${signal || code})`);
          process.exit(1);
        }
        if (--running === 0) process.exit(0);
      });
      const stop = () => {
        stopping = true;
        for (const worker of Object.values(cluster.workers)) worker.process.kill('SIGTERM');
      };
      process.on('SIGINT', stop);
      process.on('SIGTERM', stop);
      for (let i = 0; i < workers; i++) cluster.fork();
    } else {
      const app = await createServer(engine, cache);
      if (cluster.isWorker && preflightDir) {
        await preflight(app, JSON.parse(readFileSync(join(preflightDir, 'workload.json'), 'utf8')));
      }
      await app.listen({ host: address.hostname, port: Number(address.port) });
      if (cluster.isWorker) {
        // Never outlive the primary, even if it is killed without forwarding a signal.
        process.on('disconnect', () => process.exit(0));
      } else {
        console.log(`${engine}: ${address.origin}/execute`);
      }
      process.on('SIGINT', async () => { await app.close(); process.exit(0); });
      process.on('SIGTERM', async () => { await app.close(); process.exit(0); });
    }
  }
}
