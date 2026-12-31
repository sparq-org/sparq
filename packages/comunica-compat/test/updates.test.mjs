import assert from 'node:assert/strict';
import { test } from 'node:test';
import { QueryEngine } from '@sparq-org/comunica-compat';
import { Dataset, SparqSource } from '@sparq-org/sparq';
import { DataFactory } from 'n3';
import { EX, n3Store, PROLOGUE, select, showQuads, sparqStore, streamOf, web } from './support.mjs';

const { blankNode, defaultGraph, literal, namedNode, quad } = DataFactory;
const engine = new QueryEngine();
const START = ':a :p 1 . :b :p 2 . :g { :c :p 3 }';

/** Each kind of store that can be changed in place, with a way to see what it holds. */
const STORES = {
  'a store of N3.js': async () => {
    const store = n3Store(START);
    return [store, () => showQuads(store)];
  },
  'a SparqStore': async () => {
    const store = await sparqStore(START);
    return [store, () => showQuads(store.match())];
  },
  'a SparqSource': async () => {
    const store = await sparqStore(START);
    return [new SparqSource(store), () => showQuads(store.match())];
  },
  'a dataset': async () => {
    const dataset = await Dataset.fromQuads(n3Store(START).getQuads(null, null, null, null));
    return [dataset, () => showQuads(dataset)];
  },
  'a dataset with nothing but add and delete': async () => {
    const quads = n3Store(START);
    const dataset = {
      get size() { return quads.size; },
      add: (item) => { quads.addQuad(item); return dataset; },
      delete: (item) => { quads.removeQuad(item); return dataset; },
      has: (item) => quads.has(item),
      match: (...pattern) => quads.getQuads(...pattern.map((term) => term ?? null)),
      [Symbol.iterator]: () => quads[Symbol.iterator](),
    };
    return [dataset, () => showQuads(quads)];
  },
};

for (const [name, open] of Object.entries(STORES)) {
  test(`updates change ${name}`, async () => {
    const [store, content] = await open();
    const update = (text) => engine.queryVoid(PROLOGUE + text, { sources: [store] });
    await update('INSERT DATA { :a :p 4 . GRAPH :g { :d :p 5 } } ; DELETE DATA { :a :p 1 }');
    assert.deepEqual(content(), [':a :p "4"', ':b :p "2"', ':c :p "3" :g', ':d :p "5" :g']);
    await update('DELETE { ?s :p ?o } INSERT { ?s :q ?new } WHERE { ?s :p ?o BIND(?o * 10 AS ?new) }');
    assert.deepEqual(content(), [':a :q "40"', ':b :q "20"', ':c :p "3" :g', ':d :p "5" :g']);
    await update('COPY :g TO :h ; DROP GRAPH :g');
    assert.deepEqual(content(), [':a :q "40"', ':b :q "20"', ':c :p "3" :h', ':d :p "5" :h']);
    await assert.rejects(update('CREATE GRAPH :h'), /already exists/);
    await update('MOVE :h TO DEFAULT');
    assert.deepEqual(content(), [':c :p "3"', ':d :p "5"']);
    await update('DELETE WHERE { :c ?p ?o } ; CLEAR NAMED');
    assert.deepEqual(content(), [':d :p "5"']);
    await update('DROP ALL');
    assert.deepEqual(content(), []);
  });
}

test('an update can read from one place and write to another', async () => {
  const from = [n3Store(':a :p :m .'), await sparqStore(':m :q 1 .')];
  const destination = n3Store(':x :y :z .');
  await engine.queryVoid(`${PROLOGUE}INSERT { ?s :found ?o } WHERE { ?s :p ?m . ?m :q ?o }`, { sources: from, destination });
  assert.deepEqual(showQuads(destination), [':a :found "1"', ':x :y :z']);
  assert.equal(from[0].size, 1);
  // Nothing is read here, so it doesn't matter that the source is not there.
  await engine.queryVoid(`${PROLOGUE}INSERT DATA { :b :found 2 }`, { sources: ['https://gone.example/x'], destination });
  assert.equal(destination.size, 3);
});

test('an update that finds a blank node changes that node', async () => {
  const store = n3Store('_:x :p 1 . _:y :p 2 .');
  await engine.queryVoid(`${PROLOGUE}DELETE { ?s :p ?o } INSERT { ?s :q ?o . _:new :r ?s } WHERE { ?s :p ?o FILTER(?o = 1) }`, { sources: [store] });
  const labels = Object.fromEntries(store.getQuads(null, null, null, null).map(({ subject, predicate }) => [predicate.value.slice(EX.length), subject.value]));
  assert.deepEqual([labels.q, labels.p], ['x', 'y']);
  assert.ok(!['x', 'y'].includes(labels.r));
});

test('LOAD reads a document', async () => {
  const { fetch } = web({ 'https://data.example/more': ':new :p 9 .' });
  const store = n3Store(':a :p 1 .');
  await engine.queryVoid(`${PROLOGUE}LOAD <https://data.example/more> INTO GRAPH :g`, { sources: [store], fetch });
  assert.deepEqual(showQuads(store), [':a :p "1"', ':new :p "9" :g']);
  await assert.rejects(engine.queryVoid('LOAD <https://data.example/none>', { sources: [store], fetch }), /404/);
  await engine.queryVoid('LOAD SILENT <https://data.example/none>', { sources: [store], fetch });
  assert.equal(store.size, 2);
});

test('a read-only engine changes nothing', async () => {
  const store = n3Store(':a :p 1 .');
  await assert.rejects(engine.queryVoid('CLEAR ALL', { sources: [store], readOnly: true }), /read-only mode/);
  await assert.rejects(engine.updateQuads({ deleteGraphs: { graphs: 'ALL' } }, { destination: store, readOnly: true }), /read-only mode/);
  await assert.rejects(engine.queryVoid('CLEAR ALL', { sources: [store, n3Store()] }), /none of the configured actors were able to handle an update/);
  assert.equal(store.size, 1);
});

test('an endpoint gets the update itself, or the changes that it leads to', async () => {
  const url = 'https://ep.example/sparql';
  const { fetch, requests } = web({ [url]: { body: '', status: 204 } });
  const text = `${PROLOGUE}DELETE { ?s :p ?o } WHERE { ?s :p ?o } # mine`;
  await engine.queryVoid(text, { sources: [{ type: 'sparql', value: url }], fetch: withoutBody(fetch) });
  assert.deepEqual([requests[0].method, requests[0].headers.get('content-type'), requests[0].body], ['POST', 'application/sparql-update', text]);

  await engine.queryVoid(`${PROLOGUE}INSERT { GRAPH :g { ?s :q "a\\"b" } } WHERE { ?s :p ?o }`, { sources: [n3Store(':a :p 1 .')], destination: url, fetch: withoutBody(fetch) });
  assert.equal(requests[1].body.replace(/\s+/g, ' '), `INSERT DATA { GRAPH <${EX}g> { <${EX}a> <${EX}q> "a\\"b" . } }`);

  const down = web({ [url]: { body: 'no writing here', status: 403 } });
  await assert.rejects(engine.queryVoid('CLEAR ALL', { sources: [url], fetch: down.fetch }), /HTTP status 403\):\nno writing here/);
});

/** An answer with status 204 can't have a body, not even an empty one. */
function withoutBody(fetch) {
  return (...request) => fetch(...request).catch(() => new Response(null, { status: 204 }));
}

test('a document on a server takes changes with PATCH, and is made with PUT', async () => {
  const requests = [];
  let content = '<> <urn:p> 1 .';
  const fetch = async (url, { method = 'GET', headers, body } = {}) => {
    requests.push({ url: String(url), method, type: new Headers(headers).get('content-type'), body });
    if (method === 'PATCH') {
      content = '<> <urn:p> 2 .';
      return new Response(null, { status: 205 });
    }
    if (method === 'PUT') return new Response(null, { status: 201 });
    if (String(url).endsWith('/new')) return new Response(null, { status: 404, headers: { allow: 'GET, PUT' } });
    if (String(url).endsWith('/fixed')) return new Response(content, { headers: { 'content-type': 'text/turtle' } });
    return new Response(method === 'HEAD' ? null : content, {
      headers: { 'content-type': 'text/turtle', 'accept-patch': 'application/sparql-update', 'cache-control': 'max-age=60' },
    });
  };
  const url = 'https://pod.example/doc';
  const read = () => select(engine, 'SELECT ?o WHERE { ?s ?p ?o }', { sources: [url], fetch });
  assert.deepEqual(await read(), ['o="1"']);
  await engine.queryVoid('DELETE { ?s ?p ?o } INSERT { ?s ?p 2 } WHERE { ?s ?p ?o }', { sources: [url], fetch });
  const patch = requests.find(({ method }) => method === 'PATCH');
  assert.equal(patch.type, 'application/sparql-update');
  assert.match(patch.body, /DELETE DATA \{\s*<https:\/\/pod\.example\/doc> <urn:p> .*1.*\}\s*;\s*INSERT DATA/s);
  assert.deepEqual(await read(), ['o="2"'], 'the document is read again after a change');

  await engine.queryVoid(`${PROLOGUE}INSERT DATA { :a :p 1 }`, { destination: 'https://pod.example/new', fetch });
  const put = requests.find(({ method }) => method === 'PUT');
  assert.deepEqual([put.url, put.type], ['https://pod.example/new', 'text/turtle']);
  assert.match(put.body, /^<http:\/\/example\.org\/a> <http:\/\/example\.org\/p> "1"\^\^<http:\/\/www\.w3\.org\/2001\/XMLSchema#integer> \.\n$/);

  await assert.rejects(engine.queryVoid('CLEAR DEFAULT', { destination: 'https://pod.example/fixed', fetch }), /none of the configured actors were able to handle an update/);
});

test('blank nodes of a document can not be deleted by their label', async () => {
  const destination = { type: 'patchSparqlUpdate', value: 'https://pod.example/doc' };
  const quadStreamDelete = streamOf([quad(blankNode('x'), namedNode(`${EX}p`), literal('1'))]);
  await assert.rejects(engine.updateQuads({ quadStreamDelete }, { destination, fetch: () => assert.fail('nothing is sent') }), /blank nodes can not be referred to by label/);
});

test('quads can be changed without a query', async () => {
  const store = n3Store(START);
  await engine.updateQuads({
    quadStreamInsert: streamOf([quad(namedNode(`${EX}n`), namedNode(`${EX}p`), literal('new'))]),
    quadStreamDelete: streamOf([...store].slice(0, 1)),
  }, { destination: store });
  assert.deepEqual(showQuads(store), [':b :p "2"', ':c :p "3" :g', ':n :p "new"']);
  await engine.updateQuads({ deleteGraphs: { graphs: defaultGraph(), requireExistence: false, dropGraphs: false } }, { destination: store });
  assert.deepEqual(showQuads(store), [':c :p "3" :g']);
});

test('an update can read from certain graphs, or from all of them', async () => {
  const store = () => n3Store(':a :p 1 . :g { :b :p 2 } :h { :c :p 3 }');
  const update = async (text, context = {}) => {
    const target = store();
    await engine.queryVoid(PROLOGUE + text, { sources: [target], ...context });
    return showQuads(target.getQuads(null, `${EX}q`, null, null));
  };
  const insert = 'INSERT { ?s :q ?o }';
  assert.deepEqual(await update(`${insert} WHERE { ?s :p ?o }`), [':a :q "1"']);
  assert.deepEqual(await update(`${insert} USING :g WHERE { ?s :p ?o }`), [':b :q "2"']);
  assert.deepEqual(await update(`WITH :h ${insert} WHERE { ?s :p ?o }`), [':c :q "3" :h']);
  assert.deepEqual(await update(`${insert} WHERE { ?s :p ?o }`, { unionDefaultGraph: true }), [':a :q "1"', ':b :q "2"', ':c :q "3"']);
});
