import assert from 'node:assert/strict';
import { test } from 'node:test';
import { BindingsFactory, QueryEngine } from '@sparq-org/comunica-compat';
import { DataFactory } from 'n3';
import { endpoint, EX, n3Store, queryOf, select, sparqStore, web } from './support.mjs';

const engine = new QueryEngine();
const { literal, namedNode } = DataFactory;
const EP = 'https://ep.example/sparql';

test('a JavaScript function can be used wherever an expression can stand', async () => {
  const calls = [];
  const context = {
    sources: [n3Store(':a :p "x" . :b :p "yy" . :c :p "yy" .')],
    extensionFunctions: {
      [`${EX}length`]([term]) {
        calls.push(term.value);
        return literal(term.value.length);
      },
      [`${EX}later`]: async ([term]) => literal(`${term.value}!`, 'en'),
      [`${EX}fails`]() {
        throw new Error('No');
      },
    },
  };
  assert.deepEqual(await select(engine, 'SELECT ?s WHERE { ?s :p ?o FILTER(:length(?o) = 1) }', context), ['s=:a']);
  assert.deepEqual(await select(engine, 'SELECT ?n (COUNT(*) AS ?c) WHERE { ?s :p ?o } GROUP BY (:length(?o) AS ?n)', context), ['n="1" c="1"', 'n="2" c="2"']);
  calls.length = 0;
  assert.deepEqual(await select(engine, 'SELECT (:later(?o) AS ?x) WHERE { ?s :p ?o } ORDER BY DESC(:length(?o)) LIMIT 2', context), ['x="yy!"@en', 'x="yy!"@en']);
  assert.deepEqual(calls.sort(), ['x', 'yy'], 'the same arguments are only computed once');
  assert.deepEqual(await select(engine, 'SELECT ?s ?x WHERE { ?s :p "x" BIND(COALESCE(:fails(?s), "none") AS ?x) }', context), ['s=:a x="none"']);
  await assert.rejects(select(engine, 'SELECT (:unknown(1) AS ?x) {}', context), /no configured actor was able to evaluate function http:\/\/example\.org\/unknown/);
});

test('a function inside EXISTS sees the values from outside', async () => {
  const context = {
    sources: [n3Store(':a :p 1 . :b :p 2 . :x :q 2 .')],
    extensionFunctions: { [`${EX}same`]: ([one, other]) => literal(String(one !== undefined && other !== undefined && one.equals(other)), namedNode('http://www.w3.org/2001/XMLSchema#boolean')) },
  };
  assert.deepEqual(await select(engine, 'SELECT ?s WHERE { ?s :p ?o FILTER EXISTS { ?x :q ?z FILTER(:same(?z, ?o)) } }', context), ['s=:b']);
  assert.deepEqual(await select(engine, 'SELECT ?s WHERE { ?s :p ?o FILTER NOT EXISTS { ?x :q ?z FILTER(:same(?z, ?o)) } }', context), ['s=:a']);
});

test('functions can come from a function that looks them up', async () => {
  const asked = [];
  const context = {
    sources: [n3Store(':a :p 1 .')],
    extensionFunctionCreator(name) {
      asked.push(name.value);
      return name.value === `${EX}double` ? ([term]) => literal(term.value * 2) : undefined;
    },
  };
  assert.deepEqual(await select(engine, 'SELECT (:double(?o) AS ?x) WHERE { ?s :p ?o }', context), ['x="2"']);
  assert.deepEqual(asked, [`${EX}double`]);
  await assert.rejects(select(engine, 'SELECT * {}', { ...context, extensionFunctions: {} }), /simultaneous usage/);
});

test('an endpoint is not asked to run a JavaScript function', async () => {
  const { fetch, requests } = web({ [EP]: endpoint(await sparqStore(':a :p 1 . :b :p 2 .')) });
  const context = { sources: [EP], fetch, extensionFunctions: { [`${EX}double`]: ([term]) => literal(term.value * 2) } };
  assert.deepEqual(await select(engine, 'SELECT ?s (:double(?o) AS ?x) WHERE { ?s :p ?o }', context), ['s=:a x="2"', 's=:b x="4"']);
  assert.ok(requests.every((request) => !queryOf(request).includes('double')));
});

test('an aggregate can be written in JavaScript', async () => {
  const context = {
    sources: [n3Store(':a :p 3, 5 . :b :p 7 .')],
    extensionAggregators: {
      [`${EX}product`]() {
        let product = 1;
        return { put([term]) { product *= term.value; }, result: () => literal(product) };
      },
    },
  };
  assert.deepEqual(await select(engine, 'SELECT ?s (:product(?o) AS ?x) WHERE { ?s :p ?o } GROUP BY ?s', context), ['s=:a x="15"', 's=:b x="7"']);
  assert.deepEqual(await select(engine, 'SELECT (:product(?o) AS ?x) (COUNT(*) AS ?n) WHERE { ?s :p ?o } HAVING(:product(?o) > 100)', context), ['x="105" n="3"']);
});

test('SERVICE asks another endpoint, for only what can match', async () => {
  const { fetch, requests } = web({ [EP]: endpoint(await sparqStore(':x :q 1 . :y :q 2 . :z :q 3 .')) });
  const context = { sources: [n3Store(':a :p :x .')], fetch };
  assert.deepEqual(await select(engine, `SELECT * WHERE { ?s :p ?m SERVICE <${EP}> { ?m :q ?o } }`, context), ['m=:x o="1" s=:a']);
  assert.match(queryOf(requests[0]), /VALUES[^{]*\{[^}]*http:\/\/example\.org\/x/);
  const gone = { sources: context.sources, fetch, httpRetryCount: 0 };
  const query = (silent) => `SELECT * WHERE { ?s :p ?m SERVICE ${silent} <https://gone.example/sparql> { ?m :q ?o } }`;
  await assert.rejects(select(engine, query(''), gone), /404/);
  assert.deepEqual(await select(engine, query('SILENT'), gone), ['m=:x s=:a']);
  const initialBindings = new BindingsFactory(DataFactory).fromRecord({ s: namedNode(`${EX}a`) });
  await assert.rejects(select(engine, query(''), { ...gone, initialBindings }), /404/);
  assert.deepEqual(await select(engine, query('SILENT'), { ...gone, initialBindings }), ['m=:x s=:a']);
});

test('a JavaScript function can stand in for a service', async () => {
  const seen = [];
  const execute = async (operation, bindings) => {
    seen.push([operation.name.value, operation.type]);
    return (await engine.queryBindings('SELECT ?m ?o WHERE { ?m <http://example.org/q> ?o }', { sources: [n3Store(':x :q 1 . :y :q 2 .')], initialBindings: bindings }));
  };
  const context = { sources: [n3Store(':a :p :x .')], serviceExecutors: { [`${EX}service`]: { execute } } };
  assert.deepEqual(await select(engine, 'SELECT * WHERE { ?s :p ?m SERVICE :service { ?m :q ?o } }', context), ['m=:x o="1" s=:a']);
  assert.deepEqual(seen[0], [`${EX}service`, 'service']);
  assert.deepEqual(await select(engine, 'SELECT ?m ?o WHERE { { ?s :p ?m } UNION { SERVICE :service { ?m :q ?o } } }', context), ['m=:x', 'm=:x o="1"', 'm=:y o="2"']);
});

test('the data can name the service, if the context allows it', async () => {
  const [one, two] = ['https://one.example/sparql', 'https://two.example/sparql'];
  const { fetch } = web({ [one]: endpoint(await sparqStore(':x :q 1 .')), [two]: endpoint(await sparqStore(':x :q 2 .')) });
  const context = { sources: [n3Store(`:a :at <${one}> . :b :at <${two}> . :c :at "no address" .`)], fetch };
  const query = 'SELECT ?s ?o WHERE { ?s :at ?service SERVICE ?service { :x :q ?o } }';
  await assert.rejects(select(engine, query, context), /SERVICE clauses with a variable target are not allowed by default/);
  assert.deepEqual(await select(engine, query, { ...context, serviceAllowVariableTargets: true }), ['s=:a o="1"', 's=:b o="2"']);
  // It doesn't matter whether the name stands before the SERVICE. Another service can know it, too.
  const [index, names] = ['https://index.example/sparql', await sparqStore(`:b :at <${two}> .`)];
  const later = `SELECT ?s ?o WHERE { SERVICE ?service { :x :q ?o } SERVICE <${index}> { ?s :at ?service } }`;
  const known = web({ [one]: endpoint(await sparqStore(':x :q 1 .')), [two]: endpoint(await sparqStore(':x :q 2 .')), [index]: endpoint(names) });
  assert.deepEqual(await select(engine, later, { ...context, fetch: known.fetch, serviceAllowVariableTargets: true }), ['s=:b o="2"']);
  await assert.rejects(select(engine, 'SELECT * WHERE { SERVICE ?service { :x :q ?o } }', { ...context, serviceAllowVariableTargets: true }), /unbound variable \?service/);
  // A function can stand in for a service that a variable names.
  const execute = async ({ name }) => (await engine.queryBindings(`SELECT ("${name.value}" AS ?o) {}`, { sources: [n3Store()] }));
  const own = { ...context, serviceAllowVariableTargets: true, serviceExecutorCreator: ({ value }) => (value === two ? { execute } : undefined) };
  assert.deepEqual(await select(engine, query, own), ['s=:a o="1"', `s=:b o="${two}"`]);
});

test('a single endpoint does not get a SERVICE that is a JavaScript function', async () => {
  const { fetch, requests } = web({ [EP]: endpoint(await sparqStore(':a :p :x .')) });
  const execute = async () => (await engine.queryBindings(`SELECT ?m (1 AS ?o) { VALUES ?m { <${EX}x> <${EX}y> } }`, { sources: [n3Store()] }));
  const context = { sources: [EP], fetch, serviceExecutors: { [`${EX}service`]: { execute } } };
  assert.deepEqual(await select(engine, 'SELECT ?s ?o WHERE { ?s :p ?m SERVICE :service { ?m :q ?o } }', context), ['s=:a o="1"']);
  assert.ok(requests.every((request) => !queryOf(request).includes('SERVICE')));
});
