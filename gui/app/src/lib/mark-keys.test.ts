// Unit tests for arrow-key movement over chart marks (#2701, #2703).
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import { nextMark } from "./mark-keys.js";

test("a list of marks: every arrow moves along it and stops at the ends", () => {
  assert.equal(nextMark("ArrowRight", 0, 3), 1);
  assert.equal(nextMark("ArrowDown", 1, 3), 2);
  assert.equal(nextMark("ArrowDown", 2, 3), 2);
  assert.equal(nextMark("ArrowUp", 0, 3), 0);
  assert.equal(nextMark("Home", 2, 3), 0);
  assert.equal(nextMark("End", 0, 3), 2);
});

test("a grid of marks: rows do not wrap, and up/down keep the column", () => {
  assert.equal(nextMark("ArrowRight", 2, 9, 3), 2);
  assert.equal(nextMark("ArrowLeft", 3, 9, 3), 3);
  assert.equal(nextMark("ArrowDown", 1, 9, 3), 4);
  assert.equal(nextMark("ArrowDown", 7, 9, 3), 7);
  assert.equal(nextMark("ArrowUp", 4, 9, 3), 1);
});

test("other keys are left to the browser", () => {
  assert.equal(nextMark("Tab", 0, 3), null);
  assert.equal(nextMark("Enter", 0, 3), null);
});

test("an incomplete last row keeps focus when there is no adjacent mark", () => {
  assert.equal(nextMark("ArrowDown", 2, 5, 3), 2);
  assert.equal(nextMark("ArrowLeft", 4, 5, 3), 3);
  assert.equal(nextMark("ArrowRight", 4, 5, 3), 4);
  assert.equal(nextMark("ArrowUp", 3, 5, 3), 0);
});
