import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Bindings, DataFactory as DF, SparqStore, termFromSparqlJson } from '../dist/index.js';
import { asBinding, bindingsFromRow, compactRow } from '../dist/bindings.js';
import { rdfRowsParser } from '../dist/sparql.js';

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

  const [compact] = rdfRowsParser(compactRow).push(
    JSON.stringify({ results: { bindings: [{ x: uri('urn:x'), y: uri('urn:y') }] } }),
  );
  const row = asBinding(compact);
  const values = row.values();
  assert.equal(values.next().value, row.get('x'));
  const [, pair] = row.entries();
  const original = pair[1];
  pair[1] = DF.namedNode('urn:changed');
  assert.equal(values.next().value, original, 'an active value iterator keeps its snapshot');
  assert.equal(row.get('y'), pair[1]);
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
  const prefix = '(<urn:a> 123) (<urn:b> 456) (UNDEF <urn:c>) (<urn:a> 123) (<urn:d> "salut"@fr) (<urn:d> "نص"@ar--rtl)';
  for (const suffix of ['', '(<urn:d> "a\\nb"@fr)', '(<urn:d> "a\\nb")', '(UNDEF UNDEF)']) {
    const query = `SELECT * WHERE { VALUES (?s ?o) { ${prefix} ${suffix} (<urn:e> "end") } }`;
    const json = JSON.parse(store.queryJson(query)).results.bindings;
    const expected = json.map(row => Object.entries(row).map(([name, term]) =>
      [DF.variable(name), termFromSparqlJson(term)]));
    const { result: rows, converted } = trackJsonConversions(t, () => store.query(query));
    assert.deepEqual(converted, []);
    assert.deepEqual(rows.map(row => [...row]), expected);
    assert.deepEqual(rows.map(row => row.size), expected.map(row => row.length));
    assert.deepEqual(rows[0].get('s'), DF.namedNode('urn:a'));
    assert.deepEqual(rows[1].get('o'), DF.literal('456', DF.namedNode('http://www.w3.org/2001/XMLSchema#integer')));
    assert.deepEqual(rows.at(-1).get('o'), DF.literal('end'));
    assert.notEqual(rows[0].get('s'), rows[3].get('s'));
  }

  // A binding whose name is inherited still starts the general suffix.
  const query = 'SELECT * WHERE { VALUES (?s ?constructor) { (<urn:a> UNDEF) (UNDEF UNDEF) (UNDEF "x") (<urn:e> UNDEF) } }';
  const { result, converted } = trackJsonConversions(t, () => store.query(query));
  assert.deepEqual(converted, ['x', 'urn:e']);
  assert.equal(result[1].size, 0);
  assert.equal(result[2].get('constructor').value, 'x');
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

function checkEntryReads(row, ref, pending = row.entries(), pairs = [...row]) {
  const keys = [...row.keys()];
  assert.deepEqual(pairs, [...ref]);
  assert.deepEqual(keys, [...ref.keys()]);
  for (const [i, pair] of pairs.entries()) {
    const name = pair[0].value;
    assert.equal(keys[i], pair[0]);
    assert.equal(row.get(name), pair[1]);
    pair[0] = DF.variable('edited');
    pair[1] = DF.literal(name);
    assert.equal(pending.next().value, pair);
    assert.equal(row.get(name), pair[1], 'the original name still selects this pair');
    assert.equal(row.get('edited'), undefined);
  }
  assert.ok(pending.next().done);
  assert.deepEqual([...row.values()], pairs.map(([, term]) => term));
}

test('cursor entry iteration reuses the ordered pairs of empty and singleton rows', (t) => {
  for (const names of [[], ['x'], ['0'], ['length'], ['__proto__'], ['constructor'], ['2', '1'], ['x', 'length', 'y']]) {
    const input = Object.fromEntries(names.map(name => [name, { type: 'uri', value: 'urn:' + name }]));
    const entries = Object.entries(input).map(([name, term]) => [DF.variable(name), termFromSparqlJson(term)]);
    const ref = new Bindings(entries);
    const compact = Object.fromEntries(entries.map(([v, term]) => [v.value, term.value]));
    Object.setPrototypeOf(compact, { inherited: 'urn:ignored' });
    for (const row of [bindingsFromRow({ ...input }), asBinding(compactRow(compact, entries.length))]) {
      const copies = t.mock.method(Object, 'values');
      const pending = row.entries();
      const pairs = [...row];
      copies.mock.restore();
      if (names.length <= 1) assert.equal(copies.mock.callCount(), 0, 'avoid copying the entry list');
      checkEntryReads(row, ref, pending, pairs);
    }
  }
});

function* matchedCursorRows() {
  for (const names of [['s'], ['x', 'y'], ['s', 'p', 'o'], ['length', '10', '2', 'x.y']]) {
    // Preserve the wire order here. Integer names enumerate first in parsed JSON.
    const count = 130;
    const rows = Array.from({ length: count }, (_, i) => '{' + names.map(name =>
      `"${name}":${JSON.stringify({ type: 'uri', value: `urn:${i}:${name}` })}`).join(',') + '}');
    // Change the projection, return to the original, then force a general JSON suffix.
    const other = '{"b":{"type":"bnode","value":"b"},"a":{"type":"literal","value":"a"}}';
    rows.push(...Array(80).fill(other), ...rows.slice(0, 8),
      '{"constructor":{"type":"uri","value":"urn:end"},"s":{"type":"literal","value":"end"}}');
    const doc = `{"results":{"bindings":[${rows.join(',')}]}}`;
    const decoded = rdfRowsParser(compactRow).push(doc).map(asBinding);
    const expected = JSON.parse(doc).results.bindings;
    assert.equal(decoded.length, expected.length);
    // The first two rows establish the pattern.
    yield { names, decoded, expected, grouped: decoded.slice(2, count) };
  }
}

function checkColumnReuse(t, read) {
  const keys = t.mock.method(Object, 'keys');
  const checks = t.mock.method(Object, 'hasOwn');
  try {
    read();
  } finally {
    checks.mock.restore();
    keys.mock.restore();
  }
  assert.equal(checks.mock.callCount(), 0, 'reuse the verified names');
  assert.ok(keys.mock.callCount() <= 1, 'discover enumeration order once for the group');
}

test('matched cursor rows share column positions and keep their entries independent', (t) => {
  for (const { names, decoded, expected, grouped } of matchedCursorRows()) {
    const first = grouped[0].get(names[0]);
    const copies = t.mock.method(Object, 'values');
    checkColumnReuse(t, () => {
      for (const row of grouped) {
        row.entries();
        row.entries();
        row.get(names[0]);
      }
    });
    copies.mock.restore();
    assert.equal(copies.mock.callCount(), 0, 'iterate the ordered pairs directly');
    assert.equal(grouped[0].get(names[0]), first);
    assert.equal(grouped[0].get('constructor'), undefined);

    for (const [i, row] of decoded.entries()) {
      const ref = new Bindings(Object.entries(expected[i]).map(([name, term]) =>
        [DF.variable(name), termFromSparqlJson(term)]));
      checkEntryReads(row, ref);
    }
  }
});

test('matched cursor values and maps reuse the projection before pairing', (t) => {
  for (const { decoded, expected, grouped } of matchedCursorRows()) {
    const initial = new Map();
    checkColumnReuse(t, () => {
      for (const [i, row] of grouped.entries()) {
        initial.set(row, i % 2 ? [...row.toMap().values()] : [...row.values()]);
      }
    });
    for (const [i, row] of decoded.entries()) {
      const ref = Object.entries(expected[i]).map(([name, term]) => [name, termFromSparqlJson(term)]);
      const map = row.toMap();
      assert.deepEqual([...map], ref);
      const original = [...map.values()];
      if (initial.has(row)) assert.deepEqual(initial.get(row), original);
      const values = row.values();
      assert.equal(values.next().value, original[0]);
      const pairs = [...row];
      for (const [j, pair] of pairs.entries()) {
        assert.equal(pair[1], original[j]);
        pair[1] = DF.literal('edited');
      }
      assert.deepEqual([...values], original.slice(1), 'the suspended reader keeps its snapshot');
      assert.deepEqual([...row.values()], pairs.map(([, term]) => term));
    }
  }
});

test('cursor values visit terms on demand and preserve identity across pairing', (t) => {
  const uri = value => ({ type: 'uri', value });
  for (const [row, expected] of [
    [asBinding(compactRow({ x: 'urn:x', y: 'urn:y', z: 'urn:z' }, 3)), ['urn:x', 'urn:y', 'urn:z']],
    [asBinding(compactRow({ b: 'urn:b', 1: DF.literal('one'), c: 'urn:c' }, 3)), ['one', 'urn:b', 'urn:c']],
    [bindingsFromRow({ ['__proto__']: uri('urn:p'), constructor: uri('urn:c'), z: uri('urn:z') }),
      ['urn:p', 'urn:c', 'urn:z']],
  ]) {
    const values = row.values();
    const hasOwn = t.mock.method(Object, 'hasOwn');
    const first = values.next().value;
    hasOwn.mock.restore();
    assert.equal(hasOwn.mock.callCount(), 1, 'stop at the first own field');

    const other = row.values();
    assert.equal(other.next().value, first);
    const pairs = [...row];
    const original = pairs.map(([, term]) => term);
    assert.deepEqual(original.map(term => term.value), expected);
    assert.equal(first, original[0]);
    pairs[1][1] = DF.literal('changed');
    for (const iterator of [values, other]) {
      assert.equal(iterator.next().value, original[1]);
      assert.equal(iterator.next().value, original[2]);
      assert.ok(iterator.next().done);
    }
    assert.equal([...row.values()][1], pairs[1][1], 'a later iterator reads the exposed pairs');
  }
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
    assert.ok(row instanceof Bindings && row.equals(ref) && ref.equals(row));
    assert.deepEqual([...row], [...ref]);
    assert.equal(JSON.stringify(row), JSON.stringify(ref));
    assert.deepEqual([...row.keys()], [...ref.keys()]);
    assert.deepEqual([...row.values()], [...ref.values()]);
    const visited = [];
    row.forEach((value, key) => visited.push([key, value]));
    assert.deepEqual(visited, [...ref]);
    assert.deepEqual(row.toMap(), ref.toMap());
    for (const name of ['1', 'a', '__proto__', 'constructor', 'hasOwnProperty', 'toString']) {
      assert.equal(row.has(name), ref.has(name));
      assert.deepEqual(row.get(DF.variable(name)), ref.get(name));
    }
    const isLiteral = term => term.termType === 'Literal';
    const lexical = term => DF.literal(term.value);
    assert.deepEqual(row.filter(isLiteral), ref.filter(isLiteral));
    assert.deepEqual(row.map(lexical), ref.map(lexical));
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
