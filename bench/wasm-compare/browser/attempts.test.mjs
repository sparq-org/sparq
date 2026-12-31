import assert from "node:assert/strict";
import { test } from "node:test";
import { runInAttempts } from "./attempts.mjs";
import { measureAsync } from "./compare-workload.mjs";

const load = { phase: "store_load", rows: 9 };
const row = (query) => ({ phase: "query", query });
const never = new Promise(() => {});

/** A workload of q1, q2, … in which `ends[query]` is what happens instead of an answer. */
function fake(queries, ends) {
  const log = [];
  const start = ({ skip, onQuery }) => {
    log.push(`start without ${skip.join(" ") || "nothing"}`);
    const run = async () => {
      const rows = [load];
      if (ends.load) return ends.load;
      for (const q of queries.filter((name) => !skip.includes(name))) {
        await onQuery(q, [...rows]);
        if (ends[q]) return ends[q];
        rows.push(row(q));
      }
      return { ok: true, version: "1", rows };
    };
    return { result: run(), stop: () => log.push("stop") };
  };
  return { log, start };
}

const LIMITS = { timeoutMs: 60_000, queryTimeoutMs: 20 };

test("a query without an answer is stopped, and the ones after it still run", async () => {
  const { log, start } = fake(["q1", "q2", "q3", "q4", "q5"], { q2: never, q4: { gone: "the process ended (SIGABRT)" } });
  assert.deepEqual(await runInAttempts(start, LIMITS), {
    ok: true,
    version: "1",
    rows: [load, row("q1"), row("q3"), row("q5")],
    unfinished: [
      { query: "q2", reason: "no answer in 0.02 s" },
      { query: "q4", reason: "the process ended (SIGABRT)" },
    ],
  });
  assert.deepEqual(log, ["start without nothing", "stop", "start without q1 q2", "stop", "start without q1 q2 q3 q4", "stop"]);
});

test("the last query may be the one without an answer, or the only one", async () => {
  const last = await runInAttempts(fake(["q1", "q2"], { q2: never }).start, LIMITS);
  assert.deepEqual([last.rows, last.unfinished.length], [[load, row("q1")], 1]);
  const only = await runInAttempts(fake(["q1"], { q1: never }).start, LIMITS);
  assert.deepEqual([only.rows, only.unfinished.length], [[load], 1]);
});

test("a wrong answer ends the run", async () => {
  const { log, start } = fake(["q1", "q2"], { q1: { ok: false, error: "rows=1, expected 2" } });
  assert.deepEqual(await runInAttempts(start, LIMITS), { ok: false, error: "rows=1, expected 2" });
  assert.deepEqual(log, ["start without nothing", "stop"]);
});

test("a load that does not end is a failure", async () => {
  const limits = { timeoutMs: 20, queryTimeoutMs: 20 };
  const slow = await runInAttempts(fake(["q1"], { load: never }).start, limits);
  assert.deepEqual(slow, { ok: false, error: "before the first query: no answer in 0.02 s" });
  const gone = await runInAttempts(fake(["q1"], { load: { gone: "the page crashed" } }).start, LIMITS);
  assert.deepEqual(gone, { ok: false, error: "before the first query: the page crashed" });
});

test("a skipped library stays skipped, and an error still stops the attempt", async () => {
  const skipped = { ok: true, skipped: true, reason: "not installed" };
  assert.deepEqual(await runInAttempts(fake([], { load: skipped }).start, LIMITS), skipped);
  const { log, start } = fake([], { load: Promise.reject(new Error("no such file")) });
  await assert.rejects(runInAttempts(start, LIMITS), /no such file/);
  assert.deepEqual(log, ["start without nothing", "stop"]);
});

test("a slow call is repeated once", async () => {
  let calls = 0;
  const fn = () => new Promise((resolve) => setTimeout(resolve, 5, ++calls));
  const slow = await measureAsync(fn, { slowMs: 1 });
  assert.deepEqual([calls, slow.iters, slow.batch, slow.out], [2, 1, 1, 2]);
  assert.ok(slow.first > 1 && slow.warm > 1);
  calls = 0;
  await measureAsync(fn, { warmup: 1, iters: 2, minSampleMs: 0 });
  assert.equal(calls, 5);
});
