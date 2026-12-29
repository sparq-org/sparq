// The output itself is checked where it can be reproduced: crates/sparq-cli/tests/
// site_walkthrough.rs and crates/sparq-py/tests/test_site_walkthrough.py.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const { cli, python } = JSON.parse(
  readFileSync(new URL("../src/data/terminal-walkthroughs.json", import.meta.url), "utf8"),
);

test("the CLI walkthrough covers query, reason, build and query-mmap, in that order", () => {
  assert.deepEqual(
    cli.map(({ id }) => id),
    ["query", "reason", "build", "query-mmap"],
  );
  for (const { id, transcript } of cli) {
    assert.ok(transcript[0].startsWith(`$ sparq-cli ${id} `), id);
  }
});

test("the Python walkthrough is one session that starts by importing sparq", () => {
  assert.equal(python[0].transcript[0], ">>> import sparq");
  for (const { id, transcript } of python) {
    assert.ok(transcript[0].startsWith(">>> "), id);
  }
});

test("no recorded output contains a timing", () => {
  const lines = [...cli, ...python].flatMap(({ transcript }) => transcript);
  assert.deepEqual(
    lines.filter((line) => /\d\s?(?:ns|µs|ms|s)\b/.test(line)),
    [],
  );
});
