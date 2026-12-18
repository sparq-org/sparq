import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Bindings, DataFactory as DF, SparqStore, termFromSparqlJson } from '../dist/index.js';
import { asBinding, bindingsFromRow, compactRow } from '../dist/bindings.js';
import { rdfRowsParser } from '../dist/sparql.js';

function assertImmutableUpdates(source, x) {
  const y = [DF.variable('y'), DF.literal('y')];
  const other = new Bindings([y]);
  const both = new Bindings([x, y]);
  assert.deepEqual(source.delete('x'), new Bindings());
  assert.deepEqual(source.set(...y), both);
  assert.deepEqual(source.merge(other), both);
  assert.deepEqual(source.mergeWith(() => assert.fail(), other), both);
  assert.deepEqual([...source], [x]);
}

function assertBindingReads(row, ref) {
  assert.ok(row instanceof Bindings && row.equals(ref) && ref.equals(row));
  assert.deepEqual([...row], [...ref]);
  assert.equal(JSON.stringify(row), JSON.stringify(ref));
  assert.deepEqual([...row.keys()], [...ref.keys()]);
  assert.deepEqual([...row.values()], [...ref.values()]);
  const visited = [];
  row.forEach((value, key) => visited.push([key, value]));
  assert.deepEqual(visited, [...ref]);
  assert.deepEqual(row.toMap(), ref.toMap());
  const isLiteral = term => term.termType === 'Literal';
  const lexical = term => DF.literal(term.value);
  assert.deepEqual(row.filter(isLiteral), ref.filter(isLiteral));
  assert.deepEqual(row.map(lexical), ref.map(lexical));
}

test('immutable binding operations leave a subclass copy method alone', () => {
  class CustomBindings extends Bindings {
    copy() { return new CustomBindings(this); }
  }
  const x = [DF.variable('x'), DF.literal('x')];
  const source = new CustomBindings([x]);
  assertImmutableUpdates(source, x);
  assert.deepEqual([...source.copy()], [x]);
});

test('immutable updates work through a transparent proxy on cursor and iterable bindings', async (t) => {
  const store = await SparqStore.empty();
  t.after(() => store.free());
  const [row] = store.query('SELECT ?x WHERE { VALUES ?x { <urn:x> } }');
  const x = [DF.variable('x'), DF.namedNode('urn:x')];
  for (const source of [row, new Bindings([x])]) {
    assertImmutableUpdates(new Proxy(source, {}), x);
  }
});

for (const [scope, shouldWrap] of [
  ['ordinary objects', value => Object.prototype.toString.call(value) === '[object Object]'],
  ['objects except maps and sets', value =>
    value && typeof value === 'object' && !(value instanceof Map || value instanceof Set)],
]) {
  test(`SELECT bindings support recursive proxies for ${scope}`, async (t) => {
    function observe(value) {
      if (!shouldWrap(value)) return value;
      return new Proxy(value, {
        get(target, key, receiver) { return observe(Reflect.get(target, key, receiver)); },
      });
    }

    const store = await SparqStore.empty();
    t.after(() => store.free());
    const query = 'SELECT ?x WHERE { VALUES ?x { <urn:x> "salut"@fr } }';
    const expected = [DF.namedNode('urn:x'), DF.literal('salut', 'fr')];
    for (const rows of [store.query(query), [...store.queryBindingsStream(query)]]) {
      assert.equal(rows.length, expected.length);
      for (const [i, row] of rows.entries()) {
        const observed = observe(row);
        assert.notEqual(observed, row);
        assert.equal(observed.size, 1);
        assert.ok(observed.has('x'));
        const term = observed.get('x');
        assert.deepEqual(term, expected[i]);
        assert.equal(observed.toMap().get('x'), term);
        assert.equal(row.get('x'), term);
        assert.equal(observe(Object.create(row)).get('x'), term);
        const pair = [DF.variable('x'), expected[i]];
        const reference = new Bindings([pair]);
        assertBindingReads(observed, reference);
        assert.equal(observed.entries().next().value, row.entries().next().value);
        assert.equal(observed.keys().next().value, row.keys().next().value);
        assert.equal(observed.values().next().value, term);
        assert.equal(observed.get('x'), term);
        assertImmutableUpdates(observed, pair);
        Object.freeze(row);
        assert.equal(observed.get('x'), term);
        assert.equal(JSON.stringify(observed), JSON.stringify(reference));
        assert.deepEqual(Reflect.ownKeys({ ...observed }), ['type', 'entriesMap']);
      }
    }
  });
}

test('sparse numeric names use map-backed bindings for compact and general rows', async (t) => {
  const store = await SparqStore.fromString('', 'turtle');
  t.after(() => store.free());
  for (const query of [
    'SELECT ?999 WHERE { VALUES ?999 { <urn:a> <urn:b> } }',
    'SELECT * WHERE { VALUES (?1 ?999 ?other) { (1 <urn:b> "hi"@en) (2 <urn:c> UNDEF) } }',
    'SELECT * WHERE { VALUES (?x ?999) { (<urn:a> UNDEF) (<urn:b> <urn:c>) } }',
  ]) {
    const json = JSON.parse(store.queryJson(query)).results.bindings;
    const expected = json.map(row => new Bindings(Object.entries(row).map(([name, term]) =>
      [DF.variable(name), termFromSparqlJson(term)])));
    for (const rows of [store.query(query), [...store.queryBindingsStream(query)]]) {
      for (const [i, row] of rows.entries()) {
        const term = row.get('999');
        assert.deepEqual([...row], [...expected[i]]);
        assert.equal(row.get('999'), term);
        if (term) assert.deepEqual(row, expected[i], 'keep the map representation after reads');
      }
      assert.equal(rows.length, expected.length);
    }
    const maps = expected.map(b => b.toMap());
    assert.deepEqual(store.querySolutions(query), maps);
    assert.deepEqual([...store.querySolutionsStream(query)], maps);
  }
});

test('compact bindings defer IRI objects and preserve identity in every read order', () => {
  const uri = value => ({ type: 'uri', value });
  const inputs = [
    { x: uri('urn:x') },
    { x: uri('urn:x'), '2': uri('urn:x'), '1': uri('urn:字') },
    { x: uri('urn:x'), l: { type: 'literal', value: 'urn:x' }, b: { type: 'bnode', value: 'b' } },
  ];
  for (const input of inputs) {
    const doc = JSON.stringify({ results: { bindings: [input, input] } });
    const expected = bindingsFromRow({ ...input });
    for (const read of [
      row => row.get('x'),
      row => row.toMap().get('x'),
      row => [...row.values()][Object.keys(input).indexOf('x')],
      row => [...row.entries()].find(([v]) => v.value === 'x')[1],
    ]) {
      const parser = rdfRowsParser((terms, size) => {
        assert.equal(terms.x, input.x.value, 'pass the lexical IRI through the compact decoder');
        return asBinding(compactRow(terms, size));
      });
      const [row, other] = parser.push(doc);
      assert.equal(row.size, expected.size);
      assert.ok(row.has('x') && !row.has('constructor'));
      assert.equal(row.get('constructor'), undefined);
      const first = read(row);
      assert.deepEqual(first, DF.namedNode('urn:x'));
      assert.equal(row.get(DF.variable('x')), first);
      assert.equal(row.toMap().get('x'), first);
      assert.deepEqual([...row], [...expected]);
      assert.equal(row.get('x'), first);
      assert.notEqual(row.get('2'), first);
      assert.deepEqual(row, other);
      assert.deepEqual(row, expected);
      assert.notEqual(other.get('x'), first);
    }
  }
});

test('active value iterators read the current term of each exposed pair', async (t) => {
  const store = await SparqStore.empty();
  t.after(() => store.free());
  const rows = store.query(`SELECT ?x ?y WHERE {
    VALUES (?x ?y) { (<urn:x> <urn:y>) (<urn:x> "salut"@fr) }
  }`);
  assert.equal(rows.length, 2);
  for (const row of rows) {
    const values = row.values();
    assert.equal(values.next().value, row.get('x'));
    const [, pair] = row.entries();
    pair[1] = DF.namedNode('urn:changed');
    assert.equal(values.next().value, pair[1]);
    assert.equal(values.next().done, true);
    assert.equal(row.get('y'), pair[1]);
  }
});

test('repeated first-value reads reuse the cursor row order', () => {
  let scans = 0;
  const terms = new Proxy({ x: 'urn:x', y: 'urn:y' }, {
    ownKeys(target) {
      scans++;
      return Reflect.ownKeys(target);
    },
  });
  const row = asBinding(compactRow(terms, 2));
  const first = row.values().next().value;
  assert.equal(first.value, 'urn:x');
  scans = 0;
  assert.equal(row.values().next().value, first);
  assert.equal(scans, 0, 'reading the first value again must not enumerate every column');
});

test('cursor conversion visits own fields without allocating a key array', (t) => {
  const row = Object.create({ inherited: { type: 'literal', value: 'unused' } });
  row.hasOwnProperty = { type: 'uri', value: 'urn:own' };
  const keys = t.mock.method(Object, 'keys');
  const bindings = bindingsFromRow(row);
  keys.mock.restore();
  assert.equal(keys.mock.callCount(), 0);
  assert.equal(bindings.size, 1);
  assert.equal(bindings.get('hasOwnProperty').value, 'urn:own');
  assert.equal(bindings.has('inherited'), false);
});

// Only the fallback needs a second walk over the parsed JSON fields.
function trackJsonConversions(t, read) {
  const hasOwn = Object.hasOwn;
  const converted = [];
  const spy = t.mock.method(Object, 'hasOwn', (row, name) => {
    const own = hasOwn(row, name);
    if (own && row[name]?.type) converted.push(row[name].value);
    return own;
  });
  try {
    return { result: read(), converted };
  } finally {
    spy.mock.restore();
  }
}

test('SELECT builds compact RDF terms directly and converts only the general suffix', async (t) => {
  const store = await SparqStore.fromString('_:x <urn:p> "blank" .', 'turtle');
  t.after(() => store.free());
  const [blank] = store.query('SELECT ?s WHERE { ?s <urn:p> ?o }');
  assert.equal(blank.get('s').termType, 'BlankNode');
  const prefix = '(<urn:a> 123) (<urn:b> 456) (UNDEF <urn:c>) (<urn:a> 123)';
  for (const suffix of ['', '(<urn:d> "salut"@fr)', '(<urn:d> "a\\nb")', '(UNDEF UNDEF)']) {
    const query = `SELECT * WHERE { VALUES (?s ?o) { ${prefix} ${suffix} (<urn:e> "end") } }`;
    const json = JSON.parse(store.queryJson(query)).results.bindings;
    const expected = json.map(row => Object.entries(row).map(([name, term]) =>
      [DF.variable(name), termFromSparqlJson(term)]));
    const { result: rows, converted } = trackJsonConversions(t, () => store.query(query));
    const fallback = suffix ? json.slice(4) : [];
    assert.deepEqual(converted, fallback.flatMap(row => Object.values(row).map(term => term.value)));
    assert.deepEqual(rows.map(row => [...row]), expected);
    assert.deepEqual(rows.map(row => row.size), expected.map(row => row.length));
    assert.deepEqual(rows[0].get('s'), DF.namedNode('urn:a'));
    assert.deepEqual(rows[1].get('o'), DF.literal('456', DF.namedNode('http://www.w3.org/2001/XMLSchema#integer')));
    assert.deepEqual(rows.at(-1).get('o'), DF.literal('end'));
    assert.notEqual(rows[0].get('s'), rows[3].get('s'));
  }
});

test('a compact binding is ready before an unsupported term in the same chunk', async (t) => {
  const store = await SparqStore.fromString('', 'turtle');
  t.after(() => store.free());
  const query = 'SELECT * WHERE { VALUES ?x { <urn:x> <<( <urn:s> <urn:p> <urn:o> )>> } }';
  assert.equal([...store.queryJsonChunks(query)].length, 1);
  const rows = store.queryBindingsStream(query);
  const { result: first, converted } = trackJsonConversions(t, () => rows.next().value);
  assert.deepEqual(converted, []);
  assert.deepEqual(first.get('x'), DF.namedNode('urn:x'));
  assert.throws(() => rows.next(), /unsupported SPARQL JSON term type: triple/);
  assert.equal(rows.next().done, true);
});

test('cursor lookups use the term directly and iteration reuses each variable and pair', () => {
  const iri = { type: 'uri', value: 'urn:s' };
  const text = { type: 'literal', value: 'salut', 'xml:lang': 'fr' };
  for (const input of [{ s: iri }, { s: iri, o: text }, { ['__proto__']: text, 2: iri, constructor: iri }]) {
    const source = { ...input };
    const row = bindingsFromRow(source);
    const duplicate = bindingsFromRow({ ...input });
    const expected = Object.entries(input).map(([name, term]) => [DF.variable(name), termFromSparqlJson(term)]);
    for (const [v, term] of expected) {
      assert.deepEqual(row.get(v), term);
      assert.equal(source[v.value], row.get(v), 'keep the term in the cursor index');
    }
    assert.deepEqual([...row.values()], expected.map(([, term]) => term));
    const map = row.toMap();
    const entries = [...row];
    assert.deepEqual(entries, expected);
    assert.deepEqual(row, duplicate, 'reading keys does not affect structural equality');
    assert.deepEqual(row.toMap(), map);
    const next = [...row.entries()];
    const keys = [...row.keys()];
    const otherKeys = [...duplicate.keys()];
    for (const [i, [v, term]] of entries.entries()) {
      assert.equal(next[i], entries[i]);
      assert.equal(keys[i], v);
      assert.equal(row.get(v), term);
      assert.equal(map.get(v.value), term);
      assert.notEqual(otherKeys[i], v);
    }
  }
});

test('repeated equality checks reuse the ordered entries with independent iterators', async (t) => {
  const store = await SparqStore.empty();
  t.after(() => store.free());
  const [row, first, last, same] = store.query(`SELECT ?x ?y ?z WHERE {
    VALUES (?i ?x ?y ?z) { (1 1 2 3) (2 0 2 3) (3 1 2 0) (4 1 2 3) }
  } ORDER BY ?i`);
  const entries = row.entries();
  const head = entries.next().value;
  assert.equal(row.equals(first), false);
  const values = t.mock.method(Object, 'values');
  const hasOwn = t.mock.method(Object, 'hasOwn');
  const again = row.equals(first);
  hasOwn.mock.restore();
  values.mock.restore();
  assert.equal(again, false);
  assert.equal(values.mock.callCount(), 0, 'reuse the ordered entries on the left');
  assert.equal(hasOwn.mock.callCount(), 0, 'reuse the matching variable lookup on the right');
  assert.equal(row.equals(last), false);
  assert.equal(row.equals(same), true);
  assert.deepEqual([head, ...entries], [...same]);

  // Once a pair is exposed, reads and comparisons must see its current term.
  const pair = first.entries().next().value;
  pair[1] = head[1];
  assert.equal(first.get(head[0]), head[1]);
  assert.equal(row.equals(first), true);
});

test('SELECT reuses each decoded row index and agrees with iterable Bindings', async (t) => {
  const store = await SparqStore.fromString('', 'turtle');
  t.after(() => store.free());
  const query = `SELECT * WHERE {
    VALUES (?__proto__ ?constructor ?1 ?a ?hasOwnProperty) {
      (<urn:s> "x"@fr 0 1 true)
      (UNDEF "b" UNDEF 2 false)
      (UNDEF UNDEF UNDEF UNDEF UNDEF)
      (<urn:s> "x"@fr 0 1 true)
      (<urn:t> "x"@fr 0 1 true)
    }
  }`;
  const expected = JSON.parse(store.queryJson(query)).results.bindings.map(row =>
    new Bindings(Object.entries(row).map(([name, term]) => [DF.variable(name), termFromSparqlJson(term)])),
  );
  const maps = t.mock.method(globalThis, 'Map');
  const rows = store.query(query);
  maps.mock.restore();
  assert.equal(rows.length, expected.length);
  assert.equal(maps.mock.callCount(), 0, 'no second name index for query results');

  const extra = new Bindings([[DF.variable('a'), DF.literal('other')]]);
  for (const [i, row] of rows.entries()) {
    const ref = expected[i];
    assertBindingReads(row, ref);
    for (const name of ['1', 'a', '__proto__', 'constructor', 'hasOwnProperty', 'toString']) {
      assert.equal(row.has(name), ref.has(name));
      assert.deepEqual(row.get(DF.variable(name)), ref.get(name));
    }
    assert.deepEqual(row.set('a', DF.literal('new')), ref.set('a', DF.literal('new')));
    assert.deepEqual(row.delete('constructor'), ref.delete('constructor'));
    assert.deepEqual(row.merge(extra), ref.merge(extra));
    const combine = (a, b) => DF.literal(a.value + b.value);
    assert.deepEqual(row.mergeWith(combine, extra), ref.mergeWith(combine, extra));
    assert.deepEqual([...row], [...ref], 'updates leave the original untouched');
  }
  const [first, duplicate] = rows.filter(row => row.get('__proto__')?.value === 'urn:s');
  const other = rows.find(row => row.get('__proto__')?.value === 'urn:t');
  assert.ok(other);
  assert.notDeepEqual(first, other, 'different values remain visible to structural comparison');
  assert.notEqual(first.entries().next().value, duplicate.entries().next().value);

  // An external iterable can repeat a name and retain its input pairs.
  const replacement = [DF.variable('a'), DF.literal('last')];
  const copied = new Bindings([...first, replacement]);
  replacement[1] = DF.literal('edited');
  assert.equal(copied.size, first.size);
  assert.equal(copied.get('a').value, 'last');
  assert.deepEqual([...copied.keys()], [...first.keys()]);
});
