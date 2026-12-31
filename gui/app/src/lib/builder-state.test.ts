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
import { mergeSuggestions, nodeContext, pickerEntries, readShapeProperties, readValueTypes } from "./builder-schema.js";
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

test("boolean keywords ignore case", () => {
  const read = parseQuery("SELECT * { ?s ?p TrUe FILTER(?s != <urn:s>) }");
  assert.ok(read.ok);
  assert.match(generateQuery(read.model).text, /\?s \?p true \./);
  assert.equal(reasonFor("SELECT * { ?s ?p ?x FILTER(?x = FALSE) }"), "shown");
});

test("a trailing semicolon can precede a filter or optional", () => {
  assert.equal(reasonFor("SELECT * { ?s ?p ?x ; FILTER(BOUND(?x)) }"), "shown");
  assert.equal(reasonFor("SELECT * { ?s ?p ?x ; OPTIONAL { ?s ?q ?y } }"), "shown");
});

test("the canvas reads escaped IRIs and keeps escaped names distinct from comments", () => {
  const read = parseQuery(String.raw`PREFIX e: <urn:\u00E9:> SELECT * { ?s e:a\#b <urn:\U0001F600> }`);
  assert.ok(read.ok);
  assert.equal(read.comments, false);
  assert.match(generateQuery(read.model).text, /<urn:é:a#b> <urn:😀>/);
});

test("typed prefixed names decode local escapes and preserve percent encodings", () => {
  const prefixes = [{ prefix: "e", iri: "urn:é:" }];
  assert.equal(iriFromText("e:a\\#b", prefixes), "urn:é:a#b");
  assert.equal(iriFromText("e:a%23b", prefixes), "urn:é:a%23b");
});

for (const text of [
  "PREFIX bad.: <urn:x:> SELECT * { ?s bad.:p ?o }",
  "PREFIX e: <relative> SELECT * { ?s ?p ?o }",
  String.raw`SELECT * { ?s ?p "\uD83D\uDE00" }`,
]) {
  test(`invalid syntax stays as text: ${text}`, () => {
    assert.equal(parseQuery(text).ok, false);
  });
}

test("a carriage return advances the error line, with or without a line feed", () => {
  for (const eol of ["\r", "\r\n", "\n"]) {
    assert.match(reasonFor(`SELECT * {${eol}# comment${eol}BIND(1 AS ?x) }`), /line 3/);
  }
});

test("the token limit is independent of trailing whitespace", () => {
  const start = "SELECT * { " + "?s ?p ?o . ".repeat(249);
  assert.ok(parseQuery(start + "} # end").ok);
  for (const suffix of ["}", "} "]) assert.match(reasonFor(start.slice(0, -2) + "; . " + suffix), /too long/);
});

test("a draft cannot merge branches or reuse an item id for a group", () => {
  const model = fullModel();
  const group = model.groups[0];
  assert.ok(group.kind === "union");
  for (const branches of [
    [group.branches[0], group.branches[0]],
    [group.branches[0], "required"],
    [group.branches[0], model.nodes[0].id],
  ]) {
    const groups: BuilderModel["groups"] = [{ ...group, branches }, model.groups[1]];
    assert.equal(parseDraft(serializeDraft({ model: { ...model, groups }, text: null })), null);
  }
  const groups = [...model.groups, model.groups[1]];
  assert.equal(parseDraft(serializeDraft({ model: { ...model, groups }, text: null })), null);
});

test("large numbers and grouped branch filters survive a text edit and reload", () => {
  const text = 'SELECT ?x { { ?x <urn:p> ?v FILTER(?v > 9007199254740993) } UNION { ?x <urn:q> "x"@fr } } LIMIT 0';
  const s = run([{ type: "text", text }]);
  assert.equal(s.unshown, null);
  const next = initialState(serializeDraft(s));
  const query = generateQuery(next.model);
  assert.deepEqual(query.omitted, []);
  assert.match(query.text, /FILTER\(\?v > 9007199254740993\)\s+\} UNION \{\s+\?x <urn:q> "x"@fr/);
  assert.match(query.text, /LIMIT 0$/);
  assert.match(reasonFor(text.replace("LIMIT 0", "LIMIT 9007199254740993")), /limit/i);
});

test("a cycle and an isolated node avoid an existing position on the canvas", () => {
  const initial = parseQuery("SELECT * { ?x ?p ?y }");
  assert.ok(initial.ok);
  const first = initial.model.nodes[0];
  const moved = moveNode(initial.model, first.id, { x: 320, y: 40 });
  const read = parseQuery("SELECT * { ?x ?p ?z . ?z ?p ?x . ?a a <urn:Class> }", moved);
  assert.ok(read.ok);
  const [x, z, a] = read.model.nodes;
  assert.deepEqual([x.x, x.y], [320, 40]);
  assert.ok(z.x > a.x && z.y > x.y);
});

test("changing a predicate excludes that link when narrowing the choices", () => {
  const a = addNode(emptyModel(), { kind: "variable", name: "a" });
  const link = addLink(a.model, a.id, null, { kind: "iri", iri: "urn:p" });
  assert.deepEqual(nodeContext(link.model, link.to), { kind: "reached", predicate: "urn:p", from: null });
  assert.deepEqual(nodeContext(link.model, link.to, { ignoreLink: link.id }), { kind: "any" });
  const lit = addNode(a.model, { kind: "literal", value: 'a"b', language: "fr" });
  const context = nodeContext(lit.model, lit.id);
  assert.ok(context.kind === "constant");
  assert.equal(context.token, '"a\\"b"@fr');
});

test("shape rows fill missing fields without overwriting the first name", () => {
  const iri = (value: string) => ({ type: "uri" as const, value });
  const literal = (value: string) => ({ type: "literal" as const, value });
  const path = iri("urn:p");
  assert.deepEqual(readShapeProperties([
    { path, name: literal("City") },
    { path, name: literal("Place"), class: iri("urn:City") },
    { path: literal("ignored") },
  ]), [{ path: "urn:p", name: "City", class: "urn:City", datatype: undefined }]);
  assert.deepEqual(readValueTypes([
    { dt: iri("urn:d"), lang: literal(""), n: literal("12") },
    { dt: iri("urn:l"), lang: literal("fr"), n: literal("2") },
    { lang: literal("en") },
  ]), [{ datatype: "urn:d", count: 12 }, { datatype: "urn:l", language: "fr", count: 2 }]);
});

test("a union in a draft needs at least two branches", () => {
  const model = addGroup(emptyModel(), "union").model;
  const group = model.groups[0];
  assert.ok(group.kind === "union");
  group.branches.pop();
  assert.equal(parseDraft(serializeDraft({ model, text: null })), null);
});

test("a prefixed subject may follow the triple dot without spaces", () => {
  const read = parseQuery("PREFIX e: <urn:e:> SELECT * { ?s ?p ?o.e:a e:b ?c }");
  assert.ok(read.ok);
  assert.match(generateQuery(read.model).text, /e:a e:b \?c/);
});

test("the canvas reads its own prefix with a combining mark", () => {
  const a = addNode(emptyModel(), { kind: "variable", name: "a" });
  const typed = addClass(a.model, a.id, "urn:test:Class");
  const query = generateQuery({ ...typed, prefixes: [{ prefix: "e\u0301", iri: "urn:test:" }] });
  assert.match(query.text, /a e\u0301:Class/);
  const read = parseQuery(query.text);
  assert.ok(read.ok);
  assert.equal(generateQuery(read.model).text, query.text);
});

test("a self link does not reapply the class being edited", () => {
  const a = addNode(emptyModel(), { kind: "variable", name: "a" });
  const typed = addClass(a.model, a.id, "urn:Person");
  const loop = addLink(typed, a.id, a.id, { kind: "iri", iri: "urn:knows" });
  assert.deepEqual(nodeContext(loop.model, a.id, { ignoreClass: true }),
    { kind: "reached", predicate: "urn:knows", from: null });
});

test("undo stops at the history limit and redo restores all retained changes", () => {
  const setLimit = (limit: number): BuilderAction => ({ type: "edit", change: (m) => setOptions(m, { limit }) });
  let state = run(Array.from({ length: 101 }, (_, i) => setLimit(i)));
  for (let i = 0; i < 101; i++) state = reduceBuilder(state, { type: "undo" });
  assert.equal(state.model.limit, 0);
  for (let i = 0; i < 101; i++) state = reduceBuilder(state, { type: "redo" });
  assert.equal(state.model.limit, 100);
});
