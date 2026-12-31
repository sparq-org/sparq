import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { QueryEngine } from '@sparq-org/comunica-compat';
import { QueryEngine as FileQueryEngine } from '@sparq-org/comunica-compat/file';
import { endpoint, EX, n3Store, queryOf, select, sparqStore, web } from './support.mjs';

const ALL = 'SELECT * WHERE { ?s ?p ?o }';
const PAGE = 'https://data.example/page';
const DATA = 'https://data.example/data';
const EP = 'https://ep.example/sparql';

test('a document is read by its media type, or by its extension', async () => {
  const engine = new QueryEngine();
  const { fetch, requests } = web({
    [DATA]: ':a :p <rel> .',
    'https://data.example/plain.nt': { body: '<urn:a> <urn:p> "x" .', type: 'text/plain' },
    'https://data.example/json': { type: 'application/ld+json', body: `{"@context":{"@vocab":"${EX}"},"@id":"${EX}a","p":{"@id":"rel"}}` },
    'https://data.example/odd': { body: 'x', type: 'image/png' },
  });
  assert.deepEqual(await select(engine, ALL, { sources: [DATA], fetch }), ['o=<https://data.example/rel> p=:p s=:a']);
  assert.match(requests[0].headers.get('accept'), /application\/n-quads,.*text\/turtle;q=0\.6/);
  assert.deepEqual(await select(engine, ALL, { sources: ['https://data.example/plain.nt'], fetch }), ['o="x" p=<urn:p> s=<urn:a>']);
  assert.deepEqual(await select(engine, ALL, { sources: ['https://data.example/json'], fetch }), ['o=<https://data.example/rel> p=:p s=:a']);
  await assert.rejects(select(engine, ALL, { sources: ['https://data.example/odd'], fetch }), /media type image\/png/);
  await assert.rejects(select(engine, ALL, { sources: ['https://data.example/none'], fetch }), /HTTP status 404/);
  assert.deepEqual(await select(engine, ALL, { sources: ['https://data.example/none'], fetch, lenient: true }), []);
});

test('text can be a source, also with graphs under the type of Turtle', async () => {
  const engine = new QueryEngine();
  const turtle = { type: 'serialized', value: '<rel> a <#C> .', mediaType: 'text/turtle', baseIRI: 'http://b.example/dir/' };
  assert.deepEqual(await select(engine, 'SELECT ?s ?o WHERE { ?s a ?o }', { sources: [turtle] }), ['s=<http://b.example/dir/rel> o=<http://b.example/dir/#C>']);
  const graphs = { type: 'serialized', value: '<rel> a <#C> . <g> { <x> a <y> }', mediaType: 'text/turtle', baseIRI: 'http://b.example/' };
  assert.deepEqual(await select(engine, 'SELECT ?g WHERE { GRAPH ?g { ?s a ?o } }', { sources: [graphs] }), ['g=<http://b.example/g>']);
  const broken = { type: 'serialized', value: '<rel> a', mediaType: 'text/turtle', baseIRI: 'http://b.example/' };
  await assert.rejects(select(engine, ALL, { sources: [broken] }));
});

test('a document is kept for as long as its server allows', async () => {
  const engine = new QueryEngine();
  let version = 0;
  const { fetch, requests } = web({
    [DATA]: () => ({ body: `<urn:a> <urn:p> ${++version} .`, headers: { 'cache-control': 'max-age=60' } }),
    [PAGE]: () => ({ body: `<urn:a> <urn:p> ${++version} .`, headers: { 'cache-control': 'no-store' } }),
    'https://data.example/until': () => ({ body: `<urn:a> <urn:p> ${++version} .`, headers: { expires: new Date(Date.now() + 60_000).toUTCString() } }),
    'https://data.example/old': () => ({ body: `<urn:a> <urn:p> ${++version} .`, headers: { 'cache-control': 'max-age=60', age: '60' } }),
  });
  const read = (url, options) => select(engine, 'SELECT ?o WHERE { ?s ?p ?o }', { sources: [url], fetch, ...options });
  assert.deepEqual(await read(DATA), ['o="1"']);
  assert.deepEqual(await read(DATA), ['o="1"']);
  await engine.invalidateHttpCache(DATA);
  assert.deepEqual(await read(DATA), ['o="2"']);
  assert.deepEqual(await read(DATA, { httpAuth: 'someone:else' }), ['o="3"'], 'another user can see something else');
  assert.deepEqual(await read(PAGE), ['o="4"']);
  assert.deepEqual(await read(PAGE), ['o="5"']);
  assert.equal(requests.length, 5);
  for (const [name, expected] of [['until', [6, 6]], ['old', [7, 8]]]) {
    for (const number of expected) assert.deepEqual(await read(`https://data.example/${name}`), [`o="${number}"`]);
  }
});

test('what is kept of a document does not hold on to the options of an earlier query', async () => {
  const engine = new QueryEngine();
  const description = `<> a <http://www.w3.org/ns/sparql-service-description#Service> ; <http://www.w3.org/ns/sparql-service-description#endpoint> <${EP}> .`;
  const answer = endpoint(await sparqStore(':a :p 1 .'));
  const { fetch, requests } = web({ [PAGE]: { body: description, headers: { 'cache-control': 'max-age=60' } }, [EP]: answer });
  const query = 'SELECT ?x WHERE { ?s ?p ?o BIND(IRI("rel") AS ?x) }';
  const ended = new AbortController();
  assert.deepEqual(await select(engine, query, { sources: [PAGE], fetch, baseIRI: 'http://one.example/', httpAbortSignal: ended.signal }), ['x=<http://one.example/rel>']);
  ended.abort();
  assert.deepEqual(await select(engine, query, { sources: [PAGE], fetch, baseIRI: 'http://two.example/' }), ['x=<http://two.example/rel>']);
  assert.equal(requests.filter(({ url }) => url === PAGE).length, 1);
});

test('a password for one server is not sent to another', async () => {
  const engine = new QueryEngine();
  const next = '<http://www.w3.org/ns/hydra/core#next>';
  const { fetch, requests } = web({
    [DATA]: `<${DATA}> ${next} <https://data.example/2> . :a :p 1 .`,
    'https://data.example/2': `<https://data.example/2> ${next} <https://other.example/3> . :a :p 2 .`,
    'https://other.example/3': ':a :p 3 .',
  });
  assert.deepEqual(await select(engine, 'SELECT ?o WHERE { :a :p ?o }', { sources: [DATA], fetch, httpAuth: 'me:secret' }), ['o="1"', 'o="2"', 'o="3"']);
  assert.deepEqual(requests.map(({ headers }) => headers.has('authorization')), [true, true, false]);
  // Credentials can also be part of the URL, which itself is then sent without them.
  await select(engine, ALL, { sources: ['https://you:pw@data.example/2'], fetch });
  assert.equal(requests[3].url, 'https://data.example/2');
  assert.equal(requests[3].headers.get('authorization'), `Basic ${btoa('you:pw')}`);
});

test('a single endpoint gets the query as it was written', async () => {
  const engine = new QueryEngine();
  const { fetch, requests } = web({ [EP]: endpoint(await sparqStore(':a :p 1 . :b :p 2 .')) });
  for (const source of [EP, { type: 'sparql', value: EP }]) {
    assert.deepEqual(await select(engine, 'SELECT ?s  WHERE { ?s :p 2 } # mine', { sources: [source], fetch }), ['s=:b']);
  }
  assert.equal(queryOf(requests[0]), `PREFIX : <${EX}> SELECT ?s  WHERE { ?s :p 2 } # mine`);
  assert.equal(await engine.queryBoolean('ASK { ?s ?p 2 }', { sources: [EP], fetch }), true);
  const quads = await engine.queryQuads('CONSTRUCT WHERE { ?s ?p 2 }', { sources: [EP], fetch });
  assert.equal((await quads.toArray()).length, 1);
  const long = `SELECT ?s WHERE { ?s ?p ?o FILTER(STR(?o) != "${'x'.repeat(5000)}") }`;
  assert.equal((await select(engine, long, { sources: [EP], fetch })).length, 2);
  assert.equal(requests.at(-1).method, 'POST');
  assert.equal(requests.length, 5);
});

test('the rows of an endpoint arrive while it is still sending', async () => {
  const row = (number) => `{"o":{"type":"literal","value":"${number}"}}`;
  const encoder = new TextEncoder();
  let send;
  const body = new ReadableStream({ start: (controller) => { send = (text) => controller.enqueue(encoder.encode(text)); send.close = () => controller.close(); } });
  const fetch = async () => new Response(body, { headers: { 'content-type': 'application/sparql-results+json' } });
  const stream = await new QueryEngine().queryBindings('SELECT ?o WHERE { ?s ?p ?o }', { sources: [EP], fetch });
  const seen = [];
  /** Reads without waiting for the event that there is something to read. */
  const poll = async (count) => {
    for (let turn = 0; turn < 200 && seen.length < count; turn++) {
      const item = stream.read();
      if (item) seen.push(item.get('o').value);
      else await new Promise((resolve) => setTimeout(resolve, 1));
    }
  };
  send(`{"head":{"vars":["o"]},"results":{"bindings":[${row(1)},${row(2)}`);
  await poll(2);
  assert.deepEqual(seen, ['1', '2']);
  send(`,${row(3)},`);
  await poll(3);
  send(`${row(4)}]}}`);
  send.close();
  await poll(5);
  assert.deepEqual(seen, ['1', '2', '3', '4']);
  assert.equal(stream.done, true);
});

test('an endpoint can answer in XML, and with an error', async () => {
  const xml = `<?xml version="1.0"?><sparql xmlns="http://www.w3.org/2005/sparql-results#"><head><variable name="s"/><variable name="o"/></head>
    <results><result><binding name="s"><uri>${EX}a</uri></binding><binding name="o"><literal xml:lang="en">a &lt; b</literal></binding></result></results></sparql>`;
  const { fetch } = web({ [EP]: { body: xml, type: 'application/sparql-results+xml' }, 'https://down.example/sparql': { status: 500, body: 'out of order' } });
  assert.deepEqual(await select(new QueryEngine(), ALL, { sources: [EP], fetch }), ['s=:a o="a < b"@en']);
  await assert.rejects(select(new QueryEngine(), ALL, { sources: ['https://down.example/sparql'], fetch }), /HTTP status 500\):\nout of order/);
});

test('an endpoint that can not count is asked which patterns match at all', async () => {
  const engine = new QueryEngine();
  const warnings = [];
  const log = Object.fromEntries(['trace', 'debug', 'info', 'warn', 'error', 'fatal'].map((level) => [level, (message) => warnings.push(message)]));
  const { fetch, requests } = web({ [EP]: endpoint(await sparqStore(':a :p :b . :c :p :d .'), { refuse: /COUNT/ }) });
  const context = { sources: [EP, n3Store(':b :q 1 .')], fetch, log };
  assert.deepEqual(await select(engine, 'SELECT * WHERE { ?s :p ?m . ?m :q ?o }', context), ['m=:b o="1" s=:a']);
  assert.match(warnings.join('\n'), /Not sending COUNT queries to https:\/\/ep\.example\/sparql/);
  assert.ok(requests.map(queryOf).some((query) => query.includes('EXISTS')));
  const counted = requests.filter((request) => /COUNT/.test(queryOf(request))).length;
  await select(engine, 'SELECT * WHERE { ?s :p ?m . ?m :q ?o }', context);
  assert.equal(requests.filter((request) => /COUNT/.test(queryOf(request))).length, counted, 'it is not asked to count again');
  assert.ok(!requests.map(queryOf).some((query) => /example\.org\/q/.test(query) && /^SELECT \*/.test(query)), 'nor for a pattern without matches');
});

test('the front page of a known server software is an endpoint', async () => {
  const { fetch } = web({
    'https://ep.example/ds': (request) => (new URL(request.url).search === ''
      ? { body: '<html><body>Welcome</body></html>', type: 'text/html', headers: { server: 'Apache Jena Fuseki (5.0.0)' } }
      : { type: 'application/sparql-results+json', body: '{"head":{"vars":["s"]},"results":{"bindings":[{"s":{"type":"uri","value":"http://example.org/a"}}]}}' }),
  });
  assert.deepEqual(await select(new QueryEngine(), 'SELECT ?s WHERE { ?s ?p ?o }', { sources: ['https://ep.example/ds'], fetch }), ['s=:a']);
});

/** A Triple Pattern Fragments server with pages of two triples. */
function fragments(store, url, { loop = false } = {}) {
  return (request) => {
    const { searchParams } = new URL(request.url);
    const text = (term) => (term.termType === 'Literal' ? `"${term.value}"` : term.value);
    const matching = store.getQuads(null, null, null, null).filter((quad) => ['subject', 'predicate', 'object'].every((name) =>
      !searchParams.has(name) || searchParams.get(name) === text(quad[name])));
    const page = Number(searchParams.get('page') ?? 1);
    const link = (number) => {
      const next = new URL(request.url);
      next.searchParams.set('page', number);
      return `<${next.href}>`;
    };
    const write = (term) => (term.termType === 'Literal' ? `"${term.value}"` : `<${term.value}>`);
    const more = matching.length > page * 2;
    return {
      type: 'application/trig',
      body: `@prefix hydra: <http://www.w3.org/ns/hydra/core#> . @prefix void: <http://rdfs.org/ns/void#> . @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
        ${matching.slice(page * 2 - 2, page * 2).map(({ subject, predicate, object }) => `${write(subject)} ${write(predicate)} ${write(object)} .`).join('\n')}
        <#metadata> { <#metadata> <http://xmlns.com/foaf/0.1/primaryTopic> <${url}#dataset> .
          <${url}#dataset> void:subset <${request.url}> ; hydra:search _:form .
          _:form hydra:template "${url}{?subject,predicate,object}" ; hydra:mapping
            [ hydra:variable "subject" ; hydra:property rdf:subject ], [ hydra:variable "predicate" ; hydra:property rdf:predicate ], [ hydra:variable "object" ; hydra:property rdf:object ] .
          <${request.url}> void:triples ${matching.length} ; hydra:totalItems ${matching.length} ; hydra:itemsPerPage 2 .
          ${more ? `<${request.url}> hydra:next ${link(page + 1)} .` : loop ? `<${request.url}> hydra:next <${request.url}> .` : ''} }`,
    };
  };
}

test('a fragments server is asked for patterns, page by page', async () => {
  const url = 'https://ldf.example/set';
  const { fetch, requests } = web({ [url]: fragments(n3Store(':a :p "1" . :a :p "2" . :a :p "3" . :b :p "4" . :b :q "5" .'), url) });
  const engine = new QueryEngine();
  assert.deepEqual(await select(engine, 'SELECT ?o WHERE { :a :p ?o }', { sources: [url], fetch }), ['o="1"', 'o="2"', 'o="3"']);
  assert.deepEqual(requests.map((request) => decodeURIComponent(request.url.slice(url.length))), [
    '', `?subject=${EX}a&predicate=${EX}p`, `?subject=${EX}a&predicate=${EX}p&page=2`,
  ]);
  assert.deepEqual(await select(engine, 'SELECT ?p WHERE { ?s ?p "5" }', { sources: [{ type: 'qpf', value: url }], fetch }), ['p=:q'], 'the controls are not part of the data');
});

test('a server that links a page to itself is read once', { timeout: 10_000 }, async () => {
  const url = 'https://ldf.example/set';
  const { fetch } = web({ [url]: fragments(n3Store(':a :p "1" .'), url, { loop: true }) });
  assert.deepEqual(await select(new QueryEngine(), 'SELECT ?o WHERE { ?s ?p ?o }', { sources: [url], fetch }), ['o="1"']);
});

test('an ASK query can be answered in JSON or XML', async () => {
  const xml = (value) => ({ type: 'application/sparql-results+xml', body: `<sparql xmlns="http://www.w3.org/2005/sparql-results#"><head/><boolean>${value}</boolean></sparql>` });
  const json = (value) => ({ type: 'application/sparql-results+json', body: `{ "head": {}, "boolean": ${value} }` });
  for (const write of [xml, json]) {
    for (const value of [true, false]) {
      const { fetch } = web({ [EP]: write(value) });
      assert.equal(await new QueryEngine().queryBoolean('ASK { ?s ?p ?o }', { sources: [EP], fetch }), value);
    }
  }
});

test('an endpoint can have parameters in its address', async () => {
  const url = 'https://ep.example/sparql?graph=one';
  const { fetch, requests } = web({ 'https://ep.example/sparql': endpoint(await sparqStore(':a :p 1 .')) });
  assert.equal((await select(new QueryEngine(), ALL, { sources: [{ type: 'sparql', value: url }], fetch })).length, 1);
  assert.match(requests[0].url, /^https:\/\/ep\.example\/sparql\?graph=one&query=PREFIX/);
});

test('a service description names the endpoint, also with an address from inside the network of the server', async () => {
  const answer = endpoint(await sparqStore(':a :p 1 .'));
  for (const [named, asked] of [['https://other.example/query', 'https://other.example/query'], ['query', 'https://data.example/query'], ['http://localhost:3030/ds', 'https://data.example/ds']]) {
    const { fetch, requests } = web({
      'https://data.example/ds': (request) => (request.url.includes('query=')
        ? answer(request)
        : `<> <http://www.w3.org/ns/sparql-service-description#endpoint> <${named}> .`),
      'https://other.example/query': answer,
      'https://data.example/query': answer,
    });
    assert.deepEqual(await select(new QueryEngine(), ALL, { sources: ['https://data.example/ds'], fetch }), ['o="1" p=:p s=:a']);
    assert.equal(requests.at(-1).url.split('?')[0], asked);
  }
});

test('JSON-LD can have its context somewhere else', async () => {
  const context = 'https://data.example/context';
  const { fetch, requests } = web({
    [context]: { type: 'application/ld+json', body: `{ "@context": { "@vocab": "${EX}" } }` },
    'https://data.example/with': { type: 'application/ld+json', body: `{ "@context": "context", "@id": "${EX}a", "p": "1" }` },
    'https://data.example/linked': {
      type: 'application/json',
      headers: { link: '<context>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json"' },
      body: `{ "@id": "${EX}a", "p": "2" }`,
    },
    'https://data.example/none': { type: 'application/ld+json', body: '{ "@context": "https://data.example/page", "p": 1 }' },
    'https://data.example/page': { type: 'application/ld+json', body: '{}' },
  });
  const engine = new QueryEngine();
  const read = (name) => select(engine, 'SELECT ?p ?o WHERE { ?s ?p ?o }', { sources: [`https://data.example/${name}`], fetch });
  assert.deepEqual(await read('with'), ['p=:p o="1"']);
  assert.deepEqual(await read('linked'), ['p=:p o="2"']);
  assert.equal(requests.filter(({ url }) => url === context).length, 1);
  await assert.rejects(read('none'), /Missing @context in remote context at https:\/\/data\.example\/page/);
});

test('a server can ask to wait before the next try', async () => {
  const waits = [];
  let tries = 0;
  const log = Object.fromEntries(['trace', 'debug', 'info', 'warn', 'error', 'fatal'].map((level) => [level, (_, data) => {
    if (data?.delay !== undefined) waits.push([level, data.delay]);
  }]));
  const { fetch } = web({ [DATA]: () => (++tries === 1 ? { status: 429, body: '', headers: { 'retry-after': '0' } } : tries === 2 ? { status: 503, body: '' } : ':a :p 1 .') });
  const context = { sources: [DATA], fetch, log, httpRetryDelayFallback: 7 };
  assert.equal((await select(new QueryEngine(), ALL, { ...context, httpRetryCount: 2 })).length, 1);
  assert.deepEqual(waits, [['debug', 0], ['debug', 7]]);

  tries = 0;
  const slow = web({ [DATA]: () => ({ status: 503, body: '', headers: { 'retry-after': String(++tries * 3600) } }) });
  await assert.rejects(select(new QueryEngine(), ALL, { ...context, fetch: slow.fetch, httpRetryCount: 5, httpRetryDelayLimit: 1000 }), /HTTP status 503/);
  assert.equal(tries, 1, 'an hour is over the limit');

  tries = 0;
  const wrong = web({ [DATA]: () => ({ status: ++tries < 3 ? 418 : 200, body: '' }) });
  await assert.rejects(select(new QueryEngine(), ALL, { ...context, fetch: wrong.fetch, httpRetryCount: 5 }), /HTTP status 418/);
  assert.equal(tries, 1);
  tries = 0;
  await select(new QueryEngine(), ALL, { ...context, fetch: wrong.fetch, httpRetryCount: 5, httpRetryStatusCodes: [418] });
  assert.equal(tries, 3);
});

test('requests are repeated and stopped as the context says', async () => {
  let tries = 0;
  const { fetch } = web({ [DATA]: () => (++tries < 3 ? { status: 503, body: 'busy' } : ':a :p 1 .') });
  const context = { sources: [DATA], fetch, httpRetryCount: 3, httpRetryDelayFallback: 1 };
  assert.equal((await select(new QueryEngine(), ALL, context)).length, 1);
  assert.equal(tries, 3);
  tries = 0;
  await assert.rejects(select(new QueryEngine(), ALL, { ...context, httpRetryCount: 1 }), /Request failed: .* \(HTTP status 503\)/);
  tries = 0;
  await assert.rejects(select(new QueryEngine(), ALL, { ...context, httpRetryCount: 0 }), /HTTP status 503\):\nbusy/);
  assert.equal(tries, 1);

  tries = 0;
  const broken = async () => {
    tries++;
    throw new TypeError('fetch failed');
  };
  await assert.rejects(select(new QueryEngine(), ALL, { ...context, fetch: broken }), /fetch failed/);
  assert.equal(tries, 4);
  tries = 0;
  await assert.rejects(select(new QueryEngine(), ALL, { sources: [DATA], fetch: broken }), /fetch failed/);
  assert.equal(tries, 1);

  // The timer stands for the open connection of a real request, which keeps the process alive.
  tries = 0;
  const slow = (_, { signal }) => new Promise((resolve, reject) => {
    tries++;
    const connection = setTimeout(() => reject(new Error('The request was not stopped')), 5000);
    signal.addEventListener('abort', () => {
      clearTimeout(connection);
      reject(signal.reason);
    });
  });
  await assert.rejects(select(new QueryEngine(), ALL, { sources: [DATA], fetch: slow, httpTimeout: 20, httpRetryCount: 2 }), /Fetch timed out for .* after 20 ms/);
  assert.equal(tries, 1, 'what takes too long is not tried again');
  await assert.rejects(select(new QueryEngine(), ALL, { sources: [DATA], fetch: slow, httpAbortSignal: AbortSignal.timeout(20) }));
});

test('only the engine for files reads files, and not for SERVICE', async () => {
  const directory = await mkdtemp(path.join(tmpdir(), 'comunica-compat-'));
  try {
    const file = path.join(directory, 'data.ttl');
    await writeFile(file, `<#a> <${EX}p> 1 .`);
    await assert.rejects(select(new QueryEngine(), ALL, { sources: [file] }), /none of the configured actors were able to handle/);
    const engine = new FileQueryEngine();
    const [line] = await select(engine, 'SELECT ?s WHERE { ?s ?p ?o }', { sources: [file] });
    assert.match(line, /^s=<file:\/\/.*data\.ttl#a>$/);
    const service = `SELECT * WHERE { SERVICE <file://${file}> { ?s ?p ?o } }`;
    await assert.rejects(select(engine, service, { sources: [n3Store()] }), /not allowed within this scope/);
    assert.equal((await select(engine, service, { sources: [n3Store()], serviceAllowFileTargets: true })).length, 1);
  } finally {
    await rm(directory, { recursive: true });
  }
});

test('FROM can name documents to read', async () => {
  const { fetch } = web({ [DATA]: ':a :p 1 .', [PAGE]: ':b :p 2 .' });
  const query = `SELECT * FROM <${DATA}> FROM NAMED <${PAGE}> WHERE { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }`;
  assert.deepEqual(await select(new QueryEngine(), query, { fetch, dereferenceFromNamed: true }), [`g=<${PAGE}> o="2" p=:p s=:b`, 'o="1" p=:p s=:a']);
});

test('a document in FROM NAMED can have named graphs itself', async () => {
  const { fetch } = web({ [DATA]: { type: 'application/trig', body: `<${EX}a> <${EX}p> 1 . <${EX}own> { <${EX}b> <${EX}p> 2 }` } });
  const query = `SELECT ?g ?s FROM NAMED <${DATA}> WHERE { GRAPH ?g { ?s ?p ?o } }`;
  const read = (mode) => select(new QueryEngine(), query, { fetch, dereferenceFromNamed: true, ...(mode ? { dereferenceFromNamedConflictMode: () => mode } : {}) });
  await assert.rejects(read(), /Detected an existing named graph 'http:\/\/example\.org\/own'/);
  assert.deepEqual(await read('keepSource'), [`g=:own s=:b`, `g=<${DATA}> s=:a`]);
  assert.deepEqual(await read('preferNamed'), [`g=<${DATA}> s=:a`, `g=<${DATA}> s=:b`]);
});

test('reading a format of an optional package says which package', async () => {
  const { fetch } = web({ [DATA]: { body: '<html></html>', type: 'text/html' } });
  await assert.rejects(select(new QueryEngine(), ALL, { sources: [DATA], fetch }), /needs the package rdf-parse, which is not installed/);
});

test('blank nodes of files in one composite source stay apart', async () => {
  const { fetch } = web({ 'https://data.example/a.ttl': '_:b :p 1 ; :q _:c .', 'https://data.example/b.ttl': '_:b :p 2 ; :q _:c .' });
  const context = { sources: [{ type: 'compositefile', value: ['https://data.example/a.ttl', 'https://data.example/b.ttl'] }], fetch };
  assert.equal((await select(new QueryEngine(), 'SELECT ?o WHERE { ?s :p ?o }', context)).length, 2);
  assert.deepEqual(await select(new QueryEngine(), 'SELECT ?x ?y WHERE { ?s :p ?x , ?y }', context), ['x="1" y="1"', 'x="2" y="2"']);
  assert.deepEqual(await select(new QueryEngine(), 'SELECT (COUNT(DISTINCT ?c) AS ?n) WHERE { ?s :q ?c }', context), ['n="2"']);
});

test('a source can have a context of its own', async () => {
  const { fetch, requests } = web({ [DATA]: ':a :p 1 .', 'https://other.example/': ':a :p 2 .' });
  const sources = [{ value: DATA, context: { httpAuth: 'me:secret' } }, 'https://other.example/'];
  assert.deepEqual(await select(new QueryEngine(), 'SELECT ?o WHERE { ?s :p ?o }', { sources, fetch }), ['o="1"', 'o="2"']);
  assert.deepEqual(Object.fromEntries(requests.map(({ url, headers }) => [url, headers.get('authorization')])), { [DATA]: `Basic ${btoa('me:secret')}`, 'https://other.example/': null });
});
