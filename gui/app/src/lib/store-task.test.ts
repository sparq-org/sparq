// Unit tests for the background reads of the Overview and Browse tools (#2701, #2703).
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import { AUTO_READ_MAX_QUADS, mustAskToRead, startTask, type TaskResult } from "./store-task.js";

/** A task that answers when told to. */
function question() {
  let resolve!: (answer: string) => void;
  let reject!: (cause: Error) => void;
  let signal!: AbortSignal;
  const settled: TaskResult<string>[] = [];
  const stop = startTask<string>(
    (s) => {
      signal = s;
      return new Promise((yes, no) => {
        resolve = yes;
        reject = no;
      });
    },
    (result) => settled.push(result),
  );
  return { resolve, reject, settled, stop, isAborted: () => signal.aborted };
}

/** Lets every pending promise callback run. */
const settle = () => new Promise((resolve) => setImmediate(resolve));

test("startTask: delivers the answer or the reason there is none", async () => {
  const answered = question();
  const failed = question();
  answered.resolve("yes");
  failed.reject(new Error("no such graph"));
  await settle();
  assert.deepEqual(answered.settled, [{ data: "yes", error: null }]);
  assert.deepEqual(failed.settled, [{ data: null, error: "no such graph" }]);
});

test("startTask: an answer or failure after the question was dropped is not delivered", async () => {
  const answered = question();
  const failed = question();
  for (const dropped of [answered, failed]) {
    dropped.stop();
    assert.equal(dropped.isAborted(), true);
  }
  answered.resolve("late");
  failed.reject(new Error("late"));
  await settle();
  assert.deepEqual([...answered.settled, ...failed.settled], []);
});

test("mustAskToRead: agreeing covers a store and some growth, not a much larger store", () => {
  const large = AUTO_READ_MAX_QUADS + 1;
  assert.equal(mustAskToRead(AUTO_READ_MAX_QUADS, null), false);
  assert.equal(mustAskToRead(large, null), true);
  assert.equal(mustAskToRead(large, large), false);
  assert.equal(mustAskToRead(large + 10, large), false);
  assert.equal(mustAskToRead(large * 10, large), true);
});

test("the agreed size includes exactly twice as many quads", () => {
  const size = AUTO_READ_MAX_QUADS + 1;
  assert.equal(mustAskToRead(2 * size, size), false);
  assert.equal(mustAskToRead(2 * size + 1, size), true);
});

test("a task that throws before returning a promise reports its failure", async () => {
  const results: TaskResult<string>[] = [];
  startTask<string>(() => { throw new Error("invalid query"); }, (result) => results.push(result));
  await settle();
  assert.deepEqual(results, [{ data: null, error: "invalid query" }]);
});
