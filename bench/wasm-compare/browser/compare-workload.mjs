// [FABLE-5] sq-hmd7l.17 — cross-LIBRARY comparison workload, layered on the
// sq-3ul2n.1 harness (NOT a second harness): the dataset generators, query
// shapes and expected-row-count oracles are imported from ./workload.mjs
// unchanged, so every library answers the SAME deterministic workload the
// sparq-only harness measures.
//
// Runs UNCHANGED in a browser page (page/compare.mjs) and in plain Node
// (compare.mjs --child): no `node:` imports, timing via `performance.now()`.
//
// INVARIANT (bead sq-hmd7l.17): no latency row is emitted without row-count
// agreement — every query row is oracle-checked against the deterministic
// expected count BEFORE its timing is recorded, and the orchestrator
// re-checks counts ACROSS libraries at report time. A mismatch throws
// (run fails; nothing fabricated).
//
// Every `ms` is ADVISORY / NON-CANONICAL — measured on whatever host runs it.

import { genTurtle, genNTriples, roundTo, QUERIES, DEFAULT_SIZES } from "./workload.mjs";

/** Competitor npm pins (gather-only installs — never committed dependencies). */
export const COMPETITOR_PINS = {
  oxigraph: "0.5.9",
  n3: "2.1.1",
  quadstore: "15.4.1",
  "quadstore-comunica": "6.3.1",
  "memory-level": "3.1.0",
};

export const INSTALL_HINT =
  "npm install --no-save " +
  Object.entries(COMPETITOR_PINS)
    .map(([p, v]) => `${p}@${v}`)
    .join(" ");

const now = () => performance.now();

/**
 * Async analogue of workload.mjs `measure()`: one measured FIRST call (cold),
 * `warmup` unmeasured calls, then `iters` measured samples taking the BEST,
 * batching fast calls so coarse timers still resolve them. The per-call
 * `await` overhead is identical for every library (all adapters are async),
 * so cross-library ratios are unaffected. A call that takes longer than
 * `slowMs` is repeated only once.
 */
export async function measureAsync(fn, { warmup = 2, iters = 5, minSampleMs = 20, slowMs = Infinity } = {}) {
  const t0 = now();
  let out = await fn();
  const first = now() - t0;
  if (first > slowMs) {
    const s = now();
    out = await fn();
    return { first, warm: now() - s, iters: 1, batch: 1, out };
  }
  for (let i = 0; i < warmup; i++) await fn();
  const c0 = now();
  await fn();
  const oneMs = now() - c0;
  const batch =
    oneMs >= minSampleMs ? 1 : Math.min(1000, Math.max(1, Math.ceil(minSampleMs / Math.max(oneMs, 0.0001))));
  let best = Infinity;
  for (let i = 0; i < iters; i++) {
    const s = now();
    for (let b = 0; b < batch; b++) out = await fn();
    const per = (now() - s) / batch;
    if (per < best) best = per;
  }
  return { first, warm: best, iters, batch, out };
}

function check(cond, msg) {
  if (!cond) throw new Error(`compare oracle failed: ${msg}`);
}

/**
 * Runs the reduced cross-library workload against ONE library adapter:
 * text→queryable-store load (N-Triples + Turtle, fresh store per iteration)
 * at the compare tier, then the five harness query shapes cold+warm on the
 * Turtle store, each oracle-checked before its timing row is emitted.
 *
 * The adapter surface (all methods may be sync or async):
 *   newStore() → store handle
 *   load(store, text, format)   format ∈ "ntriples" | "turtle"
 *   size(store) → number        (may scan; called OUTSIDE timed sections)
 *   queryCount(store, sparql) → number of SELECT rows, or 1/0 for ASK
 *   free?(store)
 *
 * With a `corpus` ({ name, format, text, queries: [{ name, sparql, rows }] }, see corpora.mjs)
 * it loads that text and runs those queries instead, under the same row-count check. Before
 * each query it awaits `onQuery(name, rows)` with the rows so far; it leaves out the queries
 * in `skip` (see attempts.mjs).
 *
 * @returns {{ rows: object[], skipped: object[] }}
 */
export async function runCompareWorkload({ adapter, quick = false, tier, corpus, skip = [], onQuery = () => {}, log = () => {} }) {
  const rows = [];
  const skipped = [];
  const queryTier = tier ?? (quick ? DEFAULT_SIZES[0] : 100_000);
  const loadIters = quick ? 1 : 2;
  const qOpts = quick ? { warmup: 1, iters: 3 } : { warmup: 2, iters: 7 };
  if (corpus) qOpts.slowMs = 1000;

  // ---- Phase: store load (text → queryable store), fresh store per iter. ----
  const inputs = corpus
    ? [[corpus.format, () => ({ text: corpus.text })]]
    : [
        ["ntriples", () => genNTriples(roundTo(queryTier, 7))],
        ["turtle", () => genTurtle(roundTo(queryTier, 5))],
      ];
  const queryFormat = inputs.at(-1)[0];
  let queryStore;
  let queryEntities = 0;
  for (const [format, gen] of inputs) {
    const { text, entities, triples } = gen();
    log(`load ${corpus?.name ?? `${format} ${triples} triples`} (${(text.length / 1e6).toFixed(1)} MB source)…`);
    let store;
    const m = await measureAsync(
      async () => {
        if (store) adapter.free?.(store); // superseded build — only the LAST store survives
        store = await adapter.newStore();
        await adapter.load(store, text, format);
        return store;
      },
      { warmup: 0, iters: loadIters, minSampleMs: 0 }, // loads are ms-heavy: no batching, rebuild per iter
    );
    const got = await adapter.size(store);
    // A corpus states no size: compare.mjs checks that all libraries hold as many triples.
    const input = corpus ? { corpus: corpus.name, rows: got } : { triples, entities };
    check(corpus || got === triples, `${adapter.library} ${format}@${triples}: store size=${got}`);
    const row = { phase: "store_load", format, ...input, source_bytes: text.length };
    rows.push({ ...row, kind: "first", ms: m.first, iters: 1 });
    rows.push({ ...row, kind: "warm", ms: m.warm, iters: loadIters });
    if (format === queryFormat) {
      queryStore = store;
      queryEntities = entities;
    } else {
      adapter.free?.(store);
    }
  }
  check(queryStore, "no query store captured");
  log(`query phases on ${corpus ? corpus.name : `turtle store (n=${queryEntities})`}`);

  // ---- Phase: query shapes — oracle-checked BEFORE any timing row. ----
  const queries = corpus?.queries ?? QUERIES.map((q) => ({ ...q, rows: q.expected(queryEntities) }));
  for (const q of queries) {
    if (skip.includes(q.name)) continue;
    await onQuery(q.name, rows);
    let got = -1;
    const m = await measureAsync(async () => {
      got = await adapter.queryCount(queryStore, q.sparql);
      return got;
    }, qOpts);
    check(got === q.rows, `${adapter.library} ${q.name}: rows=${got}, expected ${q.rows}`);
    rows.push({ phase: "query", query: q.name, rows: got, kind: "first", ms: m.first, iters: 1 });
    rows.push({ phase: "query", query: q.name, rows: got, kind: "warm", ms: m.warm, iters: m.iters, batch: m.batch });
    log(`query ${q.name}: ${got} rows, first ${m.first.toFixed(2)}ms, warm ${m.warm.toFixed(3)}ms`);
  }

  adapter.free?.(queryStore);
  return { rows, skipped };
}
