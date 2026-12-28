// Unit tests for statements → nodes, edges and RDF 1.2 annotations.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseNTriples } from "@sparq/client";

import {
  buildGraphModel,
  countAnnotationFacts,
  graphTermLabel,
  MAX_ANNOTATION_DEPTH,
  MAX_ANNOTATION_FACTS,
  MAX_ANNOTATION_FACTS_TOTAL,
  RDF_REIFIES,
  type Annotation,
  type GraphLimits,
} from "./graph-model.js";

const ex = (n: string) => `<http://ex/${n}>`;
const REIFIES = `<${RDF_REIFIES}>`;

function model(lines: string[], limits?: GraphLimits) {
  const { statements, passthrough } = parseNTriples(lines.map((l) => `${l} .`).join("\n"));
  assert.deepEqual(passthrough, []);
  return buildGraphModel(statements, limits);
}
const names = (m: ReturnType<typeof model>) => m.nodes.map((n) => graphTermLabel(n.term));
const links = (m: ReturnType<typeof model>) =>
  m.edges.map((e) => [e.s, e.p, e.o].map((t) => graphTermLabel(t)).join(" "));
const shape = (annotations: Annotation[]): unknown =>
  annotations.map(({ reifier, facts }) => [
    graphTermLabel(reifier),
    facts.map((f) => [graphTermLabel(f.p), graphTermLabel(f.o), shape(f.annotations)]),
  ]);

test("plain triples: distinct nodes and edges, repeated statements once", () => {
  const m = model([
    `${ex("a")} ${ex("knows")} ${ex("b")}`,
    `${ex("a")} ${ex("knows")} ${ex("b")}`,
    `${ex("b")} ${ex("name")} "B"`,
  ]);
  assert.deepEqual(names(m), ["a", "b", '"B"']);
  assert.deepEqual(links(m), ["a knows b", "b name \"B\""]);
});

test("a reifier's facts sit on the edge it describes, not in the drawing", () => {
  const t = `<<( ${ex("a")} ${ex("knows")} ${ex("b")} )>>`;
  const m = model([
    `_:r ${REIFIES} ${t}`,
    `_:r ${ex("since")} "2020"`,
    `${ex("claim")} ${REIFIES} ${t}`,
    `${ex("a")} ${ex("knows")} ${ex("b")}`,
  ]);
  assert.deepEqual(names(m), ["a", "b"]);
  assert.deepEqual(links(m), ["a knows b"]);
  assert.equal(m.edges[0].asserted, true);
  assert.deepEqual(shape(m.edges[0].annotations), [
    ["_:r", [["since", '"2020"', []]]],
    ["claim", []],
  ]);
  assert.equal(countAnnotationFacts(m.edges[0].annotations), 1);
});

test("a described triple the answer does not state is drawn once, as not asserted", () => {
  const t = `<<( ${ex("n")} ${ex("hates")} ${ex("m")} )>>`;
  const m = model([`_:r ${REIFIES} ${t}`, `_:r2 ${REIFIES} ${t}`]);
  assert.deepEqual(links(m), ["n hates m"]);
  assert.equal(m.edges[0].asserted, false);
  assert.equal(m.edges[0].annotations.length, 2);
});

test("annotations of annotations nest", () => {
  const m = model([
    `${ex("a")} ${ex("knows")} ${ex("b")}`,
    `${ex("r")} ${REIFIES} <<( ${ex("a")} ${ex("knows")} ${ex("b")} )>>`,
    `${ex("r")} ${ex("conf")} "0.9"`,
    `_:q ${REIFIES} <<( ${ex("r")} ${ex("conf")} "0.9" )>>`,
    `_:q ${ex("source")} ${ex("z")}`,
  ]);
  assert.deepEqual(links(m), ["a knows b"]);
  assert.deepEqual(shape(m.edges[0].annotations), [
    ["r", [["conf", '"0.9"', [["_:q", [["source", "z", []]]]]]]],
  ]);
  assert.equal(countAnnotationFacts(m.edges[0].annotations), 2);
});

test("a reifier that something points at is drawn with its links as well", () => {
  const m = model([
    `${ex("m1")} ${REIFIES} <<( ${ex("a")} ${ex("spouse")} ${ex("b")} )>>`,
    `${ex("m1")} ${ex("place")} ${ex("paris")}`,
    `${ex("album")} ${ex("shows")} ${ex("m1")}`,
    `${ex("a")} ${ex("spouse")} ${ex("b")}`,
  ]);
  assert.deepEqual(links(m).sort(), ["a spouse b", "album shows m1", "m1 place paris"]);
});

test("reifiers that describe each other end, and say that something was cut", () => {
  const m = model([
    `${ex("a")} ${ex("p")} ${ex("b")}`,
    `_:r ${REIFIES} <<( ${ex("a")} ${ex("p")} ${ex("b")} )>>`,
    `_:r ${ex("x")} "1"`,
    `_:r ${REIFIES} <<( _:r ${ex("x")} "1" )>>`,
  ]);
  assert.equal(m.edges[0].annotationsCut, true);
  assert.deepEqual(shape(m.edges[0].annotations), [["_:r", [["x", '"1"', []]]]]);
});

test("a widely shared nest of annotations stays within its limits", () => {
  // Each level doubles the paths, so drawing them all would not end in reasonable time.
  const lines = [`${ex("a")} ${ex("p")} ${ex("b")}`];
  let targets = [`<<( ${ex("a")} ${ex("p")} ${ex("b")} )>>`];
  for (let level = 0; level < 40; level += 1) {
    const r = ex(`r${level}`);
    lines.push(...targets.map((t) => `${r} ${REIFIES} ${t}`), `${r} ${ex("x")} "1"`, `${r} ${ex("y")} "2"`);
    targets = [`<<( ${r} ${ex("x")} "1" )>>`, `<<( ${r} ${ex("y")} "2" )>>`];
  }
  const m = model(lines);
  const { annotations, annotationsCut } = m.edges[0];
  const depth = (a: Annotation[]): number =>
    a.length === 0 ? 0 : 1 + Math.max(0, ...a.flatMap((x) => x.facts.map((f) => depth(f.annotations))));
  assert.equal(depth(annotations), MAX_ANNOTATION_DEPTH);
  assert.ok(countAnnotationFacts(annotations) <= MAX_ANNOTATION_FACTS);
  assert.equal(annotationsCut, true);
});

test("many annotated edges share one limit, and every one keeps a badge", () => {
  const lines = Array.from({ length: 100 }, (_, i) => {
    const link = `${ex("a")} ${ex("p")} ${ex(`n${i}`)}`;
    const facts = Array.from({ length: 40 }, (_, j) => `_:r${i} ${ex("x")} "${j}"`);
    return [link, `_:r${i} ${REIFIES} <<( ${link} )>>`, ...facts];
  }).flat();
  const m = model(lines);
  const counts = m.edges.map((e) => countAnnotationFacts(e.annotations));
  assert.equal(counts[0], 40);
  assert.ok(counts.every((n) => n > 0));
  const total = counts.reduce((a, b) => a + b, 0);
  assert.ok(total <= MAX_ANNOTATION_FACTS_TOTAL + m.edges.length, `${total} facts`);
  assert.ok(m.edges.every((e, i) => e.annotationsCut === counts[i] < 40));
});

test("triple terms elsewhere become nodes, with nested terms in a short caption", () => {
  const inner = `<<( ${ex("y")} ${ex("q")} "deep" )>>`;
  const m = model([`${ex("a")} ${ex("says")} <<( ${ex("x")} ${ex("p")} ${inner} )>>`]);
  assert.deepEqual(names(m), ["a", '«x p «y q "deep"»»']);
});

test("limits: nodes and edges that do not fit are counted, links between drawn nodes stay", () => {
  const m = model(
    [
      `${ex("a")} ${ex("p")} ${ex("b")}`,
      `${ex("a")} ${ex("p")} ${ex("c")}`,
      `${ex("c")} ${ex("p")} ${ex("d")}`,
      `${ex("b")} ${ex("p")} ${ex("a")}`,
    ],
    { maxNodes: 2, maxEdges: 9 },
  );
  assert.deepEqual(links(m), ["a p b", "b p a"]);
  assert.deepEqual([m.hiddenNodes, m.hiddenEdges], [2, 2]);
});

test("captions decode escapes and stay text", () => {
  const [st] = parseNTriples(`${ex("a")} ${ex("p")} "<b>x</b> \\"q\\"" .`).statements;
  assert.equal(graphTermLabel(st.o), '"<b>x</b> "q""');
});
