/** Shows this package to `rdf-test-suite`, which runs the W3C tests, as Comunica shows itself. */
require('./optional-packages.cjs');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { RdfStore } = require('rdf-stores');
const { QueryResultBindings, QueryResultBoolean, QueryResultQuads, Util } = require('rdf-test-suite');

// Some results are RDF/XML. The test runner doesn't know the extension when it reads local files.
Util.extensionToContentType.rdf ??= 'application/rdf+xml';

const loaded = import(process.env.W3C_ENGINE ?? '../dist/index.js').then(({ QueryEngine }) => new QueryEngine());
const TESTS = /^https?:\/\/w3c\.github\.io\/rdf-tests\//;

function storeOf(quads) {
  const store = RdfStore.createDefault(true);
  for (const quad of quads) store.addQuad(quad);
  return store;
}

async function textOf(stream) {
  let text = '';
  for await (const chunk of stream) text += chunk;
  return text;
}

/**
 * Answers for the endpoints that a test with SERVICE describes, and with the files of the tests.
 * There is nothing at any other address.
 */
function endpoints(engine, data = {}) {
  const stores = new Map(Object.entries(data).map(([url, quads]) => [url, storeOf(quads)]));
  return async function fetch(input, init) {
    const url = new URL(input);
    if (TESTS.test(url.href)) {
      const file = readFileSync(path.join(process.env.W3C_TESTS, url.href.replace(TESTS, '')));
      return new Response(file, { headers: { 'content-type': 'text/turtle' } });
    }
    const store = stores.get(`${url.origin}${url.pathname}`);
    const query = url.searchParams.get('query') ?? (init?.body ? new URLSearchParams(String(init.body)).get('query') : null);
    if (!store || !query) return new Response(null, { status: 404 });
    const type = 'application/sparql-results+json';
    const { data: body } = await engine.resultToString(await engine.query(query, { sources: [store], fetch }), type);
    return new Response(await textOf(body), { headers: { 'content-type': type } });
  };
}

module.exports = {
  async parse(query, { baseIRI }) {
    await (await loaded).explain(query, { baseIRI }, 'parsed');
  },

  async query(data, query, { baseIRI, checkOrder, serviceData }) {
    const engine = await loaded;
    const result = await engine.query(query, {
      baseIRI,
      sources: [storeOf(data)],
      serviceAllowVariableTargets: true,
      // The data of these tests is named by FROM in the query, and nowhere else.
      dereferenceFromNamed: data.length === 0,
      fetch: endpoints(engine, serviceData),
    });
    if (result.resultType === 'boolean') return new QueryResultBoolean(await result.execute());
    if (result.resultType === 'quads') return new QueryResultQuads(await (await result.execute()).toArray());
    const { variables } = await result.metadata();
    const rows = await (await result.execute()).toArray();
    return new QueryResultBindings(
      variables.map(({ value }) => `?${value}`),
      rows.map((row) => Object.fromEntries([...row].map(([{ value }, term]) => [`?${value}`, term]))),
      checkOrder,
    );
  },

  async queryResultFormat(data, query, mediaType, { baseIRI }) {
    const engine = await loaded;
    return (await engine.resultToString(await engine.query(query, { baseIRI, sources: [storeOf(data)] }), mediaType)).data;
  },

  async update(data, query, { baseIRI }) {
    const store = storeOf(data);
    await (await loaded).queryVoid(query, { baseIRI, sources: [store] });
    return store.getQuads();
  },
};
