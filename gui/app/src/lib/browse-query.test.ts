// Unit tests for the Browse tool's filters and query generator (#2701). The counts themselves
// are checked against the real engine in gui/e2e-playwright/specs/browse-tool.web.spec.ts.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  classFacetQuery,
  entityTableQuery,
  entityBlankNodesQuery,
  expandPrefixedName,
  hasFilter,
  pageBlankNodesQuery,
  resourceCountQuery,
  resourcePageQuery,
  toggleFilter,
  valueFacetQuery,
  withText,
  type BrowseFilter,
  type Selection,
} from "./browse-query.js";
import { queryUsesService } from "./federation.js";
import { classifyQuery } from "./query-form.js";

const select = (filters: BrowseFilter[], extra: Partial<Selection> = {}): Selection => ({
  scope: { kind: "default" },
  filters,
  matches: null,
  ...extra,
});
const PERSON: BrowseFilter = { kind: "class", iri: "http://e/Person" };
const TYPE = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";

test("every filter constrains the same resource, joined with AND", () => {
  const query = resourceCountQuery(
    select([
      PERSON,
      { kind: "predicate", iri: "http://e/age" },
      { kind: "value", predicate: "http://e/city", value: { type: "literal", value: "York", "xml:lang": "en" } },
      { kind: "blank-value", predicate: "http://e/address" },
      { kind: "links-to", iri: "http://e/Dog", predicate: "http://e/owns" },
    ]),
  );
  assert.equal(
    query,
    `SELECT (COUNT(DISTINCT ?s) AS ?n) WHERE {
  ?s ${TYPE} <http://e/Person> .
  { SELECT DISTINCT ?s WHERE { ?s <http://e/age> ?f1 . } }
  ?s <http://e/city> "York"@en .
  { SELECT DISTINCT ?s WHERE { ?s <http://e/address> ?f3 . FILTER(isBlank(?f3)) } }
  { SELECT DISTINCT ?s WHERE { ?s <http://e/owns> ?f4 . ?f4 ${TYPE} <http://e/Dog> . } }
}`,
  );
});

test("a facet counts resources inside the current filters, largest first and capped", () => {
  const query = classFacetQuery(select([PERSON]), 13);
  assert.match(query, /^SELECT \?c \(COUNT\(DISTINCT \?s\) AS \?n\)/);
  assert.ok(query.includes(`?s ${TYPE} <http://e/Person> .`));
  assert.match(query, /GROUP BY \?c ORDER BY DESC\(\?n\) \?c LIMIT 13$/);
  // With no filter the facet pattern already covers every resource; no second scan.
  assert.ok(!classFacetQuery(select([]), 13).includes("?anyP"));
});

test("every pattern of a filtered query stays inside the chosen named graph", () => {
  const scope = { kind: "named", graph: "http://e/g" } as const;
  const query = valueFacetQuery(select([PERSON], { scope }), "http://e/city", 5);
  assert.equal(query.match(/GRAPH <http:\/\/e\/g> \{/g)?.length, 2);
});

test("hostile values cannot change the query", () => {
  const text = '" } ; DROP ALL ; SELECT * { SERVICE <http://evil.test/> { ?s ?p "\n# \\';
  const queries = [
    resourceCountQuery(select(withText([], text, false))),
    resourceCountQuery(select(withText([], text, true), { matches: [{ type: "literal", value: text }] })),
    resourcePageQuery(select([{ kind: "value", predicate: "http://e/p", value: { type: "literal", value: text } }]), 5),
  ];
  for (const query of queries) {
    assert.ok(query.includes('\\" } ; DROP ALL'), query);
    // The host's own dispatch still sees a local SELECT.
    assert.equal(classifyQuery(query), "select");
    assert.equal(queryUsesService(query), false);
    assert.ok(!query.includes('?p "\n'), "no raw line break inside a literal");
  }
  assert.throws(() => resourceCountQuery(select([{ kind: "class", iri: "http://e/> . ?x ?y ?z . <http://e/" }])));
  assert.throws(() =>
    resourceCountQuery(select([{ kind: "value", predicate: "http://e/p", value: { type: "bnode", value: "b" } }])),
  );
});

test("text search reads labels and IRIs, or the index's values, and a prefixed name as its IRI", () => {
  const plain = resourceCountQuery(select(withText([], "ex:alice", false)));
  assert.ok(plain.includes('LCASE("http://example.org/alice")'));
  assert.ok(plain.includes("rdf-schema#label>"));
  const indexed = resourceCountQuery(
    select(withText([], "alice", true), { matches: [{ type: "literal", value: "Alice", "xml:lang": "en" }] }),
  );
  assert.ok(indexed.includes('VALUES ?textV { "Alice"@en }'));
  assert.ok(!indexed.includes("rdf-schema#label>"));
  assert.equal(expandPrefixedName("nope:alice"), null);
  assert.equal(expandPrefixedName("plain words"), null);
});

test("toggleFilter adds, finds and removes by meaning, not by object", () => {
  const value = (lang?: string): BrowseFilter => ({
    kind: "value",
    predicate: "http://e/p",
    value: { type: "literal", value: "x", ...(lang ? { "xml:lang": lang } : {}) },
  });
  const one = toggleFilter([], value());
  assert.ok(hasFilter(one, value()));
  assert.ok(!hasFilter(one, value("en")), "a language tag makes another value");
  assert.equal(toggleFilter(one, value("en")).length, 2);
  assert.deepEqual(toggleFilter(one, value()), []);
});

test("withText replaces the search and drops it when blank", () => {
  const first = withText([PERSON], " cat ", false);
  assert.deepEqual(first, [{ kind: "text", text: "cat", useIndex: false }, PERSON]);
  assert.equal(withText(first, "dog", false).filter((f) => f.kind === "text").length, 1);
  assert.deepEqual(withText(first, "  ", false), [PERSON]);
});

test("blank nodes are found through what names them", () => {
  const rows = pageBlankNodesQuery(select([PERSON]), 25, 50, 100);
  assert.match(rows, /ORDER BY isBlank\(\?s\) \?s LIMIT 25 OFFSET 50 \}\n {2}FILTER\(isBlank\(\?s\)\)/);
  const nested = entityBlankNodesQuery({ kind: "default" }, "http://e/a", 2, 10);
  assert.ok(nested.includes("<http://e/a> ?q1 ?b1 . FILTER(isBlank(?b1))"));
  assert.ok(nested.includes("?b1 ?q2 ?s . FILTER(isBlank(?s))"));
  // The result and both steps are distinct, so each node is read once.
  assert.equal(nested.match(/SELECT DISTINCT/g)?.length, 3);
});

test("the table counts a statement shared by several graphs once", () => {
  assert.match(entityTableQuery({ kind: "all" }, "urn:a"), /^SELECT DISTINCT \?p \?o WHERE/);
});

test("value filters treat language tag case as insignificant", () => {
  const value = (language: string): BrowseFilter => ({
    kind: "value", predicate: "urn:p", value: { type: "literal", value: "hi", "xml:lang": language },
  });
  assert.deepEqual(toggleFilter([value("en-US")], value("en-us")), []);
});
