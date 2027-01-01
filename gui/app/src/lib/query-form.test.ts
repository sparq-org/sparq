// Unit tests for the SPARQL form classifier and the Graph view tool's pre-run gate (#5783).
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import { blankLiteralsCommentsAndIris, classifyQuery, graphOutcome, graphViewRefusal } from "./query-form.js";

test("classifyQuery: forms, past PREFIX/BASE and comments", () => {
  assert.equal(classifyQuery("CONSTRUCT WHERE { ?s ?p ?o }"), "construct");
  assert.equal(classifyQuery("describe <http://ex/a>"), "describe");
  assert.equal(classifyQuery("ASK { ?s ?p ?o }"), "ask");
  assert.equal(classifyQuery("SELECT * WHERE { ?s ?p ?o }"), "select");
  assert.equal(
    classifyQuery(
      "# a comment with CONSTRUCT\nPREFIX ex: <http://ex/>\nINSERT DATA { ex:a ex:b ex:c }",
    ),
    "update",
  );
  assert.equal(classifyQuery("BASE <http://ex/> DELETE WHERE { ?s ?p ?o }"), "update");
  assert.equal(classifyQuery("CLEAR ALL"), "update");
});

test("classifyQuery: keywords in IRIs, prefixes, escaped names, strings and comments do not count", () => {
  for (const [query, form] of [
    ["PREFIX e:<http://ex/add/>SELECT * { ?s e:p ?o }", "select"],
    ["PREFIX select: <http://ex/>\nCONSTRUCT WHERE { ?s select:p ?o }", "construct"],
    ["PREFIX add: <http://ex/> ASK { add:a ?p ?o }", "ask"],
    ["# drop\rDESCRIBE <http://ex/a>", "describe"],
    ["BASE <http://ex/clear/>PREFIX drop:<load> SELECT ?x { ?x a drop:ask }", "select"],
    ["PREFIX select: <http://ex/> INSERT DATA { select:a select:b select:c }", "update"],
  ]) {
    assert.equal(classifyQuery(query), form, query);
  }
});

test("classifyQuery: IRIs with escapes, and malformed ones in the prologue, hide their words", () => {
  for (const iri of [
    "http://ex/\\u00e9/add/",
    "http://\\u0065x/drop#\\U0001F600",
    // The engine refuses these, and should be asked by the right verb to say why.
    "http://ex/{add}/",
    "http://ex/ add/",
    'http://ex/"add',
    "http://ex/\\u00zz/add/",
  ]) {
    for (const prologue of [`PREFIX e: <${iri}> `, `PREFIX e:<${iri}>`, `BASE <${iri}>\n# drop\nPREFIX e: <${iri}>\n`]) {
      assert.equal(classifyQuery(`${prologue}SELECT * { ?s ?p ?o FILTER(1 < 2 || 3 > 2) }`), "select", prologue);
      assert.equal(classifyQuery(`${prologue}CONSTRUCT WHERE { ?s ?p ?o }`), "construct", prologue);
      assert.equal(classifyQuery(`${prologue}ASK {}`), "ask", prologue);
      assert.equal(classifyQuery(`${prologue}DESCRIBE e:a`), "describe", prologue);
      assert.equal(classifyQuery(`${prologue}INSERT DATA { e:a e:b e:c }`), "update", prologue);
      assert.equal(graphViewRefusal(`${prologue}DESCRIBE e:a`), null, prologue);
      assert.match(graphViewRefusal(`${prologue}DROP ALL`) ?? "", /UPDATE/, prologue);
    }
  }
});

test("graphViewRefusal: CONSTRUCT and DESCRIBE may run", () => {
  assert.equal(graphViewRefusal("CONSTRUCT WHERE { ?s ?p ?o } LIMIT 100"), null);
  assert.equal(graphViewRefusal("DESCRIBE <http://ex/a>"), null);
});

test("graphViewRefusal: an UPDATE is refused before it can run (#5783)", () => {
  for (const q of [
    "INSERT DATA { <http://ex/a> <http://ex/b> <http://ex/c> }",
    "PREFIX ex: <http://ex/>\nDELETE WHERE { ?s ?p ?o }",
    "DROP ALL",
  ]) {
    const why = graphViewRefusal(q);
    assert.ok(why, `expected a refusal for ${q}`);
    assert.match(why, /UPDATE/);
    assert.match(why, /not changed/);
  }
});

test("graphViewRefusal: SELECT and ASK are refused as non-graph forms", () => {
  assert.match(graphViewRefusal("SELECT * WHERE { ?s ?p ?o }") ?? "", /SELECT query/);
  assert.match(graphViewRefusal("ASK { ?s ?p ?o }") ?? "", /ASK query/);
});

test("WITH starts an update even when the graph name contains a query keyword", () => {
  const query = "PREFIX g: <urn:graph:> WITH g:select DELETE { ?s ?p ?o } WHERE { ?s ?p ?o }";
  assert.equal(classifyQuery(query), "update");
  assert.match(graphViewRefusal(query) ?? "", /UPDATE/);
});

test("blanking preserves offsets and hides words in IRIs with nonbreaking spaces", () => {
  const query = 'SELECT * { ?s <urn:a\u00a0/SERVICE> "😀" . FILTER(?x < 5) }';
  const blank = blankLiteralsCommentsAndIris(query);
  assert.equal(blank.includes("SERVICE"), false);
  assert.equal(blank.indexOf("FILTER"), query.indexOf("FILTER"));
  assert.ok(blank.includes("?x < 5"));
});

test("graph results count triples across line endings and ignore comment lines", () => {
  const text = ' # heading\r<urn:s> <urn:p> "#a" .\r<urn:s> <urn:p> "b" . # end\r\n\n';
  assert.deepEqual(graphOutcome(text), { kind: "graph", ntriples: text, tripleCount: 2 });
  assert.equal(graphOutcome("# empty\n").tripleCount, 0);
});

test("version declarations, comments and an escaped quote preserve the body offsets", () => {
  const text = String.raw`VERSION "1.2" PREFIX : <urn:select:> # ASK
CONSTRUCT WHERE { ?s :it\'s ?o } LIMIT 1`;
  assert.equal(classifyQuery(text), "construct");
  const blank = blankLiteralsCommentsAndIris(text);
  assert.equal(blank.length, text.length);
  assert.equal(blank.indexOf("LIMIT"), text.indexOf("LIMIT"));
  assert.doesNotMatch(blank, /ASK|select/);
});
