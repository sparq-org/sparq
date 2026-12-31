/**
 * Loads the quads that a query needs from its sources into a store of the engine.
 *
 * The loader walks over the algebra. Within a join it starts at the pattern with the fewest
 * matches, and looks up or keeps only those quads of the next patterns that can still join.
 *
 * What keeps this correct is one rule for `Loader.#part`: it is told which values some
 * variables can take ("candidates"), and the loaded quads then give exactly the solutions of the
 * operation that agree with them. Candidates only pass through an operator where that rule holds
 * for the operator as a whole. For example, the right side of OPTIONAL only gets candidates that
 * come from its left side: with fewer quads there, a solution would lose its optional part and
 * then wrongly match something outside.
 */
import type * as RDF from '@rdfjs/types';
import type { SparqStore } from '@sparq-org/sparq';
import {
  mapExpressionChildren, mapTerm, patternVariables, scopeOf, termVariables, visit,
  type Expression, type Operation, type Path, type Pattern,
} from './algebra.js';
import { canBeEmpty, PathWalk, type EdgeRequest, type Values } from './path.js';
import { storeOfLines } from './rdf.js';
import { patternKey, POSITIONS, type Position, type QuadPattern, type Source } from './sources/source.js';
import { BlankNodes, BlankNodeScoped, parseSkolemIri, skolemIri, termKey, writeTerm, type TermFactory } from './terms.js';

type Candidates = ReadonlyMap<string, Values>;
type Target = 'default' | 'named';

/** Which graphs of the sources the query sees, and where. */
export interface DatasetView {
  /** The graphs that make up the default graph. Without it, that is the default graph of the sources. */
  defaultGraphs?: readonly RDF.Term[];
  /** The graphs that `GRAPH` can use. Without it, these are all named graphs. */
  namedGraphs?: readonly RDF.Term[];
  /** Whether the default graph is the union of all graphs. */
  unionDefaultGraph?: boolean;
}

interface Constraint {
  position: Position;
  values: Values;
}

interface FetchOptions {
  /** Decides about each quad. Gets the quad with blank nodes that say which source they are from. */
  keep?: (quad: RDF.Quad, keys: Record<Position, string>) => boolean;
  constraints?: Constraint[];
  /** How many different quads are enough. */
  limit?: number | undefined;
  /** The quads that count for the limit. The same one can come from several graphs or sources. */
  copied?: Set<string>;
  /** Whether `keep` has to see the quads also if they were loaded before. */
  again?: boolean;
}

/** More lookups than this are never tried: one scan is then cheaper. */
const MAX_LOOKUPS = 20_000;

export class Loader {
  readonly blankNodes: BlankNodes;
  /** What was loaded, as lines of N-Triples for the default graph and of N-Quads for the others. */
  readonly #triples: string[] = [];
  readonly #named: string[] = [];
  /** Patterns that are loaded in full already, so that their quads aren't written again. */
  readonly #complete = new Set<string>();
  /** Patterns that a source has nothing for. */
  readonly #nothing = new Set<string>();
  /** How many quads the sources have for patterns that were counted already. */
  readonly #counts = new Map<string, number | undefined | Promise<number | undefined>>();
  /** In how many places that aren't loaded yet a variable is. Values of the others can't narrow anything. */
  readonly #ahead = new Map<string, number>();
  readonly #defaultSlots: readonly (RDF.Term | undefined)[];

  /** @param pinned Skolem IRIs in the query, which have to stay IRIs for the engine. */
  constructor(
    readonly sources: readonly Source[],
    readonly view: DatasetView,
    readonly factory: TermFactory,
    pinned: ReadonlySet<string>,
  ) {
    this.blankNodes = new BlankNodes(pinned);
    this.#defaultSlots = view.unionDefaultGraph ? [undefined] : view.defaultGraphs ?? [factory.defaultGraph()];
  }

  /** The store with everything that was loaded. */
  store(): Promise<SparqStore> {
    return storeOfLines(this.#triples, this.#named);
  }

  /** Loads what a query needs. */
  async load(query: Operation): Promise<void> {
    visit(query, (operation) => {
      for (const part of operation.type === 'bgp' ? operation.patterns : [operation]) {
        for (const name of narrowed(part)) this.#ahead.set(name, (this.#ahead.get(name) ?? 0) + 1);
      }
    });
    await this.#part(query);
  }

  /**
   * Loads what an operation needs. The result has the possible values of variables that every
   * solution binds. It can leave out such variables, but never has others.
   *
   * @param limit How many solutions the caller reads at most, if any solutions will do.
   */
  async #part(operation: Operation, candidates: Candidates = new Map(), limit?: number): Promise<Candidates> {
    return only(await this.#load(operation, candidates, limit), scopeOf(operation).certain);
  }

  async #load(operation: Operation, candidates: Candidates, limit?: number): Promise<Candidates> {
    switch (operation.type) {
      case 'bgp':
        return this.#conjunction(operation.patterns, [], candidates, limit);
      case 'pattern':
      case 'path':
        return this.#conjunction([operation], [], candidates, limit);
      case 'join': {
        const patterns: (Pattern | Path)[] = [];
        const rest: Operation[] = [];
        const flatten = (inputs: Operation[]): void => {
          for (const input of inputs) {
            if (input.type === 'join') flatten(input.input);
            else if (input.type === 'bgp') patterns.push(...input.patterns);
            else if (input.type === 'pattern' || input.type === 'path') patterns.push(input);
            else rest.push(input);
          }
        };
        flatten(operation.input);
        return this.#conjunction(patterns, rest, candidates, limit);
      }
      case 'values':
        this.#leave(operation);
        return new Map(operation.variables.map(({ value: name }) => {
          const terms = operation.bindings.flatMap((row) => row[name] ?? []);
          return [name, intersect(candidates.get(name), new Map(terms.map((term) => [this.key(term), term])))];
        }));
      case 'union': {
        const branches: Candidates[] = [];
        for (const input of operation.input) branches.push(await this.#part(input, candidates, limit));
        const result = new Map<string, Values>();
        for (const name of branches[0]?.keys() ?? []) {
          if (branches.every((branch) => branch.has(name))) {
            result.set(name, new Map(branches.flatMap((branch) => [...branch.get(name)!])));
          }
        }
        return result;
      }
      case 'leftjoin': {
        const left = await this.#part(operation.input[0], candidates, limit);
        await this.#part(operation.input[1], left);
        if (operation.expression) await this.#expression(operation.expression, left);
        return left;
      }
      case 'minus': {
        const left = await this.#part(operation.input[0], candidates);
        await this.#part(operation.input[1], left);
        return left;
      }
      case 'filter': {
        const narrowed = new Map(candidates);
        const { possible } = scopeOf(operation.input);
        for (const [name, values] of this.#constants(operation.expression)) {
          if (possible.has(name)) narrowed.set(name, intersect(narrowed.get(name), values));
        }
        const inner = await this.#part(operation.input, narrowed);
        await this.#expression(operation.expression, inner);
        return inner;
      }
      case 'extend': {
        const others = new Map(candidates);
        others.delete(operation.variable.value);
        const inner = await this.#part(operation.input, others, limit);
        await this.#expression(operation.expression, inner);
        return inner;
      }
      case 'orderby': {
        const inner = await this.#part(operation.input, candidates);
        for (const expression of operation.expressions) await this.#expression(expression, inner);
        return inner;
      }
      case 'group': {
        // A group whose key is no candidate is left out as a whole, so the other groups stay complete.
        const keys = new Set(operation.variables.map((variable) => variable.value));
        const inner = await this.#part(operation.input, only(candidates, keys));
        for (const aggregate of operation.aggregates) await this.#expression(aggregate, inner);
        return inner;
      }
      case 'project': {
        // A variable that the subquery doesn't select is another one than the variable outside.
        const names = new Set(operation.variables.map((variable) => variable.value));
        return this.#part(operation.input, only(candidates, names), limit);
      }
      case 'distinct':
      case 'reduced':
        return this.#part(operation.input, candidates);
      case 'slice': {
        // Which rows a slice keeps depends on all rows, so no candidates.
        const rows = operation.length === undefined ? undefined : operation.start + operation.length;
        return this.#part(operation.input, new Map(), rows === undefined ? undefined : Math.min(rows, limit ?? rows));
      }
      case 'ask':
        return this.#part(operation.input, new Map(), 1);
      case 'graph': {
        // Only an empty group is still a `graph` operation. It asks which graphs there are.
        await this.#showGraphs(operation.name);
        return this.#part(operation.input, new Map());
      }
      default:
        return new Map();
    }
  }

  async #expression(expression: Expression, candidates: Candidates): Promise<void> {
    if (expression.subType === 'existence') {
      await this.#part(expression.input, candidates);
      return;
    }
    const inner: Expression[] = [];
    mapExpressionChildren(expression, (child) => {
      inner.push(child);
      return child;
    }, (operation) => operation);
    for (const child of inner) await this.#expression(child, candidates);
  }

  /** The variables that a filter ties to constant terms. Only comparisons that mean "the same term" count. */
  *#constants(expression: Expression): Generator<[string, Values]> {
    if (expression.subType !== 'operator') return;
    const { operator, args } = expression;
    if (operator === '&&') {
      for (const arg of args) yield* this.#constants(arg);
      return;
    }
    const terms = args.map((arg) => (arg.subType === 'term' ? arg.term : undefined));
    if (operator === 'in') {
      const [variable, ...list] = terms;
      if (variable?.termType === 'Variable' && list.every((term) => term?.termType === 'NamedNode')) {
        yield [variable.value, new Map(list.map((term) => [this.key(term!), term!]))];
      }
    } else if (operator === '=' || operator === 'sameterm') {
      const variable = terms.find((term) => term?.termType === 'Variable');
      const constant = terms.find((term) => term?.termType === 'NamedNode');
      if (variable && constant) yield [variable.value, new Map([[this.key(constant), constant]])];
    }
  }

  /** Loads a join, the pattern with the fewest expected quads first. */
  async #conjunction(
    patterns: readonly (Pattern | Path)[],
    rest: readonly Operation[],
    outer: Candidates,
    limit: number | undefined,
  ): Promise<Candidates> {
    let candidates = outer;
    const later: Operation[] = [];
    for (const operation of rest) {
      if (operation.type === 'values') candidates = merge(candidates, await this.#part(operation, candidates));
      else later.push(operation);
    }

    const single = patterns.length === 1 && rest.length === 0 && outer.size === 0 ? limit : undefined;
    const waiting = new Set(patterns);
    const counts = new Map<Pattern | Path, number>();
    if (patterns.length > 1) {
      const estimates = await this.#estimates(patterns);
      for (const [index, pattern] of patterns.entries()) counts.set(pattern, estimates[index]!);
    }
    while (waiting.size > 0) {
      const costs = [...waiting].map((pattern) => this.#cost(pattern, counts.get(pattern) ?? 0, candidates));
      const best = [...waiting][costs.indexOf(Math.min(...costs))]!;
      waiting.delete(best);
      this.#leave(best);
      const found = best.type === 'path'
        ? await this.#path(best, candidates)
        : await this.#pattern(best, candidates, single);
      candidates = merge(candidates, found);
      // Nothing can join any more, so the result is empty whatever the other patterns hold.
      if ([...found.values()].some((values) => values.size === 0)) return candidates;
    }

    // Subqueries can't be narrowed, but can narrow the others.
    const order = (operation: Operation): number => (operation.type === 'slice' ? 0 : 1);
    for (const operation of later.sort((a, b) => order(a) - order(b))) {
      candidates = merge(candidates, await this.#part(operation, candidates));
    }
    return candidates;
  }

  /** Notes that the variables of an operation are no longer needed for it. */
  #leave(operation: Operation): void {
    for (const name of narrowed(operation)) this.#ahead.set(name, this.#ahead.get(name)! - 1);
  }

  /** About how many quads each pattern matches in all sources. */
  async #estimates(patterns: readonly (Pattern | Path)[]): Promise<number[]> {
    const totals = patterns.map((pattern) => {
      if (pattern.type !== 'path') return 0;
      return [pattern.subject, pattern.object].every((term) => term.termType === 'Variable') ? 1e8 : 1e4;
    });
    const slots = patterns.flatMap((pattern, index) => (pattern.type === 'path'
      ? []
      : this.#graphSlots(pattern.graph)[0].map((graph) => ({ index, slots: quadPattern(pattern, graph) }))));
    await Promise.all(this.sources.map(async (source) => {
      const jobs = slots.flatMap((slot) => {
        const own = this.#ownPattern(slot.slots, source.id);
        return own ? [{ index: slot.index, own }] : [];
      });
      const counts = await Promise.all(jobs.map(({ own }) => this.#count(source, own)));
      const unknown = jobs.filter((_, job) => counts[job] === undefined);
      const exist = source.exist && unknown.length > 0 ? await source.exist(unknown.map(({ own }) => own)) : undefined;
      for (const [job, { index, own }] of jobs.entries()) {
        let count = counts[job];
        if (count === undefined && exist?.[unknown.indexOf(jobs[job]!)] === false) count = 0;
        if (count === 0) this.#nothing.add(`${source.id} ${patternKey(own)}`);
        // A source that can't count is taken to hold fewer quads the more terms are given.
        const given = POSITIONS.filter((position) => position !== 'graph' && own[position]).length;
        totals[index]! += count ?? 1e7 / 1000 ** given;
      }
    }));
    return totals;
  }

  #cost(pattern: Pattern | Path, count: number, candidates: Candidates): number {
    let least = count;
    let connected = candidates.size === 0;
    for (const name of patternVariables(pattern)) {
      const values = candidates.get(name);
      if (values) {
        connected = true;
        least = Math.min(least, values.size);
      }
    }
    // A pattern without a shared variable can't be narrowed yet, so it waits if others can go first.
    return connected ? least : count * 1000;
  }

  async #pattern(pattern: Pattern, candidates: Candidates, limit: number | undefined): Promise<Candidates> {
    const names = patternVariables(pattern);
    const found = new Map<string, Values>([...names].map((name) => [name, new Map()]));
    const constraints = POSITIONS.flatMap((position): Constraint[] => {
      const term = pattern[position];
      const values = term.termType === 'Variable' ? candidates.get(term.value) : undefined;
      return values ? [{ position, values }] : [];
    });
    const variables = POSITIONS.filter((position) => pattern[position].termType === 'Variable');
    const useful = variables.filter((position) => this.#ahead.get(pattern[position].value));
    // Triple terms and repeated variables need a closer look at each quad.
    const simple = variables.length === names.size && POSITIONS.every((position) => pattern[position].termType !== 'Quad');

    let any = false;
    const keep: FetchOptions['keep'] = (quad, keys) => {
      for (const { position, values } of constraints) {
        if (!values.has(keys[position])) return false;
      }
      if (simple) {
        any = true;
        for (const position of useful) found.get(pattern[position].value)!.set(keys[position], quad[position]);
        return true;
      }
      const bound = new Map<string, RDF.Term>();
      for (const position of POSITIONS) {
        if (pattern[position].termType !== 'DefaultGraph' && !bind(pattern[position], quad[position], bound)) return false;
      }
      const entries = [...bound].map(([name, term]) => [name, this.key(term), term] as const);
      if (entries.some(([name, key]) => candidates.get(name)?.has(key) === false)) return false;
      for (const [name, key, term] of entries) found.get(name)!.set(key, term);
      any = true;
      return true;
    };

    const [graphs, target] = this.#graphSlots(pattern.graph);
    const enough = simple ? limit : undefined;
    const copied = new Set<string>();
    for (const graph of graphs) {
      if (enough !== undefined && copied.size >= enough) break;
      any = await this.#fetch(quadPattern(pattern, graph), target, {
        keep, constraints, limit: enough, copied, again: [...names].some((name) => this.#ahead.get(name)),
      }) || any;
    }
    // Without a match, every variable has no value. That is worth knowing for all of them.
    return any ? new Map([...found].filter(([name]) => this.#ahead.get(name))) : found;
  }

  async #path(path: Path, candidates: Candidates): Promise<Candidates> {
    const known = (term: RDF.Term): Values | undefined =>
      (term.termType === 'Variable' ? candidates.get(term.value) : new Map([[this.key(term), term]]));
    const start = known(path.subject);
    const end = known(path.object);
    const forward = start !== undefined && (end === undefined || start.size <= end.size);
    const from = forward ? start : end;
    const reached: Values = new Map();
    const [graphs, target] = this.#graphSlots(path.graph);
    for (const graph of graphs) {
      const nodes = new Set<string>();
      const edges = async (request: EdgeRequest): Promise<RDF.Quad[]> => {
        const quads: RDF.Quad[] = [];
        const slots = { subject: undefined, predicate: request.predicate, object: undefined, graph };
        await this.#fetch(slots, target, {
          constraints: request.from ? [request.from] : [],
          keep: (quad, keys) => {
            if (request.from && !request.from.values.has(keys[request.from.position])) return false;
            nodes.add(keys.subject).add(keys.object);
            quads.push(quad);
            return true;
          },
        });
        return quads;
      };
      const walk = new PathWalk(edges, (term) => this.key(term));
      if (from === undefined) {
        await walk.all(path.predicate);
        continue;
      }
      for (const [key, term] of await walk.from(path.predicate, from, forward ? 'subject' : 'object')) reached.set(key, term);
      // Between two variables, a path of length zero only exists at the nodes of the graph. So
      // the engine has to see a quad for each of them.
      if (canBeEmpty(path.predicate) && path.subject.termType === 'Variable' && path.object.termType === 'Variable') {
        for (const position of ['subject', 'object'] as const) {
          const values = new Map([...from].filter(([key]) => !nodes.has(key)));
          if (values.size > 0) await edges({ from: { position, values } });
        }
      }
    }
    // From a given node, a path of length zero exists in every graph, whether the graph has the node or not.
    if (target === 'named' && canBeEmpty(path.predicate)
      && (path.subject.termType !== 'Variable' || path.object.termType !== 'Variable')) await this.#showGraphs(path.graph);
    const other = forward ? path.object : path.subject;
    return from !== undefined && other.termType === 'Variable'
      ? new Map([[other.value, intersect(candidates.get(other.value), reached)]])
      : new Map();
  }

  /** The graphs of the sources that a graph term stands for, and in which graph their quads go. */
  #graphSlots(graph: RDF.Term): [readonly (RDF.Term | undefined)[], Target] {
    if (graph.termType === 'DefaultGraph') return [this.#defaultSlots, 'default'];
    const named = this.view.namedGraphs;
    if (graph.termType === 'Variable') return [named ?? [undefined], 'named'];
    return [!named || named.some((other) => other.equals(graph)) ? [graph] : [], 'named'];
  }

  /**
   * Lets the engine know that there are certain named graphs, with one quad of each. That matters
   * for the parts of a query that can match in a graph without matching any of its quads.
   */
  async #showGraphs(name: RDF.Term): Promise<void> {
    const everything = { subject: undefined, predicate: undefined, object: undefined };
    const graphs = new Map<string, RDF.Term>();
    const add = (graph: RDF.Term): void => {
      if (graph.termType !== 'DefaultGraph') graphs.set(termKey(graph), graph);
    };
    for (const slot of this.#graphSlots(name)[0]) {
      if (slot) {
        add(slot);
        continue;
      }
      for (const source of this.sources) {
        if (source.graphs) for await (const graph of source.graphs()) add(mark(graph, source.id, this.factory));
        else {
          for await (const quads of source.match({ ...everything, graph: undefined })) {
            for (const quad of quads) add(mark(quad.graph, source.id, this.factory));
          }
        }
      }
    }
    for (const graph of graphs.values()) await this.#fetch({ ...everything, graph }, 'named', { limit: 1 });
  }

  /**
   * Copies the quads for a pattern from every source, by lookups or by a scan.
   *
   * @returns whether it left out a source, because everything in there was loaded before.
   */
  async #fetch(
    slots: QuadPattern,
    target: Target,
    { keep, constraints = [], limit, copied = new Set(), again = true }: FetchOptions = {},
  ): Promise<boolean> {
    let known = false;
    let smallest: Constraint | undefined;
    for (const constraint of constraints) {
      if (slots[constraint.position] === undefined && !(smallest && smallest.values.size <= constraint.values.size)) {
        smallest = constraint;
      }
    }
    for (const source of this.sources) {
      const own = this.#ownPattern(slots, source.id);
      if (!own || this.#nothing.has(`${source.id} ${patternKey(own)}`)) continue;
      const key = `${target} ${source.id} ${patternKey(slots)}`;
      const loaded = this.#complete.has(key);
      if (loaded && !again) {
        known = true;
        continue;
      }
      const write = this.blankNodes.writer(source.id);
      let dropped = false;
      // Quads with the same predicate often come one after the other, and share the term.
      let predicate: RDF.Term | undefined;
      let predicateText = '';
      /** Copies a batch, and says whether that is enough. */
      const copy = (quads: Iterable<RDF.Quad>): boolean => {
        for (const quad of quads) {
          // `GRAPH ?g` never finds the default graph.
          if (target === 'named' && quad.graph.termType === 'DefaultGraph') continue;
          if (quad.predicate !== predicate) {
            predicate = quad.predicate;
            predicateText = writeTerm(predicate, write);
          }
          const keys = {
            subject: writeTerm(quad.subject, write),
            predicate: predicateText,
            object: writeTerm(quad.object, write),
            graph: quad.graph.termType === 'DefaultGraph' ? '' : writeTerm(quad.graph, write),
          };
          if (keep && !keep(this.#withOrigin(quad, source.id), keys)) {
            dropped = true;
            continue;
          }
          const triple = `${keys.subject} ${keys.predicate} ${keys.object}`;
          const line = target === 'named' ? `${triple} ${keys.graph} .` : `${triple} .`;
          if (!loaded) (target === 'named' ? this.#named : this.#triples).push(line);
          if (limit !== undefined && copied.add(line).size >= limit) return true;
        }
        return false;
      };

      if (smallest && await this.#lookupsPay(source, own, smallest.values.size)) {
        const { position } = smallest;
        const terms = [...smallest.values.values()].flatMap((term) => {
          const ownTerm = this.#ownTerm(term, source.id);
          return ownTerm && canStand(ownTerm, position) ? [ownTerm] : [];
        });
        if (source.matchMany) {
          for await (const quads of source.matchMany(own, position, terms)) copy(quads);
        } else {
          for (const term of terms) {
            for await (const quads of source.match({ ...own, [position]: term })) copy(quads);
          }
        }
        continue;
      }
      for await (const quads of source.match(own, limit !== undefined)) if (copy(quads)) return known;
      if (!dropped) this.#complete.add(key);
    }
    return known;
  }

  #count(source: Source, pattern: QuadPattern): number | undefined | Promise<number | undefined> {
    const key = `${source.id} ${patternKey(pattern)}`;
    if (!this.#counts.has(key)) this.#counts.set(key, source.count(pattern));
    return this.#counts.get(key);
  }

  async #lookupsPay(source: Source, pattern: QuadPattern, lookups: number): Promise<boolean> {
    if (lookups > MAX_LOOKUPS || !Number.isFinite(source.lookupCost)) return false;
    const count = await this.#count(source, pattern);
    return count === undefined ? lookups <= 100 : lookups * source.lookupCost < count;
  }

  // --- Blank nodes: every source has its own labels --------------------------------------------

  /** The text of a term for the engine. It is equal for equal terms, across all sources. */
  key(term: RDF.Term): string {
    return writeTerm(term.termType === 'BlankNode' || term.termType === 'Quad' ? this.#pinned(term) : term, (label) => label);
  }

  #pinned(term: RDF.Term): RDF.Term {
    return mapTerm(term, this.factory, (part) => {
      if (part.termType !== 'BlankNode') return part;
      const origin = parseSkolemIri((part as Partial<BlankNodeScoped>).skolemized?.value ?? '');
      if (!origin) return part;
      // `writeTerm` in `key` writes this label as it is.
      return this.factory.blankNode(this.blankNodes.writer(origin.source)(origin.label));
    });
  }

  #withOrigin(quad: RDF.Quad, source: string): RDF.Quad {
    const plain = (term: RDF.Term): boolean => term.termType !== 'BlankNode' && term.termType !== 'Quad';
    if (plain(quad.subject) && plain(quad.object) && plain(quad.graph)) return quad;
    return this.factory.quad(
      mark(quad.subject, source, this.factory) as RDF.Quad_Subject,
      quad.predicate,
      mark(quad.object, source, this.factory) as RDF.Quad_Object,
      mark(quad.graph, source, this.factory) as RDF.Quad_Graph,
    );
  }

  /** A pattern with the labels of a source, or nothing if it holds a blank node of another source. */
  #ownPattern(slots: QuadPattern, source: string): QuadPattern | undefined {
    const result = { ...slots };
    for (const position of POSITIONS) {
      const slot = slots[position];
      if (slot && !(result[position] = this.#ownTerm(slot, source))) return undefined;
    }
    return result;
  }

  #ownTerm(term: RDF.Term, source: string): RDF.Term | undefined {
    let foreign = false;
    const own = mapTerm(term, this.factory, (part) => {
      const iri = part.termType === 'NamedNode' ? part.value : (part as Partial<BlankNodeScoped>).skolemized?.value;
      const origin = iri === undefined ? undefined : parseSkolemIri(iri);
      if (!origin) return part;
      if (origin.source !== source) foreign = true;
      return this.factory.blankNode(origin.label);
    });
    return foreign ? undefined : own;
  }
}

/** Notes in the blank nodes of a term which source they are from. */
function mark(term: RDF.Term, source: string, factory: TermFactory): RDF.Term {
  return mapTerm(term, factory, (part) => (part.termType === 'BlankNode'
    ? new BlankNodeScoped(part.value, factory.namedNode(skolemIri(source, part.value)))
    : part));
}

function quadPattern(pattern: Pattern, graph: RDF.Term | undefined): QuadPattern {
  // A term with a variable inside can't be looked up. `bind` compares it for each quad.
  const slot = (term: RDF.Term): RDF.Term | undefined =>
    (term.termType === 'Variable' || (term.termType === 'Quad' && termVariables(term).size > 0) ? undefined : term);
  return { subject: slot(pattern.subject), predicate: slot(pattern.predicate), object: slot(pattern.object), graph };
}

/** Matches a term of a pattern with a term of a quad, and notes the values of its variables. */
function bind(pattern: RDF.Term, term: RDF.Term, bound: Map<string, RDF.Term>): boolean {
  if (pattern.termType === 'Variable') {
    const earlier = bound.get(pattern.value);
    if (earlier) return earlier.equals(term) && sameOrigin(earlier, term);
    bound.set(pattern.value, term);
    return true;
  }
  if (pattern.termType === 'Quad') {
    return term.termType === 'Quad'
      && bind(pattern.subject, term.subject, bound)
      && bind(pattern.predicate, term.predicate, bound)
      && bind(pattern.object, term.object, bound);
  }
  // The source has compared the constants at the top level. Those in a triple term are compared by the engine.
  return true;
}

function sameOrigin(a: RDF.Term, b: RDF.Term): boolean {
  return (a as Partial<BlankNodeScoped>).skolemized?.value === (b as Partial<BlankNodeScoped>).skolemized?.value;
}

function canStand(term: RDF.Term, position: Position): boolean {
  if (position === 'object') return true;
  return term.termType === 'NamedNode' || (position !== 'predicate' && term.termType === 'BlankNode');
}

/** The variables of an operation whose candidates make a difference to it. */
function narrowed(operation: Operation): Iterable<string> {
  if (operation.type === 'pattern' || operation.type === 'path') return patternVariables(operation);
  return operation.type === 'values' ? operation.variables.map((variable) => variable.value) : [];
}

function intersect(a: Values | undefined, b: Values): Values {
  return a ? new Map([...b].filter(([key]) => a.has(key))) : b;
}

function merge(a: Candidates, b: Candidates): Candidates {
  return new Map([...a, ...b]);
}

function only(candidates: Candidates, names: ReadonlySet<string>): Candidates {
  return new Map([...candidates].filter(([name]) => names.has(name)));
}
