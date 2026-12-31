import assert from "node:assert/strict";
import { test } from "node:test";
import { fmtNum } from "../src/lib/fmt-num.ts";

test("benchmarks distinguish missing data from zero and retain precision for small magnitudes", () => {
  assert.equal(fmtNum(null), "—");
  assert.equal(fmtNum(undefined), "—");
  assert.equal(fmtNum(0), "0");
  assert.equal(fmtNum(-0.123456), "-0.1235");
  assert.equal(fmtNum(1.234), "1.23");
  assert.equal(fmtNum(-1000.6), "-1,001");
});
