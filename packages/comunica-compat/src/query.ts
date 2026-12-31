/** The parts of a query around its pattern: the dataset, the form, and the quads that it builds. */
import type * as RDF from '@rdfjs/types';
import { make, mapTerm, pattern as makePattern, patternVariables, scopeOf, termVariables, type Operation, type Pattern } from './algebra.js';
import type { Evaluator } from './evaluate.js';
import type { DatasetView } from './loader.js';
import type { Row } from './sources/source.js';
import { termKey, type TermFactory } from './terms.js';

/**
 * Takes `FROM` off a query. A LIMIT of a query that gives quads counts solutions, so it moves to
 * the pattern inside.
 */
export function splitQuery(query: Operation): { operation: Operation; view: DatasetView } {
  if (query.type === 'from') {
    return { operation: splitQuery(query.input).operation, view: { defaultGraphs: query.default, namedGraphs: query.named } };
  }
  if (query.type === 'slice') {
    const { input } = query;
    if (input.type === 'construct' || input.type === 'describe') {
      return { operation: { ...input, input: make.slice(input.input, query.start, query.length) } as Operation, view: {} };
    }
  }
  return { operation: query, view: {} };
}

/** Builds quads from solutions. Blank nodes in the template are new ones for every solution. */
export class Template {
  readonly variables: ReadonlySet<string>;

  constructor(private readonly patterns: readonly Pattern[], private readonly factory: TermFactory) {
    this.variables = new Set(patterns.flatMap((pattern) => [...patternVariables(pattern)]));
  }

  *quads(rows: Iterable<Row>): Generator<RDF.Quad> {
    for (const row of rows) {
      const fresh = new Map<string, RDF.BlankNode>();
      for (const { subject, predicate, object, graph } of this.patterns) {
        const terms = [subject, predicate, object, graph].map((term) => this.#fill(term, row, fresh));
        if (!terms.every((term) => term !== undefined)) continue;
        const [s, p, o, g] = terms as [RDF.Term, RDF.Term, RDF.Term, RDF.Term];
        // A solution can put a term where RDF doesn't allow it. That quad is left out.
        if (s.termType === 'Literal' || p.termType !== 'NamedNode' || g.termType === 'Literal' || g.termType === 'Quad') continue;
        yield this.factory.quad(s as RDF.Quad_Subject, p, o as RDF.Quad_Object, g as RDF.Quad_Graph);
      }
    }
  }

  #fill(term: RDF.Term, row: Row, fresh: Map<string, RDF.BlankNode>): RDF.Term | undefined {
    if (term.termType === 'Variable') return row.get(term.value);
    if (term.termType !== 'BlankNode' && term.termType !== 'Quad') return term;
    let bound = true;
    const filled = mapTerm(term, this.factory, (part) => {
      if (part.termType === 'Variable') {
        const value = row.get(part.value);
        if (!value) bound = false;
        return value ?? part;
      }
      if (part.termType !== 'BlankNode') return part;
      let node = fresh.get(part.value);
      if (!node) fresh.set(part.value, node = this.factory.blankNode());
      return node;
    });
    return bound ? filled : undefined;
  }
}

/** The quads of a CONSTRUCT or DESCRIBE query, in batches. */
export async function selectQuads(operation: Operation, evaluator: Evaluator, factory: TermFactory): Promise<{
  batches: AsyncIterable<Iterable<RDF.Quad>>;
  release: () => void;
}> {
  if (operation.type === 'describe') return selectQuads(await describe(operation, evaluator, factory), evaluator, factory);
  if (operation.type !== 'construct') throw new Error(`Not a query for quads: ${operation.type}`);
  const endpoint = evaluator.endpointFor(operation);
  if (endpoint) return { batches: endpoint.quads(operation), release() {} };

  const template = new Template(operation.template, factory);
  const wanted = [...scopeOf(operation.input).possible].filter((name) => template.variables.has(name));
  const solutions = await evaluator.select(make.project(operation.input, wanted.map((name) => factory.variable(name))));
  return {
    batches: (async function* () {
      for await (const rows of solutions.rows()) yield template.quads(rows);
    })(),
    release: () => solutions.release(),
  };
}

/** Describes a resource by all triples that have it as their subject. */
async function describe(
  { input, terms }: Extract<Operation, { type: 'describe' }>,
  evaluator: Evaluator,
  factory: TermFactory,
): Promise<Operation> {
  const resources = new Map<string, RDF.Term>();
  for (const term of terms) if (term.termType !== 'Variable') resources.set(termKey(term), term);
  const names = new Set(terms.flatMap((term) => [...termVariables(term)]));
  if (names.size > 0) {
    const rows = await evaluator.table(make.distinct(make.project(input, [...names].map((name) => factory.variable(name)))));
    for (const row of rows) for (const term of row.values()) if (term.termType !== 'Literal') resources.set(termKey(term), term);
  }
  const [subject, predicate, object] = ['resource', 'predicate', 'object'].map((name) => factory.variable(name));
  const pattern = makePattern(subject!, predicate!, object!, factory.defaultGraph());
  return {
    type: 'construct',
    input: make.join([
      make.values([subject!], [...resources.values()].map((term) => ({ resource: term }))),
      make.bgp([pattern]),
    ]),
    template: [pattern],
  } as unknown as Operation;
}

/** Leaves out quads that came before. */
export function distinctQuads(): (quads: Iterable<RDF.Quad>) => Iterable<RDF.Quad> {
  const seen = new Set<string>();
  return function* distinct(quads) {
    for (const quad of quads) {
      const key = quadKey(quad);
      if (seen.has(key)) continue;
      seen.add(key);
      yield quad;
    }
  };
}

export function quadKey({ subject, predicate, object, graph }: RDF.Quad): string {
  return [subject, predicate, object, graph].map((term) => (term.termType === 'DefaultGraph' ? '' : termKey(term))).join(' ');
}
