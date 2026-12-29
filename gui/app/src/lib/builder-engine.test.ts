// Property tests of the query builder against the real engine (#2700): whatever is on the canvas,
// the query parses, keeps its structure and finds what a hand-written query finds.
//
// Uses the browser engine bundle, `js/wasm` (js: npm run build:wasm), and fails without it.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import { COMMON_PREFIXES, termToNTriples, type SparqlTerm } from "@sparq/client";
import { initSync, Store } from "../../../../js/wasm/sparq_wasm.js";

import {
  addAggregate,
  addClass,
  addFilter,
  addGroup,
  addLink,
  addNode,
  AGGREGATE_FUNCTIONS,
  COMPARE_OPERATORS,
  emptyModel,
  patternVariables,
  REQUIRED,
  setOptions,
  type BuilderModel,
  type Condition,
  type FilterValue,
  type NodeTerm,
  type PredicateTerm,
} from "./builder-model.js";
import { parseQuery } from "./builder-parse.js";
import {
  betweenChoicesQuery,
  classChoicesQuery,
  nodeContext,
  predicateChoicesQuery,
  readShapeProperties,
  readValueTypes,
  shapePropertiesQuery,
  valueTypesQuery,
} from "./builder-schema.js";
import { generateQuery, isQueryIri, XSD } from "./builder-sparql.js";
import { RDF_TYPE } from "./explore-query.js";
import { countedIris } from "./overview-model.js";

initSync({ module: readFileSync(new URL("../../../../js/wasm/sparq_wasm_bg.wasm", import.meta.url)) });

const EX = "http://example.org/";
const FOAF = "http://xmlns.com/foaf/0.1/";
const iri = (value: string) => ({ kind: "iri" as const, iri: value });
const variable = (name: string) => ({ kind: "variable" as const, name });

type Row = Record<string, SparqlTerm>;
const select = (store: Store, query: string): Row[] => JSON.parse(store.query(query)).results.bindings;
/** Rows as text, in result order. */
const table = (rows: Row[]) => rows.map((r) => Object.keys(r).sort().map((k) => `${k}=${termToNTriples(r[k])}`).join(" "));

const PEOPLE = Store.load(
  `@prefix ex: <${EX}> . @prefix foaf: <${FOAF}> . @prefix xsd: <${XSD}> .
   @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> . @prefix sh: <http://www.w3.org/ns/shacl#> .
   ex:ann a foaf:Person ; foaf:name "Ann"@en ; foaf:age 30 ; ex:city ex:york ; foaf:knows ex:bob, ex:cat .
   ex:bob a foaf:Person ; foaf:name "Bob" ; foaf:age 25 ; ex:city ex:york ; ex:nick "Bobby" .
   ex:cat a foaf:Person, ex:Student ; foaf:name "Cat"@fr ; foaf:age 19 ; ex:city ex:leeds ; ex:joined "2024-01-05"^^xsd:date .
   ex:york a ex:City ; rdfs:label "York" . ex:leeds a ex:City ; rdfs:label "Leeds" .
   ex:Student rdfs:subClassOf foaf:Person .
   ex:PersonShape a sh:NodeShape ; sh:targetClass foaf:Person ;
     sh:property [ sh:path foaf:age ; sh:name "Age" ; sh:datatype xsd:integer ] ,
                 [ sh:path ex:employer ; sh:class ex:Company ] .`,
  "turtle",
);

// ── Random canvases ─────────────────────────────────────────────────────────────────────────

/** A small deterministic generator, so a failure names a seed that repeats it. */
function random(seed: number) {
  let state = seed;
  const next = () => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const int = (n: number) => Math.floor(next() * n);
  return { int, chance: (p: number) => next() < p, pick: <T>(items: readonly T[]) => items[int(items.length)] };
}

const HOSTILE = [
  '"', "'", "\\", '\\"', '" . ?s ?p ?o . "', '") } ; DROP ALL ; SELECT * { ("', "} UNION { ?a ?b ?c", "# comment",
  "\n", "\r\n", "\t\u0000\u0007", "\\u0022", "\\U00000022", "'''", '"""', "\uD800", "\uDC00x", "é\u202E𝒳", "?x", "$x", "@en", "^^xsd:string", " ",
];
const HOSTILE_IRIS = [
  "http://e/> . ?s ?p ?o . <http://e/", "http://e/a b", "http://e/\\u003E", "http://e/{x}", "relative", "", "http://e/%zz",
  "http://e/a[1]", "_:b0", "http://e/#a#b", "http://e/'(x)*;,", "http://e/é", `${FOAF}a.b`, `${EX}x;y`, `${EX}`, "javascript:alert(1)", "http://e/\uD800",
];
const HOSTILE_NAMES = ["x y", "x) { ?a", "", "x.", "имя", "0", "x}#", "x-1", "SELECT", "\uD835", "a\u0301"];

function randomModel(seed: number): BuilderModel {
  const r = random(seed);
  // Half of the canvases hold parts that cannot be written. The other half are written almost
  // whole, so that hostile text really reaches the query.
  const wild = r.chance(0.5);
  const strings = wild ? HOSTILE : HOSTILE.filter((text) => !/[\uD800-\uDFFF]/u.test(text));
  const string = () => Array.from({ length: r.int(4) }, () => r.pick(strings)).join("");
  const anyIri = () => (wild && r.chance(0.4) ? r.pick(HOSTILE_IRIS) : r.pick([`${EX}a`, `${EX}b`, `${FOAF}name`, `${EX}C`, `${XSD}integer`]));
  const literal = () => {
    const kind = r.int(5);
    if (kind === 0) return { value: string() };
    if (kind === 1) return { value: string(), language: r.pick(wild ? ["en-GB", "e n", "", 'en" .'] : ["en", "en-GB"]) };
    if (kind === 2) return { value: r.pick(["1", "-7", "+1", "01", "x", ""]), datatype: `${XSD}integer` };
    if (kind === 3) return { value: r.pick(["1.5", "1.", ".5", "true", "1e3"]), datatype: XSD + r.pick(["decimal", "boolean", "double"]) };
    return { value: string(), datatype: anyIri() };
  };
  const term = (): NodeTerm => {
    const kind = r.int(6);
    if (kind < 3) return variable(r.pick(["a", "b", "c", "d", "e", "f"]));
    if (kind === 3 && wild) return variable(r.pick(HOSTILE_NAMES));
    return kind === 4 ? iri(anyIri()) : { kind: "literal", ...literal() };
  };
  const value = (): FilterValue => (r.chance(0.3) ? iri(anyIri()) : { kind: "literal", ...literal() });
  const condition = (): Condition => {
    switch (r.int(5)) {
      case 0: return { kind: "compare", operator: r.pick(COMPARE_OPERATORS), value: value() };
      case 1: return { kind: "text", match: r.pick(["contains", "starts", "ends"]), text: string(), ignoreCase: r.chance(0.5) };
      case 2: return { kind: "language", range: r.pick(["en", "*", "", 'x")']) };
      case 3: return { kind: "datatype", iri: anyIri() };
      default: return { kind: "bound", present: r.chance(0.5) };
    }
  };
  let m = emptyModel();
  const name = () => {
    const used = wild ? [] : patternVariables(m);
    if (used.length > 0) return r.pick(used);
    return wild && r.chance(0.15) ? r.pick(HOSTILE_NAMES) : r.pick(["a", "b", "c", "d", "e", "f", "p"]);
  };
  for (let i = r.int(3); i > 0; i--) m = addGroup(m, r.pick(["optional", "union"])).model;
  const groups = [REQUIRED, REQUIRED, ...m.groups.flatMap((g) => (g.kind === "union" ? g.branches : [g.id]))];
  for (let i = 1 + r.int(5); i > 0; i--) m = addNode(m, term()).model;
  const node = () => r.pick(m.nodes).id;
  for (let i = r.int(3); i > 0; i--) m = addClass(m, node(), anyIri(), r.pick(groups));
  for (let i = r.int(7); i > 0; i--) {
    const predicate: PredicateTerm | null = r.chance(0.1) ? null : r.chance(0.2) ? variable(name()) : iri(anyIri());
    const from = m.nodes.filter((n) => wild || n.term.kind !== "literal");
    if (from.length > 0) m = addLink(m, r.pick(from).id, r.chance(0.8) ? node() : null, predicate, r.pick(groups)).model;
  }
  for (let i = r.int(4); i > 0; i--) m = addFilter(m, name(), condition(), r.pick(groups));
  if (r.chance(0.3)) {
    m = setOptions(m, { groupBy: [name(), name()] });
    for (let i = r.int(3); i > 0; i--) m = addAggregate(m, r.pick(AGGREGATE_FUNCTIONS), r.chance(0.2) ? null : r.pick(["a", "b", "c"]));
    m = { ...m, aggregates: m.aggregates.map((a) => ({ ...a, distinct: r.chance(0.4), alias: r.chance(0.2) ? name() : a.alias })) };
  }
  // Straight assignment, as a stored draft would: the edit functions would tidy some of this.
  return {
    ...m,
    distinct: r.chance(0.3),
    columns: r.chance(0.5) ? m.columns : [name(), name(), name()],
    orderBy: Array.from({ length: r.int(3) }, () => ({ variable: name(), descending: r.chance(0.5) })),
    limit: r.pick(wild ? [-1, 1.5, NaN, 1e300] : [null, 0, 10, 100]),
    graph: r.chance(0.2) ? anyIri() : null,
    prefixes: r.chance(0.3) ? [{ prefix: r.pick(["foaf", "p", "p:", "x y", "ex", ""]), iri: anyIri() }] : [],
  };
}

/** What a model says, without ids or places, and without what `skipped` names. */
function meaning(model: BuilderModel, skipped: ReadonlySet<string> = new Set()) {
  const groups = model.groups
    .filter((g) => !skipped.has(g.id))
    .map((g) => (g.kind === "union" ? g.branches : [g.id]));
  const place = (id: string) => groups.findIndex((b) => b.includes(id)) + (groups.find((b) => b.includes(id))?.indexOf(id) ?? 0) / 10;
  const written = new Set([REQUIRED, ...groups.flat()]);
  const terms = new Map(model.nodes.filter((n) => !skipped.has(n.id)).map((n) => [n.id, plain(n.term)]));
  // `?x a <C>` is a class chip or a link to a node for the class; both are the same statement.
  const all = model.statements.flatMap((s) => {
    const [from, verb, to] = s.kind === "class" ? [s.node, "a", plain(iri(s.iri))] : [s.from, s.predicate, terms.get(s.to)];
    const predicate = typeof verb === "object" && verb?.kind === "iri" && verb.iri === RDF_TYPE ? "a" : verb;
    if (skipped.has(s.id) || !written.has(s.group) || !terms.has(from) || to === undefined) return [];
    return [JSON.stringify([place(s.group), terms.get(from), predicate, to])];
  });
  const filters = model.filters
    .filter((f) => !skipped.has(f.id) && written.has(f.group))
    .map((f) => JSON.stringify([place(f.group), f.variable, f.condition.kind === "compare" ? [f.condition.operator, plain(f.condition.value)] : f.condition]));
  const aggregates = model.aggregates.filter((a) => !skipped.has(a.id)).map((a) => ({ ...a, id: "" }));
  return { groups: groups.map((b) => b.length), statements: all.sort(), filters: filters.sort(), aggregates };
}

/** A term with one spelling: a plain string has no datatype, and neither does a tagged one. */
function plain(term: NodeTerm): string {
  if (term.kind !== "literal") return JSON.stringify([term.kind, term.kind === "iri" ? term.iri : term.name]);
  const datatype = term.language !== undefined || term.datatype === `${XSD}string` ? undefined : term.datatype;
  return JSON.stringify(["literal", term.value, term.language, datatype]);
}

test("every canvas gives a query the engine accepts, and which reads back as the same query", () => {
  const empty = Store.load("", "turtle");
  const seen = { omitted: 0, union: 0, optional: 0, summary: 0, hostile: 0 };
  for (let seed = 1; seed <= 4000; seed++) {
    const model = randomModel(seed);
    const { text, omitted, columns } = generateQuery(model);
    let result: { head: { vars: string[] } };
    try {
      result = JSON.parse(empty.query(text));
    } catch (error) {
      assert.fail(`seed ${seed}: ${error}\n${text}`);
    }
    assert.deepEqual(result.head.vars, columns, `seed ${seed}\n${text}`);

    const read = parseQuery(text);
    assert.ok(read.ok, `seed ${seed}: ${read.ok ? "" : read.reason}\n${text}`);
    // A prefix the user declared and did not use is in the model only.
    assert.equal(generateQuery({ ...read.model, prefixes: model.prefixes }).text, text, `seed ${seed}`);

    seen.omitted += omitted.length > 0 ? 1 : 0;
    seen.union += text.includes("} UNION {") ? 1 : 0;
    seen.optional += text.includes("OPTIONAL {") ? 1 : 0;
    seen.summary += text.includes("GROUP BY") ? 1 : 0;
    seen.hostile += text.includes("\\") ? 1 : 0;
  }
  // The generator would prove little if it never reached these.
  for (const [what, count] of Object.entries(seen)) assert.ok(count > 300, `${what}: ${count}`);
});

test("the query says what the canvas says, except for what is reported as left out", () => {
  let whole = 0;
  let compared = 0;
  for (let seed = 1; seed <= 4000; seed++) {
    const model = randomModel(seed);
    // Unions are always written before optionals; both sides must count groups alike.
    model.groups.sort((a, b) => b.kind.localeCompare(a.kind));
    const { text, omitted } = generateQuery(model);
    const read = parseQuery(text);
    assert.ok(read.ok);
    const skipped = new Set(omitted.flatMap((o) => o.items ?? []));
    assert.deepEqual(meaning(read.model), meaning(model, skipped), `seed ${seed}\n${text}`);
    compared += read.model.statements.length;
    whole += model.statements.length > 1 && skipped.size === 0 ? 1 : 0;
  }
  assert.ok(compared > 5000 && whole > 200, `${compared} statements, ${whole} whole canvases`);
});

test("a hostile value is matched exactly, as a node, in a filter and as text", () => {
  for (const value of HOSTILE.filter((h) => !/[\uD800-\uDFFF]/.test(h.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, "")))) {
    const quad = (s: string, o: SparqlTerm) => `<${EX}${s}> <${EX}p> ${termToNTriples(o)} .\n`;
    const store = Store.load(quad("hit", { type: "literal", value }) + quad("miss", { type: "literal", value: `${value}!` }), "ntriples");
    const s = addNode(emptyModel(), variable("s"));
    const asNode = addNode(s.model, { kind: "literal", value });
    const node = addLink(asNode.model, s.id, asNode.id, iri(`${EX}p`)).model;
    const link = addLink(s.model, s.id, null, iri(`${EX}p`)).model;
    const queries = [
      node,
      addFilter(link, "p", { kind: "compare", operator: "=", value: { kind: "literal", value } }),
      addFilter(link, "p", { kind: "text", match: "ends", text: value, ignoreCase: false }),
    ];
    for (const model of queries) {
      const { text } = generateQuery(setOptions(model, { columns: ["s"] }));
      assert.deepEqual(table(select(store, text)), [`s=<${EX}hit>`], `${JSON.stringify(value)}\n${text}`);
    }
  }
});

test("isQueryIri accepts nothing the engine rejects", () => {
  const empty = Store.load("", "turtle");
  const r = random(7);
  const pieces = ["http://", "a", "/", "?", "#", "%", "%4", "%41", "[", "]", ":", "@", "é", "\u00A0", "\uE000", "\uFFFF", "\u{1FFFE}", "\u{E0001}", "\u{F0000}", "::1", "8", "'", "(", "~", " ", "\\", "urn:"];
  let accepted = 0;
  for (let i = 0; i < 20_000; i++) {
    const candidate = r.pick(["http://", "urn:", "x:", ""]) + Array.from({ length: r.int(7) }, () => r.pick(pieces)).join("");
    if (!isQueryIri(candidate)) continue;
    accepted++;
    assert.doesNotThrow(() => empty.query(`ASK { <${candidate}> ?p ?o }`), JSON.stringify(candidate));
  }
  assert.ok(accepted > 500, `${accepted} accepted`);
});

// ── Results against hand-written queries ────────────────────────────────────────────────────

const HAND_WRITTEN: Record<string, string> = {
  "a plain pattern": `SELECT ?name ?age WHERE { ?p foaf:name ?name ; foaf:age ?age . } ORDER BY ?age`,
  "a comparison": `SELECT ?p WHERE { ?p foaf:age ?age . FILTER(?age > 19 && ?age <= 25) }`,
  "text and language": `SELECT ?p ?n WHERE { ?p foaf:name ?n FILTER LANGMATCHES(LANG(?n), "*") FILTER(CONTAINS(LCASE(STR(?n)), LCASE("A"))) } ORDER BY ?p`,
  "a date": `SELECT ?p WHERE { ?p ex:joined ?d . FILTER(?d >= "2024-01-01"^^xsd:date) FILTER(DATATYPE(?d) = xsd:date) }`,
  "an optional part and its absence": `SELECT ?p ?nick WHERE { ?p a foaf:Person . OPTIONAL { ?p ex:nick ?nick . } FILTER(!BOUND(?nick)) } ORDER BY DESC(?p)`,
  "either/or": `SELECT DISTINCT ?x WHERE { { ?x a ex:City . } UNION { ?x a ex:Student . } } ORDER BY ?x`,
  "a summary": `SELECT ?city (COUNT(DISTINCT ?p) AS ?n) (AVG(?age) AS ?mean) WHERE { ?p ex:city ?city ; foaf:age ?age } GROUP BY ?city ORDER BY DESC(?n) LIMIT 1`,
  "a variable predicate": `SELECT ?q ?o WHERE { ex:bob ?q ?o . FILTER(?q != rdf:type) } ORDER BY ?q`,
};
const PREFIXES = COMMON_PREFIXES.filter((p) => p.prefix !== "dcterms").map((p) => `PREFIX ${p.prefix}: <${p.iri}>`).join("\n");

for (const [what, query] of Object.entries(HAND_WRITTEN)) {
  test(`${what}: the canvas version of a hand-written query finds the same rows`, () => {
    const text = `${PREFIXES}\n${query}`;
    const read = parseQuery(text);
    assert.ok(read.ok, read.ok ? "" : read.reason);
    const written = generateQuery(read.model).text;
    assert.notEqual(written, text);
    const wanted = table(select(PEOPLE, text));
    assert.ok(wanted.length > 0);
    assert.deepEqual(table(select(PEOPLE, written)), wanted, written);
  });
}

// ── Pickers ─────────────────────────────────────────────────────────────────────────────────

const DEFAULT = { kind: "default" } as const;
const counts = (query: string, name: string) =>
  countedIris(select(PEOPLE, query), name).map((c) => [c.iri.replace(/^.*[/#]/, ""), c.count]);

test("the pickers count what occurs where the node stands", () => {
  const start = addNode(emptyModel(), variable("p"));
  const typed = addClass(start.model, start.id, `${FOAF}Person`);
  const city = addLink(typed, start.id, null, iri(`${EX}city`));
  const m = city.model;

  assert.deepEqual(nodeContext(m, start.id), { kind: "class", iri: `${FOAF}Person` });
  assert.deepEqual(counts(predicateChoicesQuery(DEFAULT, nodeContext(m, start.id), "out", 20), "p"), [
    ["city", 3], ["type", 3], ["age", 3], ["name", 3], ["joined", 1], ["nick", 1], ["knows", 1],
  ]);
  assert.deepEqual(counts(predicateChoicesQuery(DEFAULT, nodeContext(m, start.id), "in", 20), "p"), [["knows", 2]]);
  // The city node has no class of its own, so it is what foaf:Person reaches through ex:city.
  const reached = nodeContext(m, city.to);
  assert.deepEqual(reached, { kind: "reached", predicate: `${EX}city`, from: `${FOAF}Person` });
  assert.deepEqual(counts(predicateChoicesQuery(DEFAULT, reached, "out", 20), "p"), [["type", 2], ["label", 2]]);
  assert.deepEqual(counts(classChoicesQuery(DEFAULT, reached, 20), "c"), [["City", 2]]);
  // Choosing a node's class again must offer more than the class it has.
  assert.deepEqual(nodeContext(m, start.id, { ignoreClass: true }), { kind: "has", predicate: `${EX}city` });
  // Changing a link's predicate must not be narrowed by that predicate.
  const ends = [start.id, city.to].map((id) => nodeContext(m, id, { ignoreLink: city.id })) as [never, never];
  assert.deepEqual(counts(betweenChoicesQuery(DEFAULT, ...ends, 20), "p").sort(), [
    ["age", 3], ["city", 3], ["joined", 1], ["knows", 2], ["name", 3], ["nick", 1], ["type", 4],
  ]);
  const bob = addNode(m, iri(`${EX}bob`));
  assert.deepEqual(counts(betweenChoicesQuery(DEFAULT, nodeContext(m, start.id), nodeContext(bob.model, bob.id), 20), "p"), [["knows", 1]]);
});

test("value types come with their languages and counts", () => {
  const start = addNode(emptyModel(), variable("p"));
  const name = addLink(start.model, start.id, null, iri(`${FOAF}name`));
  const types = readValueTypes(select(PEOPLE, valueTypesQuery(DEFAULT, nodeContext(name.model, name.to), 9)));
  const LANG = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
  assert.deepEqual(types.sort((a, b) => (a.language ?? "").localeCompare(b.language ?? "")), [
    { datatype: `${XSD}string`, count: 1 },
    { datatype: LANG, language: "en", count: 1 },
    { datatype: LANG, language: "fr", count: 1 },
  ]);
});

test("shapes apply to the class they target and its subclasses, from any graph", () => {
  const wanted = [
    { path: `${EX}employer`, name: undefined, datatype: undefined, class: `${EX}Company` },
    { path: `${FOAF}age`, name: "Age", datatype: `${XSD}integer`, class: undefined },
  ];
  const read = (store: Store, c: string) =>
    readShapeProperties(select(store, shapePropertiesQuery(c, 50))).map((p) => ({ name: undefined, ...p }));
  assert.deepEqual(read(PEOPLE, `${FOAF}Person`), wanted);
  assert.deepEqual(read(PEOPLE, `${EX}Student`), wanted);
  assert.deepEqual(read(PEOPLE, `${EX}City`), []);

  const SH = "http://www.w3.org/ns/shacl#";
  const named = Store.loadDataset(
    `@prefix sh: <${SH}> . @prefix ex: <${EX}> .
     ex:shapes { ex:Thing a sh:NodeShape ; sh:property [ sh:path ex:size ; sh:name "Size" ] . }`,
    "trig",
  );
  assert.deepEqual(readShapeProperties(select(named, shapePropertiesQuery(`${EX}Thing`, 50))).map((p) => [p.path, p.name]), [[`${EX}size`, "Size"]]);
});
