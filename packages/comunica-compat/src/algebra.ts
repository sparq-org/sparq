/**
 * Helpers over the SPARQL algebra of Traqula, which is also the algebra that Comunica takes and
 * gives. Everything here is synchronous and free of side effects: operations are copied, never
 * changed in place, because callers can pass their own algebra objects.
 */
import type * as RDF from '@rdfjs/types';
import type { Algebra as A } from '@traqula/algebra-transformations-1-2';
import type { TermFactory } from './terms.js';

export type Operation = A.Operation;
export type Expression = A.Expression;
export type Pattern = A.Pattern;
export type Path = A.Path;
export type PathSymbol = A.PropertyPathSymbol;
export type Update = A.Update;
export type { A as Algebra };

/** The names of the variables in a term, including those inside a triple term. */
export function termVariables(term: RDF.Term, into: Set<string> = new Set()): Set<string> {
  if (term.termType === 'Variable') into.add(term.value);
  else if (term.termType === 'Quad') {
    termVariables(term.subject, into);
    termVariables(term.predicate, into);
    termVariables(term.object, into);
    termVariables(term.graph, into);
  }
  return into;
}

/** Applies a function to a term and, for a triple term, to each of its parts instead. */
export function mapTerm(term: RDF.Term, factory: RDF.DataFactory, fn: (term: RDF.Term) => RDF.Term): RDF.Term {
  if (term.termType !== 'Quad') return fn(term);
  const subject = mapTerm(term.subject, factory, fn);
  const predicate = mapTerm(term.predicate, factory, fn);
  const object = mapTerm(term.object, factory, fn);
  const graph = mapTerm(term.graph, factory, fn);
  if (subject === term.subject && predicate === term.predicate && object === term.object && graph === term.graph) {
    return term;
  }
  return factory.quad(
    subject as RDF.Quad_Subject,
    predicate as RDF.Quad_Predicate,
    object as RDF.Quad_Object,
    graph as RDF.Quad_Graph,
  ) as unknown as RDF.Term;
}

export function pattern(subject: RDF.Term, predicate: RDF.Term, object: RDF.Term, graph: RDF.Term): Pattern {
  return { type: 'pattern', termType: 'Quad', value: '', subject, predicate, object, graph } as unknown as Pattern;
}

const op = <T extends Operation>(value: unknown): T => value as T;

export const make = {
  term: (term: RDF.Term) => op<A.TermExpression>({ type: 'expression', subType: 'term', term }),
  operator: (operator: string, ...args: Expression[]) =>
    op<A.OperatorExpression>({ type: 'expression', subType: 'operator', operator, args }),
  bgp: (patterns: Pattern[]) => op<A.Bgp>({ type: 'bgp', patterns }),
  join: (input: Operation[]) => op<A.Join>({ type: 'join', input }),
  leftJoin: (left: Operation, right: Operation, expression?: Expression) =>
    op<A.LeftJoin>(expression ? { type: 'leftjoin', input: [left, right], expression } : { type: 'leftjoin', input: [left, right] }),
  filter: (input: Operation, expression: Expression) => op<A.Filter>({ type: 'filter', input, expression }),
  extend: (input: Operation, variable: RDF.Variable, expression: Expression) =>
    op<A.Extend>({ type: 'extend', input, variable, expression }),
  project: (input: Operation, variables: RDF.Variable[]) => op<A.Project>({ type: 'project', input, variables }),
  distinct: (input: Operation) => op<A.Distinct>({ type: 'distinct', input }),
  ask: (input: Operation) => op<A.Ask>({ type: 'ask', input }),
  values: (variables: RDF.Variable[], bindings: Record<string, RDF.Term>[]) =>
    op<A.Values>({ type: 'values', variables, bindings }),
  union: (input: Operation[]) => op<A.Union>({ type: 'union', input }),
  slice: (input: Operation, start: number, length?: number) =>
    op<A.Slice>(length === undefined ? { type: 'slice', input, start } : { type: 'slice', input, start, length }),
  graph: (input: Operation, name: RDF.Term) => op<A.Graph>({ type: 'graph', input, name }),
  service: (input: Operation, name: RDF.Term, silent: boolean) => op<A.Service>({ type: 'service', input, name, silent }),
};

/**
 * Copies an operation with other direct children. `onOperation` gets each child operation, and
 * `onExpression` each expression that belongs to the operation itself.
 */
export function mapChildren(
  operation: Operation,
  onOperation: (child: Operation) => Operation,
  onExpression: (expression: Expression) => Expression,
): Operation {
  switch (operation.type) {
    case 'join':
    case 'union':
    case 'minus':
      return op({ ...operation, input: (operation.input as Operation[]).map(onOperation) });
    case 'leftjoin': {
      const input = operation.input.map(onOperation);
      return op(operation.expression
        ? { ...operation, input, expression: onExpression(operation.expression) }
        : { ...operation, input });
    }
    case 'filter':
    case 'extend':
      return op({ ...operation, input: onOperation(operation.input), expression: onExpression(operation.expression) });
    case 'orderby':
      return op({ ...operation, input: onOperation(operation.input), expressions: operation.expressions.map(onExpression) });
    case 'group':
      return op({ ...operation, input: onOperation(operation.input), aggregates: operation.aggregates.map(onExpression) });
    case 'ask':
    case 'construct':
    case 'describe':
    case 'distinct':
    case 'from':
    case 'graph':
    case 'project':
    case 'reduced':
    case 'service':
    case 'slice':
      return op({ ...operation, input: onOperation(operation.input) });
    case 'expression':
      return mapExpressionChildren(operation, onExpression, onOperation);
    case 'compositeupdate':
      return op({ ...operation, updates: operation.updates.map(onOperation) });
    case 'deleteinsert':
      return operation.where ? op({ ...operation, where: onOperation(operation.where) }) : operation;
    default:
      return operation;
  }
}

/** Copies an expression with other direct arguments, and other operations inside EXISTS. */
export function mapExpressionChildren(
  expression: Expression,
  onExpression: (expression: Expression) => Expression,
  onOperation: (operation: Operation) => Operation,
): Expression {
  switch (expression.subType) {
    case 'operator':
    case 'named':
      return expression.args.length === 0
        ? expression
        : op<Expression>({ ...expression, args: expression.args.map(onExpression) });
    case 'aggregate':
      return op<Expression>({ ...expression, expression: onExpression(expression.expression) });
    case 'existence':
      return op<Expression>({ ...expression, input: onOperation(expression.input) });
    default:
      return expression;
  }
}

/** Calls back for an operation and everything below it, also inside EXISTS. `false` stops the descent. */
export function visit(operation: Operation, callback: (operation: Operation) => boolean | void): void {
  if (callback(operation) === false) return;
  const descend = <T extends Operation>(child: T): T => {
    visit(child, callback);
    return child;
  };
  mapChildren(operation, descend, descend);
}

/**
 * Rewrites the operations that Comunica has beside those of SPARQL. The only one is `nodes`: all
 * subjects and objects of a graph.
 */
export function expandNodes(operation: Operation, factory: TermFactory): Operation {
  const other = operation as unknown as { type: string; graph: RDF.Term; variable: RDF.Variable };
  if (other.type !== 'nodes') return mapChildren(operation, (child) => expandNodes(child, factory), (child) => child);
  const [first, second] = ['sparq_node_a', 'sparq_node_b'].map((name) => factory.variable(name)) as [RDF.Variable, RDF.Variable];
  const { graph, variable } = other;
  return make.distinct(make.project(make.union([
    make.bgp([pattern(variable, first, second, graph)]),
    make.bgp([pattern(first, second, variable, graph)]),
  ]), graph.termType === 'Variable' ? [graph, variable] : [variable]));
}

/** Copies an operation with every RDF term in it replaced. */
export function mapTerms(operation: Operation, fn: (term: RDF.Term) => RDF.Term): Operation {
  const recurse = (child: Operation): Operation => mapTerms(child, fn);
  switch (operation.type) {
    case 'bgp':
      return op({ ...operation, patterns: operation.patterns.map((p) => mapPattern(p, fn)) });
    case 'pattern':
      return mapPattern(operation, fn);
    case 'path':
      return op({ ...operation, subject: fn(operation.subject), object: fn(operation.object), graph: fn(operation.graph) });
    case 'construct':
      return op({ ...operation, input: recurse(operation.input), template: operation.template.map((p) => mapPattern(p, fn)) });
    case 'values':
      return op({
        ...operation,
        bindings: operation.bindings.map((row) =>
          Object.fromEntries(Object.entries(row).map(([name, term]) => [name, fn(term)]))),
      });
    case 'deleteinsert':
      return op({
        ...operation,
        ...(operation.delete ? { delete: operation.delete.map((p) => mapPattern(p, fn)) } : {}),
        ...(operation.insert ? { insert: operation.insert.map((p) => mapPattern(p, fn)) } : {}),
        ...(operation.where ? { where: recurse(operation.where) } : {}),
      });
    case 'expression':
      if (operation.subType === 'term') return make.term(fn(operation.term));
      return mapExpressionChildren(operation, recurse as (e: Expression) => Expression, recurse);
    default:
      return mapChildren(operation, recurse, recurse as (e: Expression) => Expression);
  }
}

export function mapPattern(p: Pattern, fn: (term: RDF.Term) => RDF.Term): Pattern {
  return pattern(fn(p.subject), fn(p.predicate), fn(p.object), fn(p.graph));
}

/** Which variables a solution of an operation can bind, and which of them it always binds. */
export interface Scope {
  possible: Set<string>;
  certain: Set<string>;
}

const union = (a: Set<string>, b: Set<string>): Set<string> => new Set([...a, ...b]);
const intersect = (a: Set<string>, b: Set<string>): Set<string> => new Set([...a].filter((name) => b.has(name)));

export function scopeOf(operation: Operation): Scope {
  const both = (names: Set<string>): Scope => ({ possible: names, certain: new Set(names) });
  switch (operation.type) {
    case 'bgp': {
      const names = new Set<string>();
      for (const p of operation.patterns) patternVariables(p, names);
      return both(names);
    }
    case 'pattern':
    case 'path':
      return both(patternVariables(operation));
    case 'values':
      return {
        possible: new Set(operation.variables.map((v) => v.value)),
        certain: new Set(operation.variables.map((v) => v.value).filter((name) =>
          operation.bindings.every((row) => row[name] !== undefined))),
      };
    case 'join':
      return operation.input.map(scopeOf).reduce(
        (a, b) => ({ possible: union(a.possible, b.possible), certain: union(a.certain, b.certain) }),
        both(new Set()),
      );
    case 'union': {
      const [first, ...rest] = operation.input.map(scopeOf);
      return rest.reduce(
        (a, b) => ({ possible: union(a.possible, b.possible), certain: intersect(a.certain, b.certain) }),
        first ?? both(new Set()),
      );
    }
    case 'leftjoin': {
      const left = scopeOf(operation.input[0]);
      return { possible: union(left.possible, scopeOf(operation.input[1]).possible), certain: left.certain };
    }
    case 'minus':
      return scopeOf(operation.input[0]);
    case 'extend': {
      const inner = scopeOf(operation.input);
      const constant = operation.expression.subType === 'term' && operation.expression.term.termType !== 'Variable';
      return {
        possible: union(inner.possible, new Set([operation.variable.value])),
        certain: constant ? union(inner.certain, new Set([operation.variable.value])) : inner.certain,
      };
    }
    case 'group': {
      const inner = scopeOf(operation.input);
      const keys = new Set(operation.variables.map((v) => v.value));
      return {
        possible: union(new Set(operation.aggregates.map((a) => a.variable.value)), keys),
        certain: union(
          intersect(inner.certain, keys),
          new Set(operation.aggregates
            .filter((a) => a.subType === 'aggregate' && a.aggregator === 'count')
            .map((a) => a.variable.value)),
        ),
      };
    }
    case 'project': {
      const inner = scopeOf(operation.input);
      const names = new Set(operation.variables.map((v) => v.value));
      return { possible: names, certain: intersect(inner.certain, names) };
    }
    case 'service': {
      const inner = scopeOf(operation.input);
      const name = termVariables(operation.name);
      return {
        possible: union(inner.possible, name),
        certain: operation.silent ? new Set() : union(inner.certain, name),
      };
    }
    case 'graph': {
      const inner = scopeOf(operation.input);
      const name = termVariables(operation.name);
      return { possible: union(inner.possible, name), certain: union(inner.certain, name) };
    }
    case 'filter':
    case 'orderby':
    case 'distinct':
    case 'reduced':
    case 'slice':
    case 'from':
    case 'ask':
    case 'construct':
    case 'describe':
      return scopeOf(operation.input);
    default:
      return both(new Set());
  }
}

export function patternVariables(p: Pattern | Path, into: Set<string> = new Set()): Set<string> {
  termVariables(p.subject, into);
  if (p.type === 'pattern') termVariables(p.predicate, into);
  termVariables(p.object, into);
  termVariables(p.graph, into);
  return into;
}

/** The variables that an expression reads, without those that only occur inside EXISTS. */
export function expressionVariables(expression: Expression, into: Set<string> = new Set()): Set<string> {
  if (expression.subType === 'term') termVariables(expression.term, into);
  else if (expression.subType !== 'existence') {
    mapExpressionChildren(expression, (child) => {
      expressionVariables(child, into);
      return child;
    }, (child) => child);
  }
  return into;
}

/** The kind of result that an operation gives. */
export function resultTypeOf(operation: Operation): 'bindings' | 'quads' | 'boolean' | 'void' {
  switch (operation.type) {
    case 'from':
    case 'slice':
      return resultTypeOf(operation.input);
    case 'construct':
    case 'describe':
      return 'quads';
    case 'ask':
      return 'boolean';
    case 'compositeupdate':
    case 'deleteinsert':
    case 'load':
    case 'clear':
    case 'create':
    case 'drop':
    case 'add':
    case 'move':
    case 'copy':
      return 'void';
    default:
      return 'bindings';
  }
}
