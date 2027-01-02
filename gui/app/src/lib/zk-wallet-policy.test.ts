import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { thresholdBudget } from "./zk-wallet-policy.js";

const yes = '{"answer":true}';
const no = '{"answer":false}';

test("birth day requests share the remaining interval across requesters", () => {
  const days = thresholdBudget(1, 31, 7);
  const pending = days.atMost(17);
  assert.ok(days.atMost(21)(yes));
  assert.ok(days.atMost(7)(no));
  assert.ok(days.atMost(7)(no));
  assert.equal(pending(yes), false);
  assert.equal(pending(no), false);
  assert.deepEqual(days.snapshot(), { first: 8, last: 21, minimum: 7 });
  assert.ok(days.atMost(14)(no));
  assert.deepEqual(days.snapshot(), { first: 15, last: 21, minimum: 7 });
});

test("restore from local state and keep other answer forms outside this policy", () => {
  const days = thresholdBudget(1, 30, 10);
  assert.ok(days.atMost(20)(yes));
  const { first, last, minimum } = days.snapshot();
  const restored = thresholdBudget(first, last, minimum);
  assert.equal(restored.atMost(15)(yes), false);
  assert.equal(restored.atMost(10)('{"answer":true,"conditions":["example"]}'), false);
  assert.deepEqual(restored.snapshot(), days.snapshot());
});

test("every split of a small calendar agrees with enumerating the possible days", () => {
  const days = Array.from({ length: 29 }, (_, i) => i + 1);
  for (let cutoff = 0; cutoff <= days.length; cutoff++) {
    for (const answer of [true, false]) {
      const budget = thresholdBudget(1, days.length, 5);
      const kept = days.filter(day => (day <= cutoff) === answer);
      const other = days.length - kept.length;
      const allow = kept.length >= 5 && (other === 0 || other >= 5);
      assert.equal(budget.atMost(cutoff)(JSON.stringify({ answer })), allow);
      const expected = allow ? kept : days;
      assert.deepEqual(budget.snapshot(), { first: expected[0], last: expected.at(-1), minimum: 5 });
    }
  }
});

test("a second wallet session resumes both bounds and the minimum from serialized state", () => {
  // Only the serialized snapshot crosses the session boundary.
  const path = join(mkdtempSync(join(tmpdir(), "wallet-budget-")), "days.json");
  function firstSession() {
    const days = thresholdBudget(1, 31, 7);
    assert.ok(days.atMost(21)(yes));
    assert.ok(days.atMost(7)(no));
    writeFileSync(path, JSON.stringify(days.snapshot()), { mode: 0o600 });
  }

  firstSession();
  const stored = readFileSync(path, "utf8");
  const { first, last, minimum } = JSON.parse(stored);
  const resumed = thresholdBudget(first, last, minimum);
  assert.deepEqual(resumed.snapshot(), { first: 8, last: 21, minimum: 7 });
  assert.ok(resumed.atMost(21)(yes));
  // This split would be allowed with a fresh month. Only four days remain
  // above 17 after accounting for the first session.
  assert.equal(resumed.atMost(17)(no), false);
  assert.equal(JSON.stringify(resumed.snapshot()), stored);
  assert.ok(resumed.atMost(14)(no));
  assert.deepEqual(resumed.snapshot(), { first: 15, last: 21, minimum: 7 });
});
