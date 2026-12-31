/**
 * Evaluates algebra over sources.
 *
 * Most of the work is the engine's. Before it runs, the parts that it can't do itself are
 * replaced by their results as inline data (`VALUES`): SERVICE clauses, and calls to functions
 * and aggregates written in JavaScript. Then the loader copies the quads that the query needs
 * into a store, and the query runs there as SPARQL text. Two cases need no copy: a single source
 * that is a store of the engine, and a single endpoint, which gets the whole query.
 */
import type * as RDF from '@rdfjs/types';
import type { SparqStore } from '@sparq-org/sparq';
import {
  expressionVariables, make, mapChildren, mapExpressionChildren, mapTerms, scopeOf, visit,
  type Algebra, type Expression, type Operation,
} from './algebra.js';
import { Bindings } from './bindings.js';
import { applyInitialBindings } from './initial-bindings.js';
import { Loader, type DatasetView } from './loader.js';
import { selectRows, type JsonRow } from './rows.js';
import { hasBlankNode } from './sources/pattern-query.js';
import { POSITIONS, type Endpoint, type QuadPattern, type Row, type Source } from './sources/source.js';
import { encodeTerms, writeQuery } from './sparql.js';
import { pinBlankNode, SKOLEM_PREFIX, termKey, TermReader, type TermFactory } from './terms.js';
import type { ExtensionAggregate, ExtensionFunction, QueryContext, ServiceExecutor } from './types.js';

export interface Environment {
  readonly context: QueryContext;
  readonly factory: TermFactory;
  readonly sources: readonly Source[];
  readonly functions: Functions;
  /** Finds the source of a SERVICE clause. */
  service(name: RDF.NamedNode): Promise<Source>;
}

/** Runs a query, and gives the solutions one batch at a time. */
export interface Solutions {
  readonly variables: readonly RDF.Variable[];
  rows(): Iterable<Row[]> | AsyncIterable<Row[]>;
  /** Counts the solutions without reading them, if that is possible. */
  count(): number | undefined;
  /** Gives the memory of the engine back. */
  release(): void;
}

/** The functions and aggregates of a query that are written in JavaScript. */
export class Functions {
  readonly #functions = new Map<string, ExtensionFunction>();
  readonly #aggregates = new Map<string, () => ExtensionAggregate>();

  private constructor(readonly context: QueryContext) {}

  static check(context: QueryContext): void {
    for (const [record, creator] of [
      ['extensionFunctions', 'extensionFunctionCreator'],
      ['extensionAggregators', 'extensionAggregatorCreator'],
      ['serviceExecutors', 'serviceExecutorCreator'],
    ] as const) {
      if (context[record] && context[creator]) {
        throw new Error(`Illegal simultaneous usage of ${creator} and ${record} in context`);
      }
    }
  }

  /** Whether an IRI names an aggregate. The parser has to know, because the syntax doesn't tell. */
  static aggregateLookup(context: QueryContext): ((name: RDF.NamedNode) => (() => ExtensionAggregate) | undefined) | undefined {
    const { extensionAggregators, extensionAggregatorCreator } = context;
    if (extensionAggregators) return (name) => extensionAggregators[name.value];
    return extensionAggregatorCreator && ((name) => extensionAggregatorCreator(name) ?? undefined);
  }

  /** Finds all functions that a query calls. Fails if one is unknown, unless an endpoint may know it. */
  static async collect(operation: Operation, context: QueryContext, lenient: boolean): Promise<Functions> {
    const result = new Functions(context);
    const names = new Map<string, Algebra.NamedExpression>();
    visit(operation, (child) => {
      // What is inside a SERVICE clause is for its endpoint to evaluate.
      if (child.type === 'service') return false;
      if (child.type === 'expression' && child.subType === 'named') names.set(child.name.value, child);
      return true;
    });
    for (const [iri, { name, aggregate }] of names) {
      if (aggregate) {
        const create = Functions.aggregateLookup(context)?.(name);
        if (create) result.#aggregates.set(iri, create);
        continue;
      }
      if (isBuiltIn(iri)) continue;
      const found = context.extensionFunctions
        ? context.extensionFunctions[iri]
        : await context.extensionFunctionCreator?.(name);
      if (found) result.#functions.set(iri, found);
      else if (!lenient) {
        throw new Error(`Creation of function evaluator failed: no configured actor was able to evaluate function ${iri}`);
      }
    }
    return result;
  }

  /** Whether the query needs any of them. */
  get any(): boolean {
    return this.#functions.size > 0 || this.#aggregates.size > 0;
  }

  function(iri: string): ExtensionFunction | undefined {
    return this.#functions.get(iri);
  }

  aggregate(iri: string): (() => ExtensionAggregate) | undefined {
    return this.#aggregates.get(iri);
  }
}

/** The casts of SPARQL are written as function calls too. */
function isBuiltIn(iri: string): boolean {
  return iri.startsWith('http://www.w3.org/2001/XMLSchema#');
}

/** How many calls of a JavaScript function run at the same time. */
const PARALLEL_CALLS = 64;
/** Up to this many solutions are sent along with a SERVICE clause to narrow its result. */
const MAX_SERVICE_INPUT = 2_000;

export class Evaluator {
  #fresh = 0;

  constructor(readonly environment: Environment, readonly view: DatasetView = {}) {}

  get #factory(): TermFactory {
    return this.environment.factory;
  }

  /** The endpoint that can answer a query on its own, if there is one. */
  endpointFor(operation: Operation): Endpoint | undefined {
    const [source, ...others] = this.environment.sources;
    if (!source?.endpoint || others.length > 0) return undefined;
    let whole = !this.view.defaultGraphs && !this.view.namedGraphs && !this.view.unionDefaultGraph;
    visit(operation, (child) => {
      if (child.type === 'service') {
        if (this.#mayHaveExecutor(child.name)) whole = false;
        return false;
      }
      if (child.type === 'expression' && child.subType === 'named') {
        const { value } = child.name;
        if (this.environment.functions.function(value) || this.environment.functions.aggregate(value)) whole = false;
      }
      return whole;
    });
    return whole && !namesBlankNodes(operation.type === 'construct' ? operation.input : operation) ? source.endpoint : undefined;
  }

  /** The JavaScript function that stands in for a service, if there is one. */
  #executor(name: RDF.NamedNode): ServiceExecutor | undefined {
    const { serviceExecutors, serviceExecutorCreator } = this.environment.context;
    return serviceExecutors ? serviceExecutors[name.value] : serviceExecutorCreator?.(name);
  }

  #mayHaveExecutor(name: RDF.Term): boolean {
    if (name.termType === 'NamedNode') return this.#executor(name) !== undefined;
    const { serviceExecutors, serviceExecutorCreator } = this.environment.context;
    return serviceExecutors !== undefined || serviceExecutorCreator !== undefined;
  }

  /**
   * How to read `SELECT DISTINCT` over a single pattern from an index of the source. That needs no
   * look at every quad.
   */
  #distinctTerms(operation: Operation): { variables: readonly RDF.Variable[]; rows: () => AsyncIterable<Row[]> } | undefined {
    const [source, ...others] = this.environment.sources;
    const matchDistinct = source?.matchDistinct?.bind(source);
    const { defaultGraphs, namedGraphs, unionDefaultGraph } = this.view;
    if (!matchDistinct || others.length > 0 || defaultGraphs || namedGraphs || unionDefaultGraph) return undefined;
    if (operation.type !== 'distinct' || operation.input.type !== 'project') return undefined;
    const { input, variables } = operation.input;
    const pattern = input.type === 'bgp' && input.patterns.length === 1 ? input.patterns[0]! : input;
    if (pattern.type !== 'pattern' || variables.length === 0) return undefined;

    const terms = POSITIONS.map((position) => pattern[position]);
    // Blank nodes, triple terms and repeated variables need a closer look at each quad.
    if (terms.some((term) => term.termType === 'BlankNode' || term.termType === 'Quad' || term.value.startsWith(SKOLEM_PREFIX))) return undefined;
    const names = terms.flatMap((term) => (term.termType === 'Variable' ? [term.value] : []));
    if (new Set(names).size < names.length) return undefined;
    const positions = variables.map((variable) => POSITIONS.find((position) => pattern[position].equals(variable)));
    if (!positions.every((position) => position !== undefined)) return undefined;
    // `GRAPH ?g` leaves the default graph out, which only shows in the results if they have ?g.
    const graphAt = positions.indexOf('graph');
    if (pattern.graph.termType === 'Variable' && graphAt < 0) return undefined;

    const slots = Object.fromEntries(POSITIONS.map((position, index) =>
      [position, terms[index]!.termType === 'Variable' ? undefined : terms[index]])) as unknown as QuadPattern;
    const reader = new TermReader(this.#factory, () => undefined);
    return {
      variables,
      async *rows() {
        let batch: Row[] = [];
        for await (const found of matchDistinct(slots, positions)) {
          if (graphAt >= 0 && found[graphAt]!.termType === 'DefaultGraph') continue;
          batch.push(new Map(found.map((term, index) => [variables[index]!.value, reader.scope(term, source!.id)])));
          if (batch.length === 1024) {
            yield batch;
            batch = [];
          }
        }
        if (batch.length > 0) yield batch;
      },
    };
  }

  async select(operation: Operation): Promise<Solutions> {
    const query = operation.type === 'project' || operation.type === 'distinct' || operation.type === 'reduced' || operation.type === 'slice'
      ? operation
      : make.project(operation, this.#variables(scopeOf(operation).possible));
    const variables = selected(query);
    const endpoint = this.endpointFor(query);
    if (endpoint) {
      return { variables, rows: () => endpoint.select(query), count: () => undefined, release() {} };
    }
    const distinct = this.#distinctTerms(query);
    if (distinct) return { ...distinct, count: () => undefined, release() {} };
    const prepared = await this.#prepare(query);
    const { store, text, reader, release } = prepared;
    const names = variables.map((variable) => variable.value);
    return {
      variables,
      *rows() {
        for (const batch of selectRows(store, text)) yield batch.map((row) => readRow(row, names, reader));
      },
      count: () => store.count(text),
      release,
    };
  }

  async ask(operation: Operation): Promise<boolean> {
    const endpoint = this.endpointFor(operation);
    if (endpoint) return endpoint.ask(operation);
    const { store, text, release } = await this.#prepare(operation);
    try {
      return store.queryBoolean(text);
    } finally {
      release();
    }
  }

  /** All solutions of a part of the query. */
  async table(operation: Operation): Promise<Row[]> {
    const solutions = await this.select(operation);
    try {
      const result: Row[] = [];
      for await (const batch of solutions.rows()) for (const row of batch) result.push(row);
      return result;
    } finally {
      solutions.release();
    }
  }

  async #prepare(operation: Operation): Promise<{ store: SparqStore; text: string; reader: TermReader; release: () => void }> {
    const resolved = pinBlankNodes(await this.resolve(operation), this.#factory);
    const pinned = new Set<string>();
    mapTerms(resolved, function collect(term): RDF.Term {
      if (term.termType === 'NamedNode' && term.value.startsWith(SKOLEM_PREFIX)) pinned.add(term.value);
      else if (term.termType === 'Quad') [term.subject, term.predicate, term.object].forEach(collect);
      return term;
    });
    const visible = pinned.size > 0 ? seeThroughPins(resolved, this.#factory) : resolved;
    const text = writeQuery(encodeTerms(visible, this.#factory), this.environment.context.baseIRI);

    const [source, ...others] = this.environment.sources;
    const { defaultGraphs, namedGraphs, unionDefaultGraph } = this.view;
    if (source?.store && others.length === 0 && pinned.size === 0 && !defaultGraphs && !namedGraphs && !unionDefaultGraph) {
      // Labels that the engine makes for BNODE() start with these letters.
      const origin = (label: string) => (label.startsWith('fnb') ? undefined : { source: source.id, label });
      return { store: source.store, text, reader: new TermReader(this.#factory, origin), release() {} };
    }

    const loader = new Loader(this.environment.sources, this.view, this.#factory, pinned);
    await loader.load(resolved);
    const store = await loader.store();
    const reader = new TermReader(this.#factory, (label) => loader.blankNodes.origin(label));
    return { store, text, reader, release: once(() => store.free()) };
  }

  #variables(names: Iterable<string>): RDF.Variable[] {
    return [...names].map((name) => this.#factory.variable(name));
  }

  #variable(): RDF.Variable {
    return this.#factory.variable(`sparq_${this.#fresh++}`);
  }

  #values(variables: RDF.Variable[], rows: Row[]): Operation {
    return make.values(variables, rows.map((row) => Object.fromEntries(row)));
  }

  // --- Parts that the engine can't evaluate ----------------------------------------------------

  #needsHelp(operation: Operation): boolean {
    let found = false;
    visit(operation, (child) => {
      found ||= child.type === 'service' || (child.type === 'expression' && this.#isCall(child))
        || (child.type === 'distinct' && this.#distinctTerms(child) !== undefined);
      return !found;
    });
    return found;
  }

  #isCall(expression: Expression): expression is Algebra.NamedExpression {
    return expression.subType === 'named'
      && (expression.aggregate === true || this.environment.functions.function(expression.name.value) !== undefined);
  }

  /**
   * Replaces everything that the engine can't evaluate by its result.
   *
   * @param before What the operation is joined with. It gives SERVICE clauses their target, and
   *   narrows their results.
   */
  async resolve(operation: Operation, before?: Operation): Promise<Operation> {
    if (!this.#needsHelp(operation)) return operation;
    switch (operation.type) {
      case 'service':
        return this.#service(operation, before);
      case 'join':
        return this.#join(operation, before);
      case 'union': {
        const input: Operation[] = [];
        for (const branch of operation.input) input.push(await this.resolve(branch, before));
        return make.union(input);
      }
      case 'distinct': {
        const distinct = this.#distinctTerms(operation);
        if (!distinct) return make.distinct(await this.resolve(operation.input));
        const rows: Row[] = [];
        for await (const batch of distinct.rows()) rows.push(...batch);
        return this.#values([...distinct.variables], rows);
      }
      case 'filter': {
        const [input, [expression]] = await this.#calls(await this.resolve(operation.input, before), [operation.expression]);
        return make.filter(input, expression!);
      }
      case 'extend': {
        const [input, [expression]] = await this.#calls(await this.resolve(operation.input, before), [operation.expression]);
        return make.extend(input, operation.variable, expression!);
      }
      case 'orderby': {
        const [input, expressions] = await this.#calls(await this.resolve(operation.input), operation.expressions);
        return { ...operation, input, expressions };
      }
      case 'leftjoin':
        return this.#leftJoin(operation, before);
      case 'group':
        return this.#group(operation);
      default: {
        const children: Operation[] = [];
        mapChildren(operation, (child) => {
          children.push(child);
          return child;
        }, (expression) => expression);
        for (const [index, child] of children.entries()) children[index] = await this.resolve(child);
        return mapChildren(operation, () => children.shift()!, (expression) => expression);
      }
    }
  }

  /** Joins the parts, and lets the solutions of the other parts narrow each SERVICE clause. */
  async #join(operation: Algebra.Join, before: Operation | undefined): Promise<Operation> {
    // Parts that need no other part come first. Then a service whose name is known can help to
    // find the name of another one.
    const rank = (input: Operation): number => {
      if (!this.#needsHelp(input)) return 0;
      let unnamed = false;
      visit(input, (child) => {
        unnamed ||= child.type === 'service' && child.name.termType === 'Variable';
        return !unnamed;
      });
      return (unnamed ? 3 : 1) + Number(input.type === 'service');
    };
    const ordered = operation.input.map((input) => ({ input, rank: rank(input) })).sort((a, b) => a.rank - b.rank);
    const parts: Operation[] = [];
    const { sources: [source, ...more] } = this.environment;
    for (const { input } of ordered) {
      // An endpoint then answers one query for the other parts, instead of one for the service
      // and more for the join.
      if (source?.endpoint && more.length === 0 && parts.length > 0 && hasService(input)) {
        const joined = make.join([...parts]);
        const variables = this.#variables(scopeOf(joined).possible);
        if (parts.some((part) => part.type !== 'values')) parts.splice(0, parts.length, this.#values(variables, await this.table(joined)));
      }
      const others = before ? [before, ...parts] : [...parts];
      parts.push(await this.resolve(input, others.length > 0 ? make.join(others) : undefined));
    }
    return make.join(parts);
  }

  async #leftJoin(operation: Algebra.LeftJoin, before: Operation | undefined): Promise<Operation> {
    const [, right] = operation.input;
    const left = await this.resolve(operation.input[0], before);
    // Not `before`: a solution that it takes from the right side would leave the left one alone.
    const resolved = await this.resolve(right, left);
    if (!operation.expression || !this.#needsHelp(operation.expression)) return make.leftJoin(left, resolved, operation.expression);
    // The condition reads both sides. So number the solutions of the left side, evaluate the
    // condition over the join, and use the numbers to put the two together again.
    const variables = this.#variables(scopeOf(left).possible);
    const number = this.#variable();
    const rows = (await this.table(left)).map((row, index) =>
      new Map(row).set(number.value, this.#factory.literal(String(index), this.#factory.namedNode('http://www.w3.org/2001/XMLSchema#integer'))));
    const numbered = this.#values([...variables, number], rows);
    const [input, [expression]] = await this.#calls(make.join([numbered, resolved]), [operation.expression]);
    return make.leftJoin(numbered, make.filter(input, expression!));
  }

  /** Evaluates calls of JavaScript functions over an operation, and puts variables in their place. */
  async #calls(input: Operation, expressions: Expression[]): Promise<[Operation, Expression[]]> {
    let operation = input;
    let current = await Promise.all(expressions.map((expression) => this.#insideExists(expression, input)));
    for (;;) {
      const innermost = new Map<string, { call: Algebra.NamedExpression; result: RDF.Variable }>();
      const find = (expression: Expression): boolean => {
        let nested = false;
        mapExpressionChildren(expression, (child) => {
          nested = find(child) || nested;
          return child;
        }, (child) => child);
        if (!this.#isCall(expression)) return nested;
        if (!nested) innermost.set(expressionKey(expression), { call: expression, result: this.#variable() });
        return true;
      };
      current.forEach(find);
      if (innermost.size === 0) return [operation, current];

      let prepared = operation;
      const jobs = [...innermost.values()].map(({ call, result }) => ({
        run: this.environment.functions.function(call.name.value)!,
        result: result.value,
        args: call.args.map((arg): RDF.Term => {
          if (arg.subType === 'term' && arg.term.termType !== 'Quad') return arg.term;
          const variable = this.#variable();
          prepared = make.extend(prepared, variable, arg);
          return variable;
        }),
      }));
      const rows = await this.table(prepared);
      const memo = new Map<string, Promise<RDF.Term | undefined>>();
      for (let start = 0; start < rows.length; start += PARALLEL_CALLS) {
        await Promise.all(rows.slice(start, start + PARALLEL_CALLS).flatMap((row) => jobs.map(async ({ run, result, args }) => {
          const values = args.map((arg) => (arg.termType === 'Variable' ? row.get(arg.value) : arg));
          // An unbound argument is an error, and an error leaves the result unbound.
          if (!values.every((value) => value !== undefined)) return;
          const key = `${result} ${values.map(termKey).join(' ')}`;
          let value = memo.get(key);
          if (!value) {
            value = (async () => run(values))().catch(() => undefined);
            memo.set(key, value);
          }
          const term = await value;
          if (term) row.set(result, term);
        })));
      }
      const names = new Set([...scopeOf(operation).possible, ...jobs.map((job) => job.result)]);
      for (const row of rows) for (const name of [...row.keys()]) if (!names.has(name)) row.delete(name);
      operation = this.#values(this.#variables(names), rows);

      const replace = (expression: Expression): Expression => {
        const done = this.#isCall(expression) ? innermost.get(expressionKey(expression)) : undefined;
        return done ? make.term(done.result) : mapExpressionChildren(expression, replace, (child) => child);
      };
      current = current.map(replace);
    }
  }

  /** Resolves the patterns of EXISTS inside an expression over the solutions of `outer`. */
  async #insideExists(expression: Expression, outer: Operation): Promise<Expression> {
    if (expression.subType === 'existence') {
      const { input } = expression;
      return { ...expression, input: this.#needsHelp(input) ? await this.resolve(await this.#withOuterValues(input, outer)) : input };
    }
    const children: Expression[] = [];
    mapExpressionChildren(expression, (child) => {
      children.push(child);
      return child;
    }, (child) => child);
    const resolved = await Promise.all(children.map((child) => this.#insideExists(child, outer)));
    return mapExpressionChildren(expression, () => resolved.shift()!, (child) => child);
  }

  /**
   * Lets the functions in a pattern of EXISTS see the variables that only have a value outside of
   * it, by joining the possible values.
   */
  async #withOuterValues(operation: Operation, outer: Operation): Promise<Operation> {
    const outside = scopeOf(outer).possible;
    const missing = (child: Operation): string[] => {
      if ((child.type !== 'filter' && child.type !== 'extend') || !this.#needsHelp(child.expression)) return [];
      const { possible } = scopeOf(child.input);
      return [...expressionVariables(child.expression)].filter((name) => !possible.has(name) && outside.has(name));
    };
    const wanted = new Set<string>();
    visit(operation, (child) => {
      // The variables of a subquery are its own.
      if (child.type === 'project') return false;
      for (const name of missing(child)) wanted.add(name);
      return true;
    });
    if (wanted.size === 0) return operation;
    const rows = await this.table(make.distinct(make.project(outer, this.#variables(wanted))));
    const join = (child: Operation): Operation => {
      if (child.type === 'project') return child;
      const copy = mapChildren(child, join, (expression) => expression) as Algebra.Filter | Algebra.Extend;
      const names = missing(child);
      if (names.length === 0) return copy;
      // Without a value, a function can't be called.
      const known = rows.filter((row) => names.every((name) => row.has(name)));
      const own = new Map(known.map((row) => [
        names.map((name) => termKey(row.get(name)!)).join(' '),
        new Map(names.map((name) => [name, row.get(name)!])),
      ]));
      return { ...copy, input: make.join([copy.input, this.#values(this.#variables(names), [...own.values()])]) };
    };
    return join(operation);
  }

  async #group(operation: Algebra.Group): Promise<Operation> {
    const own: { variable: RDF.Variable; create: () => ExtensionAggregate; distinct: boolean; args: Expression[] }[] = [];
    const engine: Algebra.BoundAggregate[] = [];
    for (const aggregate of operation.aggregates as (Algebra.BoundAggregate | Algebra.BoundNamedAggregate)[]) {
      if (aggregate.subType !== 'named') engine.push(aggregate);
      else {
        own.push({
          variable: aggregate.variable,
          create: this.environment.functions.aggregate(aggregate.name.value)!,
          distinct: aggregate.distinct,
          args: aggregate.args,
        });
      }
    }
    const inner = await this.resolve(operation.input);
    const [input, expressions] = await this.#calls(inner, [
      ...engine.map((aggregate) => aggregate.expression),
      ...own.flatMap((aggregate) => aggregate.args),
    ]);
    const group: Operation = {
      ...operation,
      input,
      aggregates: engine.map((aggregate, index) => ({ ...aggregate, expression: expressions[index]! }) as Algebra.BoundAggregate),
    };
    if (own.length === 0) return group;

    // Read the arguments of all solutions, and let each JavaScript aggregate see those of its group.
    let next = engine.length;
    let prepared = input;
    const jobs = own.map((aggregate) => ({
      ...aggregate,
      args: aggregate.args.map((): RDF.Variable => {
        const variable = this.#variable();
        prepared = make.extend(prepared, variable, expressions[next++]!);
        return variable;
      }),
    }));
    const keyOf = (row: Row): string => operation.variables.map((variable) => {
      const term = row.get(variable.value);
      return term ? termKey(term) : '';
    }).join(' ');
    const groups = new Map<string, { row: Row; states: { aggregate: ExtensionAggregate; seen: Set<string>; failed: boolean }[] }>();
    const start = (key: string, row: Row): NonNullable<ReturnType<typeof groups.get>> => {
      const entry = { row, states: jobs.map(({ create }) => ({ aggregate: create(), seen: new Set<string>(), failed: false })) };
      groups.set(key, entry);
      return entry;
    };
    // Without GROUP BY there is one group, even if there are no solutions.
    if (operation.variables.length === 0) start('', new Map());
    for (const row of await this.table(prepared)) {
      const key = keyOf(row);
      const { states } = groups.get(key) ?? start(key, row);
      for (const [index, { args, distinct }] of jobs.entries()) {
        const state = states[index]!;
        const values = args.map((arg) => row.get(arg.value));
        if (state.failed) continue;
        if (!values.every((value) => value !== undefined)) {
          // A solution without a value for a variable is skipped. Any other error spoils the group.
          const { args: [expression] } = own[index]!;
          state.failed = !(expression?.subType === 'term');
          continue;
        }
        const seen = values.map(termKey).join(' ');
        if (distinct && state.seen.has(seen)) continue;
        state.seen.add(seen);
        try {
          await state.aggregate.put(values);
        } catch {
          state.failed = true;
        }
      }
    }
    const results = new Map<string, Row>();
    for (const [key, { states }] of groups) {
      const row: Row = new Map();
      for (const [index, { aggregate, failed }] of states.entries()) {
        const term = failed ? undefined : await (async () => aggregate.result())().catch(() => undefined);
        if (term) row.set(jobs[index]!.variable.value, term);
      }
      results.set(key, row);
    }
    const rows = engine.length > 0
      ? await this.table(group)
      : [...groups.values()].map(({ row }) => new Map([...row].filter(([name]) => operation.variables.some(({ value }) => value === name))));
    for (const row of rows) for (const [name, term] of results.get(keyOf(row)) ?? []) row.set(name, term);
    return this.#values([...operation.variables, ...operation.aggregates.map((aggregate) => aggregate.variable)], rows);
  }

  // --- SERVICE ---------------------------------------------------------------------------------

  async #service(service: Algebra.Service, before: Operation | undefined): Promise<Operation> {
    const { context } = this.environment;
    const { name } = service;
    let targets = [name];
    if (name.termType === 'Variable') {
      if (!context.serviceAllowVariableTargets) {
        throw new Error('SERVICE clauses with a variable target are not allowed by default, as they let the queried data determine what is dereferenced. Enable them via the serviceAllowVariableTargets context entry.');
      }
      const known = before && scopeOf(before).possible.has(name.value)
        ? await this.table(make.distinct(make.project(before, [name])))
        : [];
      targets = known.flatMap((row) => row.get(name.value) ?? []) as RDF.NamedNode[];
      if (targets.length === 0) throw new Error(`Tried to evaluate a SERVICE clause with unbound variable ?${name.value}`);
    }
    try {
      const results = await Promise.all(targets.filter((target) => target.termType === 'NamedNode').map(async (target) => {
        const rows = await this.#serviceRows(service, target as RDF.NamedNode, before);
        if (name.termType === 'Variable') for (const row of rows) row.set(name.value, target);
        return rows;
      }));
      return this.#values(this.#variables(scopeOf(service).possible), results.flat());
    } catch (error) {
      if (!service.silent) throw error;
      context.log?.warn(`Ignored an error of SERVICE SILENT: ${(error as Error).message}`);
      // One solution without variables, which joins with everything.
      return this.#values([], [new Map()]);
    }
  }

  /**
   * Calls a service in JavaScript. In a join, that is once for each combination of values that
   * the variables of the clause have on the other side.
   */
  async #execute(executor: ServiceExecutor, service: Algebra.Service, name: RDF.Term, before: Operation | undefined): Promise<Row[]> {
    const call = async (given?: Row): Promise<Row[]> => {
      const bindings = given && toBindings(given, this.#factory);
      const operation = bindings && canBindInside(service.input)
        ? make.service(applyInitialBindings(service.input, bindings, this.#factory), service.name, service.silent === true)
        : service;
      const result: Row[] = [];
      for await (const solution of await executor.execute(operation, bindings, this.environment.context)) {
        // The solutions can leave out variables that the call was given.
        result.push(new Map([...given ?? [], ...[...solution].map(([variable, term]) => [variable.value, term] as const)]));
      }
      return result;
    };
    if (!before) return call();
    const { possible } = scopeOf(service.input);
    const shared = [...scopeOf(before).possible].filter((variable) => possible.has(variable) || variable === name.value);
    let rows = await this.table(make.distinct(make.project(before, this.#variables(shared))));
    if (name.termType === 'Variable') rows = rows.filter((row) => row.get(name.value)?.equals(service.name));
    // A variable without a value in some solution can't tell the calls apart.
    const bound = shared.filter((variable) => rows.every((row) => row.has(variable)));
    if (rows.length === 0) return [];
    if (bound.length === 0) return call();
    const inputs = [...new Map(rows.map((row) => {
      const given: Row = new Map(bound.map((variable) => [variable, row.get(variable)!]));
      return [[...given.values()].map(termKey).join(' '), given];
    })).values()];
    const result: Row[] = [];
    for (let start = 0; start < inputs.length; start += PARALLEL_CALLS) {
      result.push(...(await Promise.all(inputs.slice(start, start + PARALLEL_CALLS).map(call))).flat());
    }
    return result;
  }

  async #serviceRows(service: Algebra.Service, name: RDF.NamedNode, before: Operation | undefined): Promise<Row[]> {
    const { context } = this.environment;
    const executor = this.#executor(name);
    if (executor) return this.#execute(executor, make.service(service.input, name, service.silent === true), service.name, before);
    const source = await this.environment.service(name);
    let operation = service.input;
    const scope = scopeOf(operation);
    if (before && !source.store) {
      // Only variables that both sides always bind can narrow the service without losing solutions.
      const { certain } = scopeOf(before);
      const shared = this.#variables([...scope.certain].filter((variable) => certain.has(variable)));
      if (shared.length > 0) {
        const rows = await this.table(make.distinct(make.project(before, shared)));
        if (rows.length === 0) return [];
        const sendable = rows.every((row) => [...row.values()].every((term) => term.termType !== 'BlankNode' && term.termType !== 'Quad'));
        if (sendable && rows.length <= MAX_SERVICE_INPUT) operation = make.join([this.#values(shared, rows), operation]);
      }
    }
    const functions = await Functions.collect(operation, context, source.endpoint !== undefined);
    const inner = new Evaluator({ ...this.environment, sources: [source], functions });
    return inner.table(make.project(operation, this.#variables(scope.possible)));
  }
}

/** Whether there are blank nodes of a result in a query. It can't ask an endpoint about them. */
function namesBlankNodes(operation: Operation): boolean {
  let found = false;
  mapTerms(operation, (term) => {
    found ||= hasBlankNode(term) || (term.termType === 'NamedNode' && term.value.startsWith(SKOLEM_PREFIX));
    return term;
  });
  return found;
}

function hasService(operation: Operation): boolean {
  let found = false;
  visit(operation, ({ type }) => {
    found ||= type === 'service';
    return !found;
  });
  return found;
}

/** Whether variables of an operation can be replaced by terms: a subquery can hide a variable of the same name. */
function canBindInside(operation: Operation): boolean {
  let simple = true;
  visit(operation, ({ type }) => {
    if (type === 'project' || type === 'group' || type === 'values' || type === 'extend') simple = false;
    return simple;
  });
  return simple;
}

/** The variables that a query selects. */
function selected(operation: Operation): RDF.Variable[] {
  if (operation.type === 'project') return operation.variables;
  return 'input' in operation && !Array.isArray(operation.input) ? selected(operation.input as Operation) : [];
}

export function readRow(row: JsonRow, names: readonly string[], reader: TermReader): Row {
  const result: Row = new Map();
  for (const name of names) {
    const term = row[name];
    if (term !== undefined) result.set(name, reader.read(term));
  }
  return result;
}

export function toBindings(row: Row, factory: TermFactory): Bindings {
  return new Bindings(factory, row);
}

function expressionKey(expression: Expression): string {
  return writeQuery(make.project(make.extend(make.bgp([]), { termType: 'Variable', value: 'x' } as RDF.Variable, expression), []));
}

/** SPARQL text can't name a blank node of the data, so an IRI stands for it. */
function pinBlankNodes(operation: Operation, factory: TermFactory): Operation {
  return mapTerms(operation, function pin(term): RDF.Term {
    if (term.termType === 'BlankNode') return factory.namedNode(pinBlankNode(term));
    if (term.termType !== 'Quad') return term;
    return factory.quad(
      pin(term.subject) as RDF.Quad_Subject,
      pin(term.predicate) as RDF.Quad_Predicate,
      pin(term.object) as RDF.Quad_Object,
      term.graph as RDF.Quad_Graph,
    ) as unknown as RDF.Term;
  });
}

/** Lets isBlank() and isIRI() treat the IRIs that stand for blank nodes as what they stand for. */
function seeThroughPins(operation: Operation, factory: TermFactory): Operation {
  const prefix = make.term(factory.literal(SKOLEM_PREFIX));
  const rewrite = (child: Operation): Operation => {
    const result = mapChildren(child, rewrite, rewrite as (expression: Expression) => Expression);
    if (result.type !== 'expression' || result.subType !== 'operator') return result;
    const [argument] = result.args;
    const isPin = (): Expression => make.operator('strstarts', make.operator('str', argument!), prefix);
    switch (result.operator) {
      case 'isblank':
        return make.operator('||', result, make.operator('&&', make.operator('isiri', argument!), isPin()));
      case 'isiri':
      case 'isuri':
        return make.operator('&&', result, make.operator('!', isPin()));
      default:
        return result;
    }
  };
  return rewrite(operation);
}

function once(action: () => void): () => void {
  let done = false;
  return () => {
    if (!done) action();
    done = true;
  };
}

