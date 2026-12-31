// RDF 1.2 triple terms through the RDF/JS surface: a triple term is a `Quad` in the default graph.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { DataFactory as DF, Dataset, parseNTriples, quadsToNQuads, SparqStore, termFromSparqlJson, termToNT } from '../dist/index.js';

const n = (name) => DF.namedNode(`http://e/${name}`);
const inner = DF.quad(DF.blankNode('b'), n('q'), DF.literal('a "quoted" )>> .', 'en'));
const nested = DF.quad(n('s'), n('q'), inner);
const ground = DF.quad(n('s'), n('q'), DF.literal('مرحبا', { language: 'ar', direction: 'rtl' }));
const quads = [
  DF.quad(n('a'), n('p'), ground),
  DF.quad(n('a'), n('p'), nested, n('g')),
  DF.quad(DF.blankNode('b'), n('p'), inner),
  DF.quad(n('a'), n('p'), DF.literal('plain')),
];
const text = (items) => [...items].map((quad) => quadsToNQuads([quad])).sort();

test('a store takes, finds and removes triple terms', async (t) => {
  const store = await SparqStore.fromQuads(quads, { dataset: true });
  t.after(() => store.free());

  assert.deepEqual(text(store.match()), text(quads));
  for (const quad of quads) {
    const { subject, predicate, object, graph } = quad;
    const found = store.match(null, null, object);
    assert.equal(found.length, 1);
    assert.ok(found[0].equals(quad));
    assert.equal(store.countQuads(null, null, object), 1);
    assert.equal(store.countQuads(subject, predicate, object, graph), 1);
  }
  // Another label inside the triple term is another term.
  const other = DF.quad(DF.blankNode('c'), inner.predicate, inner.object);
  assert.equal(store.match(null, null, other).length, 0);
  assert.equal(store.countQuads(null, null, other), 0);

  store.removeQuads([quads[1]]);
  assert.deepEqual(text(store.match()), text(quads.filter((quad) => quad !== quads[1])));
});

test('queries return triple terms as quads', async (t) => {
  const store = await SparqStore.fromQuads(quads, { dataset: true });
  t.after(() => store.free());

  const rows = store.query('SELECT ?o WHERE { GRAPH ?g { ?s ?p ?o } }');
  assert.equal(rows.length, 1);
  assert.ok(rows[0].get('o').equals(nested));

  const constructed = store.queryQuads('CONSTRUCT { <http://e/x> ?p ?o } WHERE { <http://e/a> ?p ?o }');
  assert.deepEqual(text(constructed), text([DF.quad(n('x'), n('p'), ground), DF.quad(n('x'), n('p'), DF.literal('plain'))]));
  assert.deepEqual(text(store.queryQuadsStream('CONSTRUCT WHERE { <http://e/a> ?p ?o }', 1)), text([quads[0], quads[3]]));
});

test('a Dataset with triple terms can be read, copied and changed', async (t) => {
  const dataset = await Dataset.fromQuads(quads);
  t.after(() => dataset.free());
  assert.equal(dataset.size, 4);
  assert.deepEqual(text(dataset), text(quads));
  assert.ok(quads.every((quad) => dataset.has(quad)));
  assert.deepEqual(text(dataset.match(n('a'))), text([quads[0], quads[1], quads[3]]));
  assert.equal(dataset.toString().split('\n').length, 5);
  dataset.delete(quads[2]);
  assert.ok(!dataset.has(quads[2]));
});

test('N-Triples text and terms agree in both directions', () => {
  for (const quad of [ground, nested]) assert.ok(parseNTriples(quadsToNQuads([DF.quad(n('a'), n('p'), quad)]))[0].object.equals(quad));
  assert.equal(termToNT(ground), '<<( <http://e/s> <http://e/q> "مرحبا"@ar--rtl )>>');
  assert.ok(
    termFromSparqlJson({
      type: 'triple',
      value: {
        subject: { type: 'bnode', value: 'b' },
        predicate: { type: 'uri', value: 'http://e/q' },
        object: { type: 'literal', value: 'a "quoted" )>> .', 'xml:lang': 'en' },
      },
    }).equals(inner),
  );
  assert.throws(() => parseNTriples('<http://e/a> <http://e/p> <<( <http://e/a> <http://e/p> 1 .'), /N-Triples/);
  assert.throws(() => parseNTriples('<http://e/a> <http://e/p> <<( <http://e/a> <http://e/p> "x" .'), /unterminated/);
  // A graph name is no part of N-Triples, and dropping it would change the data.
  assert.throws(() => parseNTriples('<http://e/a> <http://e/p> "x" <http://e/g> .'), /expected "\."/);
});

test('N-Triples: a blank node ends before the punctuation, and a line holds one triple', () => {
  const [quad] = parseNTriples('_:a.b <http://e/p> <<( _:c <http://e/p> _:d)>>.');
  assert.equal(quad.subject.value, 'a.b');
  assert.equal(quad.object.object.value, 'd');
  assert.equal(parseNTriples('# a comment\r\n_:a <http://e/p> _:b. # another\r_:a <http://e/p> _:c .').length, 2);
  assert.throws(() => parseNTriples('_:a <http://e/p> "1" . _:a <http://e/p> "2" .'), /expected a new line/);
  assert.throws(() => parseNTriples('_: <http://e/p> "1" .'), /blank node label/);
});

test('a quad that is no triple term is refused where it is written, and matches nothing', async (t) => {
  const store = await SparqStore.fromQuads(quads, { dataset: true });
  t.after(() => store.free());
  const wrong = {
    'a graph name': DF.quad(n('s'), n('q'), n('o'), n('g')),
    'a literal subject': DF.quad(DF.literal('x'), n('q'), n('o')),
    'a blank predicate': DF.quad(n('s'), DF.blankNode('b'), n('o')),
    'a variable': DF.quad(n('s'), n('q'), DF.variable('o')),
    'a triple term as subject': DF.quad(ground, n('q'), n('o')),
  };
  for (const [what, object] of Object.entries(wrong)) {
    assert.throws(() => termToNT(object), /triple term/, what);
    assert.throws(() => store.addQuads([DF.quad(n('a'), n('p'), object)]), /triple term/, what);
    assert.deepEqual(store.match(null, null, object), [], what);
  }
  assert.throws(() => quadsToNQuads([DF.quad(ground, n('p'), n('o'))]), /only as an object/);
  assert.equal(store.size, 3);
});
