// Unit tests for the Overview tool's class tree and link matrix (#2703).
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import type { SparqlBinding } from "@sparq/client";
import {
  buildClassTree,
  buildLinkMatrix,
  findClass,
  flattenTree,
  subtreeIris,
  tintStep,
  type ClassNode,
} from "./overview-model.js";
import { classLinksQuery, instanceTotalQuery, observedClassesQuery, pairPredicatesQuery, predicateCountsQuery } from "./overview-query.js";

const link = (sub: string, sup: string) => ({ sub, super: sup });
const outline = (roots: ClassNode[]) =>
  flattenTree(roots).map(({ node, depth }) => `${"-".repeat(depth)}${node.iri}:${node.count}`);

test("buildClassTree: nests by subclass and orders siblings by size", () => {
  const tree = buildClassTree(
    [{ iri: "Dog", count: 3 }, { iri: "Cat", count: 5 }, { iri: "Rock", count: 4 }],
    [link("Dog", "Animal"), link("Cat", "Animal")],
    false,
  );
  assert.deepEqual(outline(tree), ["Animal:0", "-Cat:5", "-Dog:3", "Rock:4"]);
  assert.equal(tree[0].weight, 8);
  assert.deepEqual(subtreeIris(tree[0]).sort(), ["Animal", "Cat", "Dog"]);
  assert.equal(findClass(tree, "Dog")?.count, 3);
  assert.equal(findClass(tree, "Fish"), null);
});

test("buildClassTree: a superclass outside a cut list is unknown, not zero", () => {
  assert.equal(buildClassTree([], [link("A", "B")], true)[0].count, null);
  assert.equal(buildClassTree([], [link("A", "B")], false)[0].count, 0);
});

test("buildClassTree: with inferred links, nests under the closest superclass", () => {
  const tree = buildClassTree(
    [{ iri: "Poodle", count: 1 }],
    // The closure states every ancestor, not only the parent.
    [link("Poodle", "Animal"), link("Poodle", "Dog"), link("Dog", "Animal")],
    false,
  );
  assert.deepEqual(outline(tree), ["Animal:0", "-Dog:0", "--Poodle:1"]);
});

test("buildClassTree: several parents nest once, cycles end, nothing is lost", () => {
  const twoParents = buildClassTree([{ iri: "C", count: 2 }], [link("C", "B"), link("C", "A")], false);
  assert.deepEqual(outline(twoParents), ["A:0", "-C:2", "B:0"]);
  assert.deepEqual(findClass(twoParents, "C")?.parents, ["A", "B"]);

  const cycle = buildClassTree(
    [{ iri: "A", count: 1 }],
    [link("A", "B"), link("B", "C"), link("C", "A")],
    false,
  );
  assert.deepEqual(flattenTree(cycle).map((r) => r.node.iri).sort(), ["A", "B", "C"]);
});

test("buildLinkMatrix: rows are the source class, columns the target", () => {
  const row = (a: string, b: string, n: string): SparqlBinding => ({
    a: { type: "uri", value: a },
    b: { type: "uri", value: b },
    n: { type: "literal", value: n },
  });
  const matrix = buildLinkMatrix(["P", "Q"], [row("P", "Q", "7"), row("Q", "Q", "2"), row("X", "Q", "99")]);
  assert.deepEqual(matrix.cells, [[0, 7], [0, 2]]);
  assert.equal(matrix.max, 7);
});

test("tintStep: zero is untinted, the largest is strongest, order is kept", () => {
  assert.equal(tintStep(0, 100), 0);
  assert.equal(tintStep(1, 100), 1);
  assert.equal(tintStep(100, 100), 5);
  assert.equal(tintStep(1, 1), 5);
  const steps = [1, 5, 10, 50, 100].map((n) => tintStep(n, 100));
  assert.deepEqual([...steps].sort(), steps);
});

test("link queries count a statement once and leave rdf:type out", () => {
  for (const query of [
    classLinksQuery({ kind: "all" }, ["http://e/A", "http://e/B"]),
    pairPredicatesQuery({ kind: "default" }, "http://e/A", "http://e/B", 11),
  ]) {
    assert.match(query, /SELECT DISTINCT [^{]*\?s \?p \?o WHERE/);
    assert.ok(query.includes("FILTER(?p != <http://www.w3.org/1999/02/22-rdf-syntax-ns#type>)"));
  }
  // A resource in both a class and its subclass is one instance of the pair.
  assert.ok(instanceTotalQuery({ kind: "default" }, ["http://e/A"]).includes("COUNT(DISTINCT ?s)"));
});

test("observed classes count the requested end even across graphs", () => {
  const scope = { kind: "all" } as const;
  for (const [end, variable] of [["subject", "?s"], ["object", "?o"]] as const) {
    const query = observedClassesQuery(scope, "urn:p", end, 12);
    assert.ok(query.includes(`COUNT(DISTINCT ${variable})`));
    assert.ok(query.includes(`${variable} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> ?c`));
    assert.match(query, /GRAPH \?graph0 .*\n.*GRAPH \?graph1 /);
    assert.match(query, /DESC\(\?n\) \?c LIMIT 12$/);
  }
  assert.match(predicateCountsQuery(scope, 9), /SELECT DISTINCT \?s \?p \?o WHERE/);
});
