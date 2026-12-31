// (#2701) The Browse tool's query generator: a set of filters in, SPARQL aggregates out.
//
// This module is the only place that knows how facet counts are computed. When the engine gains
// a facet-count API (#2708), these functions are what it replaces; the tool only sees filters
// and counts.
//
// All counts are `COUNT(DISTINCT ?s)`: the number of resources (subjects) that satisfy every
// filter and carry the facet value, whatever number of statements matched.

import { COMMON_PREFIXES, type SparqlTerm } from "@sparq/client";

import {
  constantToken,
  iriToken,
  labelPattern,
  RDF_TYPE,
  stringToken,
  triplePattern,
  valuesClause,
  type Scope,
  type TriplePattern,
} from "./explore-query.js";
import { keyOfSparqlTerm } from "./inferred-facts.js";

/** One condition on a resource. Filters combine with AND. */
export type BrowseFilter =
  /** IRI or label contains `text`; or, with the text index, a text value matches its words. */
  | { kind: "text"; text: string; useIndex: boolean }
  | { kind: "class"; iri: string }
  /** Has at least one value for the predicate. */
  | { kind: "predicate"; iri: string }
  | { kind: "value"; predicate: string; value: SparqlTerm }
  /** Has a blank node as a value. Blank nodes cannot be named, so they filter as a group. */
  | { kind: "blank-value"; predicate: string }
  /** Points at an instance of the class, through any predicate or the given one. */
  | { kind: "links-to"; iri: string; predicate?: string };

/** The text values an index search matched, resolved before the filters are compiled. */
export type TextMatches = readonly SparqlTerm[];

const TYPE = iriToken(RDF_TYPE);

/** A stable identity: equal keys mean the same condition. */
export function filterKey(filter: BrowseFilter): string {
  switch (filter.kind) {
    case "text":
      return JSON.stringify(["text", filter.text, filter.useIndex]);
    case "class":
    case "predicate":
      return JSON.stringify([filter.kind, filter.iri]);
    case "value":
      return JSON.stringify(["value", filter.predicate, keyOfSparqlTerm(filter.value)]);
    case "blank-value":
      return JSON.stringify(["blank-value", filter.predicate]);
    case "links-to":
      return JSON.stringify(["links-to", filter.iri, filter.predicate ?? null]);
  }
}

export function hasFilter(filters: readonly BrowseFilter[], filter: BrowseFilter): boolean {
  const key = filterKey(filter);
  return filters.some((f) => filterKey(f) === key);
}

/** Add the filter, or remove it when it is already there. */
export function toggleFilter(
  filters: readonly BrowseFilter[],
  filter: BrowseFilter,
): BrowseFilter[] {
  const key = filterKey(filter);
  return hasFilter(filters, filter)
    ? filters.filter((f) => filterKey(f) !== key)
    : [...filters, filter];
}

/** Replace the search text; empty text removes the search. */
export function withText(
  filters: readonly BrowseFilter[],
  text: string,
  useIndex: boolean,
): BrowseFilter[] {
  const rest = filters.filter((f) => f.kind !== "text");
  const trimmed = text.trim();
  return trimmed === "" ? rest : [{ kind: "text", text: trimmed, useIndex }, ...rest];
}

/** `ex:alice` → its full IRI, so a caption copied from the screen finds the resource. */
export function expandPrefixedName(text: string): string | null {
  const m = /^([A-Za-z][\w.-]*):(\S*)$/.exec(text);
  if (!m) return null;
  const ns = COMMON_PREFIXES.find((p) => p.prefix === m[1]);
  return ns ? ns.iri + m[2] : null;
}

/** The different `?s` of a pattern: a resource with many matching values still counts once. */
const subjects = (pattern: string) => `{ SELECT DISTINCT ?s WHERE { ${pattern} } }`;

function textFilter(
  triple: TriplePattern,
  filter: Extract<BrowseFilter, { kind: "text" }>,
  matches: TextMatches | null,
): string {
  // The engine folds both sides, so upper and lower case agree for every script.
  const contains = (subject: string, text: string) =>
    `CONTAINS(LCASE(STR(${subject})), LCASE(${stringToken(text)}))`;
  const iriTexts = [filter.text.replace(/^<(.*)>$/, "$1"), expandPrefixedName(filter.text)];
  const iriTest = iriTexts
    .filter((t): t is string => t !== null)
    .map((t) => contains("?s", t))
    .join(" || ");
  const byIri = `{ ${triple("?s", "?textP", "?textO")} FILTER(isIRI(?s) && (${iriTest})) }`;
  let byText: string;
  if (matches === null) {
    byText = `{ ${labelPattern(triple)} FILTER(${contains("?l", filter.text)}) }`;
  } else {
    const values = matches.map(constantToken).filter((t): t is string => t !== null);
    byText = `{ VALUES ?textV { ${values.join(" ")} } ${triple("?s", "?textQ", "?textV")} }`;
  }
  return subjects(`${byIri} UNION ${byText}`);
}

/**
 * The graph pattern binding `?s` to the resources that satisfy every filter. With no filter it
 * is every subject in scope. `matches` holds the text-index hits for an indexed text filter;
 * `null` means the plain substring test.
 */
export function resourcePattern(
  triple: TriplePattern,
  filters: readonly BrowseFilter[],
  matches: TextMatches | null = null,
): string {
  if (filters.length === 0) return triple("?s", "?anyP", "?anyO");
  return filters
    .map((filter, i) => {
      switch (filter.kind) {
        case "text":
          return textFilter(triple, filter, matches);
        case "class":
          return triple("?s", TYPE, iriToken(filter.iri));
        case "predicate":
          return subjects(triple("?s", iriToken(filter.iri), `?f${i}`));
        case "value": {
          const value = constantToken(filter.value);
          if (value === null) throw new Error("This value cannot be used as a filter.");
          return triple("?s", iriToken(filter.predicate), value);
        }
        case "blank-value":
          return subjects(
            `${triple("?s", iriToken(filter.predicate), `?f${i}`)} FILTER(isBlank(?f${i}))`,
          );
        case "links-to": {
          const predicate = filter.predicate === undefined ? `?p${i}` : iriToken(filter.predicate);
          // An instance is not "linked to" owl:Class just because its type is a class.
          const notType = filter.predicate === undefined ? ` FILTER(?p${i} != ${TYPE})` : "";
          return subjects(
            `${triple("?s", predicate, `?f${i}`)}${notType} ${triple(`?f${i}`, TYPE, iriToken(filter.iri))}`,
          );
        }
      }
    })
    .join("\n  ");
}

/** The current result set: what every Browse query is about. */
export interface Selection {
  scope: Scope;
  filters: readonly BrowseFilter[];
  matches: TextMatches | null;
}

/** `resourcePattern`, or nothing when `facet` alone already ranges over every subject. */
function facetBase(triple: TriplePattern, { filters, matches }: Selection): string {
  return filters.length === 0 ? "" : `${resourcePattern(triple, filters, matches)}\n  `;
}

export function resourceCountQuery({ scope, filters, matches }: Selection): string {
  return `SELECT (COUNT(DISTINCT ?s) AS ?n) WHERE {
  ${resourcePattern(triplePattern(scope), filters, matches)}
}`;
}

/** One page of the result list, named resources first. `ORDER BY` makes paging stable. */
export function resourcePageQuery(
  { scope, filters, matches }: Selection,
  limit: number,
  offset = 0,
): string {
  return `SELECT DISTINCT ?s WHERE {
  ${resourcePattern(triplePattern(scope), filters, matches)}
} ORDER BY isBlank(?s) ?s LIMIT ${limit}${offset > 0 ? ` OFFSET ${offset}` : ""}`;
}

/** Statements of the blank nodes on a page. They have no name, so they are found again by page. */
export function pageBlankNodesQuery(
  selection: Selection,
  pageSize: number,
  offset: number,
  limit: number,
): string {
  const triple = triplePattern(selection.scope);
  return `SELECT DISTINCT ?s ?p ?o WHERE {
  { ${resourcePageQuery(selection, pageSize, offset)} }
  FILTER(isBlank(?s))
  ${triple("?s", "?p", "?o")}
} ORDER BY ?s ?p ?o LIMIT ${limit}`;
}

/** Classes of the given IRIs. */
export function typesQuery(scope: Scope, iris: readonly string[], limit: number): string {
  return `SELECT DISTINCT ?s ?c WHERE {
  ${valuesClause("s", iris)}
  ${triplePattern(scope)("?s", TYPE, "?c")} FILTER(isIRI(?c))
} ORDER BY ?s ?c LIMIT ${limit}`;
}

export function classFacetQuery(selection: Selection, limit: number): string {
  const triple = triplePattern(selection.scope);
  return `SELECT ?c (COUNT(DISTINCT ?s) AS ?n) WHERE {
  ${facetBase(triple, selection)}${triple("?s", TYPE, "?c")} FILTER(isIRI(?c))
} GROUP BY ?c ORDER BY DESC(?n) ?c LIMIT ${limit}`;
}

export function predicateFacetQuery(selection: Selection, limit: number): string {
  const triple = triplePattern(selection.scope);
  return `SELECT ?p (COUNT(DISTINCT ?s) AS ?n) WHERE {
  ${facetBase(triple, selection)}${triple("?s", "?p", "?o")}
} GROUP BY ?p ORDER BY DESC(?n) ?p LIMIT ${limit}`;
}

/** Named values of one predicate. Blank nodes are counted by {@link blankValueCountQuery}. */
export function valueFacetQuery(selection: Selection, predicate: string, limit: number): string {
  const triple = triplePattern(selection.scope);
  return `SELECT ?v (COUNT(DISTINCT ?s) AS ?n) WHERE {
  ${facetBase(triple, selection)}${triple("?s", iriToken(predicate), "?v")} FILTER(!isBlank(?v))
} GROUP BY ?v ORDER BY DESC(?n) ?v LIMIT ${limit}`;
}

export function blankValueCountQuery(selection: Selection, predicate: string): string {
  return resourceCountQuery({
    ...selection,
    filters: [...selection.filters, { kind: "blank-value", predicate }],
  });
}

/** The first `limit` different statements a pattern over `?s ?p ?o` finds, as a graph. */
function graphOf(pattern: string, limit: number): string {
  return `CONSTRUCT { ?s ?p ?o } WHERE { SELECT DISTINCT ?s ?p ?o WHERE {
  ${pattern}
} LIMIT ${limit} }`;
}

/** Everything known about the resources on one page, for the Graph view. */
export function neighbourhoodQuery(
  selection: Selection,
  pageSize: number,
  offset: number,
  limit: number,
): string {
  return graphOf(
    `{ ${resourcePageQuery(selection, pageSize, offset)} }
  ${triplePattern(selection.scope)("?s", "?p", "?o")}`,
    limit,
  );
}

// ── Entity page ─────────────────────────────────────────────────────────────────────────────

/** Statements about the entity (`out`) or pointing at it (`in`). */
export type Direction = "out" | "in";

function entityPattern(scope: Scope, iri: string, direction: Direction): string {
  const triple = triplePattern(scope);
  return direction === "out"
    ? triple(iriToken(iri), "?p", "?o")
    : triple("?s", "?p", iriToken(iri));
}

export function entityCountQuery(scope: Scope, iri: string, direction: Direction): string {
  const vars = direction === "out" ? "?p ?o" : "?p ?s";
  return `SELECT (COUNT(*) AS ?n) WHERE {
  { SELECT DISTINCT ${vars} WHERE { ${entityPattern(scope, iri, direction)} } }
}`;
}

export function entityStatementsQuery(
  scope: Scope,
  iri: string,
  direction: Direction,
  limit: number,
): string {
  const vars = direction === "out" ? "?p ?o" : "?p ?s";
  return `SELECT DISTINCT ${vars} WHERE {
  ${entityPattern(scope, iri, direction)}
} ORDER BY ${vars} LIMIT ${limit}`;
}

/** Statements of the blank nodes `depth` steps below the entity (1 = its direct values). */
export function entityBlankNodesQuery(
  scope: Scope,
  iri: string,
  depth: number,
  limit: number,
): string {
  const triple = triplePattern(scope);
  // Each step keeps every node it reaches once.
  const reached = (at: number): string => {
    const [from, before] = at === 1 ? [iriToken(iri), ""] : [`?b${at - 1}`, `${reached(at - 1)} `];
    const to = at === depth ? "?s" : `?b${at}`;
    return `{ SELECT DISTINCT ${to} WHERE { ${before}${triple(from, `?q${at}`, to)} FILTER(isBlank(${to})) } }`;
  };
  return `SELECT DISTINCT ?s ?p ?o WHERE {
  ${reached(depth)}
  ${triple("?s", "?p", "?o")}
} ORDER BY ?s ?p ?o LIMIT ${limit}`;
}

/** The named resources that reach the entity through one blank node, by that blank node. */
export function blankSourceParentsQuery(scope: Scope, iri: string, limit: number): string {
  const triple = triplePattern(scope);
  return `SELECT DISTINCT ?s ?parent WHERE {
  ${triple("?s", "?p", iriToken(iri))} FILTER(isBlank(?s))
  ${triple("?parent", "?q", "?s")} FILTER(isIRI(?parent))
} ORDER BY ?s ?parent LIMIT ${limit}`;
}

/** The entity and its direct neighbours, for the Graph view. */
export function entityGraphQuery(scope: Scope, iri: string, limit: number): string {
  const node = iriToken(iri);
  return graphOf(
    `{ ${entityPattern(scope, iri, "out")} BIND(${node} AS ?s) }
  UNION
  { ${entityPattern(scope, iri, "in")} BIND(${node} AS ?o) }`,
    limit,
  );
}

/** The entity's own statements, for the Query tool. */
export function entityTableQuery(scope: Scope, iri: string): string {
  return `SELECT DISTINCT ?p ?o WHERE {
  ${entityPattern(scope, iri, "out")}
} ORDER BY ?p ?o`;
}
