// The `optimizer` feature of the npm bundles. Two parts of a query that only
// `FILTER(?a = ?b)` connects are joined by hashing. Without the feature the engine builds
// their cross product, here 3.6 billion rows, and the module runs out of its 4 GB. Both
// published engines run the query, so dropping the feature from either build turns this red.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { describe, test } from 'node:test';

import { initSync, Store as WebStore } from '../wasm/sparq_wasm.js';

initSync({ module: readFileSync(new URL('../wasm/sparq_wasm_bg.wasm', import.meta.url)) });
const NodeStore = createRequire(import.meta.url)('../wasm-node/sparq_wasm.js').Store;

const N = 60_000;
const lines = [];
for (let i = 0; i < N; i++) {
  lines.push(`<urn:a${i}> <urn:p> "${i}" .`, `<urn:b${i}> <urn:q> "${i + N - 3}" .`);
}
const data = lines.join('\n');

for (const [target, Store] of [['wasm', WebStore], ['wasm-node', NodeStore]]) {
  describe(`${target} optimizer`, () => {
    const store = Store.load(data, 'ntriples');
    const pattern = '{ ?a <urn:p> ?x . ?b <urn:q> ?y FILTER(?x = ?y) }';

    test('SELECT joins two parts through FILTER(?x = ?y)', () => {
      const { results } = JSON.parse(store.query(`SELECT ?a ?b ?x ${pattern} ORDER BY ?x`));
      assert.deepEqual(
        results.bindings.map(({ a, b, x }) => [a.value, b.value, x.value]),
        [0, 1, 2].map((i) => [`urn:a${N - 3 + i}`, `urn:b${i}`, `${N - 3 + i}`]),
      );
    });

    test('ASK does too', () => {
      assert.equal(store.ask(`ASK ${pattern}`), true);
    });

    test('an IRI in FILTER becomes part of the pattern', () => {
      const plan = store.explain('SELECT ?s { ?s ?p ?o FILTER(?p = <urn:q>) }');
      assert.match(plan, /scan \?s <urn:q> \?o/);
      assert.equal(store.count('SELECT ?s { ?s ?p ?o FILTER(?p = <urn:q>) }'), N);
    });
  });
}
