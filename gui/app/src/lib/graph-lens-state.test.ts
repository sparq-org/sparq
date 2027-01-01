// Unit tests for opening and closing nodes of a lens graph.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  collapseNode,
  describeOpening,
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

const REIFIES = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies>";
const claim = (r: string, s: string, o: string) =>
  `<http://ex/${r}> ${REIFIES} <<( <http://ex/${s}> <http://ex/p> <http://ex/${o}> )>> .`;

test("a drawn node stays a node when a later answer says that it describes a triple", () => {
  const g0 = openGraph(answer(["r", "doc"]));
  const g1 = expandNode(g0, key(g0, "r"), readAnswer(`${link("r", "doc")}\n${link("r", "who")}\n${claim("r", "a", "c")}`));
  assert.deepEqual(g1.model.nodes.map((n) => graphTermLabel(n.term)), ["r", "doc", "who", "a", "c"]);
  for (const [k, at] of g0.positions) assert.deepEqual(g1.positions.get(k), at);
  assert.equal(describeOpening("r", g0, g1), "Opened r: 3 new nodes and 2 new links.");
  // It is open, so it can be closed, and that gives the first graph back.
  assert.deepEqual(collapseNode(g1, key(g1, "r")).model, g0.model);
  // The same when another node brings the news, and after that node's own neighbours close.
  let g = expandNode(g0, key(g0, "doc"), readAnswer(`${claim("r", "a", "c")}\n${link("doc", "z")}`));
  assert.ok(key(g, "r"));
  g = expandNode(g, key(g, "z"), answer(["z", "y"]));
  g = collapseNode(g, key(g, "z"));
  assert.ok(key(g, "r"));
});

test("everything drawn stays, also at the size limit", () => {
  // On its own the start would show r's facts as an annotation. Pointing at r makes them links,
  // which come early in the answers and must not push out what is drawn already.
  const facts = Array.from({ length: 100 }, (_, i) => link("r", `f${i}`)).join("\n");
  const g0 = openGraph(readAnswer(`${claim("r", "a", "c")}\n${facts}\n${link("a", "b")}`));
  assert.equal(names(g0), "abc");
  const g1 = expandNode(g0, key(g0, "b"), answer(...Array.from({ length: 140 }, (_, i) => ["b", `n${i}`] as [string, string])));
  const g2 = expandNode(g1, key(g1, "a"), answer(["a", "r"]));
  for (const k of g1.positions.keys()) assert.ok(g2.positions.has(k), k);
  assert.equal(g2.model.nodes.length, MAX_LENS_NODES);
});

test("the message about an opened node says what happened", () => {
  const g = openGraph(answer(["a", "b"]));
  const open = (text: string, from = g, node = "a") =>
    describeOpening(node, from, expandNode(from, key(from, node), readAnswer(text)));
  assert.equal(open(link("a", "b")), "Opening a added nothing new.");
  assert.equal(open(link("b", "a")), "Opened a: 0 new nodes and 1 new link.");
  assert.equal(
    open(`${claim("r", "a", "b")}\n<http://ex/r> <http://ex/p> "1" .`),
    "Opened a: new annotations on links that were there already.",
  );
  const full = expandNode(g, key(g, "b"), answer(...Array.from({ length: 200 }, (_, i) => ["b", `n${i}`] as [string, string])));
  assert.equal(
    open(link("a", "far"), full),
    "Opened a, but the drawing is full: 1 more node and 1 more link are not drawn.",
  );
});

test("closing a node draws the open nodes that stay once, and not again for each of them", () => {
  const start = readAnswer(`${link("a", "b")}\n${link("a", "n0")}\n${claim("r", "a", "b")}`);
  let g = openGraph(start);
  const open = 40;
  for (let i = 0; i < open; i += 1) g = expandNode(g, key(g, `n${i}`), answer([`n${i}`, `n${i + 1}`]));
  g = expandNode(g, key(g, "b"), answer(["b", "z"]));
  // Every drawing reads the start answer.
  let reads = 0;
  const counted = {
    ...start,
    get statements() {
      reads += 1;
      return start.statements;
    },
  };
  const closed = collapseNode({ ...g, start: counted }, key(g, "b"));
  assert.equal(closed.expansions.length, open);
  assert.equal(closed.model.nodes.length, open + 3);
  assert.ok(reads <= open + 2, `${reads} drawings`);
});

test("blank lines and comments do not use the triple limit or count as unread", () => {
  const rows = Array(MAX_LENS_TRIPLES).fill(link("a", "b")).join("\n");
  const result = readAnswer(`# start\n\n${rows}\n# end\n\n`);
  assert.deepEqual([result.statements.length, result.unread], [MAX_LENS_TRIPLES, 0]);
});

test("opening reports a new badge even without facts", () => {
  const g = openGraph(answer(["a", "b"]));
  const described = openGraph(readAnswer(claim("r", "a", "b")));
  const annotated = expandNode(g, key(g, "a"), described.start);
  assert.match(describeOpening("a", g, annotated), /new annotations/);
});

test("opening reports a newly stated link", () => {
  const g = openGraph(answer(["a", "b"]));
  const described = openGraph(readAnswer(claim("r", "a", "b")));
  const stated = expandNode(described, key(described, "a"), g.start);
  assert.match(describeOpening("a", described, stated), /stated/);
});

test("closing another expansion keeps a drawn reifier with an escaped predicate", () => {
  const start = openGraph(answer(["r", "doc"], ["doc", "b"]));
  const escaped = claim("r", "a", "c").replace("reifies", "\\u0072eifies");
  const described = expandNode(start, key(start, "doc"), readAnswer(escaped));
  const more = expandNode(described, key(start, "b"), answer(["b", "x"]));
  const closed = collapseNode(more, key(start, "b"));
  assert.deepEqual(names(closed), names(described));
  assert.equal(closed.model.edges.find((e) => !e.asserted)?.annotations.length, 1);
});
