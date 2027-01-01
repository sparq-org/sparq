// Unit tests for the query pieces shared by the Overview and Browse tools (#2701, #2703).
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import type { SparqlTerm } from "@sparq/client";
import {
  bounded,
  captionIris,
  chooseLabels,
  constantToken,
  iriToken,
  triplePattern,
} from "./explore-query.js";

const uri = (value: string): SparqlTerm => ({ type: "uri", value });
const RDFS_LABEL = uri("http://www.w3.org/2000/01/rdf-schema#label");

test("triplePattern: each scope reads its own graphs", () => {
  assert.equal(triplePattern({ kind: "default" })("?s", "?p", "?o"), "?s ?p ?o .");
  assert.equal(
    triplePattern({ kind: "named", graph: "http://e/g" })("?s", "?p", "?o"),
    "GRAPH <http://e/g> { ?s ?p ?o }",
  );
  const all = triplePattern({ kind: "all" });
  assert.equal(all("?s", "?p", "?o"), "{ ?s ?p ?o } UNION { GRAPH ?graph0 { ?s ?p ?o } }");
  // A second pattern may match in another graph, so it must not share the graph variable.
  assert.match(all("?s", "?q", "?v"), /GRAPH \?graph1 /);
});

test("an IRI that cannot be written is refused, never spliced into the query", () => {
  for (const bad of ["http://e/> . ?a ?b ?c . <http://e/", "http://e/a b", "http://e/\n"]) {
    assert.throws(() => iriToken(bad));
    assert.throws(() => triplePattern({ kind: "named", graph: bad })("?s", "?p", "?o"));
    assert.equal(constantToken(uri(bad)), null);
  }
});

test("constantToken: literals keep language, direction and datatype", () => {
  assert.equal(constantToken({ type: "literal", value: 'a"b\\c\nd' }), '"a\\"b\\\\c\\nd"');
  assert.equal(constantToken({ type: "literal", value: "x", "xml:lang": "en-gb" }), '"x"@en-gb');
  assert.equal(
    constantToken({ type: "literal", value: "x", "xml:lang": "ar", "its:dir": "rtl" }),
    '"x"@ar--rtl',
  );
  assert.equal(
    constantToken({ type: "literal", value: "05", datatype: "http://www.w3.org/2001/XMLSchema#integer" }),
    '"05"^^<http://www.w3.org/2001/XMLSchema#integer>',
  );
});

test("constantToken: a blank node has no token, alone or inside a triple term", () => {
  const blank: SparqlTerm = { type: "bnode", value: "b0" };
  const quoted = (object: SparqlTerm): SparqlTerm => ({
    type: "triple",
    value: { subject: uri("http://e/s"), predicate: uri("http://e/p"), object },
  });
  assert.equal(constantToken(blank), null);
  assert.equal(constantToken(quoted(blank)), null);
  assert.equal(constantToken(quoted(uri("http://e/o"))), "<<( <http://e/s> <http://e/p> <http://e/o> )>>");
});

test("bounded: the extra row marks the list as cut and is not shown", () => {
  assert.deepEqual(bounded([1, 2, 3], 3), { rows: [1, 2, 3], truncated: false });
  assert.deepEqual(bounded([1, 2, 3, 4], 3), { rows: [1, 2, 3], truncated: true });
});

test("chooseLabels: predicate order first, then language, then text", () => {
  const row = (lp: SparqlTerm, value: string, lang?: string) => ({
    s: uri("http://e/a"),
    lp,
    l: { type: "literal" as const, value, ...(lang ? { "xml:lang": lang } : {}) },
  });
  const pref = uri("http://www.w3.org/2004/02/skos/core#prefLabel");
  const rows = [row(RDFS_LABEL, "Katze", "de"), row(RDFS_LABEL, "Cat", "en"), row(RDFS_LABEL, "Bat", "en-us")];
  assert.equal(chooseLabels(rows).get("http://e/a"), "Bat");
  assert.equal(chooseLabels([...rows].reverse()).get("http://e/a"), "Bat");
  assert.equal(chooseLabels([...rows, row(pref, "Chat", "fr")]).get("http://e/a"), "Chat");
  assert.equal(chooseLabels([row(RDFS_LABEL, "  ")]).size, 0);
});

test("captionIris: two IRIs never read alike", () => {
  const caption = captionIris(["http://a.test/Person", "http://b.test/Person", "http://a.test/City"]);
  assert.equal(caption("http://a.test/Person"), "http://a.test/Person");
  assert.equal(caption("http://b.test/Person"), "http://b.test/Person");
  assert.equal(caption("http://a.test/City"), "City");
});

test("label choice honours the requested language case", () => {
  const label = (value: string, language: string, lp = RDFS_LABEL) => ({
    s: uri("urn:s"), lp, l: { type: "literal" as const, value, "xml:lang": language },
  });
  const german = label("Zug", "de-CH");
  assert.equal(chooseLabels([label("Auto", "it"), german], "DE").get("urn:s"), "Zug");
});

test("an unlisted predicate cannot outrank the preferred one", () => {
  const row = { s: uri("urn:s"), lp: RDFS_LABEL, l: { type: "literal" as const, value: "Zug" } };
  const other = { ...row, lp: uri("urn:other"), l: { ...row.l, value: "Alias" } };
  assert.equal(chooseLabels([other, row]).get("urn:s"), "Zug");
});
