import * as kubb from './.generated/kubb/clients/index.js';
import * as orval from './.generated/orval/client.js';

// Adapt call signatures only; serialization and decoding belong to each generated client.
const options = () => ({ signal: AbortSignal.timeout(5000) });
export const clients = {
  Kubb: {
    echo: (body: orval.EchoRequestBody) => kubb.echo({ body, ...options() }),
    project: () => kubb.project({ body: { id: '1', ids: [] }, ...options() }),
    transport: (query: orval.TransportParams) => kubb.transport({ path: { id: '007' }, query, ...options() }),
    search: () => kubb.search({ query: { show: false }, ...options() }),
    mixed: () => kubb.mixed({ path: { id: '3' }, body: { amount: 17 }, ...options() }),
    rename: () => kubb.rename({ body: { id: '9', name: 'Grace' }, ...options() }),
    nullValue: () => kubb._null(options()),
    invalid: () => kubb.echo({ body: { id: '1', score: 101 }, throwOnError: false, ...options() }),
    failure: () => kubb.failure({ throwOnError: false, ...options() }),
    temporal: () => kubb.standardScalars({ body: {
      date: '2024-02-29', timestamp: '2024-02-29T12:30:01.123456789+02:00',
    }, ...options() }),
  },
  Orval: {
    echo: (body: orval.EchoRequestBody) => orval.echo(body, options()),
    project: () => orval.project({ id: '1', ids: [] }, options()),
    transport: (query: orval.TransportParams) => orval.transport('007', query, options()),
    search: () => orval.search({ show: false }, options()),
    mixed: () => orval.mixed('3', { amount: 17 }, options()),
    rename: () => orval.rename({ id: '9', name: 'Grace' }, options()),
    nullValue: () => orval.nullValue(options()),
    invalid: () => orval.echo({ id: '1', score: 101 }, options()),
    failure: () => orval.failure(options()),
    temporal: () => orval.standardScalars({
      date: '2024-02-29', timestamp: '2024-02-29T12:30:01.123456789+02:00',
    }, options()),
  },
};

// Each generator must preserve these compile-time constraints independently.
function rejected() {
  // @ts-expect-error ID is required
  void kubb.echo({ body: {} });
  // @ts-expect-error string IDs preserve leading zeros
  void kubb.echo({ body: { id: 7 } });
  // @ts-expect-error lists cannot use singleton coercion on the wire
  void kubb.echo({ body: { id: '1', ids: 'one' } });
  // @ts-expect-error enums are closed
  void kubb.echo({ body: { id: '1', role: 'UNKNOWN' } });
  // @ts-expect-error unknown input fields
  void kubb.echo({ body: { id: '1', typo: true } });
  // @ts-expect-error temporal scalars use strings
  void kubb.standardScalars({ body: { date: '2024-02-29', timestamp: 123 } });
  // @ts-expect-error ID is required
  void orval.echo({});
  // @ts-expect-error string IDs preserve leading zeros
  void orval.echo({ id: 7 });
  // @ts-expect-error lists cannot use singleton coercion on the wire
  void orval.echo({ id: '1', ids: 'one' });
  // @ts-expect-error enums are closed
  void orval.echo({ id: '1', role: 'UNKNOWN' });
  // @ts-expect-error unknown input fields
  void orval.echo({ id: '1', typo: true });
  // @ts-expect-error temporal scalars use strings
  void orval.standardScalars({ date: '2024-02-29', timestamp: 123 });
}
void rejected;

function narrowing(k: Awaited<ReturnType<typeof kubb.search>>, o: Awaited<ReturnType<typeof orval.search>>) {
  if (k.status === 200) for (const node of k.data.nodes) {
    if (node.kind === 'Person') {
      const name: string | undefined = node.name;
      // @ts-expect-error Team-only fields are unavailable on Person
      void node.title;
      void name;
    } else {
      const title: string = node.title;
      void title;
    }
  }
  if (o.status === 200) for (const node of o.data.nodes) {
    if (node.kind === 'Person') {
      const name: string | undefined = node.name;
      // @ts-expect-error Team-only fields are unavailable on Person
      void node.title;
      void name;
    } else {
      const title: string = node.title;
      void title;
    }
  }
}
void narrowing;
