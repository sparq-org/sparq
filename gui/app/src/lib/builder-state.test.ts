// Unit tests for reading SPARQL back onto the canvas, the builder's state and its stored draft
// (#2700).
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import { DEFAULT_QUERY } from "../data/sample-graph.js";
import { parseDraft, serializeDraft } from "./builder-draft.js";
import {
  addClass,
  addFilter,
  addGroup,
  addLink,
  addNode,
  addAggregate,
  emptyModel,
  moveNode,
  setOptions,
  type BuilderModel,
} from "./builder-model.js";
import { parseQuery } from "./builder-parse.js";
import { generateQuery, iriFromText } from "./builder-sparql.js";
import { mergeSuggestions, pickerEntries } from "./builder-schema.js";
import { initialState, reduceBuilder, type BuilderAction, type BuilderState } from "./builder-state.js";

const EX = "http://example.org/";
const reasonFor = (text: string) => {
  const read = parseQuery(text);
  return read.ok ? "shown" : read.reason;
};

test("the Query tool's own starting query can be shown", () => {
  const read = parseQuery(DEFAULT_QUERY);
  assert.ok(read.ok);
  assert.deepEqual(read.model.nodes.map((n) => n.term), [
    { kind: "variable", name: "s" },
    { kind: "variable", name: "name" },
    { kind: "variable", name: "age" },
  ]);
  assert.equal(read.model.limit, null);
  // Nodes read from text are placed apart.
  assert.equal(new Set(read.model.nodes.map((n) => `${n.x},${n.y}`)).size, 3);
});

test("a query the canvas cannot hold is refused with the reason, never shown in part", () => {
  const cases: [string, RegExp][] = [
    ["ASK { ?s ?p ?o }", /Only SELECT/],
    ["DELETE WHERE { ?s ?p ?o }", /Only SELECT/],
    ["SELECT * { ?s ?p ?o } OFFSET 5", /“OFFSET” on line 1/],
    ["SELECT * {\n ?s ?p ?o .\n BIND(1 AS ?x) }", /“BIND” on line 3/],
    ["SELECT * { ?s ?p ?o MINUS { ?s a ?o } }", /“MINUS”/],
    ["SELECT * { VALUES ?s { <http://e/a> } ?s ?p ?o }", /“VALUES”/],
    ["SELECT * { SERVICE <http://e/> { ?s ?p ?o } }", /“SERVICE”/],
    ["SELECT * { { SELECT ?s { ?s ?p ?o } } }", /“SELECT”/],
    ["SELECT * { { ?s ?p ?o } }", /nested/],
    ["SELECT * { ?s <http://e/a>/<http://e/b> ?o }", /“\/” on line 1/],
    ["SELECT * { ?s <http://e/a>* ?o }", /“\*”/],
    ["SELECT * { [] ?p ?o }", /“\[”/],
    ["SELECT * { _:b ?p ?o }", /blank node/],
    ["SELECT * { ?s ?p ?o . FILTER(?o > 1 || ?o < 0) }", /“\|”/],
    ["SELECT * { ?s ?p ?o . FILTER(REGEX(?o, \"a\")) }", /“REGEX”/],
    ["SELECT * { ?s ?p ?o . FILTER(?o = ?s) }", /“\?s”/],
    ["SELECT * { ?s ?p ?o . FILTER(CONTAINS(?o, \"a\")) }", /“\?o”/],
    ["SELECT * { ?s ?p \"x\"@ar--rtl }", /“@”/],
    ["SELECT * { ?s ?p ?o . OPTIONAL { ?s a ?c } ?s ?q ?c }", /after an OPTIONAL/],
    ["SELECT * { ?s ?p ?o . OPTIONAL { ?s a ?c } { ?s ?q ?c } UNION { ?c ?q ?s } }", /after an OPTIONAL/],
    ["SELECT * { ?s ?p ?o . OPTIONAL { ?s a ?c OPTIONAL { ?c a ?d } } }", /“OPTIONAL”/],
    ["SELECT (COUNT(*) AS ?n) ?s { ?s ?p ?o } GROUP BY ?s", /must come before/],
    ["SELECT (COUNT(*) AS ?n) { ?s ?p ?o } GROUP BY ?s", /GROUP BY variables/],
    ["SELECT ?s { ?s ?p ?o } GROUP BY ?s HAVING(COUNT(*) > 1)", /“HAVING”/],
    ["SELECT (GROUP_CONCAT(?o) AS ?n) { ?s ?p ?o }", /“GROUP_CONCAT”/],
    ["SELECT ?s ?x { ?s ?p ?o }", /\?x/],
    ["SELECT ?s ?s { ?s ?p ?o }", /\?s/],
    ["SELECT * { ?s foo:bar ?o }", /“foo:” is not declared/],
    ["BASE <http://e/> SELECT * { ?s <a> ?o }", /“BASE” on line 1/],
    ["PREFIX ex: <http://e/>\nBASE <http://e/> SELECT * { ?s <a> ?o }", /“BASE” on line 2/],
    ["SELECT * { ?s a <http://e/C> . ?s }", /“}” on line 1/],
    ["SELECT * { ?s ?p ?o . ?s ; . }", /“;” on line 1/],
    ["SELECT * { ?s <a> ?o }", /not a full IRI/],
    ["SELECT * FROM <http://e/g> { ?s ?p ?o }", /“FROM”/],
    ["SELECT * { GRAPH ?g { ?s ?p ?o } }", /named graph/],
    ["SELECT * { GRAPH <http://e/g> { ?s ?p ?o } ?s ?q ?o }", /“\?s”/],
    ["SELECT * { ?s ?p ?o . FILTER(?o = \"abc\"^^<http://www.w3.org/2001/XMLSchema#integer>) }", /not a whole number/],
    ["SELECT * { ?s ?p ?o . FILTER(?zz = 1) }", /does not mention \?zz/],
    ["SELECT * { ?s ?p ?o", /not complete/],
    ["SELECT * { ?s ?p }", /“\}”/],
    ["", /./],
  ];
  for (const [text, reason] of cases) assert.match(reasonFor(text), reason, text);
});

test("text of any length is answered quickly", () => {
  const statements = (n: number) => Array.from({ length: n }, (_, i) => `?a${i} ?b${i} ?c${i} .`).join("\n");
  assert.equal(parseQuery(`SELECT * { ${statements(200)} }`).ok, true);
  for (const text of [`SELECT * { ${statements(5000)} }`, `SELECT * { ?s ${"a.".repeat(100_000)}`]) {
    const start = performance.now();
    const read = parseQuery(text);
    assert.match(read.ok ? "" : read.reason, /too long/);
    assert.ok(performance.now() - start < 2000);
  }
});

test("one enormous value does not break the builder, and the text is kept", () => {
  for (const value of ["a".repeat(20_000_000), "\\u0041".repeat(2_000_000)]) {
    const text = `INSERT DATA { <http://e/a> <http://e/b> "${value}" }`;
    const state = reduceBuilder(initialState(), { type: "text", text });
    assert.match(state.unshown ?? "", /too long/);
    assert.ok(state.text === text);
  }
});

test("spelling may differ: prefixes, lists, quotes, case and comments", () => {
  const read = parseQuery(`prefix e: <${EX}> # people
    select distinct ?s where { ?s a e:P ; e:q 'it\\'s', "\\u0041" ; . optional { ?s e:r ?r } filter bound(?r) } order by asc(?s) limit 3`);
  assert.ok(read.ok);
  assert.ok(read.comments);
  assert.equal(
    generateQuery(read.model).text,
    `PREFIX e: <${EX}>

SELECT DISTINCT ?s WHERE {
  ?s a e:P .
  ?s e:q "it's" .
  ?s e:q "A" .
  OPTIONAL {
    ?s e:r ?r .
  }
  FILTER(BOUND(?r))
}
ORDER BY ?s
LIMIT 3`,
  );
});

test("editing the text keeps nodes where the user put them, equal literals included", () => {
  const read = parseQuery('SELECT * { ?s ?p "x" . ?s ?q "x" . ?s ?r ?o }');
  assert.ok(read.ok);
  let model = read.model;
  model.nodes.forEach((n, i) => (model = moveNode(model, n.id, { x: i * 300, y: 7 })));
  const again = parseQuery('SELECT * { ?new ?p "x" . ?s ?p "x" . ?s ?q "x" . ?s ?r ?o } LIMIT 1', model);
  assert.ok(again.ok);
  const at = again.model.nodes.map((n) => [n.term.kind === "literal" ? n.term.value : n.term.kind === "variable" ? n.term.name : "", n.x, n.y]);
  assert.deepEqual(at.filter(([, , y]) => y === 7), [["x", 300, 7], ["s", 0, 7], ["x", 600, 7], ["o", 900, 7]]);
  assert.equal(new Set(at.map(String)).size, at.length);
});

// ── State ───────────────────────────────────────────────────────────────────────────────────

const run = (actions: BuilderAction[], from = initialState()): BuilderState => actions.reduce(reduceBuilder, from);
const add = (name: string): BuilderAction => ({ type: "edit", change: (m) => addNode(m, { kind: "variable", name }).model });
const names = (s: BuilderState) => s.model.nodes.map((n) => (n.term.kind === "variable" ? n.term.name : "")).join();

test("typed text is kept when the canvas cannot show it, and the canvas is frozen", () => {
  const typed = "SELECT * { ?a ?b ?c MINUS { ?a a ?c } } # mine";
  let s = run([add("x"), { type: "text", text: typed }]);
  assert.match(s.unshown!, /MINUS/);
  assert.equal(names(s), "x");
  // Neither an edit nor a move may touch the text.
  s = run([add("y"), { type: "arrange", change: (m) => moveNode(m, "i1", { x: 1, y: 1 }) }], s);
  assert.deepEqual([names(s), s.text], ["x", typed]);
  // Giving the text up is explicit, and can be undone.
  s = run([{ type: "use-canvas" }], s);
  assert.deepEqual([s.text, s.unshown], [null, null]);
  s = run([{ type: "undo" }], s);
  assert.deepEqual([s.text, names(s)], [typed, "x"]);
});

test("the canvas follows text it can show; a canvas edit then rewrites it, undo restores it", () => {
  const typed = "SELECT * { ?a ?b ?c } # note";
  let s = run([{ type: "text", text: typed }]);
  assert.deepEqual([names(s), s.text, s.comments], ["a,c", typed, true]);
  s = run([{ type: "arrange", change: (m) => moveNode(m, m.nodes[0].id, { x: 500, y: 5 }) }], s);
  assert.deepEqual([s.text, s.model.nodes[0].x], [typed, 500]);
  s = run([add("z")], s);
  assert.deepEqual([names(s), s.text], ["a,c,z", null]);
  s = run([{ type: "undo" }], s);
  assert.deepEqual([names(s), s.text, s.model.nodes[0].x], ["a,c", typed, 500]);
  s = run([{ type: "redo" }], s);
  assert.equal(names(s), "a,c,z");
});

test("typing undoes as one step; a new change clears redo", () => {
  let s = run([add("x"), ...["S", "SE", "SEL"].map((text): BuilderAction => ({ type: "text", text, tag: "typing" }))]);
  s = run([{ type: "undo" }], s);
  assert.deepEqual([s.text, names(s)], [null, "x"]);
  s = run([{ type: "undo" }], s);
  assert.equal(names(s), "");
  s = run([add("y"), { type: "redo" }], s);
  assert.equal(names(s), "y");
});

// ── Draft ───────────────────────────────────────────────────────────────────────────────────

function fullModel(): BuilderModel {
  const a = addNode(emptyModel(), { kind: "variable", name: "a" });
  let m = addClass(a.model, a.id, `${EX}C`);
  m = addLink(m, a.id, addNode(m, { kind: "iri", iri: `${EX}o` }).id, { kind: "variable", name: "p" }).model;
  m = addNode(m, { kind: "iri", iri: `${EX}o` }).model;
  m = { ...m, statements: m.statements.filter((s) => s.kind === "class") };
  m = addLink(m, a.id, null, null).model;
  m = addNode(m, { kind: "literal", value: "x", language: "en" }).model;
  const union = addGroup(m, "union");
  m = addClass(union.model, a.id, `${EX}D`, union.id);
  const optional = addGroup(m, "optional");
  m = addClass(optional.model, a.id, `${EX}E`, optional.id);
  m = addFilter(m, "a", { kind: "compare", operator: "<", value: { kind: "literal", value: "1", datatype: `${EX}d` } }, union.id);
  for (const condition of [
    { kind: "text", match: "ends", text: "x", ignoreCase: true },
    { kind: "language", range: "en" },
    { kind: "datatype", iri: `${EX}d` },
    { kind: "bound", present: false },
  ] as const) m = addFilter(m, "a", condition);
  m = addAggregate(setOptions(m, { groupBy: ["a"], limit: null, distinct: true, graph: `${EX}g` }), "COUNT", null);
  return { ...m, orderBy: [{ variable: "a", descending: true }], prefixes: [{ prefix: "e", iri: EX }] };
}

test("a draft comes back exactly, with the user's text", () => {
  const model = fullModel();
  for (const text of [null, "SELECT broken"]) {
    assert.deepEqual(parseDraft(serializeDraft({ model, text })), { model, text });
  }
  assert.equal(serializeDraft({ model: emptyModel(), text: null }), undefined);
  assert.deepEqual(parseDraft(undefined), { model: emptyModel(), text: null });
});

test("a draft that cannot be read whole is not opened in part, and is not marked as changed", () => {
  const good = JSON.parse(serializeDraft({ model: fullModel(), text: null })!);
  assert.ok(parseDraft(JSON.stringify(good)));
  const broken: ((d: typeof good) => void)[] = [
    (d) => (d.version = 2),
    (d) => delete d.model.filters,
    (d) => (d.model.nodes[0].x = "1"),
    (d) => (d.model.nodes[0].term.kind = "blank"),
    (d) => (d.model.statements[0].node = "gone"),
    (d) => (d.model.statements[0].group = "gone"),
    (d) => (d.model.filters[0].condition.operator = "; DROP"),
    (d) => (d.model.aggregates[0].fn = "GROUP_CONCAT"),
    (d) => (d.model.nodes[1].id = d.model.nodes[0].id),
    (d) => (d.text = 5),
  ];
  for (const change of broken) {
    const draft = structuredClone(good);
    change(draft);
    assert.equal(parseDraft(JSON.stringify(draft)), null, String(change));
  }
  for (const junk of ["", "{", "null", "[]", '{"version":1}']) {
    const s = initialState(junk);
    assert.deepEqual([s.unreadable, s.changed, s.model], [true, false, emptyModel()], junk);
    assert.deepEqual([run([add("x")], s).unreadable, run([add("x")], s).changed], [false, true]);
  }
});

test("mergeSuggestions: shape entries join the observed ones, unseen ones come last", () => {
  const observed = { rows: [{ iri: "p", count: 3 }, { iri: "q", count: 1 }], truncated: false };
  const shapes = [{ iri: "q", name: "Q" }, { iri: "r" }];
  assert.deepEqual(mergeSuggestions(observed, shapes), [
    { iri: "p", count: 3 }, { iri: "q", count: 1, shape: "Q" }, { iri: "r", count: 0, shape: "" },
  ]);
  // In a list that was cut, an entry that is not there may still occur.
  assert.equal(mergeSuggestions({ ...observed, truncated: true }, shapes)[2].count, null);
});

test("a typed name is read with the query's prefixes first, and Enter takes it when it is complete", () => {
  const own = [{ prefix: "ex", iri: "http://corp.test/" }, { prefix: "", iri: "http://none.test/" }];
  assert.equal(iriFromText("ex:a", own), "http://corp.test/a");
  assert.equal(iriFromText(":a", own), "http://none.test/a");
  assert.equal(iriFromText("ex:a", []), `${EX}a`);
  assert.equal(iriFromText(" <ex:a> ", own), "ex:a");
  assert.equal(iriFromText("http://e/a", [{ prefix: "http", iri: "http://x/" }]), "http://e/a");

  const store = [`${EX}nameOf`, `${EX}name`].map((iri, i) => ({ iri, count: 2 - i }));
  const order = (text: string) => pickerEntries(store, text, [], (iri) => iri.slice(EX.length)).map((e) => e.iri.slice(EX.length));
  assert.deepEqual(order(""), ["nameOf", "name"]);
  assert.deepEqual(order("nam"), ["nameOf", "name"]);
  assert.deepEqual(order("ex:name"), ["name"]);
  assert.deepEqual(order(`${EX}name`), ["name", "nameOf"]);
  assert.deepEqual(order(`${EX}na`), ["na", "nameOf", "name"]);
  assert.deepEqual(order("ex:"), [""]);
});
