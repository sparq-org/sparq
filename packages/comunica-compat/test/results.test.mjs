import assert from 'node:assert/strict';
import { test } from 'node:test';
import { QueryEngine } from '@sparq-org/comunica-compat';
import { SparqStore } from '@sparq-org/sparq';
import { DataFactory, Parser, Store } from 'n3';
import { endpoint, EX, n3Store, PROLOGUE, showQuads, streamOf, text, web } from './support.mjs';

const engine = new QueryEngine();
const { blankNode, literal, namedNode, quad } = DataFactory;

async function write(query, mediaType, sources, context) {
  const { data } = await engine.resultToString(await engine.query(PROLOGUE + query, { sources }), mediaType, context);
  return text(data);
}

const ROWS = 'SELECT ?a ?b WHERE { VALUES (?a ?b) { (:x "two\\nlines, \\"quoted\\"") (1 UNDEF) ("hé"@fr true) } }';

test('solutions in the formats of SPARQL', async () => {
  const none = [n3Store()];
  assert.equal(await write(ROWS, 'text/csv', none), `a,b\r\n${EX}x,"two\nlines, ""quoted"""\r\n1,\r\nhé,true\r\n`);
  const xsd = 'http://www.w3.org/2001/XMLSchema#';
  assert.equal(await write(ROWS, 'text/tab-separated-values', none), `?a\t?b\n${EX}x\t"two\\nlines, "quoted""\n"1"^^${xsd}integer\t\n"hé"@fr\t"true"^^${xsd}boolean\n`);
  const json = JSON.parse(await write(ROWS, 'application/sparql-results+json', none));
  assert.deepEqual(json.head, { vars: ['a', 'b'] });
  assert.deepEqual(json.results.bindings, [
    { a: { type: 'uri', value: `${EX}x` }, b: { type: 'literal', value: 'two\nlines, "quoted"' } },
    { a: { type: 'literal', value: '1', datatype: `${xsd}integer` } },
    { a: { type: 'literal', value: 'hé', 'xml:lang': 'fr' }, b: { type: 'literal', value: 'true', datatype: `${xsd}boolean` } },
  ]);
  const xml = await write(ROWS, 'application/sparql-results+xml', none);
  assert.match(xml, /<variable name="a"\/>\n\s*<variable name="b"\/>/);
  assert.match(xml, /<binding name="b">\s*<literal>two\nlines, &quot;quoted&quot;<\/literal>/);
});

test('what is written as XML can be read again', async () => {
  const sources = [n3Store(':a :p "< & > \\" \' \\u0085" . :b :p "x"@en . :c :p <<( :s :q 1 )>> .')];
  const query = 'SELECT * WHERE { ?s ?p ?o }';
  const url = 'https://ep.example/sparql';
  const { fetch } = web({ [url]: { type: 'application/sparql-results+xml', body: await write(query, 'application/sparql-results+xml', sources) } });
  const read = async (context) => (await (await engine.queryBindings(query, context)).toArray()).map(String).sort();
  assert.deepEqual(await read({ sources: [url], fetch }), await read({ sources }));
});

test('solutions in the formats of Comunica', async () => {
  const sources = [n3Store(':a :p 1 .')];
  const query = 'SELECT ?s ?o WHERE { ?s :p ?o }';
  assert.equal(await write(query, 'simple', sources), `?s: ${EX}a\n?o: 1\n\n`);
  assert.deepEqual(JSON.parse(await write(query, undefined, sources)), [{ s: `${EX}a`, o: '"1"^^http://www.w3.org/2001/XMLSchema#integer' }]);
  assert.deepEqual((await write(query, 'table', sources)).split('\n').map((line) => line.split(/ +/)[0]), ['s', '-'.repeat(101), `${EX}a`, '']);
  assert.match(await write(query, 'stats', sources), /^Result,Delay \(ms\),HTTP requests\nPLANNING,[\d.]+,\d+\n1,[\d.]+,\d+\nTOTAL,[\d.]+,\d+\n$/);
  assert.equal(await write('SELECT * WHERE { ?s :none ?o }', 'application/json', sources), '[\n]\n');
});

test('solutions as a tree', async () => {
  const sources = [n3Store(':a :name "A" ; :knows :b, :c . :b :name "B" . :c :name "C" . :d :name "D" .')];
  // Values of one field come together in a list, also those of different solutions.
  const query = 'SELECT ?name ?knows_name WHERE { ?s :name ?name ; :knows [ :name ?knows_name ] } ORDER BY ?knows_name';
  assert.deepEqual(JSON.parse(await write(query, 'tree', sources)), [{ name: ['A'], knows: [{ name: ['B', 'C'] }] }]);
  assert.deepEqual(JSON.parse(await write('SELECT ?constructor ?toString_valueOf WHERE { ?constructor :name "D" BIND(1.50 AS ?toString_valueOf) }', 'tree', sources)), [
    { constructor: [`${EX}d`], toString: [{ valueOf: [1.5] }] },
  ]);
});

test('ASK and updates have results too', async () => {
  const sources = [n3Store(':a :p 1 .')];
  assert.equal(await write('ASK { :a :p 1 }', undefined, sources), 'true\n');
  assert.deepEqual(JSON.parse(await write('ASK { :a :p 2 }', 'application/sparql-results+json', sources)), { head: {}, boolean: false });
  assert.match(await write('ASK { :a :p 1 }', 'application/sparql-results+xml', sources), /<boolean>true<\/boolean>/);
  assert.equal(await write('CLEAR ALL', undefined, sources), 'ok\n');
  assert.equal(sources[0].size, 0);
  await assert.rejects(write('ASK {}', 'text/csv', sources), /none of the configured actors were able to serialize for type boolean, media type text\/csv/);
});

/** Quads with everything that is hard to write. */
const HARD = [
  quad(namedNode(`${EX}a`), namedNode('http://www.w3.org/1999/02/22-rdf-syntax-ns#type'), namedNode(`${EX}C`)),
  quad(namedNode(`${EX}a`), namedNode(`${EX}p`), literal('a "b" \\ \n\r\t\u0001 é 😀')),
  quad(namedNode(`${EX}a`), namedNode(`${EX}p`), literal('x', 'en-GB')),
  quad(namedNode(`${EX}a`), namedNode(`${EX}q`), literal('1.0', namedNode('http://www.w3.org/2001/XMLSchema#decimal'))),
  quad(namedNode(`${EX}a`), namedNode(`${EX}q`), literal('one', namedNode('http://www.w3.org/2001/XMLSchema#integer'))),
  quad(blankNode('b0'), namedNode(`${EX}p`), blankNode('b1')),
  quad(namedNode(`${EX}a.b/c`), namedNode(`${EX}p`), blankNode('b1')),
];
const GRAPHS = [...HARD, quad(namedNode(`${EX}a`), namedNode(`${EX}p`), literal('in'), namedNode(`${EX}g`)), quad(blankNode('b0'), namedNode(`${EX}p`), literal('in'), blankNode('g'))];

for (const [mediaType, quads] of [
  ['text/turtle', HARD], ['application/n-triples', HARD], ['application/trig', GRAPHS], ['application/n-quads', GRAPHS], ['application/ld+json', GRAPHS],
]) {
  test(`quads written as ${mediaType} can be read again`, async () => {
    const all = 'SELECT * WHERE { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }';
    const rows = await (await engine.queryBindings(all, { sources: [new Store(quads)] })).toArray();
    const stream = rows.map((row) => quad(row.get('s'), row.get('p'), row.get('o'), row.get('g')));
    const result = { resultType: 'quads', execute: async () => streamOf(stream), metadata: async () => ({}) };
    for (const rdfSerializationPrefixes of [undefined, { ex: EX }]) {
      const { data } = await engine.resultToString(result, mediaType, { rdfSerializationPrefixes });
      const written = await text(data);
      const read = new Store(await (await engine.parseRdf([written], { contentType: mediaType, baseIRI: EX })).toArray());
      assert.equal(read.size, quads.length);
      assert.ok(await isomorphic(read, new Store(quads)), written);
    }
  });
}

/** Small graphs: compares them with the blank nodes named after what is said about them. */
async function isomorphic(one, other) {
  const canonical = async (store) => {
    const names = new Map();
    const name = (term) => (term.termType === 'BlankNode' ? names.get(term.value) ?? '_' : `${term.value}|${term.language ?? ''}|${term.datatype?.value ?? ''}`);
    const lines = () => store.getQuads(null, null, null, null).map(({ subject, predicate, object, graph }) => [subject, predicate, object, graph].map(name).join(' ')).sort();
    for (let round = 0; round < 3; round++) {
      const next = new Map();
      for (const item of store.getQuads(null, null, null, null)) {
        for (const position of ['subject', 'object', 'graph']) {
          const { termType, value } = item[position];
          if (termType === 'BlankNode') next.set(value, [...(next.get(value) ?? []), `${position} ${['subject', 'predicate', 'object', 'graph'].map((key) => (key === position ? '.' : name(item[key]))).join(' ')}`]);
        }
      }
      for (const [label, facts] of next) names.set(label, facts.sort().join(';'));
    }
    return lines();
  };
  return JSON.stringify(await canonical(one)) === JSON.stringify(await canonical(other));
}

test('Turtle and TriG are short where they can be', async () => {
  const sources = [n3Store(':a a :C ; :p 1.5 ; :own "1"^^:own ; :q-r :b.c . :b :p true .')];
  const written = await write('CONSTRUCT WHERE { ?s ?p ?o }', 'text/turtle', sources, { rdfSerializationPrefixes: { ex: EX } });
  const [prefixes, body] = written.split('\n\n');
  assert.equal(prefixes, '@prefix ex: <http://example.org/>.');
  assert.deepEqual(body.split(/[;.]\n/).map((part) => part.trim()).sort(), [
    '', 'ex:a a ex:C', 'ex:b ex:p true', 'ex:own "1"^^ex:own', 'ex:p 1.5', 'ex:q-r <http://example.org/b.c>',
  ]);
  const [type, text1, text2] = HARD;
  const quads = [type, text2, quad(type.subject, type.predicate, type.object, namedNode(`${EX}g`)), quad(text1.subject, text1.predicate, blankNode('b'), namedNode(`${EX}g`))];
  const { data } = await engine.resultToString({ resultType: 'quads', execute: async () => streamOf(quads) }, 'application/trig', { rdfSerializationPrefixes: { '': EX } });
  assert.equal(await text(data), '@prefix : <http://example.org/>.\n\n:a a :C;\n    :p "x"@en-gb.\n:g {\n:a a :C;\n    :p _:b\n}\n');
});

test('blank nodes with labels that no document can hold', async () => {
  const store = new Store([quad(blankNode('a b'), namedNode(`${EX}p`), blankNode('-x:y')), quad(blankNode('a-b'), namedNode(`${EX}p`), blankNode('-x:y'))]);
  const written = await write('CONSTRUCT WHERE { ?s ?p ?o }', 'text/turtle', [store]);
  const read = new Parser({ format: 'Turtle' }).parse(written);
  assert.equal(new Set(read.map(({ subject }) => subject.value)).size, 2);
  assert.equal(new Set(read.map(({ object }) => object.value)).size, 1);
});

test('a triple inside a triple', async () => {
  const sources = [n3Store(':a :says <<( :b :p "x"@en )>> .')];
  const written = await write('CONSTRUCT WHERE { ?s ?p ?o }', 'text/turtle', sources);
  assert.deepEqual(showQuads(await (await engine.parseRdf([written], { contentType: 'text/turtle' })).toArray()), [':a :says <<:b :p "x"@en>>']);
  await assert.rejects(write('CONSTRUCT WHERE { ?s ?p ?o }', 'application/ld+json', sources), /JSON-LD can not hold triple terms/);
  await assert.rejects(write('CONSTRUCT WHERE { ?s ?p ?o }', 'text/unknown', sources), /can handle media type text\/unknown/);
});

test('the formats have a priority and an address', async () => {
  const types = await engine.getResultMediaTypes();
  assert.equal(types['application/sparql-results+json'], 0.8);
  assert.equal(types['application/n-quads'], 1);
  assert.ok(!('text/shaclc' in types), 'its package is not installed');
  assert.deepEqual(Object.keys(await engine.getResultMediaTypeFormats()), Object.keys(types));
});

test('the number of requests is part of the results', async () => {
  const url = 'https://ep.example/sparql';
  const own = new QueryEngine();
  const { fetch } = web({ [url]: endpoint(await SparqStore.fromString(`<${EX}a> <${EX}p> 1 .`, 'turtle')) });
  const { data } = await own.resultToString(await own.query('SELECT * WHERE { ?s ?p ?o }', { sources: [url], fetch }), 'application/sparql-results+json');
  assert.deepEqual(JSON.parse(await text(data)).metadata, { httpRequests: 1 });
});

test('explain shows the query, its algebra and its plan', async () => {
  const context = { sources: [n3Store(':a :p 1 .')] };
  const query = `${PROLOGUE}SELECT * WHERE { ?s :p ?o }`;
  const { type, data: parsed } = await engine.explain(query, context, 'parsed');
  assert.deepEqual([type, parsed.type], ['parsed', 'project']);
  assert.match((await engine.explain(query, context, 'query')).data, /^SELECT \?o \?s WHERE \{/);
  assert.match(JSON.stringify((await engine.explain(query, context, 'physical')).data), /p/);
});
