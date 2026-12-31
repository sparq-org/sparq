// [OPUS-4.8] sq-0po6 — pure, framework-free helpers for the live /surface/inference page:
// parse the bundle's N-Triples output into clickable triples, parse the stats JSON, and
// shape a `why()` proof tree for rendering. Kept separate from the React component so they
// can be unit-tested under node:test without a DOM (test/inference.test.mjs).

import { parseNTriples } from "@sparq/client";

import type {
  MaterializeStats,
  ProofNode,
  ProofTree,
  ReasoningProfile,
} from "./reason-wasm";

/** One triple of the bundle's output: the three term strings exactly as the bundle emits
 *  them (so they can be fed straight back into `Reasoner.why(s, p, o)`). */
export interface Triple {
  subject: string;
  predicate: string;
  object: string;
}

/**
 * The triples of the bundle's N-Triples output (`entailed` / `reasonN3New`), read with the shared
 * `@sparq/client` parser. Terms keep their verbatim source spelling (`nt`). Lines that are not
 * a default-graph triple are dropped.
 */
export function outputTriples(nt: string): Triple[] {
  return parseNTriples(nt)
    .statements.filter((st) => !st.g)
    .map(({ s, p, o }) => ({ subject: s.nt, predicate: p.nt, object: o.nt }));
}

/**
 * Parses the `Reasoner.materializeStats` JSON, validating the shape. Throws a clear error
 * if the document is not the expected `{profile, baseTriples, closureTriples, entailed}`.
 */
export function parseStats(json: string): MaterializeStats {
  const v = JSON.parse(json) as MaterializeStats;
  if (
    typeof v?.profile !== "string" ||
    ![v.baseTriples, v.closureTriples, v.entailed].every((n) => Number.isSafeInteger(n) && n >= 0)
  ) {
    throw new Error(`unexpected materializeStats JSON: ${json}`);
  }
  return v;
}

/**
 * Parses the `Reasoner.why` result: a {@link ProofTree} or `null` when the triple is not
 * entailed (the bundle returns the JSON literal `null`). Throws if the JSON is malformed.
 */
export function parseProof(json: string): ProofTree | null {
  const v = JSON.parse(json) as ProofTree | null;
  if (v === null) return null;
  if (
    !Array.isArray(v.nodes) || !Number.isInteger(v.root) || !v.nodes[v.root] ||
    !v.nodes.every((node, id) =>
      node?.id === id && typeof node.rule === "string" &&
      Array.isArray(node.conclusion) && node.conclusion.length === 3 &&
      node.conclusion.every((term) => typeof term === "string") &&
      Array.isArray(node.premises) && node.premises.every(Number.isInteger))
  ) {
    throw new Error(`unexpected why() JSON: ${json}`);
  }
  return v;
}

// ---- term display ----

const PREFIXES: [string, string][] = [
  ["http://www.w3.org/1999/02/22-rdf-syntax-ns#", "rdf:"],
  ["http://www.w3.org/2000/01/rdf-schema#", "rdfs:"],
  ["http://www.w3.org/2002/07/owl#", "owl:"],
  ["http://www.w3.org/2001/XMLSchema#", "xsd:"],
  ["http://ex/", "ex:"],
  ["http://example.org/", "ex:"],
];

/**
 * Compacts an N-Triples term for display: an IRI (`<…>`) to a CURIE using the well-known
 * RDF/RDFS/OWL/XSD/example prefixes (anything else keeps its `<…>`); literals and blank
 * nodes pass through unchanged.
 */
export function shortenTerm(term: string): string {
  if (term.startsWith("<") && term.endsWith(">")) {
    const iri = term.slice(1, -1);
    for (const [ns, prefix] of PREFIXES) {
      if (iri.startsWith(ns)) return prefix + iri.slice(ns.length);
    }
    return term;
  }
  return term;
}

/** A one-line, CURIE-compacted rendering of a triple (`s p o`). */
export function formatTriple(t: Triple): string {
  return `${shortenTerm(t.subject)} ${shortenTerm(t.predicate)} ${shortenTerm(t.object)}`;
}

// ---- proof tree layout ----

/** One row of the rendered proof tree: a node plus its indentation depth (root = 0). */
export interface ProofRow {
  node: ProofNode;
  depth: number;
  /** True the SECOND+ time a shared sub-proof node is reached (rendered as a back-ref). */
  repeated: boolean;
}

/**
 * Flattens a {@link ProofTree} into an indented, root-first list of rows for rendering —
 * mirroring `sparq-reason`'s `ProofTree::to_text` traversal: each node prints once with its
 * premises nested beneath it; a node reached again (a shared sub-proof) is emitted as a
 * `repeated` back-reference row WITHOUT re-expanding its premises. Robust against a
 * malformed premise index (out-of-range premises are skipped).
 */
export function proofRows(proof: ProofTree): ProofRow[] {
  const rows: ProofRow[] = [];
  const expanded = new Set<number>();
  const walk = (id: number, depth: number): void => {
    const node = proof.nodes[id];
    if (!node) return;
    const repeated = expanded.has(id);
    rows.push({ node, depth, repeated });
    if (repeated) return;
    expanded.add(id);
    for (const p of node.premises) walk(p, depth + 1);
  };
  walk(proof.root, 0);
  return rows;
}

/** A human label for a proof-rule identifier (leaf vs derived). */
export function ruleLabel(rule: string): string {
  if (rule === "asserted") return "asserted";
  return rule;
}

export type { MaterializeStats, ProofNode, ProofTree, ReasoningProfile };
