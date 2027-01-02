// (#2700) What the query builder's pickers offer: classes, predicates and value types that
// really occur where a node stands, with counts, and what SHACL shapes in the store declare.

import type { PrefixBinding, SparqlBinding } from "@sparq/client";

import { classesOf, nodeById, type BuilderModel } from "./builder-model.js";
import { iriFromText, isQueryIri, literalProblem, shortIri, termLabel, XSD } from "./builder-sparql.js";
import {
  constantToken,
  countOf,
  iriOf,
  iriToken,
  RDF_TYPE,
  RDFS_SUBCLASS_OF,
  triplePattern,
  type Scope,
  type TriplePattern,
} from "./explore-query.js";

const TYPE = iriToken(RDF_TYPE);
const SH = "http://www.w3.org/ns/shacl#";

/** What is known about a node from its surroundings, used to narrow what is offered for it. */
export type NodeContext =
  | { kind: "constant"; token: string; label: string }
  | { kind: "class"; iri: string }
  /** The far end of a link: `from` is null when that node has no class. */
  | { kind: "reached"; predicate: string; from: string | null }
  | { kind: "has"; predicate: string }
  | { kind: "any" };

/**
 * The narrowest thing the canvas says about a node. When the choice is for something already on
 * the canvas, that thing must not narrow it: `ignoreClass` for the node's class, `ignoreLink` for
 * the predicate of that link.
 */
export function nodeContext(
  model: BuilderModel,
  id: string,
  { ignoreClass = false, ignoreLink }: { ignoreClass?: boolean; ignoreLink?: string } = {},
): NodeContext {
  const term = nodeById(model, id)?.term;
  if (term?.kind === "iri" && isQueryIri(term.iri)) {
    return { kind: "constant", token: iriToken(term.iri), label: termLabel(term) };
  }
  if (term?.kind === "literal" && literalProblem(term) === null) {
    const token = constantToken({
      type: "literal",
      value: term.value,
      ...(term.language === undefined ? { datatype: term.datatype } : { "xml:lang": term.language }),
    });
    if (token !== null) return { kind: "constant", token, label: termLabel(term) };
  }
  const usable = (iri: string | undefined) => (iri !== undefined && isQueryIri(iri) ? iri : null);
  const ownClass = usable(classesOf(model, id)[0]);
  if (ownClass !== null && !ignoreClass) return { kind: "class", iri: ownClass };
  let has: NodeContext | null = null;
  for (const s of model.statements) {
    if (s.kind !== "link" || s.id === ignoreLink || s.predicate?.kind !== "iri") continue;
    const predicate = usable(s.predicate.iri);
    if (predicate === null) continue;
    if (s.to === id) {
      const from = ignoreClass && s.from === id ? null : usable(classesOf(model, s.from)[0]);
      return { kind: "reached", predicate, from };
    }
    if (s.from === id) has ??= { kind: "has", predicate };
  }
  return has ?? { kind: "any" };
}

/** Where the counts next to a node's choices come from, in words. */
export function describeContext(context: NodeContext): string {
  switch (context.kind) {
    case "constant":
      return `for ${context.label}`;
    case "class":
      return `among instances of ${shortIri(context.iri)}`;
    case "reached":
      return context.from === null
        ? `among values of ${shortIri(context.predicate)}`
        : `among values of ${shortIri(context.predicate)} on ${shortIri(context.from)}`;
    case "has":
      return `among resources with ${shortIri(context.predicate)}`;
    case "any":
      return "in the whole graph";
  }
}

/** Binds `?s` to what the node can be; empty when it can be anything. */
function contextPattern(triple: TriplePattern, context: NodeContext): string {
  switch (context.kind) {
    case "constant":
      return `VALUES ?s { ${context.token} } `;
    case "class":
      return `${triple("?s", TYPE, iriToken(context.iri))} `;
    case "reached":
      return (
        (context.from === null ? "" : `${triple("?from", TYPE, iriToken(context.from))} `) +
        `${triple("?from", iriToken(context.predicate), "?s")} `
      );
    case "has":
      return `${triple("?s", iriToken(context.predicate), "?has")} `;
    case "any":
      return "";
  }
}

/** Predicates leaving (`out`) or reaching (`in`) the node, by how many of its matches have them. */
export function predicateChoicesQuery(
  scope: Scope,
  context: NodeContext,
  direction: "out" | "in",
  limit: number,
): string {
  const triple = triplePattern(scope);
  const link = direction === "out" ? triple("?s", "?p", "?o") : triple("?o", "?p", "?s");
  return `SELECT ?p (COUNT(DISTINCT ?s) AS ?n) WHERE {
  ${contextPattern(triple, context)}${link}
} GROUP BY ?p ORDER BY DESC(?n) ?p LIMIT ${limit}`;
}

/** Predicates from one node to another, by number of statements. */
export function betweenChoicesQuery(scope: Scope, from: NodeContext, to: NodeContext, limit: number): string {
  const triple = triplePattern(scope);
  // Both ends bind `?s`, so each is counted in its own subquery.
  const end = (context: NodeContext, as: string) =>
    context.kind === "any" ? "" : `{ SELECT DISTINCT (?s AS ${as}) WHERE { ${contextPattern(triple, context)}} } `;
  return `SELECT ?p (COUNT(*) AS ?n) WHERE {
  { SELECT DISTINCT ?a ?p ?b WHERE { ${end(from, "?a")}${end(to, "?b")}${triple("?a", "?p", "?b")} } }
} GROUP BY ?p ORDER BY DESC(?n) ?p LIMIT ${limit}`;
}

export function classChoicesQuery(scope: Scope, context: NodeContext, limit: number): string {
  const triple = triplePattern(scope);
  return `SELECT ?c (COUNT(DISTINCT ?s) AS ?n) WHERE {
  ${contextPattern(triple, context)}${triple("?s", TYPE, "?c")} FILTER(isIRI(?c))
} GROUP BY ?c ORDER BY DESC(?n) ?c LIMIT ${limit}`;
}

/** Datatypes and languages of the node's literal values, by distinct value. */
export function valueTypesQuery(scope: Scope, context: NodeContext, limit: number): string {
  const triple = triplePattern(scope);
  const any = context.kind === "any" ? `${triple("?from", "?p", "?s")} ` : "";
  return `SELECT ?dt ?lang (COUNT(DISTINCT ?s) AS ?n) WHERE {
  ${contextPattern(triple, context)}${any}FILTER(isLiteral(?s))
  BIND(DATATYPE(?s) AS ?dt) BIND(LANG(?s) AS ?lang)
} GROUP BY ?dt ?lang ORDER BY DESC(?n) ?dt ?lang LIMIT ${limit}`;
}

export interface ValueType {
  datatype: string;
  /** Set for a language-tagged string. */
  language?: string;
  count: number;
}

export function readValueTypes(rows: readonly SparqlBinding[]): ValueType[] {
  return rows.flatMap((row) => {
    const datatype = iriOf(row, "dt");
    if (datatype === null) return [];
    const lang = row["lang"];
    const language = lang?.type === "literal" && lang.value !== "" ? lang.value : undefined;
    return [{ datatype, ...(language === undefined ? {} : { language }), count: countOf(row) }];
  });
}

/** Whether values of a datatype have an order that a query can compare. */
export function isOrdered(datatype: string): boolean {
  return ["integer", "decimal", "double", "float", "date", "dateTime"].some((t) => datatype === XSD + t);
}

// ── SHACL shapes ────────────────────────────────────────────────────────────────────────────

/** What a property shape says about one predicate of a class. */
export interface ShapeProperty {
  path: string;
  name?: string;
  datatype?: string;
  class?: string;
}

/**
 * Property shapes that apply to a class: targeted by it or by a superclass, or the class is
 * itself a shape. Shapes often sit in a graph of their own, so every graph is read.
 */
export function shapePropertiesQuery(classIri: string, limit: number): string {
  const triple = triplePattern({ kind: "all" });
  const sh = (name: string) => iriToken(SH + name);
  return `SELECT DISTINCT ?path ?name ?datatype ?class WHERE {
  { SELECT DISTINCT ?target WHERE { ${triple(iriToken(classIri), `${iriToken(RDFS_SUBCLASS_OF)}*`, "?target")} } }
  { ${triple("?shape", sh("targetClass"), "?target")} }
  UNION { ${triple("?target", TYPE, sh("NodeShape"))} BIND(?target AS ?shape) }
  ${triple("?shape", sh("property"), "?property")}
  ${triple("?property", sh("path"), "?path")} FILTER(isIRI(?path))
  OPTIONAL { ${triple("?property", sh("name"), "?name")} }
  OPTIONAL { ${triple("?property", sh("datatype"), "?datatype")} }
  OPTIONAL { ${triple("?property", sh("class"), "?class")} }
} ORDER BY ?path ?name ?datatype ?class LIMIT ${limit}`;
}

/** One entry per predicate: the first name, datatype and class found for it. */
export function readShapeProperties(rows: readonly SparqlBinding[]): ShapeProperty[] {
  const byPath = new Map<string, ShapeProperty>();
  for (const row of rows) {
    const path = iriOf(row, "path");
    if (path === null) continue;
    const property = byPath.get(path) ?? { path };
    const name = row["name"];
    if (name?.type === "literal") property.name ??= name.value;
    property.datatype ??= iriOf(row, "datatype") ?? undefined;
    property.class ??= iriOf(row, "class") ?? undefined;
    byPath.set(path, property);
  }
  return [...byPath.values()];
}

export interface Suggestion {
  iri: string;
  /** Null when the count is not known: the list was cut before it. */
  count: number | null;
  /** Why it is offered besides occurring, for example a shape's name for it. */
  shape?: string;
}

/**
 * Observed entries with shape entries merged in. A shape entry the data does not have is still
 * offered, last and with a count of 0, because a query for it is legitimate and finds nothing.
 */
export function mergeSuggestions(
  observed: { rows: readonly { iri: string; count: number }[]; truncated: boolean },
  shapes: readonly { iri: string; name?: string }[],
): Suggestion[] {
  const declared = new Map(shapes.map((s) => [s.iri, s.name ?? ""]));
  const merged: Suggestion[] = observed.rows.map(({ iri, count }) => {
    const shape = declared.get(iri);
    declared.delete(iri);
    return shape === undefined ? { iri, count } : { iri, count, shape };
  });
  for (const [iri, shape] of declared) {
    merged.push({ iri, count: observed.truncated ? null : 0, shape });
  }
  return merged;
}

/**
 * What a picker lists for the typed text, in order: Enter takes the first. A name typed in full
 * comes first, also when it is not in the store (then `suggestion` is null); a bare `ex:` does not
 * name anything yet.
 */
export function pickerEntries(
  suggestions: readonly Suggestion[],
  text: string,
  prefixes: readonly PrefixBinding[],
  caption: (iri: string) => string,
): { iri: string; suggestion: Suggestion | null }[] {
  const entry = (suggestion: Suggestion) => ({ iri: suggestion.iri, suggestion });
  const wanted = text.trim().toLowerCase();
  if (wanted === "") return suggestions.map(entry);
  const typed = iriFromText(text, prefixes);
  const matches = suggestions
    .filter((s) => s.iri !== typed && [caption(s.iri), s.iri, s.shape ?? ""].some((t) => t.toLowerCase().includes(wanted)))
    .map(entry);
  if (!isQueryIri(typed)) return matches;
  const exact = { iri: typed, suggestion: suggestions.find((s) => s.iri === typed) ?? null };
  return wanted.endsWith(":") ? [...matches, exact] : [exact, ...matches];
}
