// Unit tests for the mapping from ?type, ?label and ?rank to marks.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseNTriples, type SparqlBinding } from "@sparq/client";

import {
  maxRank,
  mergeStyles,
  OTHER_MARK,
  rankRadius,
  rankWidth,
  styledLabel,
  TYPE_MARKS,
  typeLegend,
  typeMarks,
} from "./graph-lens-style.js";

const uri = (n: string) => ({ type: "uri" as const, value: `http://ex/${n}` });
const lit = (value: string) => ({ type: "literal" as const, value });
const term = (n: string) => parseNTriples(`<http://ex/${n}> <http://ex/p> "x" .`).statements[0].s;
const row = (n: string, rest: SparqlBinding): SparqlBinding => ({ node: uri(n), ...rest });

test("every type has a shape of its own", () => {
  const marks = [...TYPE_MARKS, OTHER_MARK];
  assert.equal(new Set(marks.map((m) => m.shape)).size, marks.length);
});

test("the first value of a field wins, and later rows fill the gaps", () => {
  const styles = mergeStyles(
    new Map(),
    [
      row("a", { label: lit("A") }),
      row("a", { label: lit("other"), rank: lit("4") }),
      row("b", { rank: lit("many"), label: lit("  ") }),
      row("c", { rank: lit("-1") }),
      { label: lit("no node") },
    ],
    "node",
  );
  assert.deepEqual([...styles.values()], [{ label: "A", rank: 4 }, {}, {}]);
  assert.equal(maxRank(styles), 4);
  assert.equal(styledLabel(term("a"), styles), "A");
  assert.equal(styledLabel(term("b"), styles), "b");
});

test("a type keeps its mark when more arrive, and types past the palette share one", () => {
  const typed = (i: number) => row(`n${i}`, { type: uri(`T${i}`) });
  const first = mergeStyles(new Map(), [typed(0), typed(1)], "node");
  const later = mergeStyles(first, Array.from({ length: 9 }, (_, i) => typed(8 - i)), "node");
  const [before, after] = [typeMarks(first), typeMarks(later)];
  for (const [key, mark] of before) assert.equal(after.get(key), mark);
  assert.equal(after.size, TYPE_MARKS.length);

  const legend = typeLegend([0, 1, 2, 3, 4, 5, 6, 7, 8, 99].map((i) => term(`n${i}`)), later);
  assert.equal(legend.reduce((n, e) => n + e.count, 0), 10);
  assert.deepEqual(
    legend.slice(-2).map((e) => [e.label, e.count, e.mark]),
    [["Other types", 3, OTHER_MARK], ["No type", 1, OTHER_MARK]],
  );
});

test("mark area is in step with rank", () => {
  const [none, half, full] = [0, 5, 10].map((r) => rankRadius(r, 10) ** 2);
  assert.ok(Math.abs(half - (none + full) / 2) < 1e-9);
  assert.equal(rankRadius(undefined, 10), rankRadius(0, 10));
  assert.equal(rankRadius(3, 0), rankRadius(0, 10));
});

test("filling an earlier missing type keeps the marks already on screen", () => {
  const first = mergeStyles(new Map(), [row("a", { label: lit("A") }), row("b", { type: uri("B") })], "node");
  const later = mergeStyles(first, [row("a", { type: uri("A") })], "node");
  assert.deepEqual(typeLegend([term("b")], later), typeLegend([term("b")], first));
});

test("line widths grow with rank and saturate at the maximum", () => {
  assert.equal(rankWidth(undefined, 1), 1.25);
  assert.equal(rankWidth(1, 0), 1.25);
  assert.equal(rankWidth(5, 10), 2.625);
  assert.equal(rankWidth(20, 10), 4);
});
