// The WebAssembly engine is the largest part of a download, so it is only loaded when a query needs it.
// This has a file of its own because every test file runs in a process of its own.
import assert from 'node:assert/strict';
import { test } from 'node:test';

/** The sizes of the WebAssembly modules that were loaded. The HTTP client of Node.js has a small one. */
const loaded = [];
const { compile, instantiate } = WebAssembly;
const note = (source) => { if (source.byteLength > 1_000_000) loaded.push(source.byteLength); };
WebAssembly.compile = (source) => { note(source); return compile(source); };
WebAssembly.instantiate = (source, imports) => { note(source); return instantiate(source, imports); };

test('the engine is not loaded for queries that one endpoint answers', async () => {
  const { QueryEngine } = await import('../dist/index.js');
  const { Store } = await import('n3');
  const engine = new QueryEngine();
  const fetch = async (url) => new Response(
    /ASK/.test(String(url)) ? '{"head":{},"boolean":true}' : '{"head":{"vars":["s"]},"results":{"bindings":[{"s":{"type":"uri","value":"urn:a"}}]}}',
    { headers: { 'content-type': 'application/sparql-results+json' } },
  );
  const context = { sources: [{ type: 'sparql', value: 'https://example.org/data' }], fetch };
  assert.equal((await (await engine.queryBindings('SELECT ?s WHERE { ?s ?p ?o }', context)).toArray()).length, 1);
  assert.equal(await engine.queryBoolean('ASK { ?s ?p ?o }', context), true);
  await engine.queryVoid('INSERT DATA { <urn:a> <urn:b> 1 }', context);
  assert.deepEqual(loaded, []);
  // The counting itself works: a store in memory needs the engine.
  await (await engine.queryBindings('SELECT ?s WHERE { ?s ?p ?o }', { sources: [new Store()] })).toArray();
  assert.equal(loaded.length, 1);
});
