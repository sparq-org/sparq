// Unit tests for opening and closing nodes of a lens graph.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  collapseNode,
  expandNode,
  isExpanded,
  MAX_LENS_NODES,
  MAX_LENS_TRIPLES,
  openGraph,
  readAnswer,
  unreadTriples,
  type LensGraph,
} from "./graph-lens-state.js";
import { graphTermLabel } from "./graph-model.js";

const link = (s: string, o: string) => `<http://ex/${s}> <http://ex/p> <http://ex/${o}> .`;
const answer = (...links: [string, string][]) =>
  readAnswer(links.map(([s, o]) => link(s, o)).join("\n"));
const names = (g: LensGraph) => g.model.nodes.map((n) => graphTermLabel(n.term)).sort().join("");
const key = (g: LensGraph, name: string) =>
  g.model.nodes.find((n) => graphTermLabel(n.term) === name)!.key;

test("opening adds nodes and moves none; closing takes exactly those away", () => {
  const g0 = openGraph(answer(["a", "b"]));
  const g1 = expandNode(g0, key(g0, "b"), answer(["a", "b"], ["b", "c"], ["b", "d"]));
  assert.equal(names(g1), "abcd");
  for (const [k, at] of g0.positions) assert.deepEqual(g1.positions.get(k), at);
  const g2 = collapseNode(g1, key(g1, "b"));
  assert.equal(names(g2), "ab");
  assert.deepEqual(g2.positions, g0.positions);
});

test("closing a node closes the open nodes only it led to", () => {
  let g = openGraph(answer(["a", "b"], ["a", "e"]));
  g = expandNode(g, key(g, "b"), answer(["b", "c"]));
  g = expandNode(g, key(g, "c"), answer(["c", "d"]));
  assert.equal(names(g), "abcde");
  const c = key(g, "c");
  const closed = collapseNode(g, key(g, "b"));
  assert.equal(names(closed), "abe");
  assert.equal(isExpanded(closed, c), false);
  // Another open node also leads to c, even though it was opened later: c stays open.
  const both = expandNode(g, key(g, "e"), answer(["e", "c"]));
  assert.equal(names(collapseNode(both, key(both, "b"))), "abcde");
});

test("an answer for a node that is gone, or open already, changes nothing", () => {
  const g = openGraph(answer(["a", "b"]));
  assert.equal(expandNode(g, "gone", answer(["x", "y"])), g);
  const open = expandNode(g, key(g, "a"), answer(["a", "c"]));
  assert.equal(expandNode(open, key(g, "a"), answer(["a", "z"])), open);
  assert.equal(collapseNode(g, key(g, "a")), g);
});

test("the drawing is bounded, keeps what was there, and counts the rest", () => {
  const g = openGraph(answer(["a", "b"]));
  const many = Array.from({ length: 400 }, (_, i) => ["b", `n${i}`] as [string, string]);
  const full = expandNode(g, key(g, "b"), answer(...many));
  assert.equal(full.model.nodes.length, MAX_LENS_NODES);
  assert.equal(full.model.hiddenNodes, 402 - MAX_LENS_NODES);
  for (const k of g.positions.keys()) assert.ok(full.positions.has(k));
  assert.equal(unreadTriples(full), 0);
});

test("a huge answer is read up to the limit, and the rest is counted", () => {
  const text = Array.from({ length: MAX_LENS_TRIPLES + 5 }, (_, i) => link("a", `n${i}`)).join("\n");
  const { statements, unread } = readAnswer(`${text}\n`);
  assert.deepEqual([statements.length, unread], [MAX_LENS_TRIPLES, 5]);
  assert.deepEqual(readAnswer(""), { statements: [], unread: 0 });
  // A line that cannot be read is counted as well, not dropped in silence.
  const odd = readAnswer(`${link("a", "b")}\n<http://ex/a> <http://ex/p> <<( broken .\n`);
  assert.deepEqual([odd.statements.length, odd.unread], [1, 1]);
});
