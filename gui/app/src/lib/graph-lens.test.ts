// Unit tests for graph lenses: validation, putting terms into queries, storage, import, export.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseNTriples, type RdfTerm } from "@sparq/client";

import {
  bindTerms,
  cleanLensName,
  DEFAULT_LENS,
  exportLens,
  importLens,
  LENS_SLOTS,
  lensFileName,
  lensProblems,
  lensQueryProblem,
  lensQueryText,
  newLensId,
  parseStoredLenses,
  termRefusal,
  uniqueLensName,
  type LensSlot,
} from "./graph-lens.js";

const object = (nt: string): RdfTerm => {
  const [st] = parseNTriples(`<http://ex/s> <http://ex/p> ${nt} .`).statements;
  assert.ok(st, `not a term: ${nt}`);
  return st.o;
};
const queries = {
  start: "CONSTRUCT WHERE { ?s ?p ?o } LIMIT 5",
  expand: "CONSTRUCT { ?node ?p ?o } WHERE { ?node ?p ?o }",
  nodes: "",
  edges: "",
  panel: "",
};

test("the built-in lens passes its own rules, and none of its queries use SERVICE", () => {
  assert.deepEqual(lensProblems(DEFAULT_LENS), {});
  for (const { slot } of LENS_SLOTS) assert.doesNotMatch(DEFAULT_LENS[slot], /SERVICE/i);
});

test("updates are refused in every query of a lens", () => {
  for (const { slot } of LENS_SLOTS) {
    for (const update of [
      "INSERT DATA { <http://ex/node> <http://ex/p> <http://ex/o> }",
      "# SELECT ?node\nPREFIX x: <http://ex/SELECT> DELETE WHERE { ?node ?p ?o }",
      "DROP ALL",
      "LOAD <http://ex/>",
    ]) {
      assert.match(lensQueryProblem(slot, update) ?? "", /only read data/, `${slot}: ${update}`);
      assert.throws(() => lensQueryText({ ...DEFAULT_LENS, [slot]: update }, slot, []));
    }
  }
});

test("each query must have its form and use its variable", () => {
  const cases: [LensSlot, string, RegExp | null][] = [
    ["start", "", /required/],
    ["start", "# only a comment", /required/],
    ["start", "SELECT * { ?s ?p ?o }", /CONSTRUCT or DESCRIBE/],
    ["start", "DESCRIBE <http://ex/a>", null],
    ["expand", "DESCRIBE ?node", /CONSTRUCT/],
    ["expand", "CONSTRUCT WHERE { ?node ?p ?o }", /WHERE \{ … \}/],
    ["expand", "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }", /\?node/],
    ["expand", "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o # ?node\n }", /\?node/],
    ["expand", "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?nodes }", /\?node/],
    ["expand", "CONSTRUCT { $node ?p ?o } { $node ?p ?o }", null],
    ["nodes", "", null],
    ["nodes", "ASK { ?node ?p ?o }", /SELECT/],
    ["nodes", "SELECT ?type { ?node a ?type }", /SELECT clause/],
    ["nodes", "SELECT (COUNT(*) AS ?rank) { ?node ?p ?o }", /SELECT clause/],
    ["nodes", "SELECT DISTINCT * { ?node a ?type }", null],
    ["edges", "SELECT ?edge ?label { ?edge <http://ex/l> ?label }", null],
    ["panel", "SELECT ?p ?o { ?node ?p ?o }", null],
    ["nodes", "SELECT (COUNT(?node) AS ?rank) { ?node ?p ?o }", /SELECT clause/],
    ["nodes", "SELECT (?x AS ?node) ?rank { ?x ?p ?node }", null],
    // A subquery is worked out for every node, unless it hands ?node out to be matched.
    ["panel", "SELECT ?o { { SELECT ?o { ?node ?p ?o } } }", /subquery/],
    ["panel", "SELECT ?o { { SELECT (COUNT(?node) AS ?n) { ?node ?p ?o } } }", /subquery/],
    ["panel", "SELECT ?o { ?node ?p ?o { SELECT ?node { { SELECT ?p { ?node ?p ?o } } } } }", /subquery/],
    ["panel", "SELECT ?o { SELECT ?o { ?node ?p ?o } }", /subquery/],
    // Or it meant another node, and then it needs another name.
    ["panel", "SELECT ?o ?n { ?node ?p ?o { SELECT ?o (COUNT(?node) AS ?n) { ?node ?q ?o } GROUP BY ?o } }", /or use another variable name/],
    ["panel", "SELECT ?o { { SELECT ?node ?o { ?node ?p ?o } } }", null],
    ["panel", "SELECT ?o { { SELECT DISTINCT * { ?node ?p ?o } } }", null],
    ["panel", "SELECT ?o { ?node ?p ?o { SELECT ?p { ?p ?q ?o } } }", null],
    // Look-alikes in names and comments.
    ["expand", "PREFIX e:<http://ex/add/> CONSTRUCT { ?node e:it\\'s ?o } WHERE { ?node e:it\\'s ?o }", null],
    ["expand", "PREFIX e: <http://ex/> CONSTRUCT { ?node e:x\\#y ?o } WHERE { ?node e:x\\#y ?o }", null],
    ["expand", "PREFIX select: <http://ex/> CONSTRUCT { ?node ?p ?o } WHERE { ?node ?p ?o }", null],
    ["panel", "# note\rSELECT ?o { ?node ?p ?o }", null],
    ["panel", "PREFIX e: <http://\\u0065x/> SELECT ?o { ?node e:p ?o }", null],
    ["expand", "PREFIX e: <http://ex/\\u00e9/add/> CONSTRUCT { ?node e:p ?o } WHERE { ?node e:p ?o }", null],
    ["panel", `SELECT ?p { ?node ?p "${"x".repeat(20_000)}" }`, /longer/],
  ];
  for (const [slot, query, expected] of cases) {
    const problem = lensQueryProblem(slot, query);
    if (expected) assert.match(problem ?? "none", expected, query);
    else assert.equal(problem, null, query);
  }
});

test("terms go to the start of the outermost WHERE group, past look-alikes", () => {
  const a = object("<http://ex/a>");
  const bound = (query: string) => bindTerms(query, "node", [a]);
  const v = "{ VALUES ?node { <http://ex/a> } ";
  assert.equal(
    bound("CONSTRUCT { ?node ?p [ ?q ?o ] } WHERE { { ?node ?p ?o } UNION { ?o ?q ?node } }"),
    `CONSTRUCT { ?node ?p [ ?q ?o ] } WHERE ${v} { ?node ?p ?o } UNION { ?o ?q ?node } }`,
  );
  assert.equal(
    bound("# { SELECT {\nPREFIX x: <http://ex/SELECT> SELECT (IF(?a < 3, '{', \"}\") AS ?b) { ?node ?p ?a FILTER(?a > 1) }"),
    `# { SELECT {\nPREFIX x: <http://ex/SELECT> SELECT (IF(?a < 3, '{', "}") AS ?b) ${v} ?node ?p ?a FILTER(?a > 1) }`,
  );
  assert.equal(
    bound("SELECT (EXISTS { ?x ?y ?z } AS ?e) ?node WHERE { ?node ?p ?o }"),
    `SELECT (EXISTS { ?x ?y ?z } AS ?e) ?node WHERE ${v} ?node ?p ?o }`,
  );
});

test("terms go around a subquery that is the whole WHERE group, and past look-alikes", () => {
  const a = object("<http://ex/a>");
  assert.equal(
    bindTerms("CONSTRUCT { ?node ?p ?o } WHERE { # all }\n SELECT ?node ?p ?o { ?node ?p ?o } } LIMIT 3", "node", [a]),
    "CONSTRUCT { ?node ?p ?o } WHERE { VALUES ?node { <http://ex/a> } { # all }\n SELECT ?node ?p ?o { ?node ?p ?o } }} LIMIT 3",
  );
  assert.equal(
    bindTerms("PREFIX select: <http://ex/> CONSTRUCT { ?node select:p ?o } WHERE { ?node ?p ?o }", "node", [a]),
    "PREFIX select: <http://ex/> CONSTRUCT { ?node select:p ?o } WHERE { VALUES ?node { <http://ex/a> }  ?node ?p ?o }",
  );
  assert.equal(
    bindTerms("PREFIX e: <http://ex/> SELECT * { ?node e:it\\'s ?o } # '", "node", [a]),
    "PREFIX e: <http://ex/> SELECT * { VALUES ?node { <http://ex/a> }  ?node e:it\\'s ?o } # '",
  );
  assert.equal(
    bindTerms("PREFIX e: <http://ex/\\u00e9/select/> SELECT * { ?node e:p ?o }", "node", [a]),
    "PREFIX e: <http://ex/\\u00e9/select/> SELECT * { VALUES ?node { <http://ex/a> }  ?node e:p ?o }",
  );
});

test("terms are written as terms: text cannot leave its quotes", () => {
  const evil = object('"x\\" } } ; DROP ALL #\\n\\\\u0022"');
  assert.equal(termRefusal(evil), null);
  assert.equal(
    bindTerms("SELECT * { ?node ?p ?o }", "node", [evil]),
    'SELECT * { VALUES ?node { "x\\" } } ; DROP ALL #\\n\\\\u0022" }  ?node ?p ?o }',
  );
  for (const nt of [
    "<http://ex/é>",
    '"hey"@en--ltr',
    '"1"^^<http://www.w3.org/2001/XMLSchema#integer>',
    '<<( <http://ex/a> <http://ex/p> "deep"@en )>>',
  ]) {
    assert.ok(bindTerms("SELECT * { ?node ?p ?o }", "node", [object(nt)]).includes(` ${nt} `), nt);
  }
});

test("a term that cannot be written in a query is refused, never patched in", () => {
  for (const nt of [
    "_:b0",
    "<<( _:b0 <http://ex/p> <http://ex/o> )>>",
    "<http://ex/\\u003E\\u007D>",
    "<http://ex/a b>",
  ]) {
    const term = object(nt);
    assert.ok(termRefusal(term), nt);
    assert.throws(() => bindTerms("SELECT * { ?node ?p ?o }", "node", [term]), nt);
  }
});

test("export and import give the same lens back, without its id", () => {
  const imported = importLens(exportLens(DEFAULT_LENS));
  assert.ok(imported.ok);
  const { id, name, ...rest } = DEFAULT_LENS;
  assert.equal(id, "default");
  assert.deepEqual(imported, { ok: true, name, queries: rest });
});

test("import refuses what is not a usable lens, and says why", () => {
  const file = { format: "sparq-graph-lens", version: 1, name: "L", ...queries };
  const cases: [string, RegExp][] = [
    ["{", /not JSON/],
    ["null", /not a graph lens/],
    ["[]", /not a graph lens/],
    [JSON.stringify({ ...file, format: "other" }), /not a graph lens/],
    [JSON.stringify({ ...file, version: 2 }), /version/],
    [JSON.stringify({ ...file, name: 3 }), /no name/],
    [JSON.stringify({ ...file, panel: ["SELECT"] }), /"Side panel" is not text/],
    [JSON.stringify({ ...file, expand: "CLEAR ALL" }), /"Expand a node": .*only read/],
    [`"${"x".repeat(200_001)}"`, /too large/],
  ];
  for (const [text, expected] of cases) {
    const result = importLens(text);
    assert.match(result.ok ? "accepted" : result.problem, expected);
  }
  const minimal = importLens(JSON.stringify({ ...file, nodes: undefined, extra: 1 }));
  assert.deepEqual(minimal, { ok: true, name: "L", queries });
});

test("stored lenses: older records have none, and unusable ones are kept apart", () => {
  assert.deepEqual(parseStoredLenses(undefined), { lenses: [], unreadable: [] });
  const good = { id: "lens-1", name: "Good", ...queries };
  const update = { ...good, id: "lens-2", panel: "DROP ALL" };
  const raw = [good, 7, null, update, { ...good, name: "Same id" }, { ...good, id: "default" }];
  const { lenses, unreadable } = parseStoredLenses(raw);
  assert.deepEqual(lenses, [good]);
  assert.deepEqual(unreadable.map((u) => u.raw), raw.slice(1));
  assert.equal(newLensId(raw), "lens-3");
});

test("names are one clean line, unique, and make a safe file name", () => {
  assert.equal(cleanLensName("  a\n\u202Eb\u0000 "), "a b");
  assert.equal(cleanLensName("\n"), "Untitled lens");
  assert.equal(cleanLensName("x".repeat(200)).length, 80);
  assert.equal(uniqueLensName("a", ["a", "a (2)"]), "a (3)");
  assert.equal(lensFileName("../My Lens!"), "my-lens.lens.json");
  assert.equal(lensFileName("🙂"), "graph.lens.json");
});

test("a lens variable belongs inside WHERE and has a case-sensitive name", () => {
  assert.match(lensQueryProblem("panel", "SELECT ?s { ?s ?p ?o } ORDER BY ?node") ?? "", /WHERE/);
});

test("a SELECT alias has a case-sensitive name", () => {
  assert.match(lensQueryProblem("nodes", "SELECT (?x AS ?Node) { ?node ?p ?x }") ?? "", /SELECT clause/);
});

test("the alias keyword needs no space before a variable", () => {
  assert.equal(lensQueryProblem("nodes", "SELECT (?x as?node) { ?node ?p ?x }"), null);
});

test("a unique name still fits when a long lens is reopened", () => {
  const name = "🙂".repeat(80);
  const second = uniqueLensName(name, [name]);
  const third = uniqueLensName(name, [name, second]);
  const { lenses } = parseStoredLenses([name, second, third].map((name, i) => ({ ...queries, id: String(i), name })));
  assert.deepEqual(lenses.map((l) => l.name), [name, "🙂".repeat(76) + " (2)", "🙂".repeat(76) + " (3)"]);
});

test("a prefix named select can start a group without creating a subquery", () => {
  const query = "PREFIX select: <urn:> SELECT ?p WHERE { select:a ?p ?node }";
  assert.equal(lensQueryProblem("panel", query), null);
  assert.equal(bindTerms(query, "node", [object("<urn:b>")]),
    "PREFIX select: <urn:> SELECT ?p WHERE { VALUES ?node { <urn:b> }  select:a ?p ?node }");
});

test("lens names remove direction marks as well as overrides", () => {
  assert.equal(cleanLensName("a\u200Eb\u200Fc\u061Cd"), "a b c d");
});
