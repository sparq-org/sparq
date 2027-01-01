// (#2701, #2703) SPARQL building blocks shared by the read-only Overview and Browse tools:
// which graphs a query sees, escaped terms, and the label/class vocabulary. Pure and DOM-free.
//
// Every IRI and literal enters a query through `termToNTriples`, the shared writer that escapes
// what can be escaped and throws on what cannot (a space or `>` in an IRI, a lone surrogate), so
// a stored value can never change the shape of a generated query.

import { termToNTriples, type SparqlBinding, type SparqlTerm } from "@sparq/client";

import { abbreviateIri } from "./iri-label.js";

/**
 * Which graphs are counted. `default` is what a plain pattern matches in the Query tool. `all`
 * is the default graph merged with every named graph: a statement held by several graphs counts
 * once, and the parts of one pattern may come from different graphs.
 */
export type Scope = { kind: "default" } | { kind: "named"; graph: string } | { kind: "all" };

export const DEFAULT_SCOPE: Scope = { kind: "default" };

export const RDF_TYPE = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const RDFS = "http://www.w3.org/2000/01/rdf-schema#";
export const RDFS_SUBCLASS_OF = `${RDFS}subClassOf`;
export const RDFS_DOMAIN = `${RDFS}domain`;
export const RDFS_RANGE = `${RDFS}range`;

/** Label predicates, best first. */
export const LABEL_PREDICATES: readonly string[] = [
  "http://www.w3.org/2004/02/skos/core#prefLabel",
  `${RDFS}label`,
  "https://schema.org/name",
  "http://schema.org/name",
  "http://xmlns.com/foaf/0.1/name",
  "http://purl.org/dc/terms/title",
  "http://purl.org/dc/elements/1.1/title",
  "http://www.w3.org/2004/02/skos/core#altLabel",
];

/** An IRI as a SPARQL token. Throws when the IRI has no written form. */
export function iriToken(iri: string): string {
  return termToNTriples({ type: "uri", value: iri });
}

/** A plain string as a SPARQL token. */
export function stringToken(value: string): string {
  return termToNTriples({ type: "literal", value });
}

/** `VALUES ?name { … }` over IRIs. */
export function valuesClause(name: string, iris: readonly string[]): string {
  return `VALUES ?${name} { ${iris.map(iriToken).join(" ")} }`;
}

/**
 * The token that matches exactly `term` in a query, or `null` when there is none. Blank nodes
 * have none (in a query `_:b` is a variable), nor does a triple term holding one, nor an IRI
 * that cannot be written; callers show those values without offering to filter by them.
 */
export function constantToken(term: SparqlTerm): string | null {
  if (hasBlankNode(term)) return null;
  try {
    return termToNTriples(term);
  } catch {
    return null;
  }
}

function hasBlankNode(term: SparqlTerm): boolean {
  if (term.type === "bnode") return true;
  if (term.type !== "triple") return false;
  const { subject, predicate, object } = term.value;
  return hasBlankNode(subject) || hasBlankNode(predicate) || hasBlankNode(object);
}

/** Writes one triple pattern restricted to a scope. */
export type TriplePattern = (s: string, p: string, o: string) => string;

/** A pattern writer for `scope`. Each call uses its own graph variable, see {@link Scope}. */
export function triplePattern(scope: Scope): TriplePattern {
  let graphs = 0;
  return (s, p, o) => {
    const triple = `${s} ${p} ${o}`;
    if (scope.kind === "default") return `${triple} .`;
    if (scope.kind === "named") return `GRAPH ${iriToken(scope.graph)} { ${triple} }`;
    return `{ ${triple} } UNION { GRAPH ?graph${graphs++} { ${triple} } }`;
  };
}

/** One sentence naming the graphs a tool is counting. */
export function describeScope(scope: Scope): string {
  switch (scope.kind) {
    case "default":
      return "Default graph only, as a plain pattern in the Query tool.";
    case "named":
      return `Only the named graph ${scope.graph}.`;
    case "all":
      return "Default graph and all named graphs merged; a repeated statement counts once.";
  }
}

/** The integer in a `COUNT` binding (0 when unbound). */
export function countOf(row: SparqlBinding | undefined, name = "n"): number {
  const term = row?.[name];
  const n = term?.type === "literal" ? Number(term.value) : 0;
  return Number.isFinite(n) ? n : 0;
}

/** The IRI bound to `name`, or `null`. */
export function iriOf(row: SparqlBinding | undefined, name: string): string | null {
  const term = row?.[name];
  return term?.type === "uri" ? term.value : null;
}

/** A page of rows fetched with `LIMIT limit + 1`, and whether that extra row existed. */
export interface Bounded<T> {
  rows: T[];
  truncated: boolean;
}

export function bounded<T>(rows: readonly T[], limit: number): Bounded<T> {
  return { rows: rows.slice(0, limit), truncated: rows.length > limit };
}

/** `?s ?lp ?l` rows for the labels of a pattern's `?s`. */
export function labelPattern(triple: TriplePattern): string {
  return `${valuesClause("lp", LABEL_PREDICATES)} ${triple("?s", "?lp", "?l")} FILTER(isLiteral(?l))`;
}

/** Labels for the given IRIs. */
export function labelsQuery(scope: Scope, iris: readonly string[], limit: number): string {
  return `SELECT DISTINCT ?s ?lp ?l WHERE {
  ${valuesClause("s", iris)}
  ${labelPattern(triplePattern(scope))}
} LIMIT ${limit}`;
}

/**
 * Choose the highest-priority predicate, then a label in `language` or without a tag,
 * then alphabetical order. Pass null for the first label in scan order.
 */
export function chooseLabels(
  rows: readonly SparqlBinding[],
  language: string | null = "en",
  predicates: readonly string[] = LABEL_PREDICATES,
): ReadonlyMap<string, string> {
  const preferred = language?.toLowerCase();
  const best = new Map<string, { rank: number; text: string }>();
  for (const row of rows) {
    const iri = iriOf(row, "s");
    const predicate = iriOf(row, "lp");
    const label = row["l"];
    if (iri === null || predicate === null || label?.type !== "literal") continue;
    const text = label.value.trim();
    if (text === "") continue;
    const priority = predicates.indexOf(predicate);
    if (priority < 0) continue;
    const tag = label["xml:lang"]?.toLowerCase();
    const languageRank =
      preferred === undefined || tag === undefined || tag === preferred || tag.startsWith(`${preferred}-`) ? 0 : 1;
    const rank = priority * 2 + languageRank;
    const current = best.get(iri);
    if (!current || rank < current.rank || (language !== null && rank === current.rank && text < current.text)) {
      best.set(iri, { rank, text });
    }
  }
  return new Map([...best].map(([iri, { text }]) => [iri, text]));
}

/**
 * Short captions for a set of IRIs shown together. Two IRIs that shorten to the same caption
 * (`http://a/Person`, `http://b/Person`) both keep the full IRI, so no two rows read alike.
 */
export function captionIris(iris: Iterable<string>): (iri: string) => string {
  const seen = new Map<string, string>();
  const clashes = new Set<string>();
  for (const iri of iris) {
    const caption = abbreviateIri(iri);
    const first = seen.get(caption);
    if (first === undefined) seen.set(caption, iri);
    else if (first !== iri) clashes.add(caption);
  }
  return (iri) => {
    const caption = abbreviateIri(iri);
    return clashes.has(caption) ? iri : caption;
  };
}
