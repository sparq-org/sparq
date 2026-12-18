import assert from 'node:assert/strict';
import { Session } from 'node:inspector';
import { test } from 'node:test';
import { promisify } from 'node:util';
import { Bindings, SparqlJsonRowsParser, SparqStore, termFromSparqlJson } from '../dist/index.js';
import { QueryChunks } from '../wasm/sparq_wasm.js';

/** N-Triples with `n` subjects × 3 predicates — big enough for several 64 KiB chunks. */
function bigNT(n) {
  let out = '';
  for (let i = 0; i < n; i++) {
    out += `<http://ex/s${i}> <http://ex/name> "subject number ${i} with some padding text" .\n`;
    out += `<http://ex/s${i}> <http://ex/index> "${i}"^^<http://www.w3.org/2001/XMLSchema#integer> .\n`;
    if (i % 2 === 0) out += `<http://ex/s${i}> <http://ex/even> "true"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n`;
  }
  return out;
}

const N = 4000;
const load = () => SparqStore.fromString(bigNT(N), 'ntriples');

function collectResultStream(stream) {
  return new Promise((resolve, reject) => {
    const rows = [];
    stream.on('data', (row) => rows.push(row));
    stream.on('error', reject);
    stream.on('end', () => resolve(rows));
  });
}

test('queryJsonChunks concatenates byte-identically to queryJson, in >1 chunk', async () => {
  const store = await load();
  const sparql = 'SELECT ?s ?p ?o WHERE { ?s ?p ?o }';
  const chunks = [...store.queryJsonChunks(sparql)];
  assert.ok(chunks.length > 1, `expected several chunks, got ${chunks.length}`);
  assert.ok(chunks.slice(0, -1).every(c => c.length >= 64 * 1024), 'non-final chunks flush at ~64 KiB');
  assert.equal(chunks.join(''), store.queryJson(sparql));
});

test('queryBindingsStream decodes repeatable cursor results in batches', async (t) => {
  const store = await load();
  const sparql = 'SELECT ?s ?name ?i WHERE { ?s <http://ex/name> ?name ; <http://ex/index> ?i } ORDER BY ?s';
  const chunks = [...store.queryJsonChunks(sparql)];
  const expected = JSON.parse(chunks.join('')).results.bindings;
  const parse = t.mock.method(JSON, 'parse');
  const materialised = [...store.queryBindingsStream(sparql)];
  parse.mock.restore();
  assert.equal(materialised.length, N);
  assert.ok(parse.mock.callCount() <= chunks.length, 'at most one JSON parse per complete chunk');

  let i = 0;
  for (const row of store.queryBindingsStream(sparql)) {
    assert.ok(row.equals(materialised[i]), `row ${i} differs`);
    assert.deepEqual(
      [...row].map(([v, term]) => [v.value, term.value]),
      Object.entries(expected[i]).map(([name, term]) => [name, term.value]),
    );
    i++;
  }
  assert.equal(i, N);
  store.free();
});

for (const method of ['queryBindingsStream', 'querySolutionsStream']) {
  test(`${method} lets discarded columns be collected while lexical strings survive`, async (t) => {
    const store = await load();
    t.after(() => store.free());
    const session = new Session();
    session.connect();
    t.after(() => session.disconnect());
    const post = promisify(session.post.bind(session));
    const liveBytes = async () => {
      await post('HeapProfiler.collectGarbage');
      return process.memoryUsage().heapUsed;
    };

    // Keep the IRIs from every row, including layout discovery, individual
    // field reads and grouped captures. The literal bodies dominate the input.
    const body = 'x'.repeat(768);
    const type = 'urn:example:long-datatype';
    const query = `SELECT ?s ("${body}"^^<${type}> AS ?body) WHERE { ?s <http://ex/name> ?n }`;
    const before = await liveBytes();
    const kept = [];
    for (const row of store[method](query)) {
      kept.push(row.get('s').value, row.get('body').datatype.value);
    }
    const retained = (await liveBytes()) - before;
    assert.equal(kept.length, N * 2);
    assert.ok(kept.every((iri, i) => i % 2 ? iri === type : iri.startsWith('http://ex/s')));
    assert.ok(retained < N * body.length / 2, 'the strings still retain the discarded column');
  });
}

test('eager SELECT uses the stream returned by a one-shot getter', async (t) => {
  const store = await SparqStore.fromString('', 'turtle');
  t.after(() => store.free());
  const original = store.queryBindingsStream;
  for (const method of ['query', 'querySolutions']) {
    Object.defineProperty(store, 'queryBindingsStream', {
      configurable: true,
      get() {
        delete this.queryBindingsStream;
        return function* (query) {
          for (const row of original.call(this, query)) if (row.get('x').value !== '2') yield row;
        };
      },
    });
    const rows = store[method]('SELECT ?x WHERE { VALUES ?x { 1 2 3 } }');
    assert.deepEqual(rows.map(row => row.get('x').value), ['1', '3']);
  }
});

for (const [method, Row] of [['query', Bindings], ['querySolutions', Map]]) {
  test(`${method} uses a bound stream through a store proxy`, async (t) => {
    const store = await SparqStore.empty();
    t.after(() => store.free());
    store.queryBindingsStream = store.queryBindingsStream.bind(store);
    const view = new Proxy(store, {});
    const rows = view[method]('SELECT ?x WHERE { VALUES ?x { 1 2 1 } }');
    assert.deepEqual(rows.map(row => row.get('x').value), ['1', '2', '1']);
    assert.ok(rows.every(row => row instanceof Row));
  });
}

test('SELECT projections respect a callable proxy around the binding stream', async (t) => {
  const store = await SparqStore.empty();
  t.after(() => store.free());
  store.queryBindingsStream = new Proxy(store.queryBindingsStream, {
    get(target, key) {
      const value = Reflect.get(target, key);
      return typeof value === 'function' ? value.bind(target) : value;
    },
    *apply(target, receiver, args) {
      for (const row of Reflect.apply(target, receiver, args)) {
        if (row.get('x').value !== '2') yield row;
      }
    },
  });
  const query = 'SELECT ?x WHERE { VALUES ?x { 1 2 1 3 } } ORDER BY ?x';
  for (const method of ['query', 'querySolutions', 'querySolutionsStream']) {
    assert.deepEqual([...store[method](query)].map(row => row.get('x').value), ['1', '1', '3'], method);
  }
});

test('eager and streaming solutions read the binding supplied by a forwarding proxy', async (t) => {
  const store = await SparqStore.empty();
  t.after(() => store.free());
  const original = store.queryBindingsStream.bind(store);
  store.queryBindingsStream = function* (query) {
    for (const row of original(query)) {
      yield new Proxy(new Bindings(), { get: (_, key) => row[key] });
    }
  };
  const query = 'SELECT ?x WHERE { VALUES ?x { <urn:a> <urn:b> } } ORDER BY ?x';
  for (const rows of [store.querySolutions(query), [...store.querySolutionsStream(query)]]) {
    assert.deepEqual(rows.map(row => row.get('x')?.value), ['urn:a', 'urn:b']);
  }
});

test('SELECT projections consume the public binding iterator', async (t) => {
  const store = await SparqStore.empty();
  t.after(() => store.free());
  const query = 'SELECT ?x WHERE { VALUES ?x { 1 2 3 } } ORDER BY ?x';
  const iterator = store.queryBindingsStream.prototype;
  const next = iterator.next;
  t.mock.method(iterator, 'next', function () {
    const result = next.call(this);
    return result.value?.get('x').value === '2' ? next.call(this) : result;
  });
  for (const method of ['query', 'querySolutions', 'querySolutionsStream']) {
    assert.deepEqual([...store[method](query)].map(row => row.get('x').value), ['1', '3'], method);
  }
});

test('eager SELECT and solution maps agree with the row stream across batches', async (t) => {
  const store = await load();
  t.after(() => store.free());
  for (const query of [
    'SELECT ?s ?i WHERE { ?s <http://ex/index> ?i } ORDER BY ?s',
    'SELECT * WHERE { VALUES (?s ?o) { (<urn:a> 1) (<urn:b> "hi"@en) (UNDEF UNDEF) (<urn:a> 1) } }',
    'SELECT * WHERE { ?s <urn:missing> ?o }',
  ]) {
    const expected = [...store.queryBindingsStream(query)];
    const rows = store.query(query);
    const maps = store.querySolutions(query);
    assert.equal(rows.length, expected.length);
    assert.equal(maps.length, expected.length);
    for (const [i, binding] of expected.entries()) {
      assert.deepEqual(rows[i], binding);
      assert.deepEqual(maps[i], binding.toMap());
    }
  }

  const stream = store.queryBindingsStream.bind(store);
  store.queryBindingsStream = function* (query) {
    for (const b of stream(query)) if (b.has('x')) yield b;
  };
  const query = 'SELECT ?x WHERE { VALUES ?x { 1 UNDEF 1 2 } }';
  for (const rows of [store.query(query), store.querySolutions(query)]) {
    assert.deepEqual(rows.map(b => b.get('x')?.value), ['1', '1', '2']);
  }
});

test('solution maps preserve binding order and own independent entries', async (t) => {
  const store = await SparqStore.fromString('', 'turtle');
  t.after(() => store.free());
  for (const query of [
    'SELECT * WHERE { VALUES (?s ?o) { (<urn:a> <urn:a>) (<urn:a> <urn:a>) } }',
    'SELECT * WHERE { VALUES (?s ?2 ?1) { (<urn:a> 2 1) (<urn:b> UNDEF "hi"@en) (UNDEF UNDEF UNDEF) } }',
    'SELECT * WHERE { VALUES (?s ?constructor) { (<urn:a> UNDEF) (<urn:b> 1) } }',
    'SELECT * WHERE { VALUES ?s { <urn:a> "a\\nb" <urn:a> } }',
  ]) {
    const expected = [...store.queryBindingsStream(query)].map(b =>
      Array.from(b, ([variable, term]) => [variable.value, term]),
    );
    const maps = store.querySolutions(query);
    assert.deepEqual(maps.map(m => [...m]), expected);
    assert.notEqual(maps[0].get('s'), maps[1].get('s'));
    maps[0].clear();
    assert.deepEqual([...maps[1]], expected[1]);
  }
});

test('solution streams project on demand and respect conversion and stream overrides', async (t) => {
  const store = await SparqStore.fromString('', 'turtle');
  t.after(() => store.free());
  const query = 'SELECT * WHERE { VALUES ?s { <urn:a> <urn:b> <urn:c> } }';
  const free = t.mock.method(QueryChunks.prototype, 'free');
  const stream = store.querySolutionsStream(query);
  const project = t.mock.method(Bindings.prototype, 'toMap');
  const first = stream.next().value;
  project.mock.restore();
  assert.equal(first.get('s').value, 'urn:a');
  assert.equal(project.mock.callCount(), 1, 'project only the requested row');

  const convert = t.mock.method(Bindings.prototype, 'toMap', function () {
    return new Map([['renamed', this.get('s')]]);
  });
  assert.equal(stream.next().value.get('renamed').value, 'urn:b');
  convert.mock.restore();
  assert.equal(stream.next().value.get('s').value, 'urn:c');
  stream.return();
  assert.equal(free.mock.callCount(), 1);
  free.mock.restore();

  const descriptor = Object.getOwnPropertyDescriptor(Bindings.prototype, 'toMap');
  try {
    Object.defineProperty(Bindings.prototype, 'toMap', {
      configurable: true,
      get() {
        const term = this.get('s');
        return () => new Map([['custom', term]]);
      },
    });
    assert.deepEqual(store.querySolutions(query).map(m => m.get('custom').value), ['urn:a', 'urn:b', 'urn:c']);
    assert.equal([...store.querySolutionsStream(query)][1].get('custom').value, 'urn:b');
  } finally {
    Object.defineProperty(Bindings.prototype, 'toMap', descriptor);
  }

  const unsupported = 'SELECT * WHERE { VALUES ?s { <urn:a> <<( <urn:s> <urn:p> <urn:o> )>> } }';
  const rows = store.querySolutionsStream(unsupported);
  assert.equal(rows.next().value.get('s').value, 'urn:a');
  assert.throws(() => rows.next(), /unsupported SPARQL JSON term type: triple/);

  const original = store.queryBindingsStream.bind(store);
  store.queryBindingsStream = function* (q) {
    for (const b of original(q)) if (b.get('s').value !== 'urn:b') yield b;
  };
  for (const projected of [store.querySolutions(query), [...store.querySolutionsStream(query)]]) {
    assert.ok(projected.every(m => m instanceof Map));
    assert.deepEqual(projected.map(m => m.get('s').value), ['urn:a', 'urn:c']);
  }
});

test('querySolutions closes the cursor before calling toMap on the collected bindings', async (t) => {
  const store = await load();
  t.after(() => store.free());
  const query = 'SELECT ?s ?name WHERE { ?s <http://ex/name> ?name }';
  assert.ok([...store.queryJsonChunks(query)].length > 1);
  const free = t.mock.method(QueryChunks.prototype, 'free');
  const error = new Error('conversion stopped');
  let closed;
  t.mock.method(Bindings.prototype, 'toMap', () => {
    closed = free.mock.callCount();
    throw error;
  });
  assert.throws(() => store.querySolutions(query), error);
  assert.equal(closed, 1);
});

test('queryBindings returns an RDF/JS ResultStream with the same bindings as the cursor', async () => {
  const store = await load();
  const sparql =
    'SELECT ?s ?name ?i WHERE { ?s <http://ex/name> ?name ; <http://ex/index> ?i } ORDER BY ?s LIMIT 50';
  const cursorRows = [...store.queryBindingsStream(sparql)];

  const streamPromise = store.queryBindings(sparql);
  assert.ok(streamPromise instanceof Promise);
  const stream = await streamPromise;
  assert.equal(typeof stream.read, 'function');

  const eventRows = await collectResultStream(stream);
  assert.equal(eventRows.length, cursorRows.length);
  for (let i = 0; i < cursorRows.length; i++) {
    assert.ok(eventRows[i].equals(cursorRows[i]), `row ${i} differs`);
  }
  store.free();
});

test('queryBindings ResultStream pauses without over-pulling and ends exactly once', async () => {
  const store = await load();
  const stream = await store.queryBindings(
    'SELECT ?s WHERE { ?s <http://ex/index> ?i } ORDER BY ?s LIMIT 6',
  );
  const rows = [];
  let endCount = 0;

  await new Promise((resolve, reject) => {
    stream.on('error', reject);
    stream.on('end', () => {
      endCount++;
      resolve();
    });
    stream.on('data', (row) => {
      rows.push(row);
      if (rows.length !== 1) return;
      stream.pause();
      setTimeout(() => {
        try {
          assert.equal(rows.length, 1, 'cursor advanced while the ResultStream was paused');
          stream.resume();
        } catch (error) {
          reject(error);
        }
      }, 0);
    });
  });

  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(rows.length, 6);
  assert.equal(endCount, 1);
  store.free();
});

test('queryBindings ResultStream propagates cursor errors without emitting end', async () => {
  const store = await load();
  const stream = await store.queryBindings('SELECT ?s WHERE { broken');
  let ended = false;

  const error = await new Promise((resolve, reject) => {
    stream.on('end', () => {
      ended = true;
      reject(new Error('invalid query emitted end instead of error'));
    });
    stream.on('error', resolve);
    stream.on('data', () => reject(new Error('invalid query emitted data')));
  });

  await Promise.resolve();
  assert.ok(error instanceof Error);
  assert.match(error.message, /error|expected/i);
  assert.equal(ended, false);
  store.free();
});

test('queryBindings ResultStream follows EventEmitter error and duplicate-listener semantics', async () => {
  const store = await load();
  const stream = await store.queryBindings('SELECT ?s WHERE { ?s ?p ?o } LIMIT 1');
  const expected = new Error('unhandled');
  assert.throws(() => stream.emit('error', expected), (error) => error === expected);

  let calls = 0;
  const listener = () => calls++;
  stream.on('custom', listener).on('custom', listener);
  assert.equal(stream.listenerCount('custom'), 2);
  assert.equal(stream.emit('custom'), true);
  assert.equal(calls, 2);
  stream.removeListener('custom', listener);
  assert.equal(stream.listenerCount('custom'), 1);
  stream.removeAllListeners('custom');
  assert.deepEqual(stream.eventNames(), []);
  stream.destroy();
  store.free();
});

test('queryBindings ResultStream destroy() closes an abandoned wasm cursor', async () => {
  const store = await load();
  const original = store.queryBindingsStream.bind(store);
  let cursorClosed = false;
  store.queryBindingsStream = function* (sparql) {
    try {
      yield* original(sparql);
    } finally {
      cursorClosed = true;
    }
  };

  const stream = await store.queryBindings('SELECT ?s ?p ?o WHERE { ?s ?p ?o }');
  let seen = 0;
  await new Promise((resolve, reject) => {
    stream.on('error', reject);
    stream.on('end', resolve);
    stream.on('data', () => {
      seen++;
      stream.pause();
      stream.destroy();
    });
  });

  assert.equal(seen, 1);
  assert.equal(cursorClosed, true);
  assert.equal(store.count('SELECT ?s WHERE { ?s <http://ex/index> ?o }'), N);
  store.free();
});

test('queryBindings accepts only the supported default RDF/JS query context', async () => {
  const store = await load();
  const stream = await store.queryBindings('SELECT ?s WHERE { ?s ?p ?o } LIMIT 1', {
    queryFormat: { language: 'sparql', version: '1.1' },
  });
  stream.destroy();

  await assert.rejects(
    store.queryBindings('SELECT ?s WHERE { ?s ?p ?o }', { baseIRI: 'http://ex/' }),
    /not supported/,
  );
  await assert.rejects(
    store.queryBindings('SELECT ?s WHERE { ?s ?p ?o }', { sources: [] }),
    /context\.sources.*not supported/,
  );
  await assert.rejects(
    store.queryBindings('SELECT ?s WHERE { ?s ?p ?o }', {
      queryFormat: { language: 'sparql', version: '1.2' },
    }),
    /SPARQL 1\.1/,
  );
  store.free();
});

test('queryBindings ResultStream read() pulls rows and signals empty/end once', async () => {
  const store = await load();
  const sparql = 'SELECT ?s WHERE { ?s <http://ex/index> ?i } ORDER BY ?s LIMIT 3';
  const cursorRows = [...store.queryBindingsStream(sparql)];
  const stream = await store.queryBindings(sparql);
  let endCount = 0;
  const ended = new Promise((resolve, reject) => {
    stream.on('error', reject);
    stream.on('end', () => {
      endCount++;
      resolve();
    });
  });

  const pulled = [];
  for (let row = stream.read(); row !== null; row = stream.read()) pulled.push(row);
  await ended;

  assert.equal(pulled.length, cursorRows.length);
  assert.ok(pulled.every((row, i) => row.equals(cursorRows[i])));
  assert.equal(stream.read(), null);
  assert.equal(endCount, 1);

  const empty = await store.queryBindings('SELECT ?s WHERE { ?s <http://ex/missing> ?o }');
  let emptyData = 0;
  let emptyEnds = 0;
  await new Promise((resolve, reject) => {
    empty.on('error', reject);
    empty.on('end', () => {
      emptyEnds++;
      resolve();
    });
    empty.on('data', () => emptyData++);
  });
  assert.equal(emptyData, 0);
  assert.equal(emptyEnds, 1);
  store.free();
});

test('queryBindingsStream works with for await…of and OPTIONAL rows', async () => {
  const store = await load();
  const sparql =
    'SELECT ?s ?even WHERE { ?s <http://ex/name> ?n OPTIONAL { ?s <http://ex/even> ?even } }';
  let total = 0;
  let bound = 0;
  for await (const row of store.queryBindingsStream(sparql)) {
    total++;
    if (row.has('even')) bound++;
  }
  assert.equal(total, N);
  assert.equal(bound, N / 2);
});

test('queryBindingsStream: empty results, early break, ASK rejection', async () => {
  const store = await load();
  assert.deepEqual([...store.queryBindingsStream('SELECT ?s WHERE { ?s <http://ex/nope> ?o }')], []);

  // Early break abandons (and frees) the wasm cursor; the store stays usable.
  let seen = 0;
  for (const _ of store.queryBindingsStream('SELECT ?s ?p ?o WHERE { ?s ?p ?o }')) {
    if (++seen === 3) break;
  }
  assert.equal(seen, 3);
  assert.equal(store.count('SELECT ?s WHERE { ?s <http://ex/index> ?o }'), N);

  assert.throws(() => [...store.queryBindingsStream('ASK { ?s ?p ?o }')], /SELECT/);
});

test('SparqlJsonRowsParser is chunk-boundary-agnostic (split mid-row, mid-head)', () => {
  const doc =
    '{"head":{"vars":["s","o"]},"results":{"bindings":[' +
    '{"s":{"type":"uri","value":"http://ex/a"},"o":{"type":"literal","value":"has \\"quotes\\" and {braces}"}},' +
    '{"s":{"type":"bnode","value":"b0"},"o":{"type":"literal","value":"x","xml:lang":"en"}}]}}';
  for (const splitEvery of [1, 3, 7, 50, doc.length]) {
    const parser = new SparqlJsonRowsParser();
    const rows = [];
    for (let i = 0; i < doc.length; i += splitEvery) rows.push(...parser.push(doc.slice(i, i + splitEvery)));
    assert.equal(rows.length, 2, `split=${splitEvery}`);
    assert.equal(rows[0].o.value, 'has "quotes" and {braces}');
    assert.equal(rows[1].s.type, 'bnode');
    assert.equal(parser.boolean, undefined);
  }
  // ASK boolean form sets .boolean and yields no rows
  const ask = new SparqlJsonRowsParser();
  assert.deepEqual(ask.push('{"head":{},"bool'), []);
  assert.deepEqual(ask.push('ean":true}'), []);
  assert.equal(ask.boolean, true);
});

test('SparqlJsonRowsParser decodes complete batches and falls back on split rows', (t) => {
  const rows = [
    {},
    { s: { type: 'uri', value: 'http://example.org/名' } },
    { s: { type: 'bnode', value: 'a' }, o: { type: 'literal', value: 'a]}},"\\\n🙂{' } },
    { ['__proto__']: { type: 'literal', value: 'text', 'xml:lang': 'en', 'its:dir': 'ltr' } },
    {},
  ];
  let doc = '{"head":{"vars":["s","o","__proto__"]},"results":{"bindings":[';
  const ends = [];
  for (const row of rows) {
    if (ends.length) doc += ',';
    doc += JSON.stringify(row);
    ends.push(doc.length);
  }
  doc += ']}}';

  // At every split, even inside escapes or right after a nested closing brace,
  // return exactly the complete rows in the first push, then the remaining rows.
  for (let split = 0; split <= doc.length; split++) {
    const parser = new SparqlJsonRowsParser();
    const completed = ends.filter((end) => end <= split).length;
    assert.deepEqual(parser.push(doc.slice(0, split)), rows.slice(0, completed), `first at ${split}`);
    assert.deepEqual(parser.push(doc.slice(split)), rows.slice(completed), `rest at ${split}`);
  }

  // The engine emits whole rows. Batch them without waiting for a later push.
  const parser = new SparqlJsonRowsParser();
  const parse = t.mock.method(JSON, 'parse');
  assert.deepEqual(parser.push(doc.slice(0, ends[1])), rows.slice(0, 2));
  assert.deepEqual(parser.push(doc.slice(ends[1], ends[3])), rows.slice(2, 4));
  assert.deepEqual(parser.push(doc.slice(ends[3])), rows.slice(4));
  parse.mock.restore();
  assert.deepEqual(parse.mock.calls.map(c => c.arguments[0]), [
    JSON.stringify(rows.slice(0, 2)), JSON.stringify(rows[2].o.value),
    JSON.stringify([rows[3]]), JSON.stringify([rows[4]]),
  ]);

  // A syntactically valid JSON array can still contain non-row values.
  for (const invalid of ['null', 'false', '[]', '2', '"str"']) {
    const malformed = new SparqlJsonRowsParser();
    assert.throws(
      () => malformed.push(`{"head":{},"results":{"bindings":[{},${invalid},{}]}}`),
      /unexpected .* in bindings array/,
    );
  }
});

for (const [kind, accessor] of [['getter', { get() {} }], ['setter', { set() {} }]]) {
  function withAccessor(key, check) {
    const original = Object.getOwnPropertyDescriptor(Object.prototype, key);
    try {
      Object.defineProperty(Object.prototype, key, { configurable: true, ...accessor });
      check();
    } finally {
      if (original) Object.defineProperty(Object.prototype, key, original);
      else delete Object.prototype[key];
    }
  }

  test(`SELECT preserves a typed literal with an inherited datatype ${kind}`, async (t) => {
    const store = await SparqStore.fromString('', 'turtle');
    t.after(() => store.free());
    const query = 'SELECT ?x WHERE { VALUES ?x { 42 } }';
    const json = store.queryJson(query);
    const expected = JSON.parse(json).results.bindings;
    withAccessor('datatype', () => {
      assert.equal(store.query(query)[0].get('x').datatype.value, 'http://www.w3.org/2001/XMLSchema#integer');
      assert.deepEqual(new SparqlJsonRowsParser().push(json), expected);
    });
  });

  test(`grouped literals keep own annotations with inherited ${kind}s`, (t) => {
    const rows = Array.from({ length: 100 }, (_, i) => ({
      x: i % 2 ? { type: 'literal', value: 'a', datatype: 'urn:t' }
        : { type: 'literal', value: 'نص', 'xml:lang': 'ar', 'its:dir': 'rtl' },
    }));
    for (const key of ['datatype', 'xml:lang', 'its:dir']) {
      withAccessor(key, () => {
        const { matches } = parseCompactBatch(t, rows);
        assert.ok(matches < rows.length);
      });
    }
  });
}

test('SparqlJsonRowsParser decodes simple terms directly and declines other JSON shapes', (t) => {
  const head = '{"head":{"vars":["s","o"]},"results":{"bindings":[';
  const iri = { type: 'uri', value: 'urn:名前' };
  const plain = { type: 'literal', value: '},]}} 😃' };
  const rows = [
    { s: iri, o: plain },
    { s: { type: 'bnode', value: 'b0' } },
    { o: { type: 'literal', value: '' }, s: { type: 'literal', value: '7', datatype: 'urn:number' } },
    { s: iri, o: plain },
  ];
  const simple = JSON.stringify(rows).slice(1, -1);
  const parse = t.mock.method(JSON, 'parse');
  const parser = new SparqlJsonRowsParser();
  const first = parser.push(head + simple);
  assert.deepEqual(first, rows);
  assert.notEqual(first[0].s, first[3].s);
  assert.equal(parse.mock.callCount(), 0);
  // Decline a complex row after a valid prefix, then resume at the next chunk.
  const tagged = { type: 'literal', value: 'bonjour', 'xml:lang': 'fr', 'its:dir': 'ltr' };
  const prefix = [rows[0], { s: iri, o: tagged }];
  const compact = JSON.stringify(prefix).slice(1, -1);
  const general = [
    {},
    { s: { type: 'literal', value: 'escape " \\ \n', datatype: 'urn:t"u' }, o: iri },
    { o: { ...iri, 'xml:lang': 'fr' } },
    { o: { ...iri, datatype: 'urn:t' } },
    { o: { ...plain, 'xml:lang': 'fr', 'its:dir': 'unknown' } },
    { o: { ...plain, 'its:dir': 'rtl' } },
    { o: { ...plain, 'xml:lang': 'fr', datatype: 'urn:t' } },
    { o: { ...plain, 'xml:lang': 'fr--FR' } },
    { o: { ...plain, 'xml:lang': 'a"b' } },
    { ['__proto__']: iri, constructor: plain },
    { 999: iri },
    { s: { type: 'triple', value: { subject: iri, predicate: iri, object: plain } } },
  ];
  for (const row of general) {
    const before = parse.mock.callCount();
    assert.deepEqual(parser.push(`,${compact},${JSON.stringify(row)}`), [...prefix, row]);
    assert.equal(parse.mock.callCount(), before + 1);
    assert.equal(parse.mock.calls[before].arguments[0], JSON.stringify([row]), 'skip the decoded prefix');
  }
  const escaped = { s: { type: 'literal', value: 'escape " \\ \n' }, o: iri };
  assert.deepEqual(parser.push(`,${JSON.stringify(escaped)}`), [escaped]);
  assert.equal(parse.mock.calls.at(-1).arguments[0], JSON.stringify(escaped.s.value));
  const duplicate = `{"s":${JSON.stringify(iri)},"s":${JSON.stringify(plain)}}`;
  assert.deepEqual(parser.push(`,${duplicate}`), [{ s: plain }]);
  const large = { s: { type: 'literal', value: 'x'.repeat(256 * 1024) } };
  const largeJson = JSON.stringify(large);
  const prior = parse.mock.callCount();
  assert.deepEqual(parser.push(`,${largeJson}`), [large]);
  assert.equal(parse.mock.callCount(), prior + 1, 'avoid retaining oversized chunks in short captures');
  assert.equal(parse.mock.calls[prior].arguments[0].length, largeJson.length, 'parse the row without adding array brackets');

  const before = parse.mock.callCount();
  assert.deepEqual(parser.push(`,${simple}]}}`), rows);
  assert.equal(parse.mock.callCount(), before);
  parse.mock.restore();

  // A raw control character in an otherwise simple field is invalid JSON.
  const invalid = '{"s":{"type":"literal","value":"a\nb"}}';
  assert.throws(() => new SparqlJsonRowsParser().push(`${head}${simple},${invalid}]}}`), SyntaxError);

  // Compare both sides of every split to the row sequence from a whole JSON document.
  const doc = head + simple + ']}}';
  const expected = JSON.parse(doc).results.bindings;
  for (let i = 0; i <= doc.length; i++) {
    const split = new SparqlJsonRowsParser();
    assert.deepEqual([...split.push(doc.slice(0, i)), ...split.push(doc.slice(i))], expected, `split at ${i}`);
  }
});

test('SparqlJsonRowsParser reuses verified fields without assuming a fixed row layout', (t) => {
  const head = '{"head":{"vars":["s","o"]},"results":{"bindings":[';
  const first = { s: { type: 'uri', value: 'urn:x' }, o: { type: 'literal', value: 'a' } };
  const second = { s: { type: 'uri', value: 'urn:名前' }, o: { type: 'literal', value: '},]}} 🙂' } };
  const typed = { ...first, o: { ...first.o, datatype: 'urn:t' } };
  const rows = [typed, { ...second, o: { ...second.o, datatype: 'urn:t' } }, typed];
  const doc = head + JSON.stringify(rows).slice(1) + '}}';
  const exec = t.mock.method(RegExp.prototype, 'exec');
  const parsed = new SparqlJsonRowsParser().push(doc);
  exec.mock.restore();
  assert.deepEqual(parsed, rows);
  assert.notEqual(parsed[0].s, parsed[2].s);
  const fields = exec.mock.calls.filter(call => call.this.sticky && call.result);
  assert.equal(fields.length, 6, 'match each field once');
  assert.equal(fields.filter(({ result }) => result[0].includes('":{"type":')).length, 2,
    'capture the repeated field layout only on the first row');
  assert.deepEqual(fields.slice(2).map(({ result }) => result.slice(1)), [
    [second.s.value], [second.o.value], [first.s.value], [first.o.value],
  ]);

  // After a common prefix, compare with the general decoder even if a field
  // changes shape, is omitted, or repeats an earlier name.
  const { s, o } = first;
  for (const row of [
    { s }, { o, s }, { s, x: o }, { s, other: o }, { s, o: { type: 'bnode', value: 'b' } },
    { s, o: { ...o, value: '' } }, { s, o: { ...o, datatype: 'urn:t' } },
    { s, o: { ...o, 'xml:lang': 'de' } }, { s, o: { ...o, value: 'a"b' } },
    { s, o: { ...o, value: 'a\\b' } }, { s, o: { ...o, value: 'a\nb' } },
    { s, ['__proto__']: o }, {},
  ]) {
    const input = head + JSON.stringify([first, row, second]).slice(1) + '}}';
    assert.deepEqual(new SparqlJsonRowsParser().push(input), JSON.parse(input).results.bindings);
  }
  const changed = { s, o: { ...o, datatype: 'urn:x' } };
  const varied = head + JSON.stringify([typed, changed, first, typed]).slice(1) + '}}';
  assert.deepEqual(new SparqlJsonRowsParser().push(varied), JSON.parse(varied).results.bindings);
  const prefix = head + JSON.stringify(first) + ',';
  const duplicate = prefix + `{"o":${JSON.stringify(s)},"o":${JSON.stringify(o)}}]}}`;
  const parse = t.mock.method(JSON, 'parse');
  assert.deepEqual(new SparqlJsonRowsParser().push(duplicate), [first, { o }]);
  assert.equal(parse.mock.callCount(), 1, 'leave duplicate names to JSON.parse');
  parse.mock.restore();
  const missingComma = prefix + `{"s":${JSON.stringify(s)}"o":${JSON.stringify(o)}}]}}`;
  assert.throws(() => new SparqlJsonRowsParser().push(missingComma), SyntaxError);
  const invalid = prefix + '{"s":{"type":"uri","value":"a\nb"}}]}}';
  assert.throws(() => new SparqlJsonRowsParser().push(invalid), SyntaxError);
});

function bindingsDoc(bindings) {
  return JSON.stringify({ head: {}, results: { bindings } });
}

function trackBatch(t, input) {
  const parse = t.mock.method(JSON, 'parse');
  const exec = t.mock.method(RegExp.prototype, 'exec');
  const result = new SparqlJsonRowsParser().push(input);
  exec.mock.restore();
  parse.mock.restore();
  const parsed = parse.mock.calls.map(call => call.arguments[0]);
  const matches = exec.mock.calls.filter(call => call.this.sticky);
  const groups = matches.map(call => call.result).filter(match => match?.[0].includes('}},{'));
  return { result, parsed, matches: matches.length, groups };
}

function parseCompactBatch(t, rows) {
  const { result, parsed, matches } = trackBatch(t, bindingsDoc(rows));
  assert.deepEqual(parsed, []);
  assert.deepEqual(result, rows);
  return { result, matches };
}

function checkFallback(t, doc, suffix) {
  const { result, parsed } = trackBatch(t, doc);
  assert.deepEqual(result, JSON.parse(doc).results.bindings);
  assert.deepEqual(parsed, suffix ? [suffix] : []);
}

// Feed the same document through the public cursor so RDF conversion and
// binding order are checked even for layouts the engine rarely emits.
async function checkCursor(t, doc) {
  const expected = JSON.parse(doc).results.bindings.map(row =>
    Object.entries(row).map(([name, term]) => [name, termFromSparqlJson(term)]));
  const store = await SparqStore.empty();
  const next = t.mock.method(QueryChunks.prototype, 'next', () => undefined);
  next.mock.mockImplementationOnce(() => doc);
  try {
    const rows = store.query('SELECT * WHERE {}');
    assert.deepEqual(rows.map(row => [...row].map(([v, term]) => [v.value, term])), expected);
  } finally {
    next.mock.restore();
    store.free();
  }
}

test('compact language literals reuse only the exact tag and direction of a repeated field', async (t) => {
  const plain = { type: 'literal', value: 'نص' };
  const tagged = { ...plain, 'xml:lang': 'ar-EG' };
  const rtl = { ...tagged, 'its:dir': 'rtl' };
  for (const term of [tagged, rtl]) {
    const rows = Array.from({ length: 96 }, (_, i) => ({ x: { ...term, value: String(i) } }));
    const { result, matches } = parseCompactBatch(t, rows);
    assert.ok(matches < rows.length, 'match adjacent rows together');
    assert.notEqual(result[0].x, result[1].x);
    // Include the end of a group and the final partial group.
    for (const [index, changed] of [
      [2, { ...term, 'xml:lang': 'ar-SA' }], [4, tagged], [5, { ...tagged, 'its:dir': 'ltr' }],
      [7, plain], [9, { ...plain, datatype: 'urn:t' }], [rows.length - 1, rtl],
    ]) {
      const varied = rows.slice();
      varied[index] = { x: changed };
      parseCompactBatch(t, varied);
      await checkCursor(t, bindingsDoc(varied));
    }
  }
});

test('changing literal annotations still allow adjacent rows to be decoded together', async (t) => {
  const variants = [
    {}, { datatype: 'urn:t(a|b)' }, { 'xml:lang': 'de-AT' },
    { 'xml:lang': 'ar', 'its:dir': 'rtl' }, { 'xml:lang': 'ar', 'its:dir': 'ltr' },
    { datatype: 'urn:字' },
  ];
  const literal = (value, i) => ({ type: 'literal', value, ...variants[i % variants.length] });
  for (const change of [1, 9]) {
    const rows = Array.from({ length: 107 }, (_, i) => ({
      'x.': literal('text ' + i, i < change ? 0 : i),
      middle: { type: 'bnode', value: 'b' + i },
      y: literal(i % 2 ? '' : '🙂', i < 15 ? 1 : i + 1),
      end: literal('end ' + i, 2),
    }));
    const { matches } = parseCompactBatch(t, rows);
    assert.ok(matches < rows.length, 'reuse the layout across annotation changes');
    await checkCursor(t, bindingsDoc(rows));

    // Repeat the changed row so the next match exposes any stale name or kind.
    const { 'x.': x, ...rest } = rows[22];
    for (const [different, fallback] of [
      [{ xa: x, ...rest }, true],
      [{ ...rows[22], middle: x }, false],
      [{ ...rows[22], 'x.': rest.middle }, false],
      [{ ...rows[22], extra: x }, true],
      [{ ...rows[22], y: { ...x, 'its:dir': 'other' } }, true],
      [{ ...rows[22], y: { ...x, 'xml:lang': 'a"b' } }, true],
      [{ ...rows[22], y: { ...x, 'xml:lang': 'en--GB' } }, true],
    ]) {
      const varied = rows.slice().fill(different, 22, 24);
      checkFallback(t, bindingsDoc(varied), fallback && JSON.stringify(varied.slice(22)));
    }
    // A renamed field can duplicate a later column of the original layout.
    const original = JSON.stringify(rows[22]);
    const duplicate = original.replace('"x."', '"middle"');
    checkFallback(t, bindingsDoc(rows).replace(original, duplicate),
      JSON.stringify(rows.slice(22)).replace(original, duplicate));
  }
});

test('mixed term kinds share a row layout while preserving each term and fallback boundary', async (t) => {
  const variants = [
    { type: 'uri', value: '' }, { type: 'bnode', value: 'b' },
    { type: 'literal', value: '字' }, { type: 'literal', value: '', datatype: 'urn:dt' },
    { type: 'literal', value: 'نص', 'xml:lang': 'ar', 'its:dir': 'rtl' },
  ];
  for (const change of [1, 9]) {
    const rows = Array.from({ length: 107 }, (_, i) => ({
      'x.': variants[i < change ? 0 : i % variants.length],
      y: variants[i < 17 ? 2 + i % 3 : (i + 2) % variants.length],
      tail: { type: 'uri', value: 'urn:' + i },
    }));
    const { matches } = parseCompactBatch(t, rows);
    assert.ok(matches < rows.length, 'group rows even after the term kind changes');
    const doc = bindingsDoc(rows);
    await checkCursor(t, doc);

    // Try a duplicate on the first miss, on widening, and after both columns have changed.
    const secondMiss = rows.findIndex((row, i) => i > change && row['x.'].type !== 'uri');
    for (const [index, key, replacement] of [
      [change, '"x."', '"tail"'], [secondMiss, '"x."', '"tail"'], [23, '"x."', '"tail"'],
      [23, '"x."', '"xa"'], [23, '"literal"', '"typed-literal"'], [23, '"urn:dt"', '"urn:\\u0064t"'],
      [24, '"literal"', '"bnode"'],
    ]) {
      const original = JSON.stringify(rows[index]);
      const changed = original.replace(key, replacement);
      checkFallback(t, doc.replace(original, changed), JSON.stringify(rows.slice(index)).replace(original, changed));
    }
    const escaped = doc.replaceAll('"字"', '"a\\n"').replace('"urn:90"', '"urn:\\u00390"');
    assert.deepEqual(new SparqlJsonRowsParser().push(escaped), JSON.parse(escaped).results.bindings);
  }

  // Isolated changes should leave the surrounding groups capturing only values.
  const sparse = Array.from({ length: 160 }, (_, i) => ({ x: i % 12 === 5 ? variants[1] : variants[2] }));
  const { result, groups } = trackBatch(t, bindingsDoc(sparse));
  assert.deepEqual(result, sparse);
  assert.ok(groups.length > 0);
  for (const group of groups) assert.ok(group.slice(1).every(value => value === '字'));
});

test('sparse OPTIONAL bindings batch the remaining escaped or language-tagged rows', async (t) => {
  const tagged = { type: 'literal', value: 'écran', 'xml:lang': 'fr' };
  const escaped = { type: 'literal', value: '24"\nHD' };
  const brand = { type: 'uri', value: 'urn:brand' };
  for (const name of [tagged, escaped]) {
    const full = { name, brand };
    // Change the layout immediately or after a complete group.
    for (const [index, changed] of [
      [1, { name }], [6, { name, color: brand }], [1, { brand, name }], [6, { ...full, color: name }],
    ]) {
      const suffix = Array.from({ length: 80 }, (_, i) => i % 2 ? full : changed);
      const doc = bindingsDoc([...Array(index).fill(full), ...suffix]);
      const { result, parsed, matches } = trackBatch(t, doc);
      assert.deepEqual(result, JSON.parse(doc).results.bindings);
      assert.ok(matches < suffix.length, 'stop matching individual fields after the layout changes');
      assert.deepEqual(parsed.filter(s => s.startsWith('[')), [JSON.stringify(suffix)]);
      await checkCursor(t, doc);
    }
  }

  // The first row can outgrow the layout before an OPTIONAL column disappears.
  const row = value => ({ s: brand, name: tagged, brand, body: { type: 'literal', value } });
  const limit = 'x'.repeat(1024 - JSON.stringify(row('')).length);
  for (const [value, from] of [[limit.repeat(2), 0], [limit, 1], [limit + 'x', 0]]) {
    const first = row(value);
    const rows = [first, { s: brand, name: tagged, body: first.body }, first];
    const doc = bindingsDoc(rows);
    checkFallback(t, doc, JSON.stringify(rows.slice(from)));
    await checkCursor(t, doc);
  }
});

test('wide rows switch to batch decoding when columns start varying', async (t) => {
  const iri = { type: 'uri', value: 'urn:x' };
  const tagged = { type: 'literal', value: 'salut', 'xml:lang': 'fr' };
  const wide = (width, offset) => Object.fromEntries(Array.from({ length: width }, (_, j) =>
    ['v' + j, (j + offset) % 2 ? iri : tagged]));
  const stable = wide(16, 0);
  const rows = Array(48).fill(stable);
  parseCompactBatch(t, rows);
  for (const [index, changed] of [
    [1, wide(16, 1)],
    [9, { ...stable, v15: tagged }],
    [9, { ...stable, v14: { ...tagged, 'xml:lang': 'en' } }],
  ]) {
    const varied = rows.map((row, i) => i >= index && (i - index) % 2 === 0 ? changed : row);
    const doc = bindingsDoc(varied);
    checkFallback(t, doc, JSON.stringify(varied.slice(index)));
    await checkCursor(t, doc);
  }
  // A wide first row may itself be too large to record a complete layout.
  const oversized = [wide(32, 0), wide(32, 1), wide(32, 0)];
  checkFallback(t, bindingsDoc(oversized), JSON.stringify(oversized));
});

test('long escaped rows use one batch parse from the first oversized match', async (t) => {
  const row = value => ({ s: { type: 'uri', value: 'urn:s' }, text: { type: 'literal', value } });
  const long = Array.from({ length: 12 }, (_, i) => row('line\n'.repeat(300) + i));
  // Exercise layout discovery, a known field and a group after a compact prefix.
  for (const prefix of [0, 1, 6]) {
    const doc = bindingsDoc([...Array(prefix).fill(row('short')), ...long]);
    checkFallback(t, doc, JSON.stringify(long));
    await checkCursor(t, doc);
  }
  const limit = '\n' + 'x'.repeat(1024 - JSON.stringify(row('\n')).length);
  const rows = [row(limit), row(limit + 'x')];
  const { result, parsed } = trackBatch(t, bindingsDoc(rows));
  assert.deepEqual(result, rows);
  assert.deepEqual(parsed, [JSON.stringify(limit), JSON.stringify(rows.slice(1))]);
});

test('escaped term values preserve grouped decoding and JSON fallback boundaries', async (t) => {
  const special = ['a"b', 'x\\y', 'line\n\r\t', '\b\f\0\x1f', '\\n', '🙂"},{', '字', '\ud800', ''];
  const term = (type, value) => ({ type, value });
  const rows = Array.from({ length: 103 }, (_, i) => ({
    s: term('uri', 'urn:' + i),
    label: { ...term('literal', special[i % special.length]), ...(i % 2 ? { 'xml:lang': 'fr' } : {}) },
    tail: term('literal', i === 17 ? '"late"' : String(i)),
  }));
  // Include escapes JSON.stringify normally leaves as literal characters.
  const doc = bindingsDoc(rows).replace('"urn:0"', '"urn:\\u0030"')
    .replace('"字"', '"\\u5b57"').replace('🙂', '\\ud83d\\ude42').replace('"18"', '"a\\/b"');
  const expected = JSON.parse(doc).results.bindings;
  const { result, parsed, matches } = trackBatch(t, doc);
  assert.deepEqual(result, expected);
  assert.ok(parsed.every(s => s.startsWith('"') && s.includes('\\')), 'only parse escaped scalars');
  assert.ok(matches < rows.length, 'match adjacent rows');
  await checkCursor(t, doc);

  // A backslash outside the value must not enable escapes in keys or metadata.
  const row = JSON.stringify(rows[17]);
  for (const changed of [
    row.replace('"tail"', '"\\u0074ail"'),
    row.replace('"fr"', '"f\\u0072"'),
    row.replace('"tail"', '"s"'),
  ]) {
    const input = doc.replace(row, changed);
    const { result, parsed } = trackBatch(t, input);
    assert.deepEqual(result, JSON.parse(input).results.bindings);
    assert.deepEqual(parsed.filter(s => s.startsWith('[')),
      ['[' + input.slice(input.indexOf(changed), -2)]);
  }
  for (const bad of ['\\q', '\\u0', '\\uD800\\uZZZZ', '\n']) {
    assert.throws(() => new SparqlJsonRowsParser().push(doc.replace('\\u5b57', bad)), SyntaxError);
  }
});

test('large fields never compile their text as a pattern', (t) => {
  const name = '(x|y)+'.repeat(4000);
  const rows = ['a', 'b'].map(value => ({ [name]: { type: 'literal', value } }));
  const tagged = rows.map(row => ({ [name]: { ...row[name], 'xml:lang': 'fr' } }));
  const patterns = t.mock.method(globalThis, 'RegExp');
  parseCompactBatch(t, rows);
  checkFallback(t, bindingsDoc(tagged), JSON.stringify(tagged));
  patterns.mock.restore();
  assert.equal(patterns.mock.callCount(), 0);
});

test('short batches reuse field matchers without compiling a pattern per column', (t) => {
  const rows = ['a', 'b', 'c'].map(value => ({
    s: { type: 'uri', value },
    o: { type: 'literal', value, 'xml:lang': value },
  }));
  const patterns = t.mock.method(globalThis, 'RegExp');
  parseCompactBatch(t, rows);
  patterns.mock.restore();
  assert.equal(patterns.mock.callCount(), 0);
});

test('a repeated compact layout matches whole rows and declines a different field', (t) => {
  const name = 'a.*[b](c)?^$+{|}🙂';
  const type = 'urn:型/(a|b)+[.]$';
  const row = value => ({
    [name]: { type: 'uri', value },
    o: { type: 'literal', value: 'text ' + value, datatype: type },
    end: { type: 'bnode', value: 'x' },
  });
  const rows = Array.from({ length: 80 }, (_, i) => row(['', '字🙂},]', 'urn:a'][i % 3]));
  // An extra field must fall back to individual field checks without losing the compact prefix.
  const { result, matches } = parseCompactBatch(t, [...rows, { ...rows[0], extra: rows[0].o }]);
  assert.ok(matches <= rows.length + 9, 'after reading the layout, match the fields together');
  assert.notEqual(result[0].o, result[3].o);

  const first = rows[0];
  for (const changed of [
    row('a"b'), row('a\\b'), row('a\nb'),
    { ...first, o: { ...first.o, datatype: 'urn:other' } },
    { ...first, o: { type: 'literal', value: 'salut', 'xml:lang': 'fr' } },
    { ...first, end: { type: 'uri', value: 'urn:x' } },
    { [name.toUpperCase()]: first[name], o: first.o, end: first.end },
    { [name]: first[name], o: first.o }, {},
  ]) {
    const text = bindingsDoc([first, first, changed, ...rows]);
    assert.deepEqual(new SparqlJsonRowsParser().push(text), JSON.parse(text).results.bindings);
  }
  const invalid = bindingsDoc([first, first, row('bad'), ...rows]).replace('bad', '\x1f');
  assert.throws(() => new SparqlJsonRowsParser().push(invalid), SyntaxError);
});

test('compact results match adjacent rows together and resume at the first mismatch', (t) => {
  const rows = Array.from({ length: 99 }, (_, i) => ({
    s: { type: 'uri', value: 'urn:' + i },
    o: { type: 'literal', value: i % 3 ? '字 ' + i : '', datatype: 'urn:[t]' },
  }));
  const { matches } = parseCompactBatch(t, rows);
  assert.ok(matches < rows.length, 'use fewer matches than rows on a uniform batch');

  // Change one row at different positions, including the tail of a group.
  for (const [index, changed] of [
    [2, { ...rows[2], extra: rows[2].s }],
    [3, { o: rows[3].o }],
    [4, { ...rows[4], o: { type: 'literal', value: 'a"b' } }],
    [5, { ...rows[5], o: { ...rows[5].o, datatype: 'urn:t' } }],
    [6, { x: rows[6].s, o: rows[6].o }],
    [9, { ...rows[9], ['__proto__']: rows[9].s }],
    [rows.length - 2, {}],
  ]) {
    const varied = rows.slice();
    varied[index] = changed;
    const input = bindingsDoc(varied);
    assert.deepEqual(new SparqlJsonRowsParser().push(input), JSON.parse(input).results.bindings);
  }
  const input = bindingsDoc(rows);
  const parser = new SparqlJsonRowsParser();
  const split = input.indexOf(JSON.stringify(rows[7]));
  assert.deepEqual([...parser.push(input.slice(0, split - 1)), ...parser.push(input.slice(split - 1))], rows);
  for (const index of [3, 5, 9]) {
    const comma = input.indexOf(JSON.stringify(rows[index + 1])) - 1;
    const invalid = input.slice(0, comma) + 'x' + input.slice(comma + 1);
    assert.throws(() => new SparqlJsonRowsParser().push(invalid), /unexpected .* in bindings array/);
    const missingBrace = input.slice(0, comma - 1) + 'x' + input.slice(comma);
    assert.throws(() => new SparqlJsonRowsParser().push(missingBrace), SyntaxError);
  }
});

test('single-column batches share field checks and preserve mixed rows and chunk boundaries', (t) => {
  for (const [name, type, extra] of [
    ['s', 'uri'],
    ['a.*[b]?🙂', 'literal', { datatype: 'urn:(x)+|y' }],
    ['7', 'bnode'],
  ]) {
    const row = value => ({ [name]: { type, value, ...extra } });
    const rows = Array.from({ length: 175 }, (_, i) => row(['', 'a}},{}', '字🙂', String(i)][i % 4]));
    const { result, matches } = parseCompactBatch(t, rows);
    assert.notEqual(result[0][name], result[4][name]);
    assert.ok(matches < rows.length, 'avoid matching each value separately on a uniform column');

    const input = bindingsDoc(rows);
    const split = input.indexOf(JSON.stringify(rows[151]));
    for (const offset of [-1, 0, 1, 2]) {
      const parser = new SparqlJsonRowsParser();
      assert.deepEqual(parser.push(input.slice(0, split + offset)), rows.slice(0, 151));
      assert.deepEqual(parser.push(input.slice(split + offset)), rows.slice(151));
    }
    // An extra field at the end of a group still fits the compact field parser.
    const extraField = rows.slice();
    extraField[5] = { ...rows[5], other: rows[5][name] };
    parseCompactBatch(t, extraField);

    for (const [index, changed] of [
      [2, {}], [3, { x: rows[3][name] }],
      [5, row('a"b')], [6, row('a\\nb')], [7, row('line\nbreak')],
      [8, { [name]: { type: 'literal', value: 'v', datatype: 'urn:(x)+|z' } }],
      [rows.length - 1, { [name]: { type: 'literal', value: 'v', 'xml:lang': 'en' } }],
    ]) {
      const varied = rows.slice();
      varied[index] = changed;
      const text = bindingsDoc(varied);
      assert.deepEqual(new SparqlJsonRowsParser().push(text), JSON.parse(text).results.bindings);
    }
    const broken = input.slice(0, split - 1) + 'x' + input.slice(split);
    assert.throws(() => new SparqlJsonRowsParser().push(broken), /unexpected .* in bindings array/);
    const control = input.replace('"151"', '"a\x1fb"');
    assert.throws(() => new SparqlJsonRowsParser().push(control), SyntaxError);
  }
});
