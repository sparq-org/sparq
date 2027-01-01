// SPARQL 1.1 builtins that the npm bundles enable beyond the lean default build: REGEX and
// REPLACE (`regex`), the hash functions (`digest`), NOW/RAND/UUID/STRUUID
// (`volatile-builtins`), plus the xsd:date constructor cast. Each one runs through BOTH
// published engines, the `--target web` build in wasm/ and the `--target nodejs` build in
// wasm-node/, so dropping a feature from either build script turns this red with the
// engine's "unsupported SPARQL function" error.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { describe, test } from 'node:test';

import { initSync, Store as WebStore } from '../wasm/sparq_wasm.js';

initSync({ module: readFileSync(new URL('../wasm/sparq_wasm_bg.wasm', import.meta.url)) });
const NodeStore = createRequire(import.meta.url)('../wasm-node/sparq_wasm.js').Store;

const XSD = 'http://www.w3.org/2001/XMLSchema#';
const PREFIX = `PREFIX xsd: <${XSD}> `;
const UUID_V4 = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

for (const [target, Store] of [['wasm', WebStore], ['wasm-node', NodeStore]]) {
  describe(`${target} SPARQL functions`, () => {
    const store = Store.load('<urn:s> <urn:p> "Concord" .', 'ntriples');
    // The single result row of a SELECT, as SPARQL JSON bindings keyed by variable.
    const row = (projection) => {
      const { results } = JSON.parse(store.query(`${PREFIX}SELECT ${projection} WHERE {}`));
      assert.equal(results.bindings.length, 1);
      return results.bindings[0];
    };

    test('REGEX and REPLACE', () => {
      assert.equal(store.ask('ASK { ?s ?p ?o FILTER(REGEX(?o, "^con", "i")) }'), true);
      assert.equal(store.ask('ASK { ?s ?p ?o FILTER(REGEX(?o, "^con")) }'), false);
      // Without special characters the browser build searches for the text itself.
      assert.equal(store.ask('ASK { ?s ?p ?o FILTER(REGEX(?o, "cor")) }'), true);
      assert.equal(store.ask('ASK { ?s ?p ?o FILTER(REGEX(?o, "Cor")) }'), false);
      assert.equal(store.ask('ASK { ?s ?p ?o FILTER(REGEX(?o, "Cor", "i")) }'), true);
      assert.equal(store.ask('ASK { ?s ?p ?o FILTER(REGEX(?o, "co.d")) }'), true);
      assert.equal(store.ask('ASK { ?s ?p ?o FILTER(REGEX(?o, "co.d", "q")) }'), false);
      assert.deepEqual(row('(REPLACE("Concord", "o", "0") AS ?v)').v, { type: 'literal', value: 'C0nc0rd' });
    });

    test('MD5, SHA1, SHA256, SHA384 and SHA512', () => {
      const hashes = {
        MD5: '900150983cd24fb0d6963f7d28e17f72',
        SHA1: 'a9993e364706816aba3e25717850c26c9cd0d89d',
        SHA256: 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad',
        SHA384:
          'cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7',
        SHA512:
          'ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f',
      };
      for (const [fn, digest] of Object.entries(hashes)) {
        assert.deepEqual(row(`(${fn}("abc") AS ?v)`).v, { type: 'literal', value: digest }, fn);
      }
    });

    test('NOW is the current xsd:dateTime and constant within a query', () => {
      const before = Math.floor(Date.now() / 1000) * 1000;
      const { a, b } = row('(NOW() AS ?a) (NOW() AS ?b)');
      const after = Date.now();
      assert.equal(a.datatype, `${XSD}dateTime`);
      assert.deepEqual(a, b);
      const t = Date.parse(a.value);
      assert.ok(t >= before && t <= after, `NOW() = ${a.value} outside [${before}, ${after}]`);
    });

    test('RAND is a fresh xsd:double in [0, 1)', () => {
      const values = Object.values(row('(RAND() AS ?a) (RAND() AS ?b) (RAND() AS ?c)'));
      for (const v of values) {
        assert.equal(v.datatype, `${XSD}double`);
        const x = Number(v.value);
        assert.ok(x >= 0 && x < 1, `RAND() = ${v.value}`);
      }
      assert.equal(new Set(values.map((v) => v.value)).size, values.length);
    });

    test('UUID and STRUUID are fresh version-4 UUIDs', () => {
      const { u1, u2, s1, s2 } = row('(UUID() AS ?u1) (UUID() AS ?u2) (STRUUID() AS ?s1) (STRUUID() AS ?s2)');
      for (const u of [u1, u2]) {
        assert.equal(u.type, 'uri');
        assert.match(u.value.replace(/^urn:uuid:/, ''), UUID_V4);
        assert.ok(u.value.startsWith('urn:uuid:'));
      }
      for (const s of [s1, s2]) {
        assert.equal(s.type, 'literal');
        assert.equal(s.datatype, undefined);
        assert.match(s.value, UUID_V4);
      }
      assert.notEqual(u1.value, u2.value);
      assert.notEqual(s1.value, s2.value);
    });

    test('xsd:date constructor cast', () => {
      const { d, t, bad } = row(
        '(xsd:date("2026-01-01") AS ?d) (xsd:date("2026-01-01T09:30:00Z"^^xsd:dateTime) AS ?t) ' +
          '(xsd:date("2026-02-30") AS ?bad)',
      );
      assert.deepEqual(d, { type: 'literal', value: '2026-01-01', datatype: `${XSD}date` });
      assert.deepEqual(t, { type: 'literal', value: '2026-01-01Z', datatype: `${XSD}date` });
      assert.equal(bad, undefined);
      assert.equal(store.ask(`${PREFIX}ASK { FILTER(xsd:date("2026-01-01") < "2026-06-01"^^xsd:date) }`), true);
    });
  });
}
