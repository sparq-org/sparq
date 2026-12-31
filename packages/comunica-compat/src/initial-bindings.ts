/**
 * Initial bindings: the query is evaluated with some variables replaced by terms. The steps are
 * the ones that SHACL describes as "pre-binding", as in Comunica.
 */
import type * as RDF from '@rdfjs/types';
import {
  expressionVariables, make, mapChildren, mapExpressionChildren, mapPattern, mapTerm, scopeOf,
  type Expression, type Operation,
} from './algebra.js';
import type { TermFactory } from './terms.js';

export function applyInitialBindings(operation: Operation, bindings: RDF.Bindings, factory: TermFactory): Operation {
  const values = new Map([...bindings].map(([variable, term]) => [variable.value, term]));
  if (values.size === 0) return operation;

  const replace = (term: RDF.Term): RDF.Term => mapTerm(term, factory, (part) =>
    (part.termType === 'Variable' ? values.get(part.value) ?? part : part));
  const refuse = (variables: RDF.Variable[], place: string): void => {
    const taken = variables.find((variable) => values.has(variable.value));
    if (taken) throw new Error(`Tried to bind variable ?${taken.value} in a ${place} operator.`);
  };
  /** Joins an operation with the initial values of some variables, so that it binds them again. */
  const withValues = (input: Operation, names: Iterable<string>): Operation => {
    const wanted = new Set(names);
    const data = [...values].filter(([name]) => wanted.has(name))
      .map(([name, term]) => make.values([factory.variable(name)], [{ [name]: term }]));
    return data.length === 0 ? input : make.join([...data, input]);
  };

  const inExpression = (expression: Expression): Expression => {
    if (expression.subType === 'term') return make.term(replace(expression.term));
    if (expression.subType === 'operator' && expression.operator === 'bound') {
      const [arg] = expression.args;
      if (arg?.subType === 'term' && values.has(arg.term.value)) {
        return make.term(factory.literal('true', factory.namedNode('http://www.w3.org/2001/XMLSchema#boolean')));
      }
      return expression;
    }
    const { variable } = expression as { variable?: RDF.Variable };
    if (variable && values.has(variable.value)) {
      const name = expression.subType === 'aggregate' ? expression.aggregator : 'custom';
      throw new Error(`Tried to bind ?${variable.value} in a ${name} aggregate.`);
    }
    return mapExpressionChildren(expression, inExpression, walk);
  };

  const walk = (current: Operation): Operation => {
    switch (current.type) {
      case 'pattern':
        return mapPattern(current, replace);
      case 'bgp':
        return make.bgp(current.patterns.map((pattern) => mapPattern(pattern, replace)));
      case 'path':
        return { ...current, subject: replace(current.subject), object: replace(current.object), graph: replace(current.graph) } as Operation;
      case 'service':
        return make.service(walk(current.input), replace(current.name), current.silent === true);
      case 'graph':
        return { ...current, input: walk(current.input), name: replace(current.name) } as Operation;
      case 'construct':
        return { ...current, input: walk(current.input), template: current.template.map((pattern) => mapPattern(pattern, replace)) } as Operation;
      case 'describe':
        return { ...current, input: walk(current.input), terms: current.terms.map(replace) } as Operation;
      case 'deleteinsert':
        return mapChildren({
          ...current,
          ...(current.delete ? { delete: current.delete.map((pattern) => mapPattern(pattern, replace)) } : {}),
          ...(current.insert ? { insert: current.insert.map((pattern) => mapPattern(pattern, replace)) } : {}),
        } as Operation, walk, inExpression);
      case 'extend':
        refuse([current.variable], 'BIND');
        break;
      case 'group':
        refuse(current.variables, 'GROUP BY');
        break;
      case 'values':
        refuse(current.variables, 'VALUES');
        return current;
      case 'filter': {
        const input = walk(current.input);
        const expression = inExpression(current.expression);
        if (current.expression.subType === 'existence') return make.filter(input, expression);
        const names = [...scopeOf(current.input).possible, ...expressionVariables(current.expression)];
        return make.filter(withValues(input, names), expression);
      }
      case 'project':
        return make.project(withValues(walk(current.input), current.variables.map((variable) => variable.value)), current.variables);
      default:
        break;
    }
    return mapChildren(current, walk, inExpression);
  };
  return walk(operation);
}
