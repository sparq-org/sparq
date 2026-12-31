// Runs one library's workload under a time limit per query.
//
// The wasm engines answer synchronously, so a query can only be stopped together with the
// process or page that runs it. The queries after it then run in a fresh one.

const seconds = (ms) => `${ms / 1000} s`;

/**
 * `start({ skip, onQuery })` starts a process or page that runs the workload without the
 * queries in `skip`, and calls `onQuery(name, rows)` before each query with the rows so far. It
 * returns `result`, a promise of `{ ok, rows, … }`, or of `{ gone: reason }` if it ended by
 * itself without one, and `stop()`.
 *
 * @returns the last result, with the rows of all attempts and `unfinished: [{ query, reason }]`.
 */
export async function runInAttempts(start, { timeoutMs, queryTimeoutMs }) {
  const seen = [];
  const rows = [];
  const unfinished = [];
  for (;;) {
    let query;
    let soFar = [];
    let queryTimer;
    let giveUp;
    const late = new Promise((resolve) => {
      giveUp = (ms) => resolve({ gone: `no answer in ${seconds(ms)}` });
    });
    const timer = setTimeout(giveUp, timeoutMs, timeoutMs);
    const attempt = start({
      skip: [...seen],
      onQuery(name, rowsSoFar) {
        query = name;
        soFar = rowsSoFar;
        seen.push(name);
        clearTimeout(queryTimer);
        if (queryTimeoutMs) queryTimer = setTimeout(giveUp, queryTimeoutMs, queryTimeoutMs);
      },
    });
    let result;
    try {
      result = await Promise.race([attempt.result, late]);
    } finally {
      clearTimeout(timer);
      clearTimeout(queryTimer);
      await attempt.stop();
    }
    // Each attempt loads the data again: the first one's load rows count.
    const add = (more) => rows.push(...more.filter((r) => rows.length === 0 || r.phase === "query"));
    if (!result.gone) {
      if (result.rows) add(result.rows);
      return { ...result, ...(result.rows && { rows, unfinished }) };
    }
    if (query === undefined) return { ok: false, error: `before the first query: ${result.gone}` };
    add(soFar);
    unfinished.push({ query, reason: result.gone });
  }
}
