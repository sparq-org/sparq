// Several Turtle documents as one SHACL shapes graph, for the SHACL tool.
//
// Blank node labels, prefixes and a base IRI hold only inside the document that has them, so the
// texts cannot simply be put one after the other: `_:p` in two files would become one node.

import {
  termToNTriples,
  type SparqlResults,
  type SparqlTerm,
  type WasmStoreCtor,
} from "@sparq/client";

export interface ShapesDocument {
  /** Named in the message when the document cannot be read. */
  name: string;
  /** Turtle. */
  text: string;
}

/** All triples of the documents, as N-Triples in which every document has its own blank nodes. */
export function joinShapes(Store: WasmStoreCtor, documents: readonly ShapesDocument[]): string {
  return documents.map((document, i) => triples(Store, document, `d${i}_`)).join("\n");
}

function triples(Store: WasmStoreCtor, { name, text }: ShapesDocument, scope: string): string {
  let store;
  try {
    store = Store.load(text, "turtle");
  } catch (err) {
    throw new Error(`${name}: ${err instanceof Error ? err.message : String(err)}`);
  }
  try {
    const rows = JSON.parse(store.query("SELECT ?s ?p ?o WHERE { ?s ?p ?o }")) as SparqlResults;
    const write = (term: SparqlTerm) => termToNTriples(scoped(term, scope));
    return rows.results.bindings.map(({ s, p, o }) => `${write(s)} ${write(p)} ${write(o)} .`).join("\n");
  } finally {
    store.free();
  }
}

function scoped(term: SparqlTerm, scope: string): SparqlTerm {
  if (term.type === "bnode") return { ...term, value: scope + term.value };
  if (term.type !== "triple") return term;
  const { subject, predicate, object } = term.value;
  return {
    ...term,
    value: { subject: scoped(subject, scope), predicate, object: scoped(object, scope) },
  };
}
