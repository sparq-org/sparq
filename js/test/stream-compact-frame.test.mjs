import assert from 'node:assert/strict';
import { test } from 'node:test';

import { DataFactory as DF, SparqStore } from '../dist/index.js';

const TURTLE = `@prefix ex: <http://ex/> .
ex:a ex:name "Ámélie 🦀" ; ex:knows ex:b .
ex:b ex:name "日本語" ; ex:age 42 .
`;
const ALL = 'SELECT * WHERE { ?s ?p ?o }';
const encode = (text) => new TextEncoder().encode(text);

/** One-byte chunks, so every character and token is cut. */
const bytesOf = (text) => Array.from(encode(text), (_, i) => encode(text).subarray(i, i + 1));

test('fromStream builds the whole-document store from any kind of source', async () => {
  const whole = await SparqStore.fromString(TURTLE, 'turtle');
  const sources = {
    'response body': new Response(TURTLE).body,
    iterable: bytesOf(TURTLE),
    'async iterable': (async function* () {
      yield* bytesOf(TURTLE);
    })(),
    'ReadableStream of one-byte chunks': new ReadableStream({
      start(controller) {
        for (const chunk of bytesOf(TURTLE)) controller.enqueue(chunk);
        controller.close();
      },
    }),
  };
  for (const [name, source] of Object.entries(sources)) {
    const store = await SparqStore.fromStream(source, 'turtle');
    assert.equal(store.queryJson(ALL), whole.queryJson(ALL), name);
  }
});

test('fromStream takes baseIri and dataset together', async () => {
  const store = await SparqStore.fromStream([encode('<g> { <a> <p> 1 } <b> <p> 2 .')], 'trig', {
    baseIri: 'http://ex/dir/doc',
    dataset: true,
  });
  assert.equal(store.size, 1);
  assert.equal(store.countQuads(), 2);
  assert.equal(store.countQuads(null, null, null, DF.namedNode('http://ex/dir/g')), 1);
});

test('fromStream rejects malformed input and cancels the stream', async () => {
  let cancelled = false;
  let pulls = 0;
  const source = new ReadableStream({
    pull(controller) {
      pulls += 1;
      controller.enqueue(encode('ex:undeclared ex:p 1 .\n'));
    },
    cancel() {
      cancelled = true;
    },
  });
  await assert.rejects(SparqStore.fromStream(source, 'turtle'), /ex/);
  assert.ok(cancelled && pulls < 5, 'the rest of the body is not read');

  // The other branch of a cloned response is still open, so this one's cancel never settles.
  const response = new Response('ex:undeclared ex:p 1 .\n');
  const clone = response.clone();
  await assert.rejects(SparqStore.fromStream(response.body, 'turtle'), /ex/);
  assert.equal(await clone.text(), 'ex:undeclared ex:p 1 .\n');

  await assert.rejects(SparqStore.fromStream([encode('<http://ex/a> <http://ex/p>')]));
  await assert.rejects(SparqStore.fromStream([Uint8Array.of(0xff)]), /UTF-8/);
  await assert.rejects(SparqStore.fromStream([], 'jsonld'), /cannot stream "jsonld"/);
  // Untyped callers: these chunks would otherwise count as empty.
  const bytes = encode('<http://ex/a> <http://ex/p> 1 .');
  await assert.rejects(SparqStore.fromStream([bytes, bytes.buffer]), TypeError);
  await assert.rejects(SparqStore.fromStream(bytes), TypeError);
  const broken = new ReadableStream({
    pull(controller) {
      controller.error(new Error('connection lost'));
    },
  });
  await assert.rejects(SparqStore.fromStream(broken), /connection lost/);
});

test('compact keeps results and lowers heapBytes', async () => {
  const store = await SparqStore.fromString(TURTLE, 'turtle');
  const quads = Array.from({ length: 500 }, (_, i) =>
    DF.quad(DF.namedNode(`http://ex/s${i}`), DF.namedNode('http://ex/p'), DF.literal(`value ${i}`)),
  );
  store.addQuads(quads);
  store.removeQuads(quads.slice(1));
  const [before, heap] = [store.queryJson(ALL), store.heapBytes()];
  store.compact();
  assert.equal(store.queryJson(ALL), before);
  assert.ok(store.heapBytes() < heap);
  store.addQuads(quads);
  assert.equal(store.size, 504);
});

test('serializeFramed nests the matching nodes', async () => {
  const store = await SparqStore.fromString(TURTLE, 'turtle');
  const context = { '@vocab': 'http://ex/' };
  const expected = {
    '@context': context,
    '@id': 'http://ex/a',
    knows: { '@id': 'http://ex/b', age: 42, name: '日本語' },
    name: 'Ámélie 🦀',
  };
  const frame = { '@context': context, knows: {} };
  assert.deepEqual(JSON.parse(store.serializeFramed(frame)), expected);
  assert.deepEqual(JSON.parse(store.serializeFramed(JSON.stringify(frame), { pretty: false })), expected);
  assert.throws(() => store.serializeFramed([]), /JSON object/);

  // Remote contexts come from the caller's loader only.
  const remote = { '@context': 'http://ex/ctx', knows: {} };
  assert.throws(() => store.serializeFramed(remote), /^Error: loading remote context failed/);
  const asked = [];
  const documentLoader = (url) => {
    asked.push(url);
    return { document: { '@context': context } };
  };
  const framed = JSON.parse(store.serializeFramed(remote, { documentLoader }));
  assert.deepEqual(framed, { ...expected, '@context': 'http://ex/ctx' });
  assert.deepEqual([...new Set(asked)], ['http://ex/ctx']);
});
