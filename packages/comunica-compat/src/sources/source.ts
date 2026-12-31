/** What the loader needs from a source of quads. */
import type * as RDF from '@rdfjs/types';
import type { SparqStore } from '@sparq-org/sparq';
import type { Operation } from '../algebra.js';
import { termKey } from '../terms.js';

/** One position of a pattern: a term, or `undefined` for any. */
export type Slot = RDF.Term | undefined;

export interface QuadPattern {
  subject: Slot;
  predicate: Slot;
  object: Slot;
  /** `undefined` stands for any graph, the default graph included. */
  graph: Slot;
}

export type Position = keyof QuadPattern;
export const POSITIONS: readonly Position[] = ['subject', 'predicate', 'object', 'graph'];

/**
 * A source that can find quads by pattern. Blank nodes keep the labels that they have in the
 * source, and patterns use these labels too.
 */
export interface Source {
  /** Names the source in the blank nodes of results. */
  readonly id: string;
  /** What a single lookup costs, in the time that it takes to read one more quad of a scan. */
  readonly lookupCost: number;
  /**
   * All quads that match, in one or more batches.
   *
   * @param few Whether the reader will probably stop early, so that reading everything at first is a waste.
   */
  match(pattern: QuadPattern, few?: boolean): AsyncIterable<Iterable<RDF.Quad>> | Iterable<Iterable<RDF.Quad>>;
  /** How many quads match. `undefined` if the source can't tell without reading them. */
  count(pattern: QuadPattern): number | undefined | Promise<number | undefined>;
  /** Finds quads for many values of one position at once. Only if this beats a call for each value. */
  matchMany?(pattern: QuadPattern, position: Position, values: readonly RDF.Term[]): AsyncIterable<Iterable<RDF.Quad>>;
  /** The engine that holds all data of the source, so that queries can run on it directly. */
  readonly store?: SparqStore;
  /** An endpoint that answers whole queries by itself. */
  readonly endpoint?: Endpoint;
  /** Says for patterns that the source can't count whether they match anything. */
  exist?(patterns: readonly QuadPattern[]): Promise<boolean[]>;
  /** The names of the graphs, if there is a better way than to read all quads. */
  graphs?(): AsyncIterable<RDF.Term> | Iterable<RDF.Term>;
  /** The different combinations of terms at some positions of the quads that match. */
  matchDistinct?(pattern: QuadPattern, positions: readonly Position[]): AsyncIterable<RDF.Term[]> | Iterable<RDF.Term[]>;
}

export type Row = Map<string, RDF.Term>;

export interface Endpoint {
  readonly url: string;
  select(operation: Operation): AsyncIterable<Row[]>;
  ask(operation: Operation): Promise<boolean>;
  quads(operation: Operation): AsyncIterable<Iterable<RDF.Quad>>;
}

/** Whether a term of a quad fits a position of a pattern. */
export function fits(slot: Slot, term: RDF.Term): boolean {
  return slot === undefined || slot.equals(term);
}

export function matches(pattern: QuadPattern, quad: RDF.Quad): boolean {
  return fits(pattern.subject, quad.subject) && fits(pattern.predicate, quad.predicate)
    && fits(pattern.object, quad.object) && fits(pattern.graph, quad.graph);
}

export function patternKey(pattern: QuadPattern): string {
  return POSITIONS.map((position) => {
    const slot = pattern[position];
    if (slot === undefined) return '?';
    return slot.termType === 'DefaultGraph' ? '-' : termKey(slot);
  }).join(' ');
}
