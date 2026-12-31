// The loaders agree with each other, whatever form a document comes in and whatever options it needs.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { gzipSync } from 'node:zlib';
import { DataFactory as DF, Dataset, SparqDictionaryClient, SparqStore, decompressToString } from '../dist/index.js';

const utf8 = (text) => new TextEncoder().encode(text);
const gzip = (bytes) => new Uint8Array(gzipSync(bytes));
/** Every way to load a whole document, from its bytes. */
const loaders = {
  fromString: (bytes, ...rest) => SparqStore.fromString(new TextDecoder('utf-8', { ignoreBOM: true }).decode(bytes), ...rest),
  fromStringSync: async (bytes, ...rest) => SparqStore.fromStringSync(new TextDecoder('utf-8', { ignoreBOM: true }).decode(bytes), ...rest),
  fromBytes: (bytes, ...rest) => SparqStore.fromBytes(bytes, ...rest),
  fromCompressed: (bytes, ...rest) => SparqStore.fromCompressed(gzip(bytes), ...rest),
};
await SparqStore.empty(); // loads the engine

const quads = (store) => store.match().map((q) => [q.subject, q.predicate, q.object, q.graph].map((t) => t.value).join(' ')).sort();
const documents = {
  turtle: '<a> <p> "é" .',
  trig: '<a> <p> "é" . <g> { <a> <p> <b> }',
  ntriples: '<http://e/a> <http://e/p> "é" .',
  nquads: '<http://e/a> <http://e/p> "é" .\n<http://e/a> <http://e/p> <http://e/b> <http://e/g> .',
  jsonld: '{"@id": "http://e/a", "http://e/p": "é", "@graph": [{"@id": "http://e/a", "http://e/p": {"@id": "http://e/b"}}]}',
};

for (const [name, load] of Object.entries(loaders)) {
  test(`${name}: a byte order mark, a base address and named graphs in every format`, async () => {
    for (const [format, text] of Object.entries(documents)) {
      const graph = { trig: 'http://e/g', nquads: 'http://e/g', jsonld: 'http://e/a' }[format];
      const baseIri = format === 'jsonld' ? undefined : 'http://e/';
      const one = 'http://e/a http://e/p é ';
      const other = 'http://e/a http://e/p http://e/b ';
      const store = await load(utf8(`\ufeff${text}`), format, { dataset: true, baseIri });
      assert.deepEqual(quads(store), (graph ? [one, other + graph] : [one]).sort(), format);
      const folded = await load(utf8(`\ufeff${text}`), format, { baseIri });
      assert.deepEqual(quads(folded), (graph ? [one, other] : [one]).sort(), `${format}, folded`);
      store.free();
      folded.free();
    }
  });

  test(`${name}: a compressed store holds every document without graph names, and refuses others clearly`, async () => {
    for (const format of ['turtle', 'ntriples']) {
      const store = await load(utf8(documents.ntriples), format, { compressed: true, dataset: true });
      assert.equal(store.size, 1);
      store.free();
    }
    for (const format of ['trig', 'nquads', 'jsonld']) {
      await assert.rejects(load(utf8(''), format, { compressed: true, dataset: true }), /pass \{ dataset: false \}/, format);
    }
    await assert.rejects(load(utf8(''), 'turtle', { compressed: true, baseIri: 'http://e/' }), /baseIri/);
    await assert.rejects(load(utf8('{}'), 'jsonld', { dataset: true, baseIri: 'http://e/' }), /pass \{ dataset: false \}/);
  });
}

test('Dataset.fromString takes a base address, and a compressed index where there are no graph names', async () => {
  const based = await Dataset.fromString(documents.trig, 'trig', { baseIri: 'http://e/' });
  assert.deepEqual([...based].map((q) => q.graph.value).sort(), ['', 'http://e/g']);
  const compressed = await Dataset.fromString('<http://e/a> <http://e/p> 1 .', 'turtle', { compressed: true });
  assert.equal(compressed.size, 1);
});

test('bytes that are not UTF-8, and values that are not bytes, are errors', async () => {
  const latin1 = Uint8Array.from('<http://e/a> <http://e/p> "\xe9" .', (c) => c.charCodeAt(0));
  for (const options of [{}, { dataset: true }, { compressed: true }]) {
    const format = options.compressed ? 'ntriples' : 'nquads';
    await assert.rejects(SparqStore.fromBytes(latin1, format, options));
    await assert.rejects(SparqStore.fromCompressed(gzip(latin1), format, options));
  }
  await assert.rejects(decompressToString(gzip(latin1)));
  await assert.rejects(SparqStore.fromBytes(utf8(documents.ntriples).buffer, 'ntriples'), /Uint8Array/);
});

test('query() finds ASK behind prefixes that contain a keyword', async () => {
  const store = await SparqStore.fromString('<http://e/a> <http://e/p> 1 .');
  for (const prologue of ['PREFIX ask.x: <http://e/>', 'PREFIX askü: <http://e/>', 'PREFIX x.select: <http://e/>', 'PREFIX construct-1: <http://e/>', '# SELECT\r', 'BASE <http://e/>']) {
    assert.equal(store.query(`${prologue} ASK { ?s ?p ?o }`), true, prologue);
    assert.equal(store.query(`${prologue}\nSELECT * { ?s ?p ?o }`).length, 1, prologue);
  }
  for (const query of ['SELECT*{?s ?p ?o}', 'BASE<http://e/>SELECT(1 AS ?x){}', 'SELECT?s{?s ?p ?o}', 'SELECT#\n*{?s ?p ?o}']) assert.equal(store.query(query).length, 1, query);
  assert.equal(store.query('ASK{?s ?p ?o}'), true);
  store.free();
});

test('DataFactory.blankNode() makes no label that a document has', async () => {
  const labels = Array.from({ length: 50 }, () => DF.blankNode().value);
  const store = await SparqStore.fromString(Array.from({ length: 200 }, (_, i) => `_:b${i} <http://e/p> ${i} .`).join('\n'));
  assert.equal(labels.filter((label) => store.countQuads(DF.blankNode(label)) > 0).length, 0);
  store.addQuads([DF.quad(DF.blankNode(), DF.namedNode('http://e/p'), DF.blankNode())]); // can be written
  assert.equal(store.size, 201);
  store.free();
});

test('SparqDictionaryClient calls fetch as browsers demand it, not as its own method', async (t) => {
  const asInBrowsers = async function () {
    if (this !== undefined && this !== globalThis) throw new TypeError('Illegal invocation');
    return new Response('body');
  };
  const text = async (client) => new TextDecoder().decode((await client.fetch('http://e/')).body);
  t.mock.method(globalThis, 'fetch', asInBrowsers);
  assert.equal(await text(new SparqDictionaryClient()), 'body');
  assert.equal(await text(new SparqDictionaryClient({ fetch: asInBrowsers })), 'body');
});

test('free() a second time does nothing', async () => {
  const store = await SparqStore.empty();
  store.free();
  store.free();
  store[Symbol.dispose]?.();
});
