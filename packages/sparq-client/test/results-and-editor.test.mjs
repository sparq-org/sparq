// The files that results are saved as, the prefix hints and colours of the query editor, and
// where workspaces are kept.
import assert from "node:assert/strict";
import { test } from "node:test";

import {
  detectWebStorage,
  extractTable,
  missingCommonPrefixes,
  prettyTurtle,
  resultsToCsv,
  resultsToTsv,
  termValue,
  tokenizeSparql,
  tokenizeTurtle,
  usedPrefixes,
  declaredPrefixBindings,
  withPrefixes,
} from "../src/index.ts";

const XSD = "http://www.w3.org/2001/XMLSchema#";
const uri = (value) => ({ type: "uri", value });
const literal = (value, extra = {}) => ({ type: "literal", value, ...extra });
const typed = (value, name) => literal(value, { datatype: XSD + name });
const triple = (subject, predicate, object) => ({
  type: "triple",
  value: { subject, predicate, object },
});
const column = (...terms) => ({
  head: { vars: ["x"] },
  results: { bindings: terms.map((x) => (x ? { x } : {})) },
});

// --- Files of results --------------------------------------------------------------------------

// The cases of sparq-server's own TSV tests, which come from the W3C test `csvtsv03`.
const TSV_CELLS = [
  [uri("http://example.org/s1"), "<http://example.org/s1>"],
  [{ type: "bnode", value: "b0" }, "_:b0"],
  [{ type: "bnode", value: "a\u1680b" }, "_:a\u1680b"],
  [literal("1"), '"1"'],
  [typed("1", "string"), '"1"'],
  [typed("2.2", "decimal"), "2.2"],
  [typed(".5", "decimal"), ".5"],
  [typed("+42", "integer"), "+42"],
  [typed("1.0E6", "double"), "1.0E6"],
  [typed("1.e6", "double"), "1.e6"],
  [typed("true", "boolean"), "true"],
  [typed("1", "double"), `"1"^^<${XSD}double>`],
  [typed("1.", "decimal"), `"1."^^<${XSD}decimal>`],
  [typed("NaN", "double"), `"NaN"^^<${XSD}double>`],
  [typed("-3", "negativeInteger"), `"-3"^^<${XSD}negativeInteger>`],
  [literal("Bob", { "xml:lang": "en" }), '"Bob"@en'],
  [literal("5", { "xml:lang": "ar", "its:dir": "rtl" }), '"5"@ar--rtl'],
  [literal('a\tb\r\n"c"\\'), '"a\\tb\\r\\n\\"c\\"\\\\"'],
  [
    triple(uri("urn:a"), uri("urn:b"), typed("5", "integer")),
    `<<( <urn:a> <urn:b> "5"^^<${XSD}integer> )>>`,
  ],
  [undefined, ""],
];

test("a TSV file holds every term whole, as sparq-server writes it", () => {
  assert.equal(
    resultsToTsv(column(...TSV_CELLS.map(([term]) => term))),
    `?x\n${TSV_CELLS.map(([, cell]) => `${cell}\n`).join("")}`,
  );
});

test("TSV preserves distinct blank nodes when a label contains U+FEFF", () => {
  const results = column({ type: "bnode", value: "a\uFEFFb" }, { type: "bnode", value: "a_b" });
  assert.equal(resultsToTsv(results), "?x\n_:a\uFEFFb\n_:a_b\n");
});

test("a term that no grammar accepts does not stop a TSV file or break its lines", () => {
  const odd = [uri("http://e/a b\n"), { type: "bnode", value: "node ID\t1" }, literal("\uD800")];
  const lines = resultsToTsv(column(...odd)).split("\n");
  assert.deepEqual(lines, ["?x", "<http://e/a\\u0020b\\u000A>", "_:node_ID_1", '"\uD800"', ""]);
});

test("a long number without an exponent is written at once", () => {
  const digits = "1".repeat(100_000);
  const started = performance.now();
  assert.equal(resultsToTsv(column(typed(digits, "double"))), `?x\n"${digits}"^^<${XSD}double>\n`);
  assert.ok(performance.now() - started < 2_000);
});

test("a CSV file marks blank nodes, and keeps a row without values", () => {
  assert.equal(
    resultsToCsv(column({ type: "bnode", value: "b0" }, undefined, literal("b0"))),
    "x\r\n_:b0\r\n\r\nb0\r\n",
  );
});

test("an unbound variable called constructor is an empty cell", () => {
  const results = {
    head: { vars: ["driver", "constructor"] },
    results: { bindings: [{ driver: uri("urn:d") }, { constructor: uri("urn:c") }] },
  };
  assert.deepEqual(extractTable(results).rows, [["<urn:d>", ""], ["", "<urn:c>"]]);
  assert.equal(resultsToCsv(results), "driver,constructor\r\nurn:d,\r\n,urn:c\r\n");
  assert.equal(resultsToTsv(results), "?driver\t?constructor\n<urn:d>\t\n\t<urn:c>\n");
});

test("termValue shows a triple term that N-Triples cannot write", () => {
  const odd = triple(uri("http://e/a b"), uri("urn:p"), literal("x"));
  assert.equal(termValue(odd), '<<( <http://e/a b> <urn:p> "x" )>>');
});

// --- The query editor --------------------------------------------------------------------------

test("a prefix counts as used wherever its name stands", () => {
  const names = {
    '?s ?p "5"^^xsd:integer': "xsd",
    "?s ^foaf:knows ?o": "foaf",
    "?s !rdfs:seeAlso ?o": "rdfs",
    "FILTER(?t=skos:Concept)": "skos",
    "?s a schema:3DModel": "schema",
    "?s a ex:": "ex",
    "?s :p ?o": "",
    "?s é:p ?o": "é",
  };
  for (const [pattern, prefix] of Object.entries(names)) {
    assert.deepEqual([...usedPrefixes(`SELECT * { ${pattern} }`)], [prefix], pattern);
  }
  assert.deepEqual(
    [...usedPrefixes("{ ?s foaf:knows/foaf:name|rdfs:label ?o . _:b rdf:value 1 }")],
    ["foaf", "rdfs", "rdf"],
  );
});

test("a prefix in a comment, a string or its own declaration is not used", () => {
  const query = `PREFIX foaf: <http://xmlns.com/foaf/0.1/>
    # try foaf:name or , owl:Thing
    SELECT * { ?s ?p " skos:x ", ''' ex:y ''' }`;
  assert.deepEqual([...usedPrefixes(query)], []);
});

test("a declaration in a comment does not hide a missing prefix", () => {
  const query = "# PREFIX foaf: <http://xmlns.com/foaf/0.1/>\nSELECT * { ?s foaf:name ?n }";
  assert.deepEqual(missingCommonPrefixes(query).map((b) => b.prefix), ["foaf"]);
  assert.match(withPrefixes(query, missingCommonPrefixes(query)), /^PREFIX foaf: </);
});

test("a comment ends at a carriage return as well", () => {
  const query = "# note\rPREFIX foaf: <urn:local:>\nSELECT * { ?s foaf:name ?o }";
  assert.deepEqual(missingCommonPrefixes(query), []);
  for (const tokenize of [tokenizeSparql, tokenizeTurtle]) {
    assert.equal(tokenize("# note\r<urn:a>").at(-1).type, "iri");
  }
});

test("declarations are read with any label, and without spaces between them", () => {
  assert.deepEqual(
    declaredPrefixBindings("PREFIX é:<http://e/#>PREFIX # x\n a-1: <http://a/> @prefix t: <http://t/> ASK {}"),
    [
      { prefix: "é", iri: "http://e/#" },
      { prefix: "a-1", iri: "http://a/" },
    ],
  );
});

const kinds = (tokens) =>
  tokens.filter((t) => t.text.trim() !== "").map((t) => `${t.type} ${t.text}`);

test("a less-than sign is not the start of an IRI", () => {
  const query = "FILTER(?a < 3 && ?b > 4)";
  const tokens = tokenizeSparql(query);
  assert.equal(tokens.map((t) => t.text).join(""), query);
  assert.ok(kinds(tokens).includes("number 3"));
  assert.ok(!tokens.some((t) => t.type === "iri"));
  for (const tokenize of [tokenizeSparql, tokenizeTurtle]) {
    assert.deepEqual(kinds(tokenize("<<( :a <urn:b> :c )>>")).slice(3, 6), [
      "prefixed :a",
      "iri <urn:b>",
      "prefixed :c",
    ]);
  }
});

test("the dot after a name ends the statement, a dot or an escape within belongs to the name", () => {
  for (const tokenize of [tokenizeSparql, tokenizeTurtle]) {
    assert.deepEqual(kinds(tokenize("_:b.1 ex:p.q ex:o\\/x\\. . :s a ex:C.")), [
      "prefixed _:b.1",
      "prefixed ex:p.q",
      "prefixed ex:o\\/x\\.",
      "punctuation .",
      "prefixed :s",
      "keyword a",
      "prefixed ex:C",
      "punctuation .",
    ]);
  }
});

test("keywords of SPARQL 1.2 and TriG are keywords", () => {
  const sparql = 'VERSION "1.2" SELECT (SUBJECT(?t) AS ?s) { VALUES ?t { UNDEF } FILTER isTRIPLE(?t) }';
  const words = tokenizeSparql(sparql).filter((t) => t.type === "keyword").map((t) => t.text);
  assert.deepEqual(words, ["VERSION", "SELECT", "SUBJECT", "AS", "VALUES", "UNDEF", "FILTER", "isTRIPLE"]);
  const trig = tokenizeTurtle('@version "1.2" . GRAPH <urn:g> {}').filter((t) => t.type === "keyword");
  assert.deepEqual(trig.map((t) => t.text), ["@version", "GRAPH"]);
});

test("pretty Turtle does not depend on the order in which triples arrive", () => {
  // The same letter, once as one character and once as two: equal for `localeCompare`.
  const lines = ["\u00E9", "e\u0301"].map((p) => `<urn:s> <urn:${p}> "1" .`);
  assert.equal(prettyTurtle(lines.join("\n")), prettyTurtle(lines.reverse().join("\n")));
});

// --- Workspaces --------------------------------------------------------------------------------

test("a browser storage that is full still opens the workspaces in it", (t) => {
  const storage = (length, name) => ({
    length,
    getItem: () => null,
    removeItem() {},
    setItem() {
      throw Object.assign(new Error("full"), { name });
    },
  });
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete globalThis.localStorage;
  });
  const detect = (value) => {
    Object.defineProperty(globalThis, "localStorage", { value, configurable: true });
    return detectWebStorage();
  };
  const full = storage(3, "QuotaExceededError");
  assert.equal(detect(full), full);
  assert.equal(detect(storage(0, "QuotaExceededError")), null);
  assert.equal(detect(storage(3, "SecurityError")), null);
});
