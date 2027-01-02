// The SPARQL query the Full-text tool sends to the W-text bundle (#6719). The search term goes
// through the shared sparq-client literal writer, so `"`, `\`, CR, LF and other control
// characters are escaped; a raw line break would otherwise end the string and fail to parse.
import { termToNTriples } from "@sparq/client";

/** The most hits that the Full-text tool shows. */
export const MAX_HITS = 50;

/**
 * The BM25 search query for `term`, matched with `text:matches` and ranked by `text:score`. It asks
 * for one hit more than {@link MAX_HITS}, which tells the tool whether there are more.
 */
export function buildSearchQuery(term: string): string {
  const literal = termToNTriples({ type: "literal", value: term });
  return `PREFIX text: <http://sparq.dev/text#>
SELECT ?s ?prop ?lit ?score WHERE {
  ?s ?prop ?lit .
  ?lit text:matches ${literal} ; text:score ?score .
} ORDER BY DESC(?score) LIMIT ${MAX_HITS + 1}`;
}

/** The distinct text values matching `term`, for a caller that looks up their resources itself. */
export function buildMatchingValuesQuery(term: string, limit: number): string {
  const literal = termToNTriples({ type: "literal", value: term });
  return `PREFIX text: <http://sparq.dev/text#>
SELECT DISTINCT ?lit WHERE {
  ?s ?prop ?lit .
  ?lit text:matches ${literal} .
} LIMIT ${limit}`;
}
