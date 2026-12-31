/** Asking for the quads of a pattern with a SPARQL query. */
import type * as RDF from '@rdfjs/types';
import type { JsonRow } from '../rows.js';
import { writeTerm, type TermReader } from '../terms.js';
import type { Position, QuadPattern, Slot } from './source.js';

const NAMES: Record<Position, string> = { subject: '?s', predicate: '?p', object: '?o', graph: '?g' };

export interface PatternQuery {
  query: string;
  /** The group pattern inside the query. */
  body: string;
  /** Whether the results fit the pattern. Blank nodes can only be compared afterwards. */
  exact: boolean;
}

/**
 * Writes the query for a pattern. It binds `?s`, `?p`, `?o` and `?g`, but only those that the
 * pattern leaves open.
 *
 * @param values The values that the query looks for in one of the open positions.
 */
export function patternQuery(pattern: QuadPattern, values?: { position: Position; terms: readonly RDF.Term[] }): PatternQuery {
  let exact = true;
  const write = (position: Position): string => {
    const slot = position === 'graph' && pattern.graph?.termType === 'DefaultGraph' ? undefined : pattern[position];
    if (slot === undefined) return NAMES[position];
    if (hasBlankNode(slot)) {
      exact = false;
      return NAMES[position];
    }
    return writeTerm(slot, (label) => label);
  };
  const { graph } = pattern;
  const triple = `${write('subject')} ${write('predicate')} ${write('object')}`;
  const named = `GRAPH ${write('graph')} { ${triple} }`;
  const body = graph === undefined ? `{ ${triple} } UNION { ${named} }` : graph.termType === 'DefaultGraph' ? triple : named;
  const data = values
    ? `VALUES ${NAMES[values.position]} { ${values.terms.map((term) => writeTerm(term, (label) => label)).join(' ')} } `
    : '';
  return { query: `SELECT * WHERE { ${data}${body} }`, body, exact };
}

/** Puts a quad together from a solution of {@link patternQuery} and the terms of its pattern. */
export function rowToQuad(row: JsonRow, pattern: QuadPattern, reader: TermReader): RDF.Quad {
  const { factory } = reader;
  const term = (json: JsonRow[string] | undefined, slot: Slot): RDF.Term => (json ? reader.read(json) : slot!);
  return factory.quad(
    term(row.s, pattern.subject) as RDF.Quad_Subject,
    term(row.p, pattern.predicate) as RDF.Quad_Predicate,
    term(row.o, pattern.object) as RDF.Quad_Object,
    term(row.g, pattern.graph ?? factory.defaultGraph()) as RDF.Quad_Graph,
  );
}

export function hasBlankNode(term: RDF.Term): boolean {
  return term.termType === 'BlankNode'
    || (term.termType === 'Quad' && (hasBlankNode(term.subject) || hasBlankNode(term.predicate) || hasBlankNode(term.object)));
}
