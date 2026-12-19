/**
 * An immutable RDF/JS `Bindings` implementation (the Map-like solution row of
 * the RDF/JS Query specification), keyed on variable name.
 */
import type * as RDF from '@rdfjs/types';
import { termFromSparqlJson, type CursorColumns, type CursorTerm, type SparqlJsonTerm } from './sparql.js';
import { NamedNode, Variable } from './terms.js';

type Entry = [RDF.Variable, RDF.Term];

function keyName(key: RDF.Variable | string): string {
  return typeof key === 'string' ? key : key.value;
}

function resolvedTerm(terms: Record<string, CursorTerm>, name: string): RDF.Term {
  const value = terms[name]!;
  if (typeof value !== 'string') return value;
  const node = new NamedNode(value);
  terms[name] = node;
  return node;
}

/** The cursor owns these freshly parsed objects. Their own keys already
 * give us unique names in the same order as the general constructor. */
class QueryRow {
  #entries?: Entry[] | Record<string, Entry>;
  #resolved?: Record<string, CursorTerm>;
  readonly #columns?: CursorColumns;

  constructor(
    private readonly terms: Record<string, CursorTerm>,
    readonly size: number,
    resolved?: Record<string, RDF.Term>,
    columns?: CursorColumns,
  ) {
    this.#resolved = resolved;
    this.#columns = columns;
  }

  // Keep the same JSON representation as the Map used for iterable input.
  toJSON() {
    return {};
  }

  has(name: string): boolean {
    return Object.hasOwn(this.terms, name);
  }

  get(name: string): RDF.Term | undefined {
    const pairs = this.#entries;
    if (this.#columns && Array.isArray(pairs)) {
      if (this.size === 1) return this.#columns.first === name ? pairs[0]![1] : undefined;
      const position = this.#columns.order!.positions[name];
      return position === undefined ? undefined : pairs[position]![1];
    }
    if (!this.has(name)) return undefined;
    if (!pairs) return this.term(name);
    // The original name still selects the pair if its variable was edited.
    return Array.isArray(pairs) ? pairs[0]![1] : pairs[name]![1];
  }

  // A suspended values iterator holds this cache even if entries are later
  // exposed and edited. Pairing resolves any remaining IRIs into it first.
  snapshot(): Record<string, CursorTerm> {
    return this.#resolved ??= { ...this.terms };
  }

  term(name: string, cache = true): RDF.Term {
    if (this.#resolved) return resolvedTerm(this.#resolved, name);
    const value = this.terms[name]!;
    if (typeof value !== 'string') return value;
    return cache ? resolvedTerm(this.snapshot(), name) : new NamedNode(value);
  }

  toMap(cache: boolean): Map<string, RDF.Term> {
    const map = new Map<string, RDF.Term>();
    const names = this.matchedNames();
    if (names) {
      for (let i = 0; i < names.length; i++) {
        const name = names[i]!;
        map.set(name, this.term(name, cache));
      }
      return map;
    }
    for (const name in this.terms) {
      if (this.has(name)) map.set(name, this.term(name, cache));
    }
    return map;
  }

  get unpairedTerms(): Record<string, CursorTerm> | undefined {
    return this.#entries ? undefined : this.terms;
  }

  #pair(name: string): Entry {
    return [new Variable(name), this.term(name, false)];
  }

  #narrowEntries(): Entry[] {
    // A complete singleton match already supplies the only key.
    if (this.#columns) return [this.#pair(this.#columns.first)];
    for (const name in this.terms) {
      if (this.has(name)) return [this.#pair(name)];
    }
    return [];
  }

  matchedNames(): readonly string[] | undefined {
    const columns = this.#columns;
    if (!columns) return undefined;
    if (!columns.order) {
      // Integer keys enumerate before other names, even in a different wire order.
      const names = Object.keys(this.terms);
      const positions: Record<string, number> = Object.create(null);
      for (let i = 0; i < names.length; i++) positions[names[i]!] = i;
      columns.order = { names, positions };
    }
    return columns.order.names;
  }

  values(): IterableIterator<Entry> {
    // Create stable variable/term pairs only when the caller needs variable keys.
    // A private cache keeps structural equality independent of iteration history.
    if (!this.#entries) {
      if (this.size <= 1) {
        this.#entries = this.#narrowEntries();
      } else if (this.#columns) {
        this.#entries = this.matchedNames()!.map(name => this.#pair(name));
      } else {
        // Individually decoded rows need their own name index.
        const pairs: Record<string, CursorTerm | Entry> = { ...this.terms };
        for (const name in pairs) {
          if (Object.hasOwn(pairs, name)) pairs[name] = this.#pair(name);
        }
        this.#entries = pairs as Record<string, Entry>;
      }
      this.#resolved = undefined;
    }
    return (Array.isArray(this.#entries) ? this.#entries : Object.values(this.#entries)).values();
  }

  [Symbol.iterator](): Iterator<Entry> {
    return this.values();
  }
}

export function bindingsFromRow(row: Record<string, SparqlJsonTerm>): Bindings {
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

export function compactRow(terms: Record<string, CursorTerm>, size: number, columns?: CursorColumns) {
  return new QueryRow(terms, size, undefined, columns);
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
    const row = this.entriesMap;
    if (row instanceof QueryRow && row.unpairedTerms) {
      if (!row.size) return;
      const terms = row.snapshot();
      const names = row.matchedNames();
      if (names) {
        for (let i = 0; i < names.length; i++) yield resolvedTerm(terms, names[i]!);
        return;
      }
      for (const name in terms) if (Object.hasOwn(terms, name)) yield resolvedTerm(terms, name);
    } else {
      for (const [, term] of row.values()) yield term;
    }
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
    const row = this.entriesMap;
    if (row instanceof QueryRow && row.unpairedTerms) return row.toMap(true);
    const map = new Map<string, RDF.Term>();
    for (const [variable, term] of row.values()) map.set(variable.value, term);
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

const defaultToMap = Bindings.prototype.toMap;
