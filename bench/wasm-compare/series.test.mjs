import assert from "node:assert/strict";
import test from "node:test";
import { series } from "./series.mjs";

// Fail the last measured sample. A warmup-only check would publish these rows.
function fixture(fault) {
  const calls = new Map();
  const live = new Set();
  function damage(key) {
    const n = (calls.get(key) ?? 0) + 1;
    calls.set(key, n);
    return key === fault && n === 6;
  }
  return {
    calls, live,
    load(text, format) {
      const store = { format };
      live.add(store);
      return store;
    },
    size({ format }) {
      return (format === "turtle" ? 25_000 : 35_000) - Number(damage(format));
    },
    query(store, sparql) {
      assert.ok(live.has(store));
      assert.equal(store.format, "turtle");
      const filter = sparql.includes("FILTER");
      // 83 cycles of 60 ages and 20 more ages below the cutoff.
      const n = (filter ? 2241 : 5000) - Number(damage(filter ? "filter-age" : "star-3"));
      return JSON.stringify({ results: { bindings: Array(n).fill({}) } });
    },
    free(store) {
      assert.ok(live.delete(store));
    },
  };
}

test("one warmup and five measured calls per workload", () => {
  const api = fixture();
  assert.deepEqual(series(api).map(([name]) => name), [
    "wasm_load_ntriples_ns_per_triple", "wasm_load_turtle_ns_per_triple",
    "wasm_query_star_3_us", "wasm_query_filter_age_us",
  ]);
  assert.deepEqual([...api.calls.values()], [6, 6, 6, 6]);
  assert.equal(api.live.size, 0);
});

for (const workload of ["ntriples", "turtle", "star-3", "filter-age"]) {
  test(`reject a missing row in ${workload}`, () => {
    const api = fixture(workload);
    assert.throws(() => series(api), new RegExp(`${workload}: .*expected`));
    assert.equal(api.live.size, 0);
  });
}
