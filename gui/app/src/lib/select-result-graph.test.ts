// [SONNET-4.6] #3602 — SELECT result graph derivation acceptance coverage.

import assert from "node:assert/strict";
import test from "node:test";
import type { SparqlResults } from "@sparq/client";
import { circularSelectGraphLayout, deriveSelectResultGraph, MAX_SELECT_GRAPH_NODES } from "./select-result-graph.js";

test("derives nodes and real row relationships from an entity-shaped SELECT", () => {
  const results: SparqlResults = {
    head: { vars: ["person", "knows"] },
    results: {
      bindings: [
        {
          person: { type: "uri", value: "http://example.com/alice" },
          knows: { type: "uri", value: "http://example.com/bob" },
        },
        {
          person: { type: "uri", value: "http://example.com/alice" },
          knows: { type: "uri", value: "http://example.com/bob" },
        },
      ],
    },
  };

  const graph = deriveSelectResultGraph(results);
  assert.ok(graph);
  assert.equal(graph.nodes.length, 2);
  assert.deepEqual(graph.nodes.map((node) => node.label), ["alice", "bob"]);
  assert.equal(graph.edges.length, 1);
  assert.equal(graph.edges[0].label, "knows");
  assert.equal(graph.edges[0].count, 2);
});

test("declines literal-only aggregate-shaped SELECT results", () => {
  const results: SparqlResults = {
    head: { vars: ["label", "total"] },
    results: {
      bindings: [{ label: { type: "literal", value: "people" }, total: { type: "literal", value: "4" } }],
    },
  };
  assert.equal(deriveSelectResultGraph(results), null);
});

test("keeps literals that differ only by base direction as distinct nodes", () => {
  const a = { type: "uri" as const, value: "http://example.com/a" };
  const hi = (dir?: string) => ({
    type: "literal" as const,
    value: "hi",
    "xml:lang": "en",
    "its:dir": dir,
  });
  const results: SparqlResults = {
    head: { vars: ["s", "v"] },
    results: {
      bindings: [
        { s: a, v: hi("ltr") },
        { s: a, v: hi("rtl") },
        { s: a, v: hi() },
      ],
    },
  };
  const graph = deriveSelectResultGraph(results);
  assert.ok(graph);
  assert.equal(graph.nodes.length, 4);
});

test("equivalent RDF literals share a node and an edge count", () => {
  const s = { type: "uri" as const, value: "urn:s" };
  const x = { type: "literal" as const, value: "x" };
  const graph = deriveSelectResultGraph({
    head: { vars: ["s", "o"] },
    results: { bindings: [
      { s, o: x },
      { s, o: { ...x, datatype: "http://www.w3.org/2001/XMLSchema#string" } },
      { s, o: { ...x, "xml:lang": "en" } },
      { s, o: { ...x, "xml:lang": "EN" } },
      { s, o: { ...x, datatype: "urn:other" } },
    ] },
  });
  assert.equal(graph?.totalNodes, 4);
  assert.deepEqual(graph?.edges.map((e) => e.count), [2, 2, 1]);
});

test("an unbound ?constructor does not invent a node between two bindings", () => {
  const graph = deriveSelectResultGraph({
    head: { vars: ["s", "constructor", "o"] },
    results: { bindings: [{ s: { type: "uri", value: "urn:s" }, o: { type: "uri", value: "urn:o" } }] },
  });
  assert.equal(graph?.totalNodes, 2);
  assert.deepEqual(graph?.edges.map((e) => e.label), ["o"]);
});

test("at the node limit only distinct unseen terms are omitted and counted", () => {
  const uri = (value: string) => ({ type: "uri" as const, value });
  const rows = Array.from({ length: MAX_SELECT_GRAPH_NODES - 1 }, (_, i) => ({
    s: uri("urn:s"), o: uri(`urn:${i}`),
  }));
  const head = { vars: ["s", "via", "o"] };
  const full = deriveSelectResultGraph({ head, results: { bindings: rows } });
  assert.ok(full && !full.truncated);
  const extra = { ...rows[0], via: uri("urn:extra") };
  const more = deriveSelectResultGraph({ head, results: { bindings: [...rows, extra, extra, rows[0]] } });
  assert.ok(more?.truncated);
  assert.equal(more.totalNodes, MAX_SELECT_GRAPH_NODES + 1);
  assert.equal(more.nodes.length, MAX_SELECT_GRAPH_NODES);
  assert.equal(more.edges.length, rows.length);
  assert.equal(more.edges[0].count, 2);
});

test("co-occurrence follows bound column order, direction and target variable", () => {
  const a = { type: "bnode" as const, value: "x" };
  const b = { type: "uri" as const, value: "urn:b" };
  const graph = deriveSelectResultGraph({
    head: { vars: ["s", "p", "q"] },
    results: { bindings: [{ s: a, p: b, q: a }, { s: a, p: a, q: b }] },
  });
  assert.ok(graph);
  assert.deepEqual(graph.nodes.map(({ label, kind, value }) => [label, kind, value]), [
    ["_:x", "bnode", "x"], ["urn:b", "uri", "urn:b"],
  ]);
  const [x, y] = graph.nodes.map((n) => n.id);
  assert.deepEqual(graph.edges.map((e) => [e.source, e.target, e.label]), [[x, y, "p"], [y, x, "q"], [x, y, "q"]]);
});

test("a row with only one bound term or only self links has no relationships", () => {
  const s = { type: "uri" as const, value: "urn:s" };
  assert.equal(deriveSelectResultGraph({
    head: { vars: ["s", "o"] }, results: { bindings: [{ s }, { s, o: s }] },
  }), null);
});

test("the circular layout centres a singleton and spaces four nodes around the margin", () => {
  assert.deepEqual(circularSelectGraphLayout(0, 100, 10), []);
  assert.deepEqual(circularSelectGraphLayout(1, 100, 10), [{ x: 50, y: 50 }]);
  const points = circularSelectGraphLayout(4, 100, 10);
  assert.deepEqual(points.map(({ x, y }) => [Math.round(x), Math.round(y)]), [
    [50, 10], [90, 50], [50, 90], [10, 50],
  ]);
  assert.ok(circularSelectGraphLayout(2, 10, 20).every(({ x, y }) => x === 5 && y === 5));
});

test("literal captions show why equal text belongs to different nodes", () => {
  const s = { type: "uri" as const, value: "urn:s" };
  const v = { type: "literal" as const, value: "1" };
  const graph = deriveSelectResultGraph({
    head: { vars: ["s", "v"] },
    results: { bindings: [
      { s, v: { ...v, "xml:lang": "ar", "its:dir": "rtl" } },
      { s, v: { ...v, datatype: "http://www.w3.org/2001/XMLSchema#integer" } },
    ] },
  });
  assert.deepEqual(graph?.nodes.map((n) => n.label), ["urn:s", '"1"@ar--rtl', '"1"^^xsd:integer']);
});

test("triple captions and values preserve nested literals", () => {
  const s = { type: "uri" as const, value: "urn:s" };
  const predicate = { type: "uri" as const, value: "urn:p" };
  const object = { type: "literal" as const, value: "hello", "xml:lang": "en" };
  const graph = deriveSelectResultGraph({
    head: { vars: ["s", "claim"] },
    results: { bindings: [
      { s, claim: { type: "triple", value: { subject: s, predicate, object } } },
      { s, claim: { type: "triple", value: { object, predicate, subject: s } } },
    ] },
  });
  assert.equal(graph?.nodes[1].label, '<<( <urn:s> <urn:p> "hello"@en )>>');
  assert.equal(graph?.nodes[1].value, graph?.nodes[1].label);
  assert.equal(graph?.edges[0].count, 2);
});
