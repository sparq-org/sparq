/** Solutions and streams of results. */
import type * as RDF from '@rdfjs/types';
import { AsyncIterator } from 'asynciterator';
import type { TermFactory } from './terms.js';

const nameOf = (key: RDF.Variable | string): string => (typeof key === 'string' ? key : key.value);

/** An immutable solution. The variables keep the order in which they were given. */
export class Bindings implements RDF.Bindings {
  readonly type = 'bindings' as const;

  constructor(readonly factory: TermFactory, private readonly terms: ReadonlyMap<string, RDF.Term>) {}

  has(key: RDF.Variable | string): boolean {
    return this.terms.has(nameOf(key));
  }

  get(key: RDF.Variable | string): RDF.Term | undefined {
    return this.terms.get(nameOf(key));
  }

  set(key: RDF.Variable | string, value: RDF.Term): Bindings {
    return new Bindings(this.factory, new Map(this.terms).set(nameOf(key), value));
  }

  delete(key: RDF.Variable | string): Bindings {
    const terms = new Map(this.terms);
    terms.delete(nameOf(key));
    return new Bindings(this.factory, terms);
  }

  *keys(): IterableIterator<RDF.Variable> {
    for (const name of this.terms.keys()) yield this.factory.variable(name);
  }

  values(): Iterable<RDF.Term> {
    return this.terms.values();
  }

  *[Symbol.iterator](): IterableIterator<[RDF.Variable, RDF.Term]> {
    for (const [name, term] of this.terms) yield [this.factory.variable(name), term];
  }

  forEach(fn: (value: RDF.Term, key: RDF.Variable) => unknown): void {
    for (const [key, value] of this) fn(value, key);
  }

  get size(): number {
    return this.terms.size;
  }

  equals(other: RDF.Bindings | null | undefined): boolean {
    if (!other || other.size !== this.size) return false;
    for (const [name, term] of this.terms) {
      if (!term.equals(other.get(name))) return false;
    }
    return true;
  }

  filter(fn: (value: RDF.Term, key: RDF.Variable) => boolean): Bindings {
    return this.#from([...this].filter(([key, value]) => fn(value, key)));
  }

  map(fn: (value: RDF.Term, key: RDF.Variable) => RDF.Term): Bindings {
    return this.#from([...this].map(([key, value]) => [key, fn(value, key)]));
  }

  merge(other: RDF.Bindings): Bindings | undefined {
    const terms = new Map(this.terms);
    for (const [key, value] of other) {
      const own = terms.get(key.value);
      if (own && !own.equals(value)) return undefined;
      terms.set(key.value, value);
    }
    return new Bindings(this.factory, terms);
  }

  mergeWith(merger: (self: RDF.Term, other: RDF.Term, key: RDF.Variable) => RDF.Term, other: RDF.Bindings): Bindings {
    const terms = new Map(this.terms);
    for (const [key, value] of other) {
      const own = terms.get(key.value);
      terms.set(key.value, own && !own.equals(value) ? merger(own, value, key) : value);
    }
    return new Bindings(this.factory, terms);
  }

  toString(): string {
    return JSON.stringify(Object.fromEntries([...this.terms].map(([name, term]) => [name, term.value])), null, '  ');
  }

  #from(entries: [RDF.Variable, RDF.Term][]): Bindings {
    return new Bindings(this.factory, new Map(entries.map(([key, value]) => [key.value, value])));
  }
}

/** Makes solutions. The methods are those of Comunica's bindings factory. */
export class BindingsFactory implements RDF.BindingsFactory {
  constructor(readonly factory: TermFactory) {}

  bindings(entries: Iterable<[RDF.Variable, RDF.Term]> = []): Bindings {
    return new Bindings(this.factory, new Map([...entries].map(([key, value]) => [key.value, value])));
  }

  fromBindings(bindings: RDF.Bindings): Bindings {
    return this.bindings(bindings);
  }

  fromRecord(record: Record<string, RDF.Term>): Bindings {
    return new Bindings(this.factory, new Map(Object.entries(record)));
  }
}

/**
 * A result stream over batches of items. It only asks for the next batch when a reader wants more,
 * and stops the work behind it when it ends or is destroyed.
 */
export class BatchIterator<I, T = I> extends AsyncIterator<T> {
  readonly #batches: Iterator<Iterable<I>> | AsyncIterator_<Iterable<I>>;
  #batch: Iterator<I> | undefined;
  #waiting = false;

  /**
   * @param convert Makes an item of the stream, at the moment when it is read.
   * @param onClose Runs once, after the last item or when the reader gives up. It hears which one it was.
   */
  constructor(
    batches: Iterable<Iterable<I>> | AsyncIterable<Iterable<I>>,
    private readonly convert: (item: I) => T,
    private readonly onClose: (complete: boolean) => void = () => undefined,
  ) {
    super();
    this.#batches = Symbol.asyncIterator in batches ? batches[Symbol.asyncIterator]() : batches[Symbol.iterator]();
    this.readable = true;
  }

  override read(): T | null {
    if (this.done || this.#waiting) return null;
    try {
      for (;;) {
        const item = this.#batch?.next();
        if (item && !item.done) return this.convert(item.value);
        const next = this.#batches.next();
        if (next instanceof Promise) {
          this.#wait(next);
          return null;
        }
        if (!this.#take(next)) return null;
      }
    } catch (error) {
      this.destroy(error as Error);
      return null;
    }
  }

  #take(next: IteratorResult<Iterable<I>>): boolean {
    if (next.done) {
      this.close();
      return false;
    }
    this.#batch = next.value[Symbol.iterator]();
    return true;
  }

  #wait(next: Promise<IteratorResult<Iterable<I>>>): void {
    this.#waiting = true;
    this.readable = false;
    next.then((result) => {
      this.#waiting = false;
      if (!this.done && this.#take(result)) this.readable = true;
    }, (error: Error) => {
      this.#waiting = false;
      if (!this.done) this.destroy(error);
    });
  }

  protected override _end(destroy?: boolean): void {
    super._end(destroy);
    this.onClose(!destroy);
  }

  protected override _destroy(_cause: Error | undefined, callback: (error?: Error) => void): void {
    void this.#batches.return?.();
    callback();
  }
}

type AsyncIterator_<T> = globalThis.AsyncIterator<T>;
