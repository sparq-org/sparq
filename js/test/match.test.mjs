// What `match()`, `countQuads()` and `Dataset.has()` answer for terms that SPARQL cannot write.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { DataFactory as DF, Dataset, SparqStore } from '../dist/index.js';

const n = (name) => DF.namedNode(`http://e/${name}`);

test('a term that RDF does not allow in a position matches nothing', async (t) => {
  const store = await SparqStore.fromString('<http://e/a> <http://e/p> "x" . _:b <http://e/p> <http://e/a> .');
  t.after(() => store.free());
  const literal = DF.literal('x');
  const quad = DF.quad(n('a'), n('p'), n('o'));
  for (const pattern of [
    [literal],
    [DF.defaultGraph()],
    [quad],
    [null, literal],
    [null, DF.blankNode('b')],
    [null, DF.defaultGraph()],
    [null, quad],
    [null, null, DF.defaultGraph()],
    [null, null, null, literal],
    [null, null, null, quad],
    [DF.blankNode('no such label')],
    [DF.namedNode('')],
    [null, DF.namedNode('relative')],
    [null, null, DF.namedNode('http://e/%zz')],
    [n('a'), n('p'), DF.namedNode('http://e/[x]')],
    [null, null, DF.literal('x', DF.namedNode('no scheme'))],
    [null, null, null, DF.namedNode('relative')],
  ]) {
    assert.deepEqual(store.match(...pattern), [], JSON.stringify(pattern));
    assert.equal(store.countQuads(...pattern), 0, JSON.stringify(pattern));
  }
});

test('a Dataset answers for a quad that it cannot hold, and deletes it without an error', async (t) => {
  const dataset = await Dataset.fromString('<http://e/a> <http://e/p> "x" .');
  t.after(() => dataset.free());
  for (const quad of [
    DF.quad(DF.namedNode('relative'), n('p'), DF.literal('x')),
    DF.quad(n('a'), DF.namedNode('http://e/%zz'), DF.literal('x')),
    DF.quad(DF.literal('x'), n('p'), n('a')),
  ]) {
    assert.equal(dataset.has(quad), false);
    assert.equal(dataset.delete(quad), dataset);
    assert.throws(() => dataset.add(quad));
  }
  assert.equal(dataset.size, 1);
});

test('addresses that only N-Triples accepts are found and copied', async (t) => {
  const odd = DF.namedNode('http://e/[x]');
  const store = await SparqStore.fromString(
    '<http://e/[x]> <http://e/p> <http://e/a> .\n<http://e/a> <http://e/p> <http://e/[x]> .\n<http://e/a> <http://e/p> _:b .',
    'ntriples',
  );
  t.after(() => store.free());
  assert.deepEqual(store.match(odd).map((quad) => quad.object.value), ['http://e/a']);
  assert.deepEqual(store.match(null, null, odd).map((quad) => quad.subject.value), ['http://e/a']);
  assert.equal(store.countQuads(n('a'), n('p'), odd), 1);
  assert.equal(store.countQuads(n('a'), n('p'), odd, DF.defaultGraph()), 1);
  assert.equal(store.countQuads(n('a'), n('p'), odd, n('g')), 0);

  const copy = await Dataset.fromQuads(store.match());
  t.after(() => copy.free());
  assert.equal(copy.size, 3);
  assert.equal(copy.match(null, null, odd).size, 1);
});

test('a lookup of one whole quad does not read its neighbours', async (t) => {
  const store = await SparqStore.fromString(
    Array.from({ length: 50 }, (_, i) => `<http://e/${i}> <http://e/p> <http://e/C> .`).join('\n') +
      '\n<http://e/7> <http://e/p> <http://e/C> <http://e/g> .\n<http://e/7> <http://e/p> <http://e/C> _:g .',
    'nquads',
    { dataset: true },
  );
  t.after(() => store.free());
  let read = 0;
  const original = store.queryBindingsStream;
  store.queryBindingsStream = function* (query) {
    for (const row of original.call(this, query)) {
      read++;
      yield row;
    }
  };
  const quad = [n('7'), n('p'), n('C')];
  assert.deepEqual(store.match(...quad).map((found) => found.graph.termType).sort(), ['BlankNode', 'DefaultGraph', 'NamedNode']);
  assert.equal(read, 3);
  assert.equal(store.countQuads(...quad), 3);
  assert.equal(store.countQuads(...quad, DF.defaultGraph()), 1);
  assert.equal(store.countQuads(...quad, n('g')), 1);
  assert.equal(store.countQuads(...quad, DF.blankNode('g')), 1);
  assert.equal(store.countQuads(n('7'), n('p'), n('D')), 0);
});
