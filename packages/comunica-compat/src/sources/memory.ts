/** Sources that are in memory already: RDF/JS objects, and the engine's own stores. */
import type * as RDF from '@rdfjs/types';
import { Dataset, SparqSource, SparqStore } from '@sparq-org/sparq';
import { selectRows } from '../rows.js';
import { TermReader, defaultFactory, type TermFactory } from '../terms.js';
import { patternQuery, rowToQuad } from './pattern-query.js';
import { fits, matches, POSITIONS, type Position, type QuadPattern, type Slot, type Source } from './source.js';

type Match<R> = (subject: Slot | null, predicate: Slot | null, object: Slot | null, graph: Slot | null) => R;

/** The methods that RDF/JS stores have beside the standard ones. All of them are optional. */
interface StoreLike {
  match?: (subject?: Slot, predicate?: Slot, object?: Slot, graph?: Slot) => unknown;
  getQuads?: Match<RDF.Quad[]>;
  countQuads?: Match<number>;
  matchDistinctTerms?: (terms: Position[], pattern: Slot[]) => AsyncIterable<RDF.Term[]> | Iterable<RDF.Term[]>;
  [Symbol.iterator]?: () => Iterator<RDF.Quad>;
}

/** Whether a value can be queried as an RDF/JS source or dataset. */
export function isRdfJsSource(value: unknown): value is StoreLike {
  return typeof value === 'object' && value !== null && typeof (value as StoreLike).match === 'function';
}

/** The store of the engine that is behind one of its own RDF/JS objects. */
export function storeBehind(value: unknown): SparqStore | undefined {
  if (value instanceof SparqStore) return value;
  return value instanceof Dataset || value instanceof SparqSource ? value.store : undefined;
}

export class RdfJsSource implements Source {
  readonly lookupCost = 3;
  readonly #value: StoreLike;

  /** The stores of `rdf-stores` find these terms in an index. */
  readonly matchDistinct?: NonNullable<Source['matchDistinct']>;
  readonly graphs?: NonNullable<Source['graphs']>;

  constructor(readonly id: string, value: StoreLike) {
    this.#value = value;
    if (typeof value.matchDistinctTerms === 'function') {
      this.matchDistinct = (pattern, positions) =>
        value.matchDistinctTerms!([...positions], POSITIONS.map((position) => pattern[position]));
      this.graphs = async function* graphs() {
        for await (const [graph] of value.matchDistinctTerms!(['graph'], POSITIONS.map(() => undefined))) yield graph!;
      };
    }
  }

  match(pattern: QuadPattern, few = false): AsyncIterable<Iterable<RDF.Quad>> | Iterable<Iterable<RDF.Quad>> {
    const { subject, predicate, object, graph } = pattern;
    // Reading an array is faster than reading one by one, and much faster than the events of a stream.
    if (!few && typeof this.#value.getQuads === 'function') {
      const quads = this.#value.getQuads(subject ?? null, predicate ?? null, object ?? null, graph ?? null);
      if (Array.isArray(quads)) return [quads];
    }
    const result = this.#value.match!(subject, predicate, object, graph);
    if (typeof (result as Iterable<RDF.Quad>)[Symbol.iterator] === 'function') return [result as Iterable<RDF.Quad>];
    return readStream(result as RDF.Stream);
  }

  count({ subject, predicate, object, graph }: QuadPattern): number | undefined {
    if (typeof this.#value.countQuads === 'function') {
      const count = this.#value.countQuads(subject ?? null, predicate ?? null, object ?? null, graph ?? null);
      return typeof count === 'number' ? count : undefined;
    }
    // A dataset gives a dataset, which knows its size. A plain source gives a stream.
    if (typeof this.#value[Symbol.iterator] === 'function') {
      const { size } = this.#value.match!(subject, predicate, object, graph) as { size?: unknown };
      return typeof size === 'number' ? size : undefined;
    }
    return undefined;
  }
}

/** The most quads that a stream may give before the reader has used those before them. */
const FULL_BATCH = 4096;

/** Reads an RDF/JS stream in batches, and passes its error on. */
export async function* readStream(stream: RDF.Stream): AsyncIterable<RDF.Quad[]> {
  // The streams of Node.js have these methods. RDF/JS doesn't ask for them.
  const { pause, resume, destroy } = stream as { pause?: () => void; resume?: () => void; destroy?: () => void };
  let batch: RDF.Quad[] = [];
  let ended = false;
  let failure: { error: unknown } | undefined;
  let wake: (() => void) | undefined;
  const signal = (): void => {
    wake?.();
    wake = undefined;
  };
  stream.on('error', (error: unknown) => {
    failure = { error };
    signal();
  });
  stream.on('end', () => {
    ended = true;
    signal();
  });
  stream.on('data', (quad: RDF.Quad) => {
    batch.push(quad);
    if (batch.length === 1) signal();
    if (batch.length === FULL_BATCH) pause?.call(stream);
  });
  try {
    for (;;) {
      if (batch.length > 0) {
        const full = batch;
        batch = [];
        yield full;
        if (full.length >= FULL_BATCH) resume?.call(stream);
      }
      if (failure) throw failure.error;
      if (ended && batch.length === 0) return;
      if (batch.length === 0) await new Promise<void>((resolve) => {
        wake = resolve;
      });
    }
  } finally {
    // The reader has enough, so the stream needn't produce the rest.
    if (!ended && !failure) destroy?.call(stream);
  }
}

/** One of the engine's own stores: a `SparqStore`, or a document that the engine has read. */
export class StoreSource implements Source {
  readonly lookupCost = 100;
  readonly #terms: TermReader;

  constructor(readonly id: string, readonly store: SparqStore, factory: TermFactory = defaultFactory) {
    this.#terms = new TermReader(factory, () => undefined);
  }

  *match(pattern: QuadPattern): Iterable<Iterable<RDF.Quad>> {
    const { query, exact } = patternQuery(pattern);
    for (const rows of selectRows(this.store, query)) {
      const quads = rows.map((row) => rowToQuad(row, pattern, this.#terms));
      yield exact ? quads : quads.filter((quad) => matches(pattern, quad));
    }
  }

  count(pattern: QuadPattern): number | undefined {
    const { query, exact } = patternQuery(pattern);
    return exact ? this.store.count(query) : undefined;
  }

  *graphs(): Iterable<RDF.Term> {
    for (const rows of selectRows(this.store, 'SELECT ?g WHERE { GRAPH ?g { } }')) for (const row of rows) yield this.#terms.read(row.g!);
  }
}

type ConflictMode = 'error' | 'preferNamed' | 'keepSource';

/** A document whose default graph is used as a named graph, for `FROM NAMED`. */
export class NamedGraphSource implements Source {
  readonly lookupCost: number;

  constructor(
    readonly id: string,
    private readonly source: Source,
    private readonly name: RDF.Term,
    private readonly factory: TermFactory,
    /** Says what happens to quads that are in a named graph already. */
    private readonly mode: (quad: RDF.Quad) => ConflictMode,
  ) {
    this.lookupCost = source.lookupCost;
  }

  async *match(pattern: QuadPattern): AsyncIterable<RDF.Quad[]> {
    // Every quad is looked at, because one in another named graph can be an error.
    for await (const quads of this.source.match({ ...pattern, graph: undefined })) {
      const result: RDF.Quad[] = [];
      for (const quad of quads) {
        const own = this.#rename(quad);
        if (fits(pattern.graph, own.graph)) result.push(own);
      }
      yield result;
    }
  }

  #rename(quad: RDF.Quad): RDF.Quad {
    if (quad.graph.termType !== 'DefaultGraph') {
      const mode = this.mode(quad);
      if (mode === 'keepSource') return quad;
      if (mode === 'error') {
        throw new Error(`Detected an existing named graph '${quad.graph.value}' while loading ${this.name.value} as a FROM NAMED source. Set 'dereferenceFromNamedConflictMode' in the context to a function that returns 'preferNamed' or 'keepSource' to allow this.`);
      }
    }
    return this.factory.quad(quad.subject, quad.predicate, quad.object, this.name as RDF.NamedNode);
  }

  count(): undefined {
    return undefined;
  }
}
