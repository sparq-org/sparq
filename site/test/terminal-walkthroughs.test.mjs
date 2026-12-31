// The output itself is checked where it can be reproduced: crates/sparq-cli/tests/
// site_walkthrough.rs.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const { cli } = JSON.parse(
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

test("no recorded output contains a timing", () => {
  const lines = cli.flatMap(({ transcript }) => transcript);
  assert.deepEqual(
    lines.filter((line) => /\d\s?(?:ns|µs|ms|s)\b/.test(line)),
    [],
  );
});
