// [GPT-5.6] sq-6xasp.9: mutation-sensitive tests for the Node/wasm HTTP seam.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import test from 'node:test';

import { parseArgs } from '../src/cli.js';
import {
  copyWasmResponse,
  flattenRequestHeaders,
  writeNodeResponse,
} from '../src/http.js';

test('request headers remain flat, ordered, and repeated', () => {
  const raw = ['Host', 'pod.example', 'X-Probe', 'one', 'X-Probe', 'two'];
  const flat = flattenRequestHeaders(raw);
  assert.deepEqual(flat, raw);
  assert.notStrictEqual(flat, raw);
});

test('response reconstruction preserves status, repeated headers, and bytes', () => {
  let freed = false;
  const copied = copyWasmResponse({
    status: 207,
    headers: ['link', '<one>; rel="item"', 'link', '<two>; rel="item"'],
    body: new Uint8Array([0, 1, 2, 255]),
    free() {
      freed = true;
    },
  });
  assert.equal(freed, true);

  const appended = [];
  const nodeResponse = {
    statusCode: undefined,
    appendHeader(name, value) {
      appended.push([name, value]);
    },
    end(body) {
      this.body = body;
    },
  };
  writeNodeResponse(nodeResponse, copied);

  assert.equal(nodeResponse.statusCode, 207);
  assert.deepEqual(appended, [
    ['link', '<one>; rel="item"'],
    ['link', '<two>; rel="item"'],
  ]);
  assert.deepEqual([...nodeResponse.body], [0, 1, 2, 255]);
});

test('the bin parses the documented argv surface', () => {
  assert.deepEqual(
    parseArgs(
      ['--port', '4040', '--base-url', 'https://pod.example', '--owner-webid', 'https://id.example/alice#me'],
      {},
    ),
    {
      help: false,
      options: {
        port: 4040,
        baseUrl: 'https://pod.example',
        ownerWebid: 'https://id.example/alice#me',
      },
    },
  );
  assert.deepEqual(parseArgs(['--help'], {}), { help: true });
  assert.throws(() => parseArgs(['--unknown', 'value'], {}), /unknown option/);
  assert.throws(() => parseArgs(['--unknown'], {}), /unknown option --unknown/);
  assert.throws(() => parseArgs(['--port'], {}), /--port requires a value/);
  assert.deepEqual(parseArgs(['--port', ''], {}).options, { port: Number.NaN }, 'not port 0');
});

test('environment defaults ignore empty variables and refuse a port with a suffix', () => {
  const defaults = (env) => JSON.parse(execFileSync(process.execPath, [
    '--input-type=module',
    '--eval',
    `import { DEFAULT_OPTIONS } from ${JSON.stringify(new URL('../src/cli.js', import.meta.url))};
     console.log(JSON.stringify({ ...DEFAULT_OPTIONS, port: String(DEFAULT_OPTIONS.port) }));`,
  ], { env: { PATH: process.env.PATH, ...env }, encoding: 'utf8' }));
  assert.deepEqual(
    defaults({ SPARQ_SOLID_PORT: '', PORT: '', SPARQ_SOLID_BASE_URL: '', SPARQ_SOLID_OWNER_WEBID: '' }),
    { port: '3000' },
  );
  assert.deepEqual(defaults({ SPARQ_SOLID_PORT: '', PORT: '4040' }), { port: '4040' });
  assert.deepEqual(defaults({ PORT: '4040abc' }), { port: 'NaN' });
});
