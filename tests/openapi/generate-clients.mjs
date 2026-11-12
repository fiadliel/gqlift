// Every generator consumes the same unmodified document from the live fixture.
import { createKubb } from 'kubb';
import { pluginTs } from '@kubb/plugin-ts';
import { pluginFetch } from '@kubb/plugin-fetch';
import { generate } from 'orval';

export async function generateClients(baseUrl) {
  const kubb = createKubb({
    root: process.cwd(),
    input: '.generated/openapi.json',
    output: { path: '.generated/kubb', clean: true },
    plugins: [pluginTs(), pluginFetch({ baseURL: baseUrl })],
  });
  try {
    const { files } = await kubb.build();
    console.log(`PASS Kubb generation: ${files.length} files`);
  } finally { kubb.dispose(); }
  await generate({
    input: '.generated/openapi.json',
    output: {
      target: '.generated/orval/client.ts',
      client: 'fetch',
      baseUrl,
      clean: true,
      override: {
        // The fixture's Null operation otherwise becomes `export const null`.
        operationName: operation => operation.operationId === 'Null' ? 'nullValue'
          : operation.operationId[0].toLowerCase() + operation.operationId.slice(1),
      },
    },
  }, process.cwd(), { throwOnError: true });
}
