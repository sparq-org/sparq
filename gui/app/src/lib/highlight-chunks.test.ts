// Unit tests for highlight-chunks.ts. Run via `npm run test:unit` (gui/app).
import { test } from "node:test";
import assert from "node:assert/strict";

import { tokenizeTurtle } from "@sparq/client";

import { highlightChunks, MAX_HIGHLIGHT_LENGTH } from "./highlight-chunks.js";

const LINE = "ex:a ex:name 'A' .\n";

test("highlightChunks – keeps every token in order, in groups much shorter than the text", () => {
  const text = LINE.repeat(2000);
  const chunks = highlightChunks(text, tokenizeTurtle);
  assert.ok(chunks);
  assert.deepEqual(chunks.flat(), tokenizeTurtle(text));
  assert.ok(Math.max(...chunks.map((c) => c.length)) <= 200);
  assert.deepEqual(highlightChunks("", tokenizeTurtle), []);
});

test("highlightChunks – text over the limit is not analysed at all", () => {
  const atLimit = "#".repeat(MAX_HIGHLIGHT_LENGTH);
  assert.ok(highlightChunks(atLimit, tokenizeTurtle));
  const refuse = () => assert.fail("must not tokenize");
  assert.equal(highlightChunks(`${atLimit}#`, refuse), null);
});
