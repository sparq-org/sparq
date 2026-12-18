/**
 * An immutable RDF/JS `Bindings` implementation (the Map-like solution row of
 * the RDF/JS Query specification), keyed on variable name.
 */
import type * as RDF from '@rdfjs/types';
import { isMultiDigitIndex, termFromSparqlJson, type CursorTerm, type SparqlJsonTerm } from './sparql.js';
import { NamedNode, Variable } from './terms.js';

type Entry = [RDF.Variable, RDF.Term];

function keyName(key: RDF.Variable | string): string {
  return typeof key === 'string' ? key : key.value;
}

/** The cursor owns these freshly parsed objects. Their own keys already
 * give us unique names in the same order as the general constructor. */
class QueryRow {
  #entries?: Record<string, Entry>;
  #ordered?: Entry[];
  #resolved?: Record<string, CursorTerm>;
  #lastName?: string;
  #lastTerm?: RDF.Term;

  constructor(
    private readonly terms: Record<string, CursorTerm>,
    readonly size: number,
    resolved?: Record<string, RDF.Term>,
  ) {
    this.#resolved = resolved;
  }

  // Keep the same JSON representation as the Map used for iterable input.
  toJSON() {
    return {};
  }

  has(name: string): boolean {
    return Object.hasOwn(this.terms, name);
  }

  get(name: string): RDF.Term | undefined {
    // Comparing a candidate with many rows often reads the same first key.
    if (name === this.#lastName) return this.#lastTerm;
    if (!this.has(name)) return undefined;
    if (this.#entries) return this.#entries[name]![1];
    const term = this.term(name);
    this.#lastName = name;
    this.#lastTerm = term;
    return term;
  }

  // A compact row keeps its lexical identity across reads. Once the caller
  // requests entries, the pairs themselves retain the named nodes.
  term(name: string, cache = true): RDF.Term {
    const value = (this.#resolved ?? this.terms)[name]!;
    if (typeof value !== 'string') return value;
    const node = new NamedNode(value);
    if (cache) (this.#resolved ??= { ...this.terms })[name] = node;
    return node;
  }

  toMap(cache: boolean): Map<string, RDF.Term> {
    const map = new Map<string, RDF.Term>();
    for (const name in this.terms) {
      if (this.has(name)) map.set(name, this.term(name, cache));
    }
    return map;
  }

  get unpairedTerms(): Record<string, CursorTerm> | undefined {
    return this.#entries ? undefined : this.terms;
  }

  get orderedEntries(): readonly Entry[] {
    // Create stable variable/term pairs on first iteration.
    // A private cache keeps structural equality independent of iteration history.
    if (!this.#ordered) {
      const pairs: Record<string, CursorTerm | Entry> = { ...this.terms };
      for (const name in pairs) {
        if (Object.hasOwn(pairs, name)) pairs[name] = [new Variable(name), this.term(name, false)];
      }
      this.#entries = pairs as Record<string, Entry>;
      this.#ordered = Object.values(this.#entries);
      // Exposed pairs can change. From here on, get() reads the pair itself.
      this.#resolved = undefined;
      this.#lastName = undefined;
      this.#lastTerm = undefined;
    }
    return this.#ordered;
  }

  values(): IterableIterator<Entry> {
    return this.orderedEntries.values();
  }

  [Symbol.iterator](): Iterator<Entry> {
    return this.values();
  }
}

export function bindingsFromRow(row: Record<string, SparqlJsonTerm>): Bindings {
  // Check before reusing the parsed object or copying its indexed storage
  // into the lazy term and entry caches.
  for (const name in row) {
    if (isMultiDigitIndex(name) && Object.hasOwn(row, name)) {
      return new Bindings(Object.entries(row).map(([key, term]) => [new Variable(key), termFromSparqlJson(term)]));
    }
  }
  let size = 0;
  const data: Record<string, SparqlJsonTerm | RDF.Term> = row;
  let lexical: Record<string, CursorTerm> | undefined;
  for (const name in row) {
    if (!Object.hasOwn(row, name)) continue;
    const term = termFromSparqlJson(row[name]!);
    data[name] = term;
    // Keep the same structural comparison as a compact row, even when
    // the general decoder already constructed the named nodes.
    if (term.termType === 'NamedNode') lexical ??= { ...data } as Record<string, CursorTerm>;
    if (lexical) lexical[name] = term.termType === 'NamedNode' ? term.value : term;
    size++;
  }
  const terms = data as Record<string, RDF.Term>;
  return new Bindings(new QueryRow(lexical ?? terms, size, terms));
}

export type CursorRow = QueryRow | Record<string, SparqlJsonTerm>;

export function compactRow(terms: Record<string, CursorTerm>, size: number) {
  return new QueryRow(terms, size);
}

export function asBinding(row: CursorRow): Bindings {
  return row instanceof QueryRow ? new Bindings(row) : bindingsFromRow(row);
}

function bindingSolution(row: CursorRow): Map<string, RDF.Term> {
  return asBinding(row).toMap();
}

function directSolution(row: CursorRow): Map<string, RDF.Term> {
  // The map owns its terms. The discarded compact row needs no lookup
  // cache. Convert any remaining JSON rows in consumption order as usual.
  return row instanceof QueryRow ? row.toMap(false) : bindingSolution(row);
}

export function solutionProjector() {
  // Looking up the method itself could call a getter on the prototype.
  return Object.getOwnPropertyDescriptor(Bindings.prototype, 'toMap')?.value === defaultToMap
    ? directSolution
    : bindingSolution;
}

type BindingIndex = Map<string, Entry> | QueryRow;
const rawIndex = Symbol('entriesMap');

export class Bindings implements RDF.Bindings {
  readonly type = 'bindings' as const;
  readonly #index: BindingIndex;

  // Keep the enumerable entriesMap view for JSON and structural comparisons.
  // A recursive observer can wrap an accessor's result even on a frozen binding,
  // where wrapping an object-valued data property would violate Proxy invariants.
  static readonly #entriesView = {
    enumerable: true,
    configurable: true,
    get(this: Bindings) { return Bindings.#storage(this); },
  };

  constructor(entries: Iterable<Entry> = []) {
    if (entries instanceof QueryRow) {
      this.#index = entries;
    } else {
      this.#index = new Map();
      for (const [variable, term] of entries) {
        this.#index.set(variable.value, [variable, term]);
      }
    }
    // Proxies lack the target's private fields. Keep the same reference in
    // a non-enumerable property so copying a binding only sees the view.
    Object.defineProperty(this, rawIndex, { value: this.#index });
    Object.defineProperty(this, 'entriesMap', Bindings.#entriesView);
  }

  static #storage(source: Bindings): BindingIndex {
    if (#index in source) return source.#index;
    // Follow the same property lookup without passing the QueryRow or Map
    // through a recursive get trap. Both need their original receiver.
    return Object.getOwnPropertyDescriptor(source, rawIndex)?.value
      ?? Bindings.#storage(Object.getPrototypeOf(source));
  }

  has(key: RDF.Variable | string): boolean {
    return Bindings.#storage(this).has(keyName(key));
  }

  get(key: RDF.Variable | string): RDF.Term | undefined {
    const name = keyName(key);
    const row = Bindings.#storage(this);
    return row instanceof QueryRow ? row.get(name) : row.get(name)?.[1];
  }

  static #copy(source: Bindings) {
    // The iterator always takes the general constructor, with an independent writable index.
    const next = new Bindings(Bindings.#storage(source).values());
    return { next, map: next.#index as Map<string, Entry> };
  }

  set(key: RDF.Variable | string, value: RDF.Term): Bindings {
    const variable = typeof key === 'string' ? new Variable(key) : key;
    const { next, map } = Bindings.#copy(this);
    map.set(variable.value, [variable, value]);
    return next;
  }

  delete(key: RDF.Variable | string): Bindings {
    const { next, map } = Bindings.#copy(this);
    map.delete(keyName(key));
    return next;
  }

  *keys(): IterableIterator<RDF.Variable> {
    for (const [variable] of Bindings.#storage(this).values()) yield variable;
  }

  *values(): IterableIterator<RDF.Term> {
    for (const entry of Bindings.#storage(this).values()) yield entry[1];
  }

  entries(): IterableIterator<Entry> {
    return Bindings.#storage(this).values();
  }

  forEach(fn: (value: RDF.Term, key: RDF.Variable) => unknown): void {
    for (const [variable, term] of Bindings.#storage(this).values()) fn(term, variable);
  }

  get size(): number {
    return Bindings.#storage(this).size;
  }

  [Symbol.iterator](): Iterator<Entry> {
    return Bindings.#storage(this).values();
  }

  equals(other: RDF.Bindings | null | undefined): boolean {
    if (!other) return false;
    if (other.size !== this.size) return false;
    const row = Bindings.#storage(this);
    const entries = row instanceof QueryRow ? row.orderedEntries : row.values();
    for (const [variable, term] of entries) {
      const otherTerm = other.get(variable);
      if (!otherTerm || !otherTerm.equals(term)) return false;
    }
    return true;
  }

  filter(fn: (value: RDF.Term, key: RDF.Variable) => boolean): Bindings {
    const next: Entry[] = [];
    for (const [variable, term] of Bindings.#storage(this).values()) {
      if (fn(term, variable)) next.push([variable, term]);
    }
    return new Bindings(next);
  }

  map(fn: (value: RDF.Term, key: RDF.Variable) => RDF.Term): Bindings {
    const next: Entry[] = [];
    for (const [variable, term] of Bindings.#storage(this).values()) {
      next.push([variable, fn(term, variable)]);
    }
    return new Bindings(next);
  }

  /**
   * [OPUS-4.8] #1123 — an OXIGRAPH-shaped view of this solution: a plain `Map<string, Term>`
   * keyed on the variable NAME (no `?`), the exact shape Oxigraph's JS `Store.query` yields per
   * solution. This is the drop-in for Oxigraph-migration code that does `binding.get("s")` /
   * `for (const [name, term] of binding)` — a `Bindings` already answers `.get("s")` directly,
   * but its `[Symbol.iterator]` / `.keys()` yield RDF/JS `Variable`s (not bare strings) per the
   * RDF/JS Query spec, so `toMap()` is the bridge when the iteration shape must match Oxigraph's
   * `Map<string, Term>`. The conversion is O(size) and allocates one `Map` — no wasm round-trip.
   */
  toMap(): Map<string, RDF.Term> {
    const row = Bindings.#storage(this);
    if (row instanceof QueryRow && row.unpairedTerms) return row.toMap(true);
    const map = new Map<string, RDF.Term>();
    for (const [variable, term] of row.values()) map.set(variable.value, term);
    return map;
  }

  merge(other: RDF.Bindings): Bindings | undefined {
    const { next, map } = Bindings.#copy(this);
    for (const [variable, term] of other) {
      const existing = map.get(variable.value);
      if (existing && !existing[1].equals(term)) return undefined;
      map.set(variable.value, [variable, term]);
    }
    return next;
  }

  mergeWith(
    merger: (self: RDF.Term, other: RDF.Term, key: RDF.Variable) => RDF.Term,
    other: RDF.Bindings,
  ): Bindings {
    const { next, map } = Bindings.#copy(this);
    for (const [variable, term] of other) {
      const existing = map.get(variable.value);
      const merged = existing && !existing[1].equals(term) ? merger(existing[1], term, variable) : term;
      map.set(variable.value, [variable, merged]);
    }
    return next;
  }
}

const defaultToMap = Bindings.prototype.toMap;
