// (#2701) How the Browse tool unfolds blank nodes. They have no page of their own, so their
// statements are shown where they are used. Blank nodes may refer to each other freely, so each
// is unfolded once per value and a page unfolds a limited number of statements. Pure and DOM-free.

import type { SparqlBinding, SparqlTerm } from "@sparq/client";

import { keyOfSparqlTerm } from "./inferred-facts.js";

interface Statement {
  p: string;
  o: SparqlTerm;
}

/** Statements by blank-node label. Labels hold only within one store epoch. */
export type BlankStatements = ReadonlyMap<string, readonly Statement[]>;

/** Groups `?s ?p ?o` rows with a blank `?s`. A statement read twice is kept once. */
export function groupBlankStatements(rows: readonly SparqlBinding[]): BlankStatements {
  const byLabel = new Map<string, Statement[]>();
  const seen = new Set<string>();
  for (const { s, p, o } of rows) {
    if (s?.type !== "bnode" || p?.type !== "uri" || !o) continue;
    const key = JSON.stringify([s.value, p.value, keyOfSparqlTerm(o)]);
    if (seen.has(key)) continue;
    seen.add(key);
    const statements = byLabel.get(s.value);
    if (statements) statements.push({ p: p.value, o });
    else byLabel.set(s.value, [{ p: p.value, o }]);
  }
  return byLabel;
}

/** Labels of the blank nodes these rows have as `?o` and `known` does not hold. */
export function unreadBlankNodes(
  rows: readonly SparqlBinding[],
  known: ReadonlySet<string>,
): string[] {
  return rows.flatMap(({ o }) => (o?.type === "bnode" && !known.has(o.value) ? [o.value] : []));
}

/** A value ready to draw. */
export interface UnfoldedTerm {
  term: SparqlTerm;
  /** What a blank node says; absent when it says nothing or is not unfolded here. */
  statements?: { p: string; value: UnfoldedTerm }[];
  /**
   * `repeated`: unfolded earlier in the same value. `omitted`: past one of the limits. `unread`:
   * its statements, if it has any, were not read for this page.
   */
  folded?: "repeated" | "omitted" | "unread";
}

/** Statements unfolded on one page, over all its values. */
export const MAX_UNFOLDED = 1_000;
/** Deeper nesting than this is unreadable. */
const MAX_NESTING = 10;

/**
 * Unfolds the values of one page in reading order. `read` holds the blank nodes whose statements
 * were all looked for, so that one without any can be told from one nobody looked at.
 */
export function unfoldTerms(
  terms: readonly SparqlTerm[],
  blanks: BlankStatements,
  read: ReadonlySet<string>,
  limit = MAX_UNFOLDED,
): { values: UnfoldedTerm[]; truncated: boolean } {
  let left = limit;
  let truncated = false;
  const values = terms.map((root) => {
    const unfolded = new Set<string>();
    const tooDeep = new Set<string>();
    const unfold = (term: SparqlTerm, nesting: number): UnfoldedTerm => {
      if (term.type !== "bnode") return { term };
      const all = blanks.get(term.value);
      if (!all) return read.has(term.value) ? { term } : { term, folded: "unread" };
      if (unfolded.has(term.value)) return { term, folded: "repeated" };
      if (nesting === MAX_NESTING) {
        tooDeep.add(term.value);
        return { term, folded: "omitted" };
      }
      if (left === 0) {
        truncated = true;
        return { term, folded: "omitted" };
      }
      unfolded.add(term.value);
      const shown = all.slice(0, left);
      if (shown.length < all.length) truncated = true;
      left -= shown.length;
      return {
        term,
        statements: shown.map(({ p, o }) => ({ p, value: unfold(o, nesting + 1) })),
      };
    };
    const value = unfold(root, 0);
    // A node met too deep may still have been unfolded at a shallower place later on.
    if ([...tooDeep].some((label) => !unfolded.has(label))) truncated = true;
    return value;
  });
  return { values, truncated };
}
