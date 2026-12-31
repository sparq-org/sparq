/** Finds the quads that a property path needs, by walking it from known nodes. */
import type * as RDF from '@rdfjs/types';
import type { PathSymbol } from './algebra.js';

export type Values = Map<string, RDF.Term>;
type Side = 'subject' | 'object';

export interface EdgeRequest {
  predicate?: RDF.Term;
  /** The nodes at one side of the edges. Without it, all edges are wanted. */
  from?: { position: Side; values: Values };
}

/** Whether a path can have length zero, and so joins a node with itself. */
export function canBeEmpty(path: PathSymbol): boolean {
  switch (path.type) {
    case 'ZeroOrMorePath':
    case 'ZeroOrOnePath':
      return true;
    case 'OneOrMorePath':
    case 'inv':
      return canBeEmpty(path.path);
    case 'seq':
      return path.input.every(canBeEmpty);
    case 'alt':
      return path.input.some(canBeEmpty);
    default:
      return false;
  }
}

export class PathWalk {
  /**
   * @param edges Loads the edges for a request, and gives them back.
   * @param key Gives equal text for equal nodes.
   */
  constructor(
    private readonly edges: (request: EdgeRequest) => Promise<RDF.Quad[]>,
    private readonly key: (term: RDF.Term) => string,
  ) {}

  /** Loads all edges that a path can use when neither end is known. */
  async all(path: PathSymbol): Promise<void> {
    switch (path.type) {
      case 'link':
        await this.edges({ predicate: path.iri });
        return;
      case 'inv':
      case 'OneOrMorePath':
        return this.all(path.path);
      case 'seq':
      case 'alt':
        for (const part of path.input) await this.all(part);
        return;
      // A path of length zero joins every node of the graph with itself.
      case 'ZeroOrMorePath':
      case 'ZeroOrOnePath':
      case 'nps':
        await this.edges({});
    }
  }

  /** Loads the edges that a path can use from the given nodes, and gives the nodes it leads to. */
  async from(path: PathSymbol, nodes: Values, side: Side): Promise<Values> {
    if (nodes.size === 0) return nodes;
    switch (path.type) {
      case 'link':
        return this.#others(await this.edges({ predicate: path.iri, from: { position: side, values: nodes } }), side);
      case 'nps': {
        const quads = await this.edges({ from: { position: side, values: nodes } });
        const excluded = new Set(path.iris.map((iri) => iri.value));
        return this.#others(quads.filter((quad) => !excluded.has(quad.predicate.value)), side);
      }
      case 'inv':
        return this.from(path.path, nodes, side === 'subject' ? 'object' : 'subject');
      case 'seq': {
        let current = nodes;
        for (const part of side === 'subject' ? path.input : [...path.input].reverse()) {
          current = await this.from(part, current, side);
        }
        return current;
      }
      case 'alt': {
        const result: Values = new Map();
        for (const part of path.input) {
          for (const [key, term] of await this.from(part, nodes, side)) result.set(key, term);
        }
        return result;
      }
      case 'ZeroOrOnePath':
        return new Map([...nodes, ...await this.from(path.path, nodes, side)]);
      case 'ZeroOrMorePath':
        return this.#closure(path.path, nodes, side);
      case 'OneOrMorePath':
        return this.#closure(path.path, await this.from(path.path, nodes, side), side);
      default:
        throw new Error(`Unknown property path ${(path as { type: string }).type}`);
    }
  }

  async #closure(path: PathSymbol, nodes: Values, side: Side): Promise<Values> {
    const seen: Values = new Map(nodes);
    let frontier = nodes;
    while (frontier.size > 0) {
      const next: Values = new Map();
      for (const [key, term] of await this.from(path, frontier, side)) {
        if (seen.has(key)) continue;
        seen.set(key, term);
        next.set(key, term);
      }
      frontier = next;
    }
    return seen;
  }

  #others(quads: RDF.Quad[], side: Side): Values {
    const other = side === 'subject' ? 'object' : 'subject';
    return new Map(quads.map((quad) => [this.key(quad[other]), quad[other]]));
  }
}
