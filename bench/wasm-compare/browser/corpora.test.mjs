import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { runCompareWorkload } from "./compare-workload.mjs";
import { CORPORA, readSuite } from "./corpora.mjs";
import { oxigraphEngine, sparqEngine } from "./engines.mjs";

const BENCH = fileURLToPath(new URL("../../", import.meta.url));

test("each suite has an expected row count for every query", async () => {
  for (const id of Object.keys(CORPORA)) {
    const queries = await readSuite(path.join(BENCH, id));
    assert.ok(queries.length > 10, id);
    for (const q of queries) assert.match(q.sparql, /\b(SELECT|ASK)\b/, q.name);
  }
  const sp2b = new Map((await readSuite(path.join(BENCH, "sp2b"))).map((q) => [q.name, q.rows]));
  assert.equal(sp2b.get("q12b"), 1);
  assert.equal(sp2b.get("q12c"), 0);
});

test("a query without a count, and a count without a query, are refused", async () => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "corpora-test-"));
  try {
    await mkdir(path.join(dir, "queries"));
    await writeFile(path.join(dir, "queries", "a.rq"), "ASK {}");
    const counts = (text) => writeFile(path.join(dir, "expected-rows.tsv"), text);
    await counts("# comment\na\t1\n");
    assert.deepEqual(await readSuite(dir), [{ name: "a", sparql: "ASK {}", rows: 1 }]);
    await counts("a\t1\nb\t2\n");
    await assert.rejects(readSuite(dir), /differ: b/);
    await counts("");
    await assert.rejects(readSuite(dir), /differ: a/);
    await counts("a\tmany\n");
    await assert.rejects(readSuite(dir), /no row count/);
  } finally {
    await rm(dir, { recursive: true });
  }
});

test("both engines count the rows of SELECT, and 1 or 0 for ASK", () => {
  const sparq = (answer) => sparqEngine({}).queryCount({ store: { query: () => JSON.stringify(answer) } }, "");
  const oxigraph = (answer) => oxigraphEngine({}).queryCount({ query: () => answer }, "");
  assert.equal(sparq({ head: {}, results: { bindings: [{}, {}] } }), 2);
  assert.equal(oxigraph([new Map(), new Map()]), 2);
  for (const answer of [true, false]) {
    assert.equal(sparq({ head: {}, boolean: answer }), Number(answer));
    assert.equal(oxigraph(answer), Number(answer));
  }
});

test("a corpus replaces the generated data, and a wrong row count gives no timing", async () => {
  const loaded = [];
  const adapter = {
    library: "fake",
    newStore: () => ({}),
    load: (_, text, format) => loaded.push([text, format]),
    size: () => 7,
    queryCount: (_, sparql) => Number(sparql),
  };
  const corpus = {
    name: "small-1",
    format: "ntriples",
    text: "the corpus",
    queries: [{ name: "a", sparql: "3", rows: 3 }, { name: "b", sparql: "0", rows: 0 }],
  };
  const { rows } = await runCompareWorkload({ adapter, quick: true, corpus });
  assert.ok(loaded.every(([text, format]) => text === "the corpus" && format === "ntriples"));
  const seen = rows.map((r) => [r.phase, r.corpus ?? r.query, r.rows, r.kind]);
  assert.deepEqual(seen, [
    ["store_load", "small-1", 7, "first"],
    ["store_load", "small-1", 7, "warm"],
    ["query", "a", 3, "first"],
    ["query", "a", 3, "warm"],
    ["query", "b", 0, "first"],
    ["query", "b", 0, "warm"],
  ]);
  corpus.queries[1].rows = 1;
  await assert.rejects(runCompareWorkload({ adapter, quick: true, corpus }), /b: rows=0, expected 1/);
});
