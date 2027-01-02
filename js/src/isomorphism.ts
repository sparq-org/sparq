/**
 * Comparing sets of quads without regard to the labels of their blank nodes: equality
 * ({@link sameUpToLabels}) and containment ({@link mapsInto}).
 *
 * Both problems are hard in the worst case, but the difficult inputs are artificial. Each search has a
 * limit, and throws when it is reached, because neither `true` nor `false` would be known to be right.
 */
import type * as RDF from '@rdfjs/types';
import { hasBlankNode, termToNT } from './sparql.js';

/**
 * A term as its N-Triples text, or as a number if it is a node: a blank node, or a triple term with a
 * blank node in it.
 */
type Cell = string | number;
type Row = readonly [subject: Cell, predicate: string, object: Cell, graph: Cell];

/** Quads as rows of cells, without duplicates. */
class Rows {
  /** The rows without a node. */
  readonly ground = new Set<string>();
  /** The rows with a node. A node that is a triple term has a row of its own, with its three terms. */
  readonly open: Row[] = [];
  /** For each node, whether it is a triple term. */
  readonly isTriple: boolean[] = [];
  readonly #nodes = new Map<string, number>();

  constructor(quads: Iterable<RDF.Quad>) {
    const seen = new Set<string>();
    for (const quad of quads) {
      const row: Row = [this.#cell(quad.subject), termToNT(quad.predicate), this.#cell(quad.object), this.#cell(quad.graph)];
      const key = rowKey(row);
      if (!isOpen(row)) this.ground.add(key);
      else if (!seen.has(key)) {
        seen.add(key);
        this.open.push(row);
      }
    }
  }

  #cell(term: RDF.Term): Cell {
    if (!hasBlankNode(term)) return termToNT(term);
    if (term.termType !== 'Quad') return this.#node(`_:${term.value}`, false);
    // No predicate looks like this one, so this row is only ever compared with rows of its kind.
    const row = [this.#cell(term.subject), `<<( ${termToNT(term.predicate)}`, this.#cell(term.object)] as const;
    const known = this.isTriple.length;
    const node = this.#node(row.join(' '), true);
    if (node === known) this.open.push([row[0], row[1], row[2], node]);
    return node;
  }

  #node(key: string, triple: boolean): number {
    let node = this.#nodes.get(key);
    if (node === undefined) {
      this.#nodes.set(key, (node = this.isTriple.length));
      this.isTriple.push(triple);
    }
    return node;
  }
}

const POSITIONS = [0, 2, 3] as const; // subject, object, graph: where a node can stand

const isOpen = (row: Row): boolean => POSITIONS.some((position) => typeof row[position] === 'number');
const rowKey = (row: Row): string => row.join(' ');

/** The rows in groups that share no node with each other. */
function components(rows: Rows): Row[][] {
  const parent = rows.isTriple.map((_, node) => node);
  const root = (node: number): number => {
    while (parent[node] !== node) node = parent[node] = parent[parent[node]!]!;
    return node;
  };
  const nodesOf = (row: Row): number[] => row.filter((cell) => typeof cell === 'number');
  for (const row of rows.open) {
    const [first, ...others] = nodesOf(row);
    for (const other of others) parent[root(other)] = root(first!);
  }
  const groups = new Map<number, Row[]>();
  for (const row of rows.open) {
    const id = root(nodesOf(row)[0]!);
    const group = groups.get(id);
    if (group) group.push(row);
    else groups.set(id, [row]);
  }
  return [...groups.values()];
}

/** Throws once a search has taken too many steps, which is after some seconds. */
class Limit {
  #left: number;

  constructor(steps: number) {
    this.#left = steps;
  }

  spend(steps: number): void {
    this.#left -= steps;
    if (this.#left < 0) throw new Error('cannot compare these datasets: too many of their blank nodes look alike');
  }
}

// --- equality ------------------------------------------------------------------------------------

/**
 * Whether two sets of quads are the same RDF dataset, that is, whether the blank nodes of one can be
 * renamed one to one so that the sets are equal.
 */
export function sameUpToLabels(left: Iterable<RDF.Quad>, right: Iterable<RDF.Quad>): boolean {
  const a = new Rows(left);
  const b = new Rows(right);
  if (a.open.length !== b.open.length || a.isTriple.length !== b.isTriple.length) return false;
  if (a.ground.size !== b.ground.size) return false;
  for (const key of a.ground) if (!b.ground.has(key)) return false;

  const limit = new Limit(50_000_000);
  const colours = refine(
    [a.open, b.open],
    [a, b].map((rows) => rows.isTriple.map((triple) => hash(triple ? 'triple term' : 'blank node'))) as Pair<number[]>,
    limit,
  );
  if (!colours) return false;

  // Equal parts can be exchanged for each other, so each one takes the first that fits.
  const parts = new Map<string, Part[]>();
  for (const rows of components(b)) {
    const part = partOf(rows, colours[1]);
    const alike = parts.get(part.signature);
    if (alike) alike.push(part);
    else parts.set(part.signature, [part]);
  }
  for (const rows of components(a)) {
    const part = partOf(rows, colours[0]);
    const alike = parts.get(part.signature) ?? [];
    const match = alike.findIndex((other) => isomorphic(part, other, limit));
    if (match < 0) return false;
    alike[match] = alike.at(-1)!;
    alike.pop();
  }
  return true;
}

type Pair<T> = [T, T];

/** Rows that belong together, with their nodes numbered from zero, and the colour of each node. */
interface Part {
  rows: Row[];
  colours: number[];
  /** The colours in order: equal for parts that can be the same. */
  signature: string;
}

function partOf(rows: Row[], colours: number[]): Part {
  const nodes = new Map<number, number>();
  const renumber = (cell: Cell): Cell => {
    if (typeof cell !== 'number') return cell;
    if (!nodes.has(cell)) nodes.set(cell, nodes.size);
    return nodes.get(cell)!;
  };
  const renumbered = rows.map(([s, p, o, g]): Row => [renumber(s), p, renumber(o), renumber(g)]);
  const own = [...nodes.keys()].map((node) => colours[node]!);
  return { rows: renumbered, colours: own, signature: sorted(own).join() };
}

const sorted = (numbers: readonly number[]): Uint32Array => Uint32Array.from(numbers).sort();

const replaced = (numbers: readonly number[], index: number, value: number): number[] =>
  numbers.map((number, i) => (i === index ? value : number));

/** Whether the nodes of `a` can be paired with those of `b`, colour by colour, so that the rows are equal. */
function isomorphic(a: Part, b: Part, limit: Limit): boolean {
  if (a.rows.length !== b.rows.length) return false;
  const rowsOfB = new Set(b.rows.map(rowKey));
  const search = (coloursA: number[], coloursB: number[]): boolean => {
    limit.spend(a.rows.length);
    const classesA = byColour(coloursA);
    const classesB = byColour(coloursB);
    // The rows can be equal although some nodes look alike: any pairing of those may do.
    const pairs: number[] = [];
    for (const [colour, nodes] of classesA) nodes.forEach((node, i) => (pairs[node] = classesB.get(colour)![i]!));
    const paired = (cell: Cell): Cell => (typeof cell === 'number' ? pairs[cell]! : cell);
    if (a.rows.every(([s, p, o, g]) => rowsOfB.has(rowKey([paired(s), p, paired(o), paired(g)])))) return true;

    const alike = [...classesA].filter(([, nodes]) => nodes.length > 1).sort((x, y) => x[1].length - y[1].length)[0];
    if (!alike) return false;
    // Pair one of them with each node it can stand for, and see what follows for the others.
    const single = hash('single');
    for (const candidate of classesB.get(alike[0])!) {
      const next = refine([a.rows, b.rows], [replaced(coloursA, alike[1][0]!, single), replaced(coloursB, candidate, single)], limit);
      if (next && search(...next)) return true;
    }
    return false;
  };
  return search(a.colours, b.colours);
}

function byColour(colours: number[]): Map<number, number[]> {
  const classes = new Map<number, number[]>();
  colours.forEach((colour, node) => {
    const nodes = classes.get(colour);
    if (nodes) nodes.push(node);
    else classes.set(colour, [node]);
  });
  return classes;
}

/**
 * Colours the nodes of both sides by the rows they stand in and the colours of their neighbours, until
 * no more nodes can be told apart. `undefined` if the sides do not get the same colours, so that they
 * cannot be the same. Two nodes with different surroundings can get one colour by chance: that
 * only makes the search longer.
 */
function refine(sides: Pair<readonly Row[]>, colours: Pair<number[]>, limit: Limit): Pair<number[]> | undefined {
  // The part of a row that does not change, once for each round.
  const fixed = sides.map((rows) =>
    rows.map(([s, p, o, g]) => [s, p, o, g].map((cell) => (typeof cell === 'number' ? 0 : hash(cell)))),
  );
  let distinct = 0;
  for (;;) {
    const [left, right] = colours.map(sorted) as Pair<Uint32Array>;
    if (left.some((colour, i) => colour !== right[i])) return undefined;
    const count = left.filter((colour, i) => colour !== left[i - 1]).length;
    if (count === distinct || count === left.length) return colours;
    distinct = count;
    colours = sides.map((rows, side) => {
      limit.spend(rows.length);
      const old = colours[side]!;
      const sums = old.map(() => 0);
      rows.forEach((row, r) => {
        const constant = fixed[side]![r]!;
        let whole = constant[1]!;
        for (const position of POSITIONS) {
          const cell = row[position];
          whole = mix(whole, typeof cell === 'number' ? old[cell]! : constant[position]!);
        }
        for (const position of POSITIONS) {
          const cell = row[position];
          // A sum does not depend on the order of the rows.
          if (typeof cell === 'number') sums[cell] = (sums[cell]! + mix(whole, position)) >>> 0;
        }
      });
      return sums.map((sum, node) => mix(old[node]!, sum));
    }) as Pair<number[]>;
  }
}

/** A number for a text, equal for equal texts (FNV-1a). */
function hash(text: string): number {
  let value = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) value = Math.imul(value ^ text.charCodeAt(i), 0x01000193);
  return mix(value, text.length);
}

function mix(a: number, b: number): number {
  let value = Math.imul(a ^ Math.imul(b ^ (b >>> 16), 0x85ebca6b), 0xc2b2ae35);
  value = Math.imul(value ^ (value >>> 15), 0x27d4eb2f);
  return (value ^ (value >>> 13)) >>> 0;
}

// --- containment ---------------------------------------------------------------------------------

/**
 * Whether each blank node of `pattern` can stand for a blank node of `data` so that all quads of
 * `pattern` are in `data`. Two of them can stand for the same one.
 */
export function mapsInto(pattern: Iterable<RDF.Quad>, data: Iterable<RDF.Quad>): boolean {
  const wanted = new Rows(pattern);
  const given = new Rows(data);
  for (const key of wanted.ground) if (!given.ground.has(key)) return false;
  const index = new Index(given);
  // Groups of rows without a common node do not influence each other.
  const limit = new Limit(5_000_000);
  return components(wanted).every((rows) => new Search(rows, wanted.isTriple, index, limit).run());
}

/** What a row has to have in common with its counterpart: its predicate, and where which kind of node stands. */
function shapeOf(row: Row, isTriple: readonly boolean[]): string {
  const kind = (cell: Cell): string => (typeof cell === 'string' ? '-' : isTriple[cell] ? 't' : 'b');
  return `${POSITIONS.map((position) => kind(row[position])).join('')} ${row[1]}`;
}

/** Finds the rows of one shape that have some given cells. */
class Index {
  readonly #lists = new Map<string, Row[]>();
  readonly #keys: Set<string>;

  constructor(readonly rows: Rows) {
    for (const row of rows.open) {
      const shape = shapeOf(row, rows.isTriple);
      for (const key of [shape, ...POSITIONS.map((position) => `${shape} ${position} ${row[position]}`)]) {
        const list = this.#lists.get(key);
        if (list) list.push(row);
        else this.#lists.set(key, [row]);
      }
    }
    this.#keys = new Set(rows.open.map(rowKey));
  }

  /** The shortest list that has all rows with these cells; `undefined` stands for any cell. */
  candidates(shape: string, [s, p, o, g]: readonly [Cell | undefined, string, Cell | undefined, Cell | undefined]): readonly Row[] {
    if (s !== undefined && o !== undefined && g !== undefined) {
      return this.#keys.has(`${s} ${p} ${o} ${g}`) ? [[s, p, o, g]] : [];
    }
    let shortest = this.#lists.get(shape) ?? [];
    for (const [position, cell] of [[0, s], [2, o], [3, g]] as const) {
      const list = cell === undefined ? shortest : (this.#lists.get(`${shape} ${position} ${cell}`) ?? []);
      if (list.length < shortest.length) shortest = list;
    }
    return shortest;
  }
}

/** A search for the counterparts of the nodes in one group of rows. */
class Search {
  readonly #counterpart = new Map<number, number>();
  /** For each node, the rows it stands in. */
  readonly #around = new Map<number, number[]>();
  readonly #done: boolean[] = [];
  readonly #shapes: string[];
  readonly #limit: Limit;

  constructor(
    readonly rows: Row[],
    readonly isTriple: readonly boolean[],
    readonly index: Index,
    limit: Limit,
  ) {
    this.#limit = limit;
    this.#shapes = rows.map((row) => shapeOf(row, isTriple));
    rows.forEach((row, r) => {
      for (const position of POSITIONS) {
        const cell = row[position];
        if (typeof cell !== 'number') continue;
        const around = this.#around.get(cell);
        if (around) around.push(r);
        else this.#around.set(cell, [r]);
      }
    });
  }

  /** Works through the rows, always the one with the fewest candidates next, and goes back when one has none. */
  run(): boolean {
    interface Choice {
      row: number;
      candidates: readonly Row[];
      next: number;
      bound: number[];
    }
    const choices: Choice[] = [];
    let last: number[] | undefined;
    for (;;) {
      const row = this.#next(last);
      if (row === undefined) return true;
      this.#done[row] = true;
      choices.push({ row, candidates: this.#candidates(row), next: 0, bound: [] });
      for (;;) {
        const choice = choices.at(-1);
        if (!choice) return false;
        for (const node of choice.bound) this.#counterpart.delete(node);
        const bound = this.#take(choice);
        if (bound) {
          last = choice.bound = bound;
          break;
        }
        this.#done[choice.row] = false;
        choices.pop();
      }
    }
  }

  /** The first of the remaining candidates that fits what is known, and the nodes that it settles. */
  #take(choice: { row: number; candidates: readonly Row[]; next: number }): number[] | undefined {
    const row = this.rows[choice.row]!;
    while (choice.next < choice.candidates.length) {
      this.#limit.spend(1);
      const candidate = choice.candidates[choice.next++]!;
      const bound: number[] = [];
      if (POSITIONS.every((position) => this.#fits(row[position], candidate[position], bound))) return bound;
      for (const node of bound) this.#counterpart.delete(node);
    }
    return undefined;
  }

  #fits(cell: Cell, given: Cell, bound: number[]): boolean {
    if (typeof cell !== 'number') return cell === given;
    const known = this.#counterpart.get(cell);
    if (known !== undefined) return known === given;
    if (typeof given !== 'number' || this.isTriple[cell] !== this.index.rows.isTriple[given]) return false;
    this.#counterpart.set(cell, given);
    bound.push(cell);
    return true;
  }

  #candidates(row: number): readonly Row[] {
    return this.index.candidates(this.#shapes[row]!, this.#known(row));
  }

  #known(row: number): [Cell | undefined, string, Cell | undefined, Cell | undefined] {
    const cell = (value: Cell): Cell | undefined => (typeof value === 'number' ? this.#counterpart.get(value) : value);
    const [s, p, o, g] = this.rows[row]!;
    return [cell(s), p, cell(o), cell(g)];
  }

  /** The open row with the fewest candidates; one with at most one, next to `last`, is taken at once. */
  #next(last: readonly number[] | undefined): number | undefined {
    let best: number | undefined;
    let fewest = Infinity;
    const consider = (row: number): boolean => {
      if (this.#done[row]) return false;
      this.#limit.spend(1);
      const count = this.#candidates(row).length;
      if (count < fewest) {
        best = row;
        fewest = count;
      }
      return count <= 1;
    };
    for (const node of last ?? []) for (const row of this.#around.get(node)!) consider(row);
    if (fewest <= 1) return best;
    for (let row = 0; row < this.rows.length; row++) if (consider(row)) break;
    return best;
  }
}
