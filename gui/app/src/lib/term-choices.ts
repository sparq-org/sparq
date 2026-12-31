// What a form field that links to another resource offers: the terms of the dataset's completion
// index, limited to those that the field's constraints accept.

import { iriToken, RDF_TYPE, RDFS_SUBCLASS_OF } from "./explore-query.js";
import type { Constraints } from "./form-description.js";
import { isQueryIri } from "./query-iri.js";
import type { DatasetTerm } from "./sparql-completion.js";

/**
 * Selects as `?node` the IRIs that satisfy the field's `sh:class` and `dash:rootClass`, or null
 * if it has neither. Like the validator, it reads types and class hierarchy in the default graph.
 */
export function acceptedQuery({ class: classes = [], root_class }: Constraints): string | null {
  const subclass = `${iriToken(RDFS_SUBCLASS_OF)}*`;
  const patterns: string[] = [];
  const add = (path: string, iri: string) => {
    if (isQueryIri(iri)) patterns.push(`?node ${path} ${iriToken(iri)} .`);
  };
  for (const { value } of classes) add(`${iriToken(RDF_TYPE)}/${subclass}`, value);
  if (root_class) add(subclass, root_class.value);
  if (patterns.length === 0) return null;
  return `SELECT DISTINCT ?node { ${patterns.join(" ")} FILTER(isIRI(?node)) }`;
}

/** The first `limit` terms that are in `accepted` (null accepts all), and whether there are more. */
export function acceptedTerms(
  terms: readonly DatasetTerm[],
  accepted: ReadonlySet<string> | null,
  limit: number,
): { terms: DatasetTerm[]; cut: boolean } {
  const fitting = accepted ? terms.filter(({ iri }) => accepted.has(iri)) : terms;
  return { terms: fitting.slice(0, limit), cut: fitting.length > limit };
}
