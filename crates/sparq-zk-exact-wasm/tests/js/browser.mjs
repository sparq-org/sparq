// node tests/js/browser.mjs DIR, after the steps in the README. It needs a
// `playwright` module that Node can resolve, and its Chromium.
//
// The bindings run in a module worker of a page without cross-origin
// isolation, so the clock cannot sleep on shared memory.
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const { chromium } = createRequire(import.meta.url)('playwright');

const worker = `
import init, * as api from '/pkg/sparq_zk_exact_wasm.js';
import { run } from '/flow.mjs';
onmessage = async ({ data }) => {
  try {
    const { memory } = await init();
    const reports = [];
    for (const input of data) {
      reports.push({ ...(await run(api, input, 10)), memory: memory.buffer.byteLength });
    }
    postMessage({ reports });
  } catch (e) {
    postMessage({ error: String(e) });
  }
};`;
const file = (name) => () => readFileSync(new URL(name, import.meta.url));
const script = 'text/javascript';
const routes = {
  '/': ['text/html', () => '<!doctype html><title>sparq</title>'],
  '/worker.mjs': [script, () => worker],
  '/flow.mjs': [script, file('./flow.mjs')],
  '/pkg/sparq_zk_exact_wasm.js': [script, file('./pkg/sparq_zk_exact_wasm.js')],
  '/pkg/sparq_zk_exact_wasm_bg.wasm': [
    'application/wasm',
    file('./pkg/sparq_zk_exact_wasm_bg.wasm'),
  ],
};
const server = createServer((request, response) => {
  const route = routes[request.url];
  if (!route) return response.writeHead(404).end();
  response.writeHead(200, { 'content-type': route[0] }).end(route[1]());
});
await new Promise((ready) => server.listen(0, '127.0.0.1', ready));
const browser = await chromium.launch();
try {
  const page = await browser.newPage();
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  const result = await page.evaluate(
    (cases) =>
      new Promise((done, failed) => {
        const worker = new Worker('/worker.mjs', { type: 'module' });
        worker.onmessage = ({ data }) => done(data);
        worker.onerror = (e) => failed(new Error(e.message));
        worker.postMessage(cases);
      }),
    JSON.parse(readFileSync(join(process.argv[2], 'cases.json'), 'utf8')),
  );
  if (result.error) throw new Error(result.error);
  console.log(browser.version(), result.reports);
} finally {
  await browser.close();
  server.close();
}
