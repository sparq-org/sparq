/**
 * Compares random queries over several sources of different kinds with the same query over one store
 * of the engine that holds everything. A failure shows the seed: `SEED=12 COUNT=1 node --test
 * test/random.test.mjs` runs that one again, and a higher COUNT looks further than the build does.
 */
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { QueryEngine } from '@sparq-org/comunica-compat';
import { SparqStore } from '@sparq-org/sparq';
import { Parser, Store } from 'n3';
import { EX, queryOf, text as textOf, web } from './support.mjs';

const FIRST = Number(process.env.SEED ?? 1);
const COUNT = Number(process.env.COUNT ?? 300);
const SERVICE = 'https://ep.example/service/sparql';
const INTEGER = '"^^<http://www.w3.org/2001/XMLSchema#integer>';
const NODES = ['a', 'b', 'c', 'd', 'e'].map((name) => `<${EX}${name}>`);
const PREDICATES = ['p', 'q', 'r'].map((name) => `<${EX}${name}>`);
const LITERALS = [`"1${INTEGER}`, `"2${INTEGER}`, `"01${INTEGER}`, '"a"', '"a"@en', '"true"^^<http://www.w3.org/2001/XMLSchema#boolean>'];
const VARIABLES = ['?x', '?y', '?z', '?w'];

/** Mulberry32: the same numbers for the same seed. */
function randomFrom(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6D2B79F5) | 0;
    let mixed = Math.imul(state ^ (state >>> 15), 1 | state);
    mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 4294967296;
  };
}

function generator(random) {
  const chance = (part) => random() < part;
  const below = (limit) => Math.floor(random() * limit);
  const pick = (list) => list[below(list.length)];
  let binds = 0;

  /** The quads of one source. Its blank nodes have labels that no other source uses. */
  function quads(source, graphs) {
    const node = () => (chance(0.15) ? `_:s${source}b${below(2)}` : pick(NODES));
    return [...new Set(Array.from({ length: 6 + below(14) }, () =>
      `${node()} ${pick(PREDICATES)} ${chance(0.4) ? pick(LITERALS) : node()} ${pick(graphs)} .`))];
  }

  function path() {
    const [one, other] = [pick(PREDICATES), pick(PREDICATES)];
    return pick([`${one}+`, `${one}*`, `${one}?`, `^${one}`, `!${one}`, `${one}/${other}`, `(${one}|${other})`, `(${one}|^${other})+`]);
  }

  const patterns = (count) => Array.from({ length: count }, () => {
    const subject = chance(0.85) ? pick(VARIABLES) : pick(NODES);
    const predicate = chance(0.15) ? pick(VARIABLES) : chance(0.2) ? path() : pick(PREDICATES);
    const object = chance(0.85) ? pick(VARIABLES) : pick([...NODES, ...LITERALS]);
    return `${subject} ${predicate} ${object} .`;
  }).join(' ');

  function condition(depth) {
    const variable = pick(VARIABLES);
    return pick([
      () => `${variable} = ${pick([...VARIABLES, ...NODES, ...LITERALS])}`,
      () => `${variable} != ${pick([...VARIABLES, ...NODES])}`,
      () => `BOUND(${variable})`,
      () => `${variable} IN (${pick(NODES)}, ${pick(NODES)})`,
      () => `SAME(${variable}) = ${pick([...VARIABLES, ...NODES])}`,
      ...(depth === 0 ? [] : [
        () => `${pick(['', 'NOT '])}EXISTS { ${group(0)} }`,
        () => `(${condition(depth - 1)} ${pick(['&&', '||'])} ${condition(depth - 1)})`,
      ]),
    ])();
  }

  function group(depth) {
    const parts = [patterns(1 + below(2))];
    for (let left = below(depth > 0 ? 4 : 2); left > 0; left--) {
      parts.push(pick([
        () => `FILTER(${condition(depth)})`,
        () => `BIND(${chance(0.5) ? `SAME(${pick(VARIABLES)})` : pick([...VARIABLES, ...NODES])} AS ?n${binds++})`,
        () => `VALUES ${pick(VARIABLES)} { ${pick(NODES)} ${pick([...NODES, ...LITERALS])} }`,
        ...(depth === 0 ? [] : [
          () => `OPTIONAL { ${group(depth - 1)} }`,
          () => `{ ${group(depth - 1)} } UNION { ${group(depth - 1)} }`,
          () => `MINUS { ${group(depth - 1)} }`,
          () => `GRAPH ${pick(['?g', `<${EX}g1>`, `<${EX}g2>`])} { ${patterns(1 + below(2))} }`,
          () => `{ SELECT DISTINCT ${pick(VARIABLES)} WHERE { ${group(depth - 1)} } }`,
          () => `{ SELECT ${VARIABLES[0]} (COUNT(*) AS ?n${binds++}) WHERE { ${group(depth - 1)} } GROUP BY ${VARIABLES[0]} }`,
          () => `SERVICE <${SERVICE}> { ${patterns(1 + below(2))} }`,
        ]),
      ])());
    }
    return parts.join(' ');
  }

  function query() {
    const from = chance(0.1) ? pick([`FROM <${EX}g1> `, `FROM NAMED <${EX}g2> `]) : '';
    const body = `${from}WHERE { ${group(2)} }`;
    return pick([
      () => `ASK ${body}`,
      () => `SELECT (COUNT(*) AS ?count) ${body}`,
      () => `CONSTRUCT { ?x <${EX}new> ?y } ${body}`,
      () => `SELECT DISTINCT * ${body}`,
      () => `SELECT * ${body}`,
      () => `SELECT * ${body}`,
    ])();
  }
  return { pick, below, quads, query };
}

/** The same query for a single store: the function gives back its argument, and the service is a graph. */
const forOneStore = (query) => query.replaceAll('SAME(', '(').replaceAll('SERVICE ', 'GRAPH ');

/** A variable for a graph would also find the one that stands for the service. */
const canCompare = (query) => !(query.includes('GRAPH ?g') && query.includes('SERVICE'))
  && !(query.includes('FROM') && query.includes('SERVICE'));

function show(term) {
  if (!term) return '';
  // Blank nodes get the name of their source in front of their label.
  if (term.termType === 'BlankNode') return `_:${/s\d+b\d$/.exec(term.value)?.[0] ?? term.value}`;
  return term.termType === 'Literal' ? `${term.value}|${term.language}|${term.datatype.value}` : term.value;
}

async function run(engine, query, context) {
  const result = await engine.query(query, context);
  if (result.resultType === 'boolean') return [String(await result.execute())];
  const items = await (await result.execute()).toArray();
  const lines = result.resultType === 'quads'
    ? items.map(({ subject, predicate, object }) => [subject, predicate, object].map(show).join(' '))
    : items.map((row) => [...row].map(([{ value }, term]) => `${value}=${show(term)}`).sort().join(' '));
  return (result.resultType === 'quads' ? [...new Set(lines)] : lines).sort();
}

test(`${COUNT} random queries over several sources`, async () => {
  const engine = new QueryEngine();
  const kinds = new Set();
  let compared = 0;
  let found = 0;
  for (let seed = FIRST; seed < FIRST + COUNT; seed++) {
    const { pick, below, quads, query: nextQuery } = generator(randomFrom(seed));
    const query = nextQuery();
    if (!canCompare(query)) continue;
    const parts = Array.from({ length: 1 + below(3) }, (_, source) => quads(source, ['', '', `<${EX}g1>`, `<${EX}g2>`]));
    const service = query.includes('SERVICE') ? quads(9, ['']) : [];
    const load = (lines) => SparqStore.fromString(lines.join('\n'), 'nquads', { dataset: true });

    const pages = {};
    const { fetch } = web(pages);
    /** A server that can follow SERVICE itself, for a query that is sent to it as a whole. */
    const serve = (store) => async (request) => {
      const result = await engine.query(queryOf(request), { sources: [store], fetch });
      const type = result.resultType === 'quads' ? 'application/n-quads' : 'application/sparql-results+json';
      return { type, body: await textOf((await engine.resultToString(result, type)).data) };
    };
    pages[SERVICE] = serve(await load(service));
    const sources = await Promise.all(parts.map(async (part, index) => {
      const text = part.join('\n');
      // A query can't ask an endpoint about a blank node that it gave before.
      const kind = pick(['rdfjs', 'serialized', 'store', ...(text.includes('_:') ? [] : ['endpoint'])]);
      kinds.add(kind);
      if (kind === 'rdfjs') return new Store(new Parser({ format: 'N-Quads', blankNodePrefix: '' }).parse(text));
      if (kind === 'serialized') return { type: 'serialized', value: text, mediaType: 'application/n-quads', baseIRI: EX };
      const store = await load(part);
      if (kind === 'store') return store;
      const url = `https://ep.example/${index}/sparql`;
      pages[url] = serve(store);
      return { type: 'sparql', value: url };
    }));
    const everything = await load([...new Set([...parts.flat(), ...service.map((line) => line.replace(/\.$/, `<${SERVICE}> .`))])]);

    const expected = await run(engine, forOneStore(query), { sources: [everything] });
    const actual = await run(engine, query.replaceAll('SAME(', `<${EX}same>(`), {
      sources, fetch, extensionFunctions: { [`${EX}same`]: ([term]) => term },
    }).catch((error) => [String(error.stack)]);
    assert.deepEqual(actual, expected, `seed ${seed}: ${query}`);
    compared++;
    if (expected.length > 0 && expected[0] !== 'false') found++;
  }
  if (COUNT >= 100) {
    assert.equal(kinds.size, 4);
    assert.ok(found > compared / 4, 'enough of the queries have a result');
  }
});
