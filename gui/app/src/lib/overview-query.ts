// (#2703) The Overview tool's aggregate queries. Pure text generation, see explore-query.ts for
// the graph scope and escaping rules.

import {
  iriToken,
  RDF_TYPE,
  RDFS_DOMAIN,
  RDFS_RANGE,
  RDFS_SUBCLASS_OF,
  triplePattern,
  valuesClause,
  type Scope,
} from "./explore-query.js";

const TYPE = iriToken(RDF_TYPE);

/** Classes with an IRI and their distinct instances, largest first. */
export function classCountsQuery(scope: Scope, limit: number): string {
  return `SELECT ?c (COUNT(DISTINCT ?s) AS ?n) WHERE {
  ${triplePattern(scope)("?s", TYPE, "?c")} FILTER(isIRI(?c))
} GROUP BY ?c ORDER BY DESC(?n) ?c LIMIT ${limit}`;
}

/** How many classes and how many typed resources there are, whatever the list above holds. */
export function classTotalsQuery(scope: Scope): string {
  return `SELECT (COUNT(DISTINCT ?c) AS ?classes) (COUNT(DISTINCT ?s) AS ?resources) WHERE {
  ${triplePattern(scope)("?s", TYPE, "?c")} FILTER(isIRI(?c))
}`;
}

/** Named subclass links. OWL restrictions (blank superclasses) are left out. */
export function subclassQuery(scope: Scope, limit: number): string {
  return `SELECT DISTINCT ?sub ?super WHERE {
  ${triplePattern(scope)("?sub", iriToken(RDFS_SUBCLASS_OF), "?super")}
  FILTER(isIRI(?sub) && isIRI(?super) && ?sub != ?super)
} ORDER BY ?sub ?super LIMIT ${limit}`;
}

/** Distinct instances of any of the classes: a class with its subclasses. */
export function instanceTotalQuery(scope: Scope, classes: readonly string[]): string {
  return `SELECT (COUNT(DISTINCT ?s) AS ?n) WHERE {
  ${valuesClause("c", classes)}
  ${triplePattern(scope)("?s", TYPE, "?c")}
}`;
}

/** Some named instances of a class, for a preview. */
export function instanceSampleQuery(scope: Scope, iri: string, limit: number): string {
  return `SELECT DISTINCT ?s WHERE {
  ${triplePattern(scope)("?s", TYPE, iriToken(iri))} FILTER(isIRI(?s))
} ORDER BY ?s LIMIT ${limit}`;
}

/** The statements from instances of `?a` to instances of `?b`, `rdf:type` itself excluded. */
function linkPattern(scope: Scope, from: readonly string[], to: readonly string[]): string {
  const triple = triplePattern(scope);
  // `?b` comes last: listed first, it would repeat every statement once per class.
  return `${valuesClause("a", from)}
    ${triple("?s", TYPE, "?a")}
    ${triple("?s", "?p", "?o")} FILTER(?p != ${TYPE})
    ${triple("?o", TYPE, "?b")} ${valuesClause("b", to)}`;
}

/** Statement counts for every pair of the given classes. */
export function classLinksQuery(scope: Scope, classes: readonly string[]): string {
  return `SELECT ?a ?b (COUNT(*) AS ?n) WHERE {
  { SELECT DISTINCT ?a ?b ?s ?p ?o WHERE {
    ${linkPattern(scope, classes, classes)}
  } }
} GROUP BY ?a ?b`;
}

/** The predicates behind one cell of the class-link matrix. */
export function pairPredicatesQuery(
  scope: Scope,
  from: string,
  to: string,
  limit: number,
): string {
  return `SELECT ?p (COUNT(*) AS ?n) WHERE {
  { SELECT DISTINCT ?s ?p ?o WHERE {
    ${linkPattern(scope, [from], [to])}
  } }
} GROUP BY ?p ORDER BY DESC(?n) ?p LIMIT ${limit}`;
}

/** The linked resources themselves, for the Query tool. */
export function pairRowsQuery(scope: Scope, from: string, to: string, limit: number): string {
  const triple = triplePattern(scope);
  return `SELECT DISTINCT ?from ?predicate ?to WHERE {
  ${triple("?from", TYPE, iriToken(from))}
  ${triple("?from", "?predicate", "?to")} FILTER(?predicate != ${TYPE})
  ${triple("?to", TYPE, iriToken(to))}
} LIMIT ${limit}`;
}

/** Predicates by number of distinct statements. */
export function predicateCountsQuery(scope: Scope, limit: number): string {
  return `SELECT ?p (COUNT(*) AS ?n) WHERE {
  { SELECT DISTINCT ?s ?p ?o WHERE { ${triplePattern(scope)("?s", "?p", "?o")} } }
} GROUP BY ?p ORDER BY DESC(?n) ?p LIMIT ${limit}`;
}

/** Declared `rdfs:domain` / `rdfs:range` classes of one predicate. */
export function declaredQuery(scope: Scope, predicate: string, limit: number): string {
  const triple = triplePattern(scope);
  const p = iriToken(predicate);
  return `SELECT DISTINCT ?kind ?c WHERE {
  { ${triple(p, iriToken(RDFS_DOMAIN), "?c")} BIND("domain" AS ?kind) }
  UNION
  { ${triple(p, iriToken(RDFS_RANGE), "?c")} BIND("range" AS ?kind) }
  FILTER(isIRI(?c))
} ORDER BY ?kind ?c LIMIT ${limit}`;
}

/** Observed classes at one end of a predicate, by distinct resources. */
export function observedClassesQuery(
  scope: Scope,
  predicate: string,
  end: "subject" | "object",
  limit: number,
): string {
  const triple = triplePattern(scope);
  const node = end === "subject" ? "?s" : "?o";
  return `SELECT ?c (COUNT(DISTINCT ${node}) AS ?n) WHERE {
  ${triple("?s", iriToken(predicate), "?o")}
  ${triple(node, TYPE, "?c")} FILTER(isIRI(?c))
} GROUP BY ?c ORDER BY DESC(?n) ?c LIMIT ${limit}`;
}

/** Observed literal datatypes of a predicate's values, by distinct value. */
export function observedDatatypesQuery(scope: Scope, predicate: string, limit: number): string {
  return `SELECT ?c (COUNT(DISTINCT ?o) AS ?n) WHERE {
  ${triplePattern(scope)("?s", iriToken(predicate), "?o")} FILTER(isLiteral(?o))
  BIND(DATATYPE(?o) AS ?c)
} GROUP BY ?c ORDER BY DESC(?n) ?c LIMIT ${limit}`;
}

/** Distinct subjects and objects of a predicate, and how many of each carry a class. */
export function endTotalsQuery(scope: Scope, predicate: string): string {
  return `SELECT (COUNT(DISTINCT ?s) AS ?subjects) (COUNT(DISTINCT ?o) AS ?objects) WHERE {
  ${triplePattern(scope)("?s", iriToken(predicate), "?o")}
}`;
}
