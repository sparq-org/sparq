// Unit tests for the query builder's model and SPARQL writer (#2700), without an engine. What the
// engine makes of the text is in builder-engine.test.ts.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  addAggregate,
  addBranch,
  addClass,
  addFilter,
  addGroup,
  addLink,
  addNode,
  emptyModel,
  freeName,
  groupChoices,
  isVariableName,
  moveNode,
  moveToNewGroup,
  nameProblem,
  removeGroup,
  removeNode,
  renameAlias,
  renameVariable,
  REQUIRED,
  setNodeTerm,
  setOptions,
  updateStatement,
  type BuilderModel,
  type NodeTerm,
} from "./builder-model.js";
import { conditionProblem, generateQuery, isQueryIri, XSD } from "./builder-sparql.js";

const FOAF = "http://xmlns.com/foaf/0.1/";
const EX = "http://example.org/";
const v = (name: string): NodeTerm => ({ kind: "variable", name });
const iri = (value: string) => ({ kind: "iri" as const, iri: value });

/** ?person a foaf:Person ; foaf:name ?name. Returns the ids too. */
function people() {
  const start = addNode(emptyModel(), v("person"));
  const typed = addClass(start.model, start.id, `${FOAF}Person`);
  const named = addLink(typed, start.id, null, iri(`${FOAF}name`));
  return { model: named.model, person: start.id, name: named.to, link: named.id };
}

test("a pattern is written with short names, one statement per line", () => {
  assert.equal(
    generateQuery(people().model).text,
    `PREFIX foaf: <${FOAF}>

SELECT ?person ?name WHERE {
  ?person a foaf:Person .
  ?person foaf:name ?name .
}
LIMIT 100`,
  );
});

test("groups, filters, sorting and options go where SPARQL reads them", () => {
  const { model, person } = people();
  let m = addFilter(model, "name", { kind: "text", match: "contains", text: "a", ignoreCase: true });
  const either = addGroup(m, "union");
  m = addLink(either.model, person, null, iri(`${EX}city`), either.id).model;
  const union = m.groups[0];
  assert.ok(union.kind === "union");
  const city = m.nodes.at(-1)!.id;
  m = addLink(m, person, city, iri(`${EX}town`), union.branches[1]).model;
  const optional = addGroup(m, "optional");
  m = addLink(optional.model, person, null, iri(`${FOAF}age`), optional.id).model;
  m = addFilter(m, "age", { kind: "compare", operator: ">=", value: { kind: "literal", value: "18", datatype: `${XSD}integer` } }, optional.id);
  m = setOptions(m, { distinct: true, limit: 5, orderBy: [{ variable: "age", descending: true }, { variable: "name", descending: false }], columns: ["age", "name"] });
  const { text, omitted, notes, columns } = generateQuery(m);
  assert.deepEqual([omitted, notes, columns], [[], [], ["age", "name"]]);
  assert.equal(
    text,
    `PREFIX foaf: <${FOAF}>
PREFIX ex: <${EX}>

SELECT DISTINCT ?age ?name WHERE {
  ?person a foaf:Person .
  ?person foaf:name ?name .
  {
    ?person ex:city ?city .
  } UNION {
    ?person ex:town ?city .
  }
  OPTIONAL {
    ?person foaf:age ?age .
    FILTER(?age >= 18)
  }
  FILTER(CONTAINS(LCASE(STR(?name)), LCASE("a")))
}
ORDER BY DESC(?age) ?name
LIMIT 5`,
  );
});

test("a summary returns its keys and calculated columns", () => {
  const { model, person } = people();
  let m = addLink(model, person, null, iri(`${EX}city`)).model;
  m = setOptions(m, { groupBy: ["city"], limit: null });
  m = addAggregate(m, "COUNT", "person");
  m = setOptions(m, {
    aggregates: m.aggregates.map((a) => ({ ...a, distinct: true })),
    orderBy: [{ variable: "count_person", descending: true }],
  });
  m = addAggregate(m, "COUNT", null);
  const { text, columns } = generateQuery(m);
  assert.deepEqual(columns, ["city", "count_person", "rows"]);
  assert.match(text, /^SELECT \?city \(COUNT\(DISTINCT \?person\) AS \?count_person\) \(COUNT\(\*\) AS \?rows\) WHERE \{$/m);
  assert.match(text, /\nGROUP BY \?city\nORDER BY DESC\(\?count_person\)$/);
  // Dropping the summary drops the sort key that only it had.
  assert.deepEqual(setOptions(m, { groupBy: [], aggregates: [] }).orderBy, []);
});

test("the text depends on the pattern only, not on where nodes are", () => {
  const { model, person } = people();
  const text = generateQuery(model).text;
  assert.equal(generateQuery(moveNode(model, person, { x: 900, y: 400 })).text, text);
  assert.equal(generateQuery(structuredClone(model)).text, text);
});

test("a named graph wraps the whole pattern", () => {
  const model = setOptions(people().model, { graph: `${EX}g`, limit: null });
  assert.match(generateQuery(model).text, /WHERE \{\n {2}GRAPH ex:g \{\n {4}\?person a foaf:Person \.\n[^}]*\n {2}\}\n\}$/);
});

test("the user's own prefixes win over the common ones, and unused ones are not declared", () => {
  const model = { ...people().model, prefixes: [{ prefix: "f", iri: FOAF }, { prefix: "zz", iri: "http://z/" }, { prefix: "foaf", iri: EX }] };
  const { text } = generateQuery(model);
  assert.match(text, /^PREFIX f: <http:\/\/xmlns\.com\/foaf\/0\.1\/>\n\nSELECT/);
  assert.match(text, /a f:Person/);
});

test("only an exact local name is shortened", () => {
  const texts = [`${FOAF}a/b`, `${FOAF}`, `${FOAF}a.`, `${FOAF}-a`, `${FOAF}a%20b`].map((p) => {
    const { model, link } = people();
    return generateQuery(updateStatement(model, link, { predicate: iri(p) })).text.includes(`<${p}> ?name .`);
  });
  assert.deepEqual(texts, [true, true, true, true, true]);
});

test("whatever cannot be written is left out and named, once", () => {
  const { model, person, name } = people();
  const messages = (m: BuilderModel) => generateQuery(m).omitted.map((o) => o.message);
  const lines = (m: BuilderModel) => generateQuery(m).text.split("\n").filter((l) => l.startsWith("  "));

  const open = addLink(model, person, null, null);
  assert.deepEqual(messages(open.model), ["The link from ?person to ?value has no predicate yet."]);
  assert.equal(lines(open.model).length, 2);

  const loose = addNode(model, v("alone"));
  assert.deepEqual(messages(loose.model), ["?alone is not used yet: give it a class or link it."]);

  const hostile = setNodeTerm(model, name, iri("http://e/> . ?s ?p ?o . <http://e/"));
  assert.equal(messages(hostile).length, 1);
  assert.deepEqual(lines(hostile), ["  ?person a foaf:Person ."]);

  const unlinked = addNode(model, iri("no scheme"));
  assert.deepEqual(messages(unlinked.model), ["no scheme: SPARQL cannot name the IRI “no scheme”."]);

  const said = addLink(addNode(model, { kind: "literal", value: "x" }).model, "i5", person, iri(`${EX}p`));
  assert.deepEqual(messages(said.model), ["“x” is a literal value, so nothing can be said about it."]);

  const early = addFilter(model, "name", { kind: "text", match: "contains", text: "", ignoreCase: false });
  assert.deepEqual(messages(early), ["The filter on ?name is not used: it has no text yet."]);

  const half = addGroup(model, "union");
  const filled = addClass(half.model, person, `${EX}A`, half.id);
  assert.deepEqual(messages(filled), ["Either/or 1 is not used: every branch needs at least one statement."]);
  // What drops out with it is marked too.
  assert.deepEqual(generateQuery(filled).omitted[0].items, [half.model.groups[0].id, filled.statements.at(-1)!.id]);

  assert.deepEqual(messages(setOptions(model, { columns: [] })), ["No column is chosen, so every variable is shown."]);
  assert.deepEqual(messages({ ...model, limit: -1 }), ["The limit is not used: it is not a whole number."]);
});

test("a filter only uses what its group can see", () => {
  const { model, person } = people();
  const either = addGroup(model, "union");
  let m = addLink(either.model, person, null, iri(`${EX}city`), either.id).model;
  const [union] = m.groups;
  assert.ok(union.kind === "union");
  m = addLink(m, person, null, iri(`${EX}town`), union.branches[1]).model;
  const bound = { kind: "bound", present: true } as const;
  assert.match(generateQuery(addFilter(m, "town", bound, union.branches[0])).omitted[0].message, /does not mention \?town/);
  assert.deepEqual(generateQuery(addFilter(m, "town", bound, union.branches[1])).omitted, []);
  // The value is missing in half the results, and a comparison would drop those.
  const compared = addFilter(m, "town", { kind: "language", range: "en" });
  assert.match(generateQuery(compared).notes[0].message, /also drops results where \?town is missing/);
  assert.deepEqual(generateQuery(addFilter(m, "town", { kind: "bound", present: false })).notes, []);
});

test("an unconnected pattern is pointed out, a shared constant does not connect it", () => {
  const { model } = people();
  const other = addNode(model, v("place"));
  const apart = addClass(other.model, other.id, `${EX}City`);
  assert.match(generateQuery(apart).notes[0].message, /share no variable/);
  assert.deepEqual(generateQuery(model).notes, []);
  const shared = addNode(model, iri(`${EX}london`));
  const a = addLink(shared.model, "i1", shared.id, iri(`${EX}in`)).model;
  const b = addNode(a, v("shop"));
  assert.equal(generateQuery(addLink(b.model, b.id, shared.id, iri(`${EX}in`)).model).notes.length, 1);
});

test("an aggregate cannot take a name the pattern uses", () => {
  let m = addAggregate(people().model, "COUNT", "person");
  m = renameAlias(m, m.aggregates[0].id, "name");
  assert.match(generateQuery(m).omitted[0].message, /\?name is already used/);
  assert.equal(nameProblem(people().model, "name", null), "?name is already used.");
});

test("typed filter values are checked, so a filter is never silently empty", () => {
  const compare = (value: string, type: string, operator: "=" | "<" = "=") =>
    conditionProblem({ kind: "compare", operator, value: { kind: "literal", value, datatype: XSD + type } });
  for (const [value, type] of [["18", "integer"], ["-1.5", "decimal"], ["1e6", "double"], ["2024-02-29", "date"], ["2024-05-31T12:00:00Z", "dateTime"], ["true", "boolean"]]) {
    assert.equal(compare(value, type), null, `${value} ${type}`);
  }
  for (const [value, type] of [["1.5", "integer"], ["x", "decimal"], ["", "integer"], ["31/05/2024", "date"], ["2024-13-01", "date"], ["2024-05-31", "dateTime"], ["yes", "boolean"]]) {
    assert.notEqual(compare(value, type), null, `${value} ${type}`);
  }
  assert.equal(conditionProblem({ kind: "compare", operator: "<", value: iri(EX) }), "IRIs can only be equal or not equal");
  // The empty string is a value like any other.
  assert.equal(conditionProblem({ kind: "compare", operator: "=", value: { kind: "literal", value: "" } }), null);
});

test("names: free, valid and renamed everywhere", () => {
  const { model } = people();
  assert.deepEqual(["Name", "first name!", "", "größe"].map((w) => freeName(model, w)), ["name2", "first_name", "x", "größe"]);
  assert.deepEqual(["a", "0x", "имя", "a b", "a.b", "a-b", "?a", "", "a\u00B7"].map(isVariableName), [true, true, true, false, false, false, false, false, false]);

  let m = addFilter(model, "name", { kind: "bound", present: true });
  m = addAggregate(setOptions(m, { groupBy: ["name"], orderBy: [{ variable: "name", descending: false }] }), "MIN", "name");
  m = renameVariable(m, "name", "label");
  assert.ok(!generateQuery(m).text.includes("?name"));
  assert.deepEqual(generateQuery(m).omitted, []);
});

test("removing a node or a group leaves nothing dangling", () => {
  const { model, person, name } = people();
  let m = addFilter(model, "name", { kind: "bound", present: true });
  m = setOptions(m, { orderBy: [{ variable: "name", descending: false }] });
  m = removeNode(m, name);
  assert.deepEqual([m.filters, m.orderBy, m.columns, m.statements.length], [[], [], ["person"], 1]);

  const optional = addGroup(model, "optional");
  const filled = addClass(optional.model, person, `${EX}A`, optional.id);
  const back = removeGroup(filled, optional.id);
  assert.deepEqual([back.groups, back.statements.map((s) => s.group)], [[], ["required", "required", "required"]]);
  assert.match(generateQuery(back).text, /\?person a ex:A \./);
});

test("a group lasts as long as a statement is in it, and its filters outlive it", () => {
  const { model, link } = people();
  let m = moveToNewGroup(model, link, "union");
  const [group] = m.groups;
  assert.ok(group.kind === "union");
  m = addFilter(m, "name", { kind: "bound", present: true }, group.branches[0]);
  m = addBranch(m, group.id);
  assert.equal(groupChoices(m).length, 4);

  // An unfinished either/or part stays while it is being filled.
  assert.deepEqual(setOptions(m, { distinct: true }).groups, m.groups);
  const emptied = updateStatement(m, link, { group: REQUIRED });
  assert.deepEqual([emptied.groups, emptied.filters.map((f) => f.group)], [[], [REQUIRED]]);
});

test("isQueryIri accepts full IRIs only", () => {
  for (const ok of ["http://e/a", "urn:x:y", "mailto:a@b", "http://e/é?q=1#f", "http://e/%20", "http://u@h:8080/x"]) {
    assert.ok(isQueryIri(ok), ok);
  }
  for (const bad of ["", "a", "/a", "//e/a", "http://e/a b", "http://e/%zz", "http://e/a[1]", "http://e/a#b#c", "http://e:port/", "1a:b", "http://e/\uD800"]) {
    assert.ok(!isQueryIri(bad), bad);
  }
});

test("query IRIs allow IP literals only as hosts", () => {
  for (const host of ["[::1]", "[2001:db8::1]", "[::ffff:192.0.2.1]", "[v1.site:abc]"]) {
    assert.ok(isQueryIri(`http://reader@${host}:8080/x`), host);
  }
  for (const bad of ["http://[abc]/", "http://[1::2::3]", "urn:[::1]", "https://x/[::1]", "http://[::1]:bad/"]) {
    assert.ok(!isQueryIri(bad), bad);
  }
});

test("private use characters are allowed only in the query component", () => {
  for (const c of ["\uE000", "\u{F0000}", "\u{10FFFD}"]) {
    assert.ok(isQueryIri(`urn:item?k=${c}#ok`));
    assert.ok(!isQueryIri(`urn:item${c}`));
    assert.ok(!isQueryIri(`urn:item#${c}`));
  }
});

test("a datatype named like an object property still gives a filter", () => {
  const model = addFilter(people().model, "name", {
    kind: "compare", operator: "=", value: { kind: "literal", value: "x", datatype: XSD + "constructor" },
  });
  assert.match(generateQuery(model).text, /FILTER\(\?name = "x"\^\^xsd:constructor\)/);
});

test("date filters check calendar days, times and offsets", () => {
  const problem = (value: string) => conditionProblem({
    kind: "compare", operator: ">=",
    value: { kind: "literal", value, datatype: XSD + (value.includes("T") ? "dateTime" : "date") },
  });
  for (const bad of ["1900-02-29", "2024-04-31", "2024-01-01+14:01", "2024-02-29T24:00:00.1",
    "2024-02-29T01:60:00", "2024-02-29T11:59:60Z", "2024-02-29T25:00:00"]) {
    assert.ok(problem(bad), bad);
  }
  for (const good of ["2000-02-29", "2024-04-30-14:00", "2024-01-31T24:00:00.00Z", "2024-01-31T23:59:59.9+05:30"]) {
    assert.equal(problem(good), null, good);
  }
});

test("a language and a datatype cannot silently replace each other", () => {
  const { model, name } = people();
  const result = generateQuery(setNodeTerm(model, name, {
    kind: "literal", value: "1", language: "en", datatype: XSD + "integer",
  }));
  assert.equal(result.omitted.length, 1);
  assert.doesNotMatch(result.text, /"1"@en/);
});

test("a link's new object is independent of its variable predicate", () => {
  const { model, person } = people();
  const link = addLink(model, person, null, { kind: "variable", name: "value" });
  assert.match(generateQuery(link.model).text, /\?person \?value \?value2 \./);
});

test("names derived from labels stay usable when the first letter changes case", () => {
  assert.equal(freeName(emptyModel(), "𐐀bc"), "𐐨bc");
});

test("lowercasing a label does not introduce a forbidden combining mark", () => {
  assert.ok(isVariableName(freeName(emptyModel(), "İstanbul")));
});

test("reversing a link keeps its group and removing its predicate clears dependent options", () => {
  const { model, link } = people();
  let m = moveToNewGroup(model, link, "optional");
  m = updateStatement(m, link, { reverse: true, predicate: { kind: "variable", name: "p" } });
  m = addFilter(m, "p", { kind: "bound", present: false });
  m = setOptions(m, { orderBy: [{ variable: "p", descending: true }] });
  assert.match(generateQuery(m).text, /OPTIONAL \{\s+\?name \?p \?person/);
  const back = updateStatement(m, link, { predicate: iri(EX + "knows") });
  assert.deepEqual([back.columns, back.filters, back.orderBy], [["person", "name"], [], []]);
  assert.match(generateQuery(m).text, /ORDER BY DESC\(\?p\)/);
});

test("renaming an aggregate keeps the sort on that column", () => {
  const m = addAggregate(people().model, "COUNT", null);
  const sorted = setOptions(m, { orderBy: [{ variable: "rows", descending: false }] });
  const renamed = renameAlias(sorted, m.aggregates[0].id, "total");
  assert.match(generateQuery(renamed).text, /COUNT\(\*\) AS \?total[\s\S]*ORDER BY \?total/);
});

test("a comparison keeps its value and operator on exactly one union branch", () => {
  const { model, person, link } = people();
  let m = moveToNewGroup(model, link, "union");
  const [group] = m.groups;
  assert.ok(group.kind === "union");
  m = addLink(m, person, null, iri(EX + "nickname"), group.branches[1]).model;
  m = addFilter(m, "name", {
    kind: "compare", operator: "!=", value: { kind: "literal", value: "Ada", language: "en" },
  }, group.branches[0]);
  const { text, omitted } = generateQuery(m);
  assert.deepEqual(omitted, []);
  assert.match(text, /foaf:name \?name \.\s+FILTER\(\?name != "Ada"@en\)\s+\} UNION \{\s+\?person ex:nickname \?nickname \.\s+\}\s+\}/);
});

test("full IRIs preserve supplementary characters and exclude noncharacters", () => {
  for (const c of ["😀", "\u{10000}", "\u{DFFFD}", "\u{E1000}", "\u{EFFFD}"]) {
    assert.ok(isQueryIri(`https://example.org/${c}`), c);
  }
  for (const c of ["\u{1FFFE}", "\u{DFFFF}", "\u{E0001}", "\u{EFFFE}"]) {
    assert.ok(!isQueryIri(`https://example.org/${c}`), c);
  }
});
