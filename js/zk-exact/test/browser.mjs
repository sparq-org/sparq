// node test/browser.mjs, after `npm run build`. It needs a `playwright` module that Node can
// resolve, and its Chromium. The page has no cross-origin isolation.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { extname } from 'node:path';

const { chromium } = createRequire(import.meta.url)('playwright');
const types = { '.js': 'text/javascript', '.wasm': 'application/wasm' };
const server = createServer((request, response) => {
  if (request.url === '/') {
    response.setHeader('content-type', 'text/html');
    return response.end('<!doctype html><title>sparq</title>');
  }
  if (!/^\/(src|test|wasm)\/[\w-]+\.\w+$/.test(request.url)) return response.writeHead(404).end();
  response.setHeader('content-type', types[extname(request.url)] ?? 'text/plain');
  response.end(readFileSync(new URL(`..${request.url}`, import.meta.url)));
});
await new Promise((ready) => server.listen(0, '127.0.0.1', ready));
const browser = await chromium.launch();
try {
  const page = await browser.newPage();
  const home = `http://127.0.0.1:${server.address().port}/`;
  await page.goto(home);

  // Intercept the fixture locally. The browser still performs the streaming fetch and digest.
  let downloads = 0;
  await page.route('https://list.example/issuers', (route) => {
    downloads++;
    return route.fulfill({ body: '[]', headers: { 'Access-Control-Allow-Origin': '*' } });
  });
  const lists = await page.evaluate(async () => {
    const { openTrustListCache } = await import('/src/browser.js');
    const cache = openTrustListCache({ maxBytes: 2 });
    const load = () => cache.load('https://list.example/issuers', 'uT1PNoYwrqgwDVLtfmj7L5e0Sq02OEbqHPC8RFhICuUU');
    return [await load(), await load()];
  });
  assert.equal(downloads, 1);
  assert.deepEqual(lists.map((list) => list.content), ['uW10', 'uW10']);

  const first = await page.evaluate(async () => {
    const { issue, openHolder, openQueryRecord, openReplayStore, openVerifier } =
      await import('/src/browser.js');
    const { IS_ADULT, ORIGIN, licence, now, seed } = await import('/test/licence.js');
    const { issuers, credentials } = await issue({
      schema: 'LICENCE3',
      method: 'urn:key:1',
      seed: seed(),
      documents: [licence('adult', '1990-01-01'), licence('child', '2020-01-01')],
    });
    const verifier = await openVerifier({ store: await openReplayStore('replay'), maxPending: 1 });
    const record = await openQueryRecord('queries');
    const holder = await openHolder({ record });
    const request = await verifier.request({
      query: IS_ADULT,
      domain: ORIGIN,
      until: now() + 600,
      maxResults: 1,
      issuers,
    });
    const releaseAt = now() + 8;
    const present = (consent) =>
      holder.present(request.carrier, {
        origin: ORIGIN,
        issuers,
        credentials: credentials.slice(0, 1),
        minRegistry: 2,
        maxQueries: 1,
        releaseAt,
        consent,
      });
    // The page stays free while the worker proves.
    let ticks = 0;
    const timer = setInterval(() => ticks++, 10);
    const [presentation, code] = await Promise.all([
      present(async ({ answer }) => answer.answer),
      present(() => false).catch((error) => error.code),
    ]);
    clearInterval(timer);
    const late = now() - releaseAt;
    // Both calls start in one task, before a worker reply can arrive.
    const [accepted, busy] = await Promise.all([
      verifier.verify(request, presentation),
      verifier.verify(request, presentation).catch((error) => error.code),
    ]);
    const queries = await record.queries(credentials[0]);
    return { request, presentation, accepted, busy, code, late, ticks, queries };
  });
  assert.deepEqual(first.accepted, { answer: true });
  assert.equal(first.busy, 'Busy');
  assert.equal(first.code, 'Refused');
  assert.equal(first.late, 0);
  assert.ok(first.ticks > 100, `${first.ticks} ticks`);
  assert.equal(first.queries.length, 1);
  assert.match(first.queries[0].query, /ASK/);

  // The store outlives the page.
  await page.goto(home);
  const code = await page.evaluate(async ({ request, presentation }) => {
    const { openReplayStore, openVerifier } = await import('/src/browser.js');
    const verifier = await openVerifier({ store: await openReplayStore('replay') });
    return verifier.verify(request, presentation).catch((error) => error.code);
  }, first);
  assert.equal(code, 'Replay');

  await page.evaluate(async () => {
    const { openQueryRecord, openReplayStore } = await import('/src/browser.js');
    const { recordRules, replayRules } = await import('/test/store-rules.js');
    let checks = 0;
    const equal = (actual, expected) => {
      checks++;
      if (actual !== expected) throw new Error(`check ${checks}: ${actual}, not ${expected}`);
    };
    await replayRules(openReplayStore, () => 'replay-rules', equal);
    await recordRules(openQueryRecord, () => 'record-rules', equal);
  });
  console.log(`passed in Chromium ${browser.version()}`);
} finally {
  await browser.close();
  server.close();
}
