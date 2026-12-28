// JSON-LD nesting bound, exercised against the built wasm module itself (no listener): a body
// nested far deeper than any real document must get a clean 400, and the module must stay usable
// for the same pod, for another pod in the same module, for a new pod and for snapshot().
//
// Unbounded, the JSON-LD parser's stack use grows with nesting depth and with the length of a
// chain of term definitions in a context. About a thousand levels or links overflowed the wasm
// stack: the request never settled, a RuntimeError escaped as an uncaught exception, and every
// pod in the module threw from then on.
//
// Non-vacuity: with the depth check removed from parse_to_triples
// (crates/sparq-lws-core/src/ldp/content.rs) the 1,000-level case never settles, an uncaught
// RuntimeError is recorded, and every assertion after it fails.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

import initWasm, { SolidServer } from '../wasm/sparq_lws_wasm.js';

// Must match sparq_jsonld::json::MAX_UNTRUSTED_NESTING.
const MAX_UNTRUSTED_NESTING = 128;

const BASE = 'https://pods.example/alice/';
const OWNER = `${BASE}profile/card#me`;
const OTHER = 'https://pods.example/bank/';
const OTHER_OWNER = `${OTHER}profile/card#me`;
const encoder = new TextEncoder();
const decoder = new TextDecoder();

const nested = (depth) => `${'{"http://e.example/p":'.repeat(depth)}1${'}'.repeat(depth)}`;
// A context whose term definitions chain `links` long, each term's IRI using the next as prefix.
const chain = (links) => {
  const terms = Array.from({ length: links }, (_, i) => `"t${i}":"t${i + 1}:x",`).join('');
  return `{"@context":{${terms}"t${links}":"http://e.example/"},"t0":1}`;
};

// RDF 1.2 triple terms nested `depth` deep, in Turtle.
const tripleTerms = (depth) => `<a:s> <a:p> ${'<<( <a:s> <a:p> '.repeat(depth)}1${' )>>'.repeat(depth)} .`;

/** Run one request; a promise that does not settle within the deadline fails the test. */
async function call(pod, method, path, body, webid, contentType = 'application/ld+json') {
  let timer;
  const deadline = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`${method} ${path} never settled`)), 10_000);
  });
  try {
    const response = await Promise.race([
      pod.handleRequest(method, path, ['content-type', contentType], encoder.encode(body), webid),
      deadline,
    ]);
    const result = { status: response.status, body: decoder.decode(response.body) };
    response.free();
    return result;
  } finally {
    clearTimeout(timer);
  }
}

test('over-deep JSON-LD or Turtle is a 400 and the wasm module stays usable', { timeout: 120_000 }, async () => {
  await initWasm({ module_or_path: await readFile(new URL('../wasm/sparq_lws_wasm_bg.wasm', import.meta.url)) });
  const uncaught = [];
  const record = (error) => uncaught.push(`${error?.constructor?.name}: ${error?.message}`);
  process.on('uncaughtException', record);
  try {
    const pod = new SolidServer(BASE, OWNER);
    const other = new SolidServer(OTHER, OTHER_OWNER);
    assert.equal((await call(pod, 'PUT', '/inbox/', '', OWNER, 'text/turtle')).status, 201);

    for (const depth of [900, 1_000, 2_000, 10_000, 65_536]) {
      const put = await call(pod, 'PUT', '/deep', nested(depth), OWNER);
      assert.equal(put.status, 400, `PUT at depth ${depth}`);
      const post = await call(pod, 'POST', '/inbox/', nested(depth), OWNER);
      assert.equal(post.status, 400, `POST at depth ${depth}`);
    }
    for (const links of [1_000, 2_000, 10_000]) {
      const put = await call(pod, 'PUT', '/chain', chain(links), OWNER);
      assert.equal(put.status, 400, `PUT of a ${links}-link term chain`);
      const post = await call(pod, 'POST', '/inbox/', chain(links), OWNER);
      assert.equal(post.status, 400, `POST of a ${links}-link term chain`);
    }
    // A long run of nulls in a type-scoped context builds a list the processor drops recursively.
    const nulls = `{"@context":{"T":{"@id":"http://e.example/T","@context":[${Array(250_000).fill('null').join(',')}]}},"@type":"T","http://e.example/p":1}`;
    assert.equal((await call(pod, 'PUT', '/nulls', nulls, OWNER)).status, 400);
    for (const depth of [1_000, 10_000, 50_000]) {
      const put = await call(pod, 'PUT', '/terms', tripleTerms(depth), OWNER, 'text/turtle');
      assert.equal(put.status, 400, `PUT of triple terms at depth ${depth}`);
    }
    assert.deepEqual(uncaught, []);

    // The bound itself is accepted, and one level past it is not.
    const atBound = await call(pod, 'PUT', '/at-bound', nested(MAX_UNTRUSTED_NESTING), OWNER);
    assert.equal(atBound.status, 201);
    const terms = await call(pod, 'PUT', '/terms-at-bound', tripleTerms(MAX_UNTRUSTED_NESTING), OWNER, 'text/turtle');
    assert.equal(terms.status, 201);
    const past = await call(pod, 'PUT', '/past-bound', nested(MAX_UNTRUSTED_NESTING + 1), OWNER);
    assert.equal(past.status, 400);
    assert.equal((await call(pod, 'PUT', '/chain-at-bound', chain(MAX_UNTRUSTED_NESTING - 1), OWNER)).status, 201);
    assert.equal((await call(pod, 'PUT', '/chain-past-bound', chain(MAX_UNTRUSTED_NESTING), OWNER)).status, 400);
    // Worst case within both bounds at once: a full-length chain in a scoped context at the
    // deepest allowed nesting still parses without exhausting the wasm stack.
    const deepScoped = `${'{"http://e.example/p":'.repeat(MAX_UNTRUSTED_NESTING - 4)}${chain(MAX_UNTRUSTED_NESTING - 1)}${'}'.repeat(MAX_UNTRUSTED_NESTING - 4)}`;
    assert.equal((await call(pod, 'PUT', '/both-bounds', deepScoped, OWNER)).status, 201);

    // Same pod, another pod, a new pod and a snapshot all still work.
    assert.equal((await call(pod, 'GET', '/at-bound', '', OWNER, 'text/turtle')).status, 200);
    assert.equal((await call(pod, 'GET', '/deep', '', OWNER, 'text/turtle')).status, 404);
    assert.equal((await call(other, 'PUT', '/note', '<#a> <#b> <#c> .', OTHER_OWNER, 'text/turtle')).status, 201);
    const fresh = new SolidServer(BASE, OWNER);
    assert.equal((await call(fresh, 'PUT', '/note', '<#a> <#b> <#c> .', OWNER, 'text/turtle')).status, 201);
    const snapshot = pod.snapshot();
    assert.ok(snapshot === undefined || snapshot.byteLength > 0);
    assert.deepEqual(uncaught, []);
    for (const p of [pod, other, fresh]) p.free();
  } finally {
    process.off('uncaughtException', record);
  }
});
