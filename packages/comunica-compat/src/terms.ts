/**
 * Terms: writing them for the engine, reading them back, and the blank nodes of query results.
 *
 * Blank nodes of a source are written under generated labels, because two sources can use the
 * same label, and because labels of RDF/JS terms can hold characters that N-Quads forbids. In
 * results they come back as `bc_<source>_<label>` with a `skolemized` IRI, as in Comunica. That
 * IRI can be used in a later query to talk about the same blank node.
 */
import type * as RDF from '@rdfjs/types';
import { DataFactory as SparqDataFactory, termToNT, type SparqlJsonTerm } from '@sparq-org/sparq';

export const SKOLEM_PREFIX = 'urn:comunica_skolem:source_';
const ODD_IRI_PREFIX = 'urn:sparq:iri:';

/** A blank node from a source, with an IRI that stands for it in later queries. */
export class BlankNodeScoped implements RDF.BlankNode {
  readonly termType = 'BlankNode' as const;

  constructor(readonly value: string, readonly skolemized: RDF.NamedNode) {}

  equals(other?: RDF.Term | null): boolean {
    return Boolean(other) && other!.termType === 'BlankNode' && other!.value === this.value;
  }
}

export type TermFactory = RDF.DataFactory & {
  variable: (value: string) => RDF.Variable;
  fromTerm?: (term: RDF.Term) => RDF.Term;
};

export const defaultFactory = SparqDataFactory as unknown as TermFactory;

// The engine takes only absolute IRIs without spaces and brackets. RDF/JS terms have no such rule.
const PLAIN_IRI = /^[A-Za-z][A-Za-z0-9+.-]*:[^\x00-\x20<>"{}|^`\\]*$/;

export function writeIri(iri: string): string {
  return PLAIN_IRI.test(iri) ? `<${iri}>` : `<${ODD_IRI_PREFIX}${encodeURIComponent(iri)}>`;
}

function readIri(iri: string): string {
  return iri.startsWith(ODD_IRI_PREFIX) ? decodeURIComponent(iri.slice(ODD_IRI_PREFIX.length)) : iri;
}

/** The IRI under which the engine knows a named node, for queries that are written from algebra. */
export function engineIri(iri: string): string {
  return writeIri(iri).slice(1, -1);
}

/** Writes a term in N-Triples syntax. `blank` gives the text for a blank node. */
export function writeTerm(term: RDF.Term, blank: (label: string) => string): string {
  switch (term.termType) {
    case 'NamedNode':
      return writeIri(term.value);
    case 'BlankNode':
      return blank(term.value);
    case 'Quad':
      return `<<( ${writeTerm(term.subject, blank)} ${writeTerm(term.predicate, blank)} ${writeTerm(term.object, blank)} )>>`;
    default:
      return termToNT(term);
  }
}

export function skolemIri(source: string, label: string): string {
  return `${SKOLEM_PREFIX}${source}:${label}`;
}

/** Splits an IRI made by {@link skolemIri}. Blank nodes that no source holds have an empty source. */
export function parseSkolemIri(iri: string): { source: string; label: string } | undefined {
  if (!iri.startsWith(SKOLEM_PREFIX)) return undefined;
  const colon = iri.indexOf(':', SKOLEM_PREFIX.length);
  if (colon < 0) return undefined;
  return { source: iri.slice(SKOLEM_PREFIX.length, colon), label: iri.slice(colon + 1) };
}

/**
 * The blank nodes of one query run. The same object writes the data for the engine and reads the
 * results, so it can turn the generated labels back.
 */
export class BlankNodes {
  readonly #labels = new Map<string, string>();
  readonly #origins: { source: string; label: string }[] = [];

  /** @param pinned Skolem IRIs that occur in the query: these blank nodes are written as their IRI. */
  constructor(readonly pinned: ReadonlySet<string> = new Set()) {}

  /** The writer for the blank nodes of one source. */
  writer(source: string): (label: string) => string {
    return (label) => {
      const key = `${source}:${label}`;
      let text = this.#labels.get(key);
      if (text === undefined) {
        const iri = skolemIri(source, label);
        if (this.pinned.has(iri)) text = writeIri(iri);
        else {
          text = `_:sq${this.#origins.length}x`;
          this.#origins.push({ source, label });
        }
        this.#labels.set(key, text);
      }
      return text;
    };
  }

  /** Finds the blank node of a source that a label in a result stands for. */
  origin(engineLabel: string): { source: string; label: string } | undefined {
    const match = /^sq(\d+)x$/.exec(engineLabel);
    return match ? this.#origins[Number(match[1])] : undefined;
  }
}

/** Turns the result terms of the engine into RDF/JS terms. */
export class TermReader {
  #iris = new Map<string, RDF.Term>();

  /** @param origin Finds where a blank node of the engine comes from. */
  constructor(
    readonly factory: TermFactory,
    readonly origin: (engineLabel: string) => { source: string; label: string } | undefined,
  ) {}

  read(term: SparqlJsonTerm | { type: 'triple'; value: unknown }): RDF.Term {
    switch (term.type) {
      case 'uri': {
        const value = term.value as string;
        let node = this.#iris.get(value);
        if (!node) {
          node = this.#iri(value);
          // Predicates, classes and graphs repeat. The bound keeps a long result from filling memory.
          if (this.#iris.size > 4096) this.#iris.clear();
          this.#iris.set(value, node);
        }
        return node;
      }
      case 'bnode': {
        const origin = this.origin(term.value as string);
        return origin ? this.scoped(origin.source, origin.label) : this.factory.blankNode(term.value as string);
      }
      case 'triple': {
        const { subject, predicate, object } = term.value as Record<'subject' | 'predicate' | 'object', SparqlJsonTerm>;
        return this.factory.quad(
          this.read(subject) as RDF.Quad_Subject,
          this.read(predicate) as RDF.Quad_Predicate,
          this.read(object) as RDF.Quad_Object,
        ) as unknown as RDF.Term;
      }
      default: {
        const literal = term as SparqlJsonTerm;
        const language = literal['xml:lang'];
        if (language !== undefined) {
          return this.factory.literal(literal.value, { language, direction: literal['its:dir'] });
        }
        return literal.datatype === undefined
          ? this.factory.literal(literal.value)
          : this.factory.literal(literal.value, this.factory.namedNode(literal.datatype));
      }
    }
  }

  /** Marks the blank nodes in a term of a source as nodes of that source. */
  scope(term: RDF.Term, source: string): RDF.Term {
    if (term.termType === 'BlankNode') return this.scoped(source, term.value);
    if (term.termType !== 'Quad') return term;
    return this.factory.quad(
      this.scope(term.subject, source) as RDF.Quad_Subject,
      term.predicate as RDF.Quad_Predicate,
      this.scope(term.object, source) as RDF.Quad_Object,
    ) as unknown as RDF.Term;
  }

  scoped(source: string, label: string): RDF.BlankNode {
    // Without a source there is nothing that a later query could look up.
    if (source === '') return this.factory.blankNode(label);
    return new BlankNodeScoped(`bc_${source}_${label}`, this.factory.namedNode(skolemIri(source, label)));
  }

  #iri(value: string): RDF.Term {
    const skolem = parseSkolemIri(value);
    return skolem ? this.scoped(skolem.source, skolem.label) : this.factory.namedNode(readIri(value));
  }
}

/** The IRI that stands for a blank node of a result inside a query. */
export function pinBlankNode(term: RDF.BlankNode): string {
  const skolemized = (term as Partial<BlankNodeScoped>).skolemized;
  return skolemized ? skolemized.value : skolemIri('', term.value);
}

/** A string that is equal for equal terms, and different for different ones. */
export function termKey(term: RDF.Term): string {
  return writeTerm(term, (label) => `_:${label}`);
}
