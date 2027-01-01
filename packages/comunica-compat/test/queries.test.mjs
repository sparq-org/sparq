import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Dataset } from '@sparq-org/sparq';
import { DataFactory } from 'n3';
import { BindingsFactory, QueryEngine, QueryEngineFactory } from '@sparq-org/comunica-compat';
import { endpoint, EX, n3Store, PROLOGUE, queryOf, select, show, showQuads, sparqStore, web } from './support.mjs';

const engine = new QueryEngine();
const { literal, namedNode, variable, quad } = DataFactory;
const PEOPLE = ':ann :knows :bob ; :age 30 . :bob :knows :cleo ; :age 25 . :g { :cleo :knows :ann }';

test('each kind of query gives its own kind of result', async () => {
  for (const source of [n3Store(PEOPLE), await sparqStore(PEOPLE)]) {
    const context = { sources: [source] };
    assert.deepEqual(await select(engine, 'SELECT ?s ?o WHERE { ?s :knows ?o }', context), ['s=:ann o=:bob', 's=:bob o=:cleo']);
    assert.equal(await engine.queryBoolean(`${PROLOGUE} ASK { :ann :age 30 }`, context), true);
    assert.equal(await engine.queryBoolean(`${PROLOGUE} ASK { :ann :age 31 }`, context), false);
    const quads = await engine.queryQuads(`${PROLOGUE} CONSTRUCT { ?o :knownBy ?s } WHERE { ?s :knows ?o }`, context);
    assert.deepEqual(showQuads(await quads.toArray()), [':bob :knownBy :ann', ':cleo :knownBy :bob']);
  }
});

test('a method refuses a query of another kind', async () => {
  const context = { sources: [n3Store()] };
  await assert.rejects(engine.queryBindings('ASK { ?s ?p ?o }', context), /'bindings' was expected, while 'boolean' was found/);
  await assert.rejects(engine.queryBoolean('SELECT * { ?s ?p ?o }', context), /'boolean' was expected, while 'bindings' was found/);
  await assert.rejects(engine.queryVoid('SELECT * { ?s ?p ?o }', context), /'void' was expected/);
  await assert.rejects(engine.queryBindings('SELECT * { ?s ?p }', context), /Parse error/);
});

test('query() tells the kind of the result, and its variables and size', async () => {
  const result = await engine.query(`${PROLOGUE} SELECT ?s ?age WHERE { ?s :age ?age }`, { sources: [n3Store(PEOPLE)] });
  assert.equal(result.resultType, 'bindings');
  const { variables, cardinality } = await result.metadata();
  assert.deepEqual(variables.map(({ value }) => value), ['s', 'age']);
  assert.deepEqual(cardinality, { type: 'exact', value: 2 });
  assert.equal((await (await result.execute()).toArray()).length, 2);
});

test('solutions are immutable maps from variables to terms', async () => {
  const [row] = await (await engine.queryBindings(`${PROLOGUE} SELECT ?s ?age WHERE { ?s :age ?age } ORDER BY ?age`, { sources: [n3Store(PEOPLE)] })).toArray();
  assert.equal(row.get('s').value, `${EX}bob`);
  assert.equal(row.get(variable('age')).value, '25');
  assert.equal(row.has('other'), false);
  assert.deepEqual([...row.keys()].map(({ value }) => value), ['s', 'age']);
  const changed = row.set('s', namedNode('urn:x')).delete('age');
  assert.equal(changed.size, 1);
  assert.equal(row.size, 2);

  const factory = new BindingsFactory(DataFactory);
  const same = factory.fromRecord({ age: literal('25', namedNode('http://www.w3.org/2001/XMLSchema#integer')), s: namedNode(`${EX}bob`) });
  assert.ok(row.equals(same));
  assert.equal(row.merge(factory.fromRecord({ s: namedNode('urn:other') })), undefined);
  assert.equal(row.merge(factory.fromRecord({ t: namedNode('urn:other') })).size, 3);
  assert.ok(!row.equals(same.set('s', namedNode('urn:other'))));
  assert.ok(!row.equals(same.delete('s').set('t', row.get('s'))));
  assert.ok(!row.equals(undefined));
  const merged = row.mergeWith((own, other) => literal(`${own.value} ${other.value}`), factory.fromRecord({ s: namedNode('urn:x'), age: row.get('age') }));
  assert.deepEqual([...merged].map(([, term]) => term.value), [`${EX}bob urn:x`, '25']);
  assert.deepEqual([...row.filter((_, { value }) => value === 's')].length, 1);
  assert.equal(row.map((term) => literal(term.value)).get('s').termType, 'Literal');
});

test('a result can be read with events, and given up before its end', async () => {
  const context = { sources: [n3Store(PEOPLE)] };
  const seen = [];
  await new Promise((resolve, reject) => {
    void engine.queryBindings('SELECT * WHERE { ?s ?p ?o }', context).then((stream) => {
      stream.on('data', (row) => seen.push(row)).on('end', resolve).on('error', reject);
    });
  });
  assert.equal(seen.length, 4);
  const stream = await engine.queryBindings('SELECT * WHERE { ?s ?p ?o }', context);
  const closed = new Promise((resolve) => {
    stream.on('end', resolve).on('close', resolve);
    stream.once('data', () => stream.destroy());
    setTimeout(resolve, 200);
  });
  await closed;
  assert.equal(stream.done, true);
});

test('blank nodes of results keep their label, and can be used in the next query', async () => {
  const data = ':a :p _:x . _:x :q 1 . :b :p _:y . _:y :q 2 .';
  const url = 'https://ep.example/sparql';
  const { fetch } = web({ [url]: endpoint(await sparqStore(data)) });
  for (const source of [n3Store(data), url]) {
    const context = { sources: [source], fetch };
    const [row] = await (await engine.queryBindings(`${PROLOGUE} SELECT ?node WHERE { :a :p ?node }`, context)).toArray();
    const node = row.get('node');
    assert.equal(node.value, 'bc_0_x');
    assert.equal(node.skolemized.value, 'urn:comunica_skolem:source_0:x');
    assert.deepEqual(await select(engine, `SELECT ?value WHERE { <${node.skolemized.value}> :q ?value }`, context), ['value="1"']);
    assert.deepEqual(await select(engine, 'SELECT ?value WHERE { ?node :q ?value }', { ...context, initialBindings: row }), ['value="1"']);
    // The label is the same if the source is one of several, or if the result is made of quads.
    assert.deepEqual(await select(engine, 'SELECT ?node WHERE { :a :p ?node }', { ...context, sources: [source, n3Store()] }), ['node=_:bc_0_x']);
    const quads = await (await engine.queryQuads(`${PROLOGUE} CONSTRUCT WHERE { :a :p ?node }`, context)).toArray();
    assert.deepEqual(quads.map(({ object }) => object.value), ['bc_0_x']);
  }
});

test('a result with blank nodes is not sent to an endpoint', async () => {
  const [url, service] = ['https://ep.example/sparql', 'https://other.example/sparql'];
  const { fetch, requests } = web({ [url]: endpoint(await sparqStore(':a :p 1 .')), [service]: endpoint(await sparqStore('_:x :q 1 ; :r 2 .')) });
  const extensionFunctions = { [`${EX}same`]: ([term]) => term };
  const query = `SELECT ?s ?r WHERE { ?s :p ?o SERVICE <${service}> { ?x :q ?o } FILTER(:same(?s) = :a) SERVICE <${service}> { ?x :r ?r } }`;
  assert.deepEqual(await select(engine, query, { sources: [url], fetch, extensionFunctions }), ['s=:a r="2"']);
  assert.ok(requests.every((request) => !queryOf(request).includes('_:')));
});

test('initial bindings give variables a value before the query runs', async () => {
  const initialBindings = new BindingsFactory(DataFactory).fromRecord({ who: namedNode(`${EX}ann`) });
  const context = { sources: [n3Store(PEOPLE)], initialBindings };
  assert.deepEqual(await select(engine, 'SELECT ?who ?age WHERE { ?who :age ?age }', context), ['who=:ann age="30"']);
  await assert.rejects(engine.queryBindings('SELECT * WHERE { BIND(1 AS ?who) }', context), /Tried to bind variable \?who/);
});

test('a query can be given as algebra, and its algebra and text can be read', async () => {
  const context = { sources: [n3Store(PEOPLE)] };
  const { data } = await engine.explain(`${PROLOGUE} SELECT ?s WHERE { ?s :age 25 }`, context, 'parsed');
  assert.equal(data.type, 'project');
  assert.deepEqual(await (await engine.queryBindings(data, context)).map((row) => show(row.get('s'))).toArray(), [':bob']);
  const { data: written } = await engine.explain(data, context, 'query');
  assert.match(written, /^SELECT \?s WHERE \{/);

  // An operation that Comunica has beside those of SPARQL.
  const nodes = { type: 'nodes', variable: variable('n'), graph: DataFactory.defaultGraph() };
  const query = { type: 'project', input: nodes, variables: [variable('n')] };
  assert.deepEqual((await (await engine.queryBindings(query, context)).map((row) => show(row.get('n'))).toArray()).sort(), ['"25"', '"30"', ':ann', ':bob', ':cleo']);
});

test('the default graph is that of the source, or the union of all graphs', async () => {
  const sources = [n3Store(PEOPLE)];
  const query = 'SELECT ?s WHERE { ?s :knows ?o }';
  assert.deepEqual(await select(engine, query, { sources }), ['s=:ann', 's=:bob']);
  assert.deepEqual(await select(engine, query, { sources, unionDefaultGraph: true }), ['s=:ann', 's=:bob', 's=:cleo']);
  assert.deepEqual(await select(engine, 'SELECT ?s FROM :g WHERE { ?s :knows ?o }', { sources }), ['s=:cleo']);
  assert.deepEqual(await select(engine, 'SELECT ?s FROM NAMED :g WHERE { ?s :knows ?o }', { sources }), []);
  assert.deepEqual(await select(engine, 'SELECT * WHERE { GRAPH ?g { ?s :knows ?o } }', { sources }), ['g=:g o=:ann s=:cleo']);
});

test('a subquery next to a named graph reads the default graph', async () => {
  // The library that writes the query would put it in the GRAPH of its neighbour.
  const trig = ':a :p 1 . :g { :a :q 2 . :a :p 3 }';
  for (const source of [n3Store(trig), await sparqStore(trig)]) {
    assert.deepEqual(
      await select(engine, 'SELECT ?p ?q WHERE { GRAPH :g { ?s :q ?q } { SELECT ?s ?p WHERE { ?s :p ?p } } }', { sources: [source] }),
      ['p="1" q="2"'],
    );
  }
});

test('a MINUS or OPTIONAL at the start of a group does not end up inside its own GRAPH', async () => {
  const trig = ':a :p 1 . :g { :a :q 2 . } :h { :b :q 3 }';
  for (const source of [n3Store(trig), await sparqStore(trig)]) {
    const run = (query) => select(engine, query, { sources: [source] });
    assert.deepEqual(await run('SELECT ?s ?o WHERE { MINUS { GRAPH ?g { ?x :none ?y } } ?s :p ?o }'), ['s=:a o="1"']);
    assert.deepEqual(await run('SELECT ?g WHERE { OPTIONAL { GRAPH ?g { ?x :none ?y } } }'), ['']);
    assert.deepEqual(await run('SELECT ?g WHERE { OPTIONAL { GRAPH ?g { ?x :q 2 } } }'), ['g=:g']);
    assert.deepEqual(await run('SELECT ?g ?v WHERE { VALUES ?v { 1 } OPTIONAL { GRAPH ?g { ?x :q ?v } } }'), ['v="1"']);
    assert.deepEqual(await run('SELECT ?g ?v WHERE { { BIND(1 AS ?v) } UNION { GRAPH ?g { ?x :q 3 } } }'), ['g=:h', 'v="1"']);
    assert.deepEqual(await run('SELECT (EXISTS { GRAPH :none { ?x :q ?y } } AS ?found) WHERE {}'), ['found="false"']);
    // Inside of one GRAPH, the graph is no shared variable for MINUS.
    assert.deepEqual(await run('SELECT ?s WHERE { GRAPH ?g { ?s :q ?o MINUS { ?x :q ?y } } }'), ['s=:a', 's=:b']);
  }
});

test('IRIs that IRI() makes are resolved against the base IRI', async () => {
  const context = { sources: [n3Store()], baseIRI: 'http://base.example/dir/' };
  assert.deepEqual(await select(engine, 'SELECT ?x WHERE { BIND(IRI("page") AS ?x) }', context), ['x=<http://base.example/dir/page>']);
  assert.deepEqual(await select(engine, 'BASE <http://other.example/> SELECT ?x WHERE { BIND(IRI("page") AS ?x) }', context), ['x=<http://other.example/page>']);
});

test('all parts of a query agree on the time', async () => {
  const context = { sources: [n3Store()], queryTimestamp: new Date('2024-02-29T12:00:00.000Z') };
  assert.deepEqual(await select(engine, 'SELECT ?t WHERE { BIND(NOW() AS ?t) }', context), ['t="2024-02-29T12:00:00.000Z"']);
});

test('the context can be an ActionContext of Comunica with its long names', async () => {
  const entries = { '@comunica/actor-init-query:querySourcesUnidentified': [n3Store(PEOPLE)], '@comunica/bus-query-operation:unionDefaultGraph': true };
  assert.equal((await select(engine, 'SELECT ?s WHERE { ?s :knows ?o }', { toJS: () => entries })).length, 3);
});

test('a dataset or a bare RDF/JS source is enough', async () => {
  const quads = [quad(namedNode(`${EX}a`), namedNode(`${EX}p`), literal('1')), quad(namedNode(`${EX}b`), namedNode(`${EX}p`), literal('2'))];
  const store = n3Store(':a :p "1" . :b :p "2" .');
  const onlyMatch = { match: (...terms) => store.match(...terms) };
  const dataset = await Dataset.fromQuads(quads);
  for (const source of [onlyMatch, dataset, dataset.store.asSource(), { type: 'rdfjs', value: store }]) {
    assert.deepEqual(await select(engine, 'SELECT ?s WHERE { ?s :p "2" }', { sources: [source] }), ['s=:b']);
  }
});

test('DISTINCT over one pattern is read from an index of the store', async () => {
  const store = n3Store(PEOPLE);
  const asked = [];
  const source = {
    match: () => assert.fail('No quads should be read'),
    * matchDistinctTerms(terms, pattern) {
      asked.push([terms, pattern.map((term) => term && show(term))]);
      yield* new Map(store.getQuads(null, null, null, null).map((found) => [found.predicate.value, [found.predicate]])).values();
    },
  };
  assert.deepEqual(await select(engine, 'SELECT DISTINCT ?p WHERE { ?s ?p ?o }', { sources: [source] }), ['p=:age', 'p=:knows']);
  assert.deepEqual(asked, [[['predicate'], [undefined, undefined, undefined, '']]]);
});

test('an error of a source reaches the reader', async () => {
  const source = {
    match() {
      throw new Error('disk on fire');
    },
  };
  await assert.rejects(select(engine, 'SELECT * WHERE { ?s ?p ?o }', { sources: [source] }), /disk on fire/);
});

test('without sources a query can compute but not match', async () => {
  assert.deepEqual(await select(engine, 'SELECT ?x WHERE { BIND(1 + 1 AS ?x) }', {}), ['x="2"']);
  await assert.rejects(select(engine, 'SELECT * WHERE { ?s ?p ?o }', {}), /none of the configured actors/);
});

test('the factory gives an engine, and warming up counts its queries', async () => {
  const made = await new QueryEngineFactory().create();
  assert.ok(made instanceof QueryEngine);
  assert.deepEqual(await made.warmup({ sources: [n3Store(PEOPLE)] }, { executions: 5 }), { executions: 5 });
  await assert.rejects(made.warmup({ sources: [n3Store(PEOPLE)] }, {}), /Warming up requires/);
});

test('CONSTRUCT leaves out what is not a quad', async () => {
  const sources = [n3Store(':a :p "text", :b, _:c . :g { :a :p :d }')];
  const quads = async (query, context = {}) => showQuads(await (await engine.queryQuads(PROLOGUE + query, { sources, ...context })).toArray());
  assert.deepEqual(await quads('CONSTRUCT { ?o :of ?s } WHERE { ?s :p ?o FILTER(!isBlank(?o)) }'), [':b :of :a']);
  assert.deepEqual(await quads('CONSTRUCT { ?s ?o :x } WHERE { ?s :p ?o }'), [':a :b :x']);
  assert.deepEqual(await quads('CONSTRUCT { ?s :q ?none . ?s :r :x } WHERE { ?s :p :b OPTIONAL { ?s :none ?none } }'), [':a :r :x']);
  assert.deepEqual(await quads('CONSTRUCT { ?s :q <<( ?s :q ?none )>> , <<( ?s :q ?o )>> } WHERE { ?s :p ?o FILTER(?o = :b) OPTIONAL { ?s :none ?none } }'), [':a :q <<:a :q :b>>']);
  assert.equal((await quads('CONSTRUCT { ?s :q :x } WHERE { ?s :p ?o }')).length, 3);
  assert.equal((await quads('CONSTRUCT { ?s :q :x } WHERE { ?s :p ?o }', { distinctConstruct: true })).length, 1);
});

test('a text without a query has one empty solution', async () => {
  for (const text of ['', 'PREFIX : <http://example.org/>', '# nothing']) assert.deepEqual(await select(engine, text, { sources: [n3Store(PEOPLE)] }), ['']);
});

test('a store in memory is not read more often than needed', async () => {
  const store = n3Store(Array.from({ length: 200 }, (_, i) => `:n${i} :next :n${i + 1} ; :label "${i}" .`).join('\n'));
  let read = 0;
  let counted = 0;
  /** Notes what is read and counted. */
  const spy = {
    *[Symbol.iterator]() { yield* store; },
    countQuads: (...pattern) => { counted++; return store.countQuads(...pattern); },
    match: (...pattern) => (function* match() { for (const found of store.match(...pattern)) { read++; yield found; } })(),
  };
  const run = async (query) => {
    read = counted = 0;
    return (await (await engine.queryBindings(`PREFIX : <${EX}> ${query}`, { sources: [spy] })).toArray()).length;
  };
  assert.equal(await run('SELECT * WHERE { ?s ?p ?o } LIMIT 7'), 7);
  assert.equal(read, 7);
  assert.equal(await run('SELECT ?x WHERE { :n0 :next+ ?x }'), 200);
  assert.deepEqual([read, counted], [200, 1]);
  assert.equal(await run('SELECT * WHERE { ?a :label ?x . ?a :next ?b . ?b :label ?y }'), 199);
  assert.equal(read, 400);
  assert.equal(await run('SELECT * WHERE { :n5 :next ?b . ?b :label ?y }'), 1);
  assert.equal(read, 2);
  // A filter for one term is as good as the term in the pattern.
  assert.equal(await run('SELECT * WHERE { ?a :next ?b FILTER(?a = :n5) }'), 1);
  assert.equal(read, 1);
  // Nothing can join with an empty pattern.
  assert.equal(await run('SELECT * WHERE { ?a :next :n0 . ?b :label ?y }'), 0);
  assert.equal(read, 0);
});

test('a LIMIT counts different quads, from however many graphs and sources', async () => {
  const query = 'SELECT * WHERE { ?s :p ?o } LIMIT 2';
  const twice = n3Store(':a :p 1 . :g { :a :p 1 } :h { :a :p 1 . :b :p 2 }');
  assert.equal((await select(engine, query, { sources: [twice], unionDefaultGraph: true })).length, 2);
  assert.equal((await select(engine, `SELECT * FROM :g FROM :h WHERE { ?s :p ?o } LIMIT 2`, { sources: [twice] })).length, 2);
  assert.equal((await select(engine, 'SELECT * WHERE { GRAPH ?g { ?s :p ?o } } LIMIT 2', { sources: [twice] })).length, 2);
  assert.equal((await select(engine, query, { sources: [n3Store(':a :p 1 .'), n3Store(':a :p 1 . :b :p 2 .')] })).length, 2);

  // The second source isn't even asked, and an endless one is left.
  let given = 0;
  const { Readable } = await import('node:stream');
  const endless = { match: () => Readable.from((function* match() { for (;;) yield quad(namedNode(`${EX}s${given++}`), namedNode(`${EX}p`), literal('')); })()) };
  const untouched = { match() { throw new Error('Not needed'); } };
  assert.equal((await select(engine, query, { sources: [endless, untouched] })).length, 2);
  const before = given;
  assert.ok(before < 10_000);
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(given, before);
});

test('a path of length zero joins each node of the data with itself', async () => {
  const context = { sources: [n3Store(':x :other :y . :y :p :z .')] };
  assert.deepEqual(await select(engine, 'SELECT * WHERE { VALUES ?a { :x :y :nowhere } ?a :p* ?b }', context), ['a=:x b=:x', 'a=:y b=:y', 'a=:y b=:z']);
  assert.deepEqual(await select(engine, 'SELECT * WHERE { VALUES ?b { :x :z :nowhere } ?a :p? ?b }', context), ['a=:x b=:x', 'a=:y b=:z', 'a=:z b=:z']);
  assert.deepEqual(await select(engine, 'SELECT * WHERE { :nowhere :p* ?b }', context), ['b=:nowhere']);
});

test('a path finds its nodes also where another pattern has loaded the edges', async () => {
  const context = { sources: [n3Store(':a :p :b . :b :p :c . :b :name "b" . :c :name "c" . :d :name "d" .')] };
  assert.deepEqual(await select(engine, 'SELECT ?y ?n WHERE { ?s :p ?o . :a :p+ ?y . ?y :name ?n FILTER(?s = :a || ?s = :c) }', context), ['y=:b n="b"', 'y=:c n="c"']);
});

test('DISTINCT over one pattern keeps to the graphs of the query', async () => {
  const store = n3Store(':a :p 1 . :g { :b :p 2 } :h { :c :q 3 }');
  store.matchDistinctTerms = (positions, pattern) => new Map(store.getQuads(...pattern.map((slot) => slot ?? null)).map((found) => positions.map((name) => found[name]))
    .map((terms) => [terms.map((term) => term.value).join(' '), terms])).values();
  assert.deepEqual(await select(engine, 'SELECT DISTINCT ?p FROM :g WHERE { ?s ?p ?o }', { sources: [store] }), ['p=:p']);
  assert.deepEqual(await select(engine, 'SELECT DISTINCT ?g FROM NAMED :h WHERE { GRAPH ?g { ?s ?p ?o } }', { sources: [store] }), ['g=:h']);
});

test('one store of the engine runs the query itself', async () => {
  const store = await sparqStore('_:a :p 1 . _:b :p 2 .');
  const asked = [];
  const { queryJsonChunks } = store;
  store.queryJsonChunks = function spy(query, ...rest) { asked.push(query); return queryJsonChunks.call(this, query, ...rest); };
  const rows = await (await engine.queryBindings(`${PROLOGUE} SELECT ?s (BNODE() AS ?new) WHERE { ?s :p ?o FILTER(?o > 1) }`, { sources: [store] })).toArray();
  assert.equal(rows.length, 1);
  assert.equal(asked.length, 1);
  assert.match(asked[0], /FILTER/);
  // A node of the store can be looked up later, one that the query made can't.
  assert.ok(rows[0].get('s').skolemized);
  assert.equal(rows[0].get('new').skolemized, undefined);
});

test('queryOrExplain() does what the context says', async () => {
  const sources = [n3Store(PEOPLE)];
  for (const type of ['parsed', 'logical', 'query', 'physical']) {
    const result = await engine.queryOrExplain('SELECT * WHERE { ?s ?p ?o }', { sources, explain: type });
    assert.deepEqual([result.explain, result.type], [true, type]);
  }
  assert.equal((await engine.queryOrExplain('SELECT * WHERE { ?s ?p ?o }', { sources })).resultType, 'bindings');
  await assert.rejects(engine.query('SELECT * WHERE { ?s ?p ?o }', { sources, explain: 'parsed' }), /Tried to explain/);
});
