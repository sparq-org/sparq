// Unit tests for the import progress shown in the ingest meter: a percentage or a time left may
// appear only when it follows from a measured count and a known total.
import { afterEach, mock, test } from "node:test";
import assert from "node:assert/strict";

import { describeStep, progressReporter, type ProgressCell } from "./ingest-progress.js";
import { isLineFormat, parseLineDocument } from "./parse-lines.js";

afterEach(() => mock.restoreAll());

test("a step with a known total has a percentage and, after a while, a time left", () => {
  const step = { phase: "download" as const, done: 250, total: 1_000, startedAt: 100 };
  assert.deepEqual(describeStep(step, 600), { name: "downloading", percent: 25, secondsLeft: null });
  // 250 units in 2 s leaves 750 units, so 6 s at the same rate.
  assert.equal(describeStep(step, 2_100).secondsLeft, 6);
});

test("nothing is estimated without a trustworthy total", () => {
  const unknown = { name: "downloading", percent: null, secondsLeft: null };
  for (const total of [null, 0, 200]) {
    const step = { phase: "download" as const, done: 250, total, startedAt: 0 };
    assert.deepEqual(describeStep(step, 10_000), unknown, `total ${total}`);
  }
});

test("no time left before the first unit, and a percentage never rounds up to 100", () => {
  const step = { phase: "read" as const, total: 1_000, startedAt: 0 };
  assert.equal(describeStep({ ...step, done: 0 }, 10_000).secondsLeft, null);
  assert.equal(describeStep({ ...step, done: 999 }, 10_000).percent, 99);
});

test("a new step starts its own clock and is announced once", () => {
  let now = 0;
  mock.method(performance, "now", () => now);
  const cell: ProgressCell = { current: null };
  let announced = 0;
  const report = progressReporter(cell, () => announced++);

  report("read", 0, 10);
  now = 500;
  report("read", 10, 10);
  assert.deepEqual(cell.current, { phase: "read", done: 10, total: 10, startedAt: 0 });
  assert.equal(announced, 1);

  now = 700;
  report("read", 0, 20); // the next file
  assert.equal(cell.current?.startedAt, 700);
  report("merge");
  assert.deepEqual(cell.current, { phase: "merge", done: 0, total: null, startedAt: 700 });
  assert.equal(announced, 3);
});

/** Stands in for the engine: every line is a quad, "bad" is a syntax error with its line. */
function parseLines(document: string): string {
  const lines = document.split("\n").filter(Boolean);
  const bad = lines.indexOf("bad");
  if (bad >= 0) throw new Error(`line ${bad + 1}`);
  return lines.join("\n");
}

const LINE = `${"x".repeat(99)}`;
const longDocument = (lines: number) =>
  Array.from({ length: lines }, (_, i) => `${LINE}${i}\n`).join("");

test("a line document is parsed in slices that end at a line, with the share reported", async () => {
  const text = longDocument(10_000);
  const slices: string[] = [];
  const reports: number[] = [];
  const quads = await parseLineDocument(
    text,
    (slice) => {
      slices.push(slice);
      return parseLines(slice);
    },
    (_phase, done = 0, total) => {
      assert.equal(total, text.length);
      reports.push(done);
    },
  );
  assert.ok(slices.length > 2);
  assert.ok(slices.every((slice) => slice.endsWith("\n")));
  assert.equal(slices.join(""), text);
  assert.deepEqual(reports, [...reports].sort((a, b) => a - b));
  assert.equal(reports.at(-1), text.length);
  assert.equal(quads, text.trimEnd());
});

test("a quad repeated in another slice is one quad", async () => {
  const text = longDocument(6_000);
  const quads = await parseLineDocument(text + text, parseLines, () => {});
  assert.equal(quads.split("\n").length, 6_000);
});

test("an error is reported against the whole document", async () => {
  const text = `${longDocument(6_000)}bad\n`;
  await assert.rejects(parseLineDocument(text, parseLines, () => {}), /^Error: line 6001$/);
});

test("only line formats can be sliced, including short names and mixed case", () => {
  for (const format of ["NT", "ntriples", "N-Triples", "nq", "NQuads", "n-quads"]) {
    assert.equal(isLineFormat(format), true, format);
  }
  for (const format of ["", "ttl", "turtle", "trig", "jsonld"]) {
    assert.equal(isLineFormat(format), false, format);
  }
});

test("a short import reports one parse step and skips empty output lines", async () => {
  const reports: unknown[] = [];
  const text = "a\nb\na\n";
  const quads = await parseLineDocument(text, () => "\na\n\nb\na\n", (...args) => reports.push(args));
  assert.equal(quads, "a\nb");
  assert.deepEqual(reports, [["parse", text.length, text.length]]);
});

test("a progress error is not treated as a syntax error and retried", async () => {
  const stopped = new Error("stopped");
  let calls = 0;
  await assert.rejects(parseLineDocument("a", () => {
    calls++;
    return "a";
  }, () => { throw stopped; }), stopped);
  assert.equal(calls, 1);
});

test("slices also end at bare carriage returns and keep CRLF together", async () => {
  for (const eol of ["\r", "\r\n"]) {
    const text = longDocument(6000).replaceAll("\n", eol);
    const slices: string[] = [];
    const result = await parseLineDocument(text, (chunk) => {
      slices.push(chunk);
      return chunk.replaceAll(eol, "\n");
    }, () => {});
    assert.ok(slices.length > 1);
    assert.ok(slices.every((s) => s.endsWith(eol) && !s.startsWith("\n")));
    assert.equal(result, longDocument(6000).trimEnd());
  }
});

test("a repeated reading keeps the clock and a completed step shows no time left", (t) => {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const cell: ProgressCell = { current: null };
  let changes = 0;
  const report = progressReporter(cell, () => changes++);
  report("read", 1, 3);
  now = 500;
  report("read", 1, 3);
  assert.equal(changes, 1);
  assert.deepEqual(describeStep(cell.current!, 1000), { name: "reading", percent: 33, secondsLeft: 2 });
  report("read", 3, 3);
  assert.deepEqual(describeStep(cell.current!, 2000), { name: "reading", percent: 100, secondsLeft: 0 });
});

test("empty and unmeasured steps have a name without a percentage", () => {
  for (const phase of ["parse", "decompress", "merge"] as const) {
    for (const total of [0, null]) {
      const step = describeStep({ phase, done: 0, total, startedAt: 0 }, 1000);
      assert.ok(step.name.trim());
      assert.equal(step.percent, null);
      assert.equal(step.secondsLeft, null);
    }
  }
});
