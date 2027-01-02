/** RDF/JS `match()` written as a SPARQL query over the store. */
import type * as RDF from '@rdfjs/types';
import type { Bindings } from './bindings.js';
import { hasBlankNode, isObject, termToNT } from './sparql.js';
import { Quad } from './terms.js';

/** A position of `match()`: `null`, `undefined` and a `Variable` are wildcards. */
export type MatchTerm = RDF.Term | null | undefined;

/** One position of the pattern. */
interface Position {
  variable: string;
  /** The term asked for and its N-Triples form; `undefined` for a wildcard. */
  wanted?: { term: RDF.Term; nt: string };
}

/** The query of one `match()`. */
export interface MatchQuery {
  /** The WHERE clause. The terms asked for stand in it, except blank nodes. */
  where: string;
  /** The same pattern with a variable in every position, for a term that SPARQL cannot write. */
  scan: string;
  /** Whether each row of `where` is a match, so that they can be counted unread. */
  exact: boolean;
  /** The quad of a row of `where` or `scan`, or `undefined` if it is not a match. */
  quad(row: Bindings): Quad | undefined;
}

const isWildcard = (term: MatchTerm): term is RDF.Variable | null | undefined => !term || term.termType === 'Variable';

function position(term: MatchTerm, variable: string): Position {
  if (isWildcard(term)) return { variable };
  // No document can have a blank node with an unusual label, so nothing matches it.
  const nt = term.termType === 'BlankNode' ? `_:${term.value}` : termToNT(term);
  return { variable, wanted: { term, nt } };
}

/** SPARQL cannot name a blank node (it would be a fresh variable), so those are scanned for. */
const constant = ({ variable, wanted }: Position): string =>
  wanted && !hasBlankNode(wanted.term) ? wanted.nt : `?${variable}`;

/** The term of `row` in this position, or `undefined` if it is another one than asked for. */
function found({ variable, wanted }: Position, row: Bindings): RDF.Term | undefined {
  const bound = row.get(variable);
  if (!wanted || !bound) return bound ?? wanted?.term; // unbound: the query named the term
  return termToNT(bound) === wanted.nt ? bound : undefined;
}

/**
 * The query for `match(subject, predicate, object, graph)`, or `undefined` if RDF has no such
 * quads, for example with a literal as the predicate.
 *
 * The graph wildcard spans the default graph and every named graph; only the rows of a named graph
 * bind `?g`.
 */
export function matchQuery(
  subject: MatchTerm,
  predicate: MatchTerm,
  object: MatchTerm,
  graph: MatchTerm,
): MatchQuery | undefined {
  if (!isWildcard(subject) && subject.termType !== 'NamedNode' && subject.termType !== 'BlankNode') return undefined;
  if (!isWildcard(predicate) && predicate.termType !== 'NamedNode') return undefined;
  if (!isWildcard(object) && !isObject(object)) return undefined;
  if (!isWildcard(graph) && !['DefaultGraph', 'NamedNode', 'BlankNode'].includes(graph.termType)) return undefined;

  const triple = [position(subject, 's'), position(predicate, 'p'), position(object, 'o')] as const;
  const inDefaultGraph = isWildcard(graph) || graph.termType === 'DefaultGraph';
  const name = graph?.termType === 'DefaultGraph' ? undefined : position(graph, 'g');

  const where = (text: (position: Position) => string): string => {
    const pattern = triple.map(text).join(' ');
    if (!name) return `{ ${pattern} }`;
    const named = `GRAPH ${text(name)} { ${pattern} }`;
    return inDefaultGraph ? `{ { ${pattern} } UNION { ${named} } }` : `{ ${named} }`;
  };

  return {
    where: where(constant),
    scan: where(({ variable }) => `?${variable}`),
    exact: ![subject, predicate, object, graph].some((term) => !isWildcard(term) && hasBlankNode(term)),
    quad(row) {
      const [s, p, o] = triple.map((position) => found(position, row));
      const g = name && found(name, row);
      if (!s || !p || !o || (name?.wanted && !g)) return undefined;
      return new Quad(s as RDF.Quad_Subject, p as RDF.Quad_Predicate, o as RDF.Quad_Object, g as RDF.Quad_Graph | undefined);
    },
  };
}
