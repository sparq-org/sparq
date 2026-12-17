/**
 * An immutable RDF/JS `Bindings` implementation (the Map-like solution row of
 * the RDF/JS Query specification), keyed on variable name.
 */
import type * as RDF from '@rdfjs/types';
import { termFromSparqlJson, type SparqlJsonTerm } from './sparql.js';
import { Variable } from './terms.js';

type Entry = [RDF.Variable, RDF.Term];

function keyName(key: RDF.Variable | string): string {
  return typeof key === 'string' ? key : key.value;
}

/** The cursor owns these freshly parsed objects. Their own keys already
 * give us unique names in the same order as the general constructor. */
class QueryRow {
  #entries?: Record<string, Entry>;

  constructor(private readonly terms: Record<string, RDF.Term>, readonly size: number) {}

  // Keep the same JSON representation as the Map used for iterable input.
  toJSON() {
    return {};
  }

  has(name: string): boolean {
    return Object.hasOwn(this.terms, name);
  }

  get(name: string): RDF.Term | undefined {
    if (!this.has(name)) return undefined;
    return this.#entries ? this.#entries[name]![1] : this.terms[name];
  }

  get unpairedTerms(): Record<string, RDF.Term> | undefined {
    return this.#entries ? undefined : this.terms;
  }

  values(): IterableIterator<Entry> {
    // Create stable variable/term pairs only when the caller needs variable keys.
    // A private cache keeps structural equality independent of iteration history.
    if (!this.#entries) {
      const pairs: Record<string, RDF.Term | Entry> = { ...this.terms };
      for (const name in pairs) {
        if (Object.hasOwn(pairs, name)) pairs[name] = [new Variable(name), this.terms[name]!];
      }
      this.#entries = pairs as Record<string, Entry>;
    }
    return Object.values(this.#entries).values();
  }

  [Symbol.iterator](): Iterator<Entry> {
    return this.values();
  }
}

export function bindingsFromRow(row: Record<string, SparqlJsonTerm>): Bindings {
  let size = 0;
  const data: Record<string, SparqlJsonTerm | RDF.Term> = row;
  for (const name in row) {
    if (!Object.hasOwn(row, name)) continue;
    data[name] = termFromSparqlJson(row[name]!);
    size++;
  }
  return bindingsFromTerms(data as Record<string, RDF.Term>, size);
}

export function bindingsFromTerms(terms: Record<string, RDF.Term>, size: number): Bindings {
  return new Bindings(new QueryRow(terms, size));
}

export class Bindings implements RDF.Bindings {
  readonly type = 'bindings' as const;
  private readonly entriesMap: Map<string, Entry> | QueryRow;

  constructor(entries: Iterable<Entry> = []) {
    if (entries instanceof QueryRow) {
      this.entriesMap = entries;
      return;
    }
    this.entriesMap = new Map();
    for (const [variable, term] of entries) {
      this.entriesMap.set(variable.value, [variable, term]);
    }
  }

  has(key: RDF.Variable | string): boolean {
    return this.entriesMap.has(keyName(key));
  }

  get(key: RDF.Variable | string): RDF.Term | undefined {
    const name = keyName(key);
    if (this.entriesMap instanceof QueryRow) return this.entriesMap.get(name);
    return this.entriesMap.get(name)?.[1];
  }

  private copy() {
    // The iterator always takes the general constructor, with an independent writable index.
    const next = new Bindings(this.entriesMap.values());
    return { next, map: next.entriesMap as Map<string, Entry> };
  }

  set(key: RDF.Variable | string, value: RDF.Term): Bindings {
    const variable = typeof key === 'string' ? new Variable(key) : key;
    const { next, map } = this.copy();
    map.set(variable.value, [variable, value]);
    return next;
  }

  delete(key: RDF.Variable | string): Bindings {
    const { next, map } = this.copy();
    map.delete(keyName(key));
    return next;
  }

  *keys(): IterableIterator<RDF.Variable> {
    for (const [variable] of this.entriesMap.values()) yield variable;
  }

  *values(): IterableIterator<RDF.Term> {
    const terms = this.entriesMap instanceof QueryRow && this.entriesMap.unpairedTerms;
    if (terms) yield* Object.values(terms);
    else for (const [, term] of this.entriesMap.values()) yield term;
  }

  entries(): IterableIterator<Entry> {
    return this.entriesMap.values();
  }

  forEach(fn: (value: RDF.Term, key: RDF.Variable) => unknown): void {
    for (const [variable, term] of this.entriesMap.values()) fn(term, variable);
  }

  get size(): number {
    return this.entriesMap.size;
  }

  [Symbol.iterator](): Iterator<Entry> {
    return this.entriesMap.values();
  }

  equals(other: RDF.Bindings | null | undefined): boolean {
    if (!other) return false;
    if (other.size !== this.size) return false;
    for (const [variable, term] of this.entriesMap.values()) {
      const otherTerm = other.get(variable);
      if (!otherTerm || !otherTerm.equals(term)) return false;
    }
    return true;
  }

  filter(fn: (value: RDF.Term, key: RDF.Variable) => boolean): Bindings {
    const next: Entry[] = [];
    for (const [variable, term] of this.entriesMap.values()) {
      if (fn(term, variable)) next.push([variable, term]);
    }
    return new Bindings(next);
  }

  map(fn: (value: RDF.Term, key: RDF.Variable) => RDF.Term): Bindings {
    const next: Entry[] = [];
    for (const [variable, term] of this.entriesMap.values()) {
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
    const map = new Map<string, RDF.Term>();
    const terms = this.entriesMap instanceof QueryRow && this.entriesMap.unpairedTerms;
    if (terms) {
      for (const name in terms) {
        if (Object.hasOwn(terms, name)) map.set(name, terms[name]!);
      }
    } else {
      for (const [variable, term] of this.entriesMap.values()) map.set(variable.value, term);
    }
    return map;
  }

  merge(other: RDF.Bindings): Bindings | undefined {
    const { next, map } = this.copy();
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
    const { next, map } = this.copy();
    for (const [variable, term] of other) {
      const existing = map.get(variable.value);
      const merged = existing && !existing[1].equals(term) ? merger(existing[1], term, variable) : term;
      map.set(variable.value, [variable, merged]);
    }
    return next;
  }
}
