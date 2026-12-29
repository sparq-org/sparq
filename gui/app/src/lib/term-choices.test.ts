// Unit tests for what a link field of a form offers.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import type { DatasetTerm } from "./sparql-completion.js";
import { acceptedQuery, acceptedTerms } from "./term-choices.js";

const iri = (value: string) => ({ kind: "iri" as const, value });
const TYPE = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
const SUB = "<http://www.w3.org/2000/01/rdf-schema#subClassOf>";

test("a value has to be an instance of every class, or of a subclass", () => {
  assert.equal(
    acceptedQuery({ class: [iri("http://e/A"), iri("http://e/B")] }),
    `SELECT DISTINCT ?node { ?node ${TYPE}/${SUB}* <http://e/A> . ?node ${TYPE}/${SUB}* <http://e/B> . FILTER(isIRI(?node)) }`,
  );
});

test("a class field takes the root class and what is below it", () => {
  assert.equal(
    acceptedQuery({ root_class: iri("http://e/Root") }),
    `SELECT DISTINCT ?node { ?node ${SUB}* <http://e/Root> . FILTER(isIRI(?node)) }`,
  );
});

test("a field without a class accepts every term", () => {
  assert.equal(acceptedQuery({ node_kind: ["http://www.w3.org/ns/shacl#IRI"] }), null);
  assert.equal(acceptedQuery({ class: [iri("not an IRI> } #")] }), null);
});

test("keeps the index's order, and says when there are more", () => {
  const terms = ["c", "a", "b", "d"].map((name): DatasetTerm => ({ iri: name, kind: "iri", edits: 0 }));
  const names = (result: { terms: DatasetTerm[] }) => result.terms.map((term) => term.iri);
  const some = acceptedTerms(terms, new Set(["a", "b", "d"]), 2);
  assert.deepEqual([names(some), some.cut], [["a", "b"], true]);
  const exact = acceptedTerms(terms, new Set(["a", "d"]), 2);
  assert.deepEqual([names(exact), exact.cut], [["a", "d"], false]);
  const all = acceptedTerms(terms, null, 3);
  assert.deepEqual([names(all), all.cut], [["c", "a", "b"], true]);
});
