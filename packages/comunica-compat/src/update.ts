/** Runs SPARQL updates, and changes that are given as quads. */
import type * as RDF from '@rdfjs/types';
import { mapTerm, visit, type Algebra, type Operation, type Update } from './algebra.js';
import { EndpointDestination, RdfJsDestination, StoreDestination, type Destination, type GraphChoice } from './destination.js';
import { Evaluator, type Environment } from './evaluate.js';
import { distinctQuads, splitQuery, Template } from './query.js';
import type { Row } from './sources/source.js';
import { encodeTerms, originalText, writeQuery } from './sparql.js';
import { parseSkolemIri, type BlankNodeScoped } from './terms.js';

export interface UpdateEnvironment extends Environment {
  readonly destination: Destination;
  /** The id of the source that is also the destination, if there is one. */
  readonly destinationSource: string | undefined;
  /** Reads the document of LOAD. */
  load(url: string, silent: boolean): Promise<Iterable<Iterable<RDF.Quad>>>;
}

export async function runUpdate(operation: Operation, environment: UpdateEnvironment): Promise<void> {
  const { destination, destinationSource, sources, functions } = environment;
  const own = destinationSource !== undefined && sources.length === 1;
  if (own && destination instanceof EndpointDestination) {
    return destination.update(originalText(operation) ?? writeQuery(operation, environment.context.baseIRI));
  }
  if (operation.type === 'compositeupdate') {
    for (const update of operation.updates) await runUpdate(update as Operation, environment);
    return;
  }
  if (operation.type === 'deleteinsert' && own && destination instanceof StoreDestination
    && !functions.any && isPlain(operation)) {
    destination.store.update(writeQuery(encodeTerms(operation, environment.factory), environment.context.baseIRI));
    return;
  }
  await runOne(operation as Update, environment);
}

/** Whether the engine can run an update on its own store without help. */
function isPlain(operation: Operation): boolean {
  let plain = true;
  const check = (term: RDF.Term | undefined): void => {
    if (term?.termType === 'BlankNode' && (term as Partial<BlankNodeScoped>).skolemized) plain = false;
    if (term?.termType === 'NamedNode' && parseSkolemIri(term.value)) plain = false;
    if (term?.termType === 'Quad') [term.subject, term.predicate, term.object].forEach(check);
  };
  const { insert = [], delete: remove = [], where } = operation as Algebra.DeleteInsert;
  for (const { subject, predicate, object, graph } of [...insert, ...remove]) [subject, predicate, object, graph].forEach(check);
  if (where) {
    visit(where, (child) => {
      if (child.type === 'service' || child.type === 'from') plain = false;
      if (child.type === 'pattern' || child.type === 'path') [child.subject, child.object, child.graph].forEach(check);
      if (child.type === 'bgp') child.patterns.forEach((pattern) => [pattern.subject, pattern.predicate, pattern.object].forEach(check));
      if (child.type === 'expression' && child.subType === 'term') check(child.term);
      if (child.type === 'values') child.bindings.forEach((row) => Object.values(row).forEach(check));
    });
  }
  return plain;
}

async function runOne(operation: Update, environment: UpdateEnvironment): Promise<void> {
  const { destination, factory } = environment;
  const graphOf = (graph: 'DEFAULT' | RDF.NamedNode): RDF.NamedNode | RDF.DefaultGraph =>
    (graph === 'DEFAULT' ? factory.defaultGraph() : graph);
  switch (operation.type) {
    case 'deleteinsert': {
      const rows = operation.where ? await solutions(operation.where as Operation, environment) : [new Map()];
      const build = (patterns: Algebra.Pattern[] | undefined): RDF.Quad[] | undefined =>
        patterns && outgoing(new Template(patterns, factory).quads(rows), environment);
      return destination.apply(build(operation.delete), build(operation.insert));
    }
    case 'load': {
      const graph = operation.destination as RDF.NamedNode | undefined;
      const quads: RDF.Quad[] = [];
      for (const batch of await environment.load(operation.source.value, operation.silent === true)) {
        for (const quad of batch) {
          if (!graph) quads.push(quad);
          else quads.push(factory.quad(quad.subject, quad.predicate, quad.object, graph));
        }
      }
      return destination.apply(undefined, quads);
    }
    case 'clear':
    case 'drop': {
      const { source } = operation;
      return destination.clear(source === 'ALL' || source === 'NAMED' ? source : [graphOf(source as 'DEFAULT' | RDF.NamedNode)]);
    }
    case 'create': {
      const graph = operation.source as RDF.NamedNode;
      if (!operation.silent && await destination.has(graph)) throw new Error(`Unable to create graph ${graph.value} as it already exists`);
      return undefined;
    }
    case 'add':
    case 'copy':
    case 'move': {
      const source = graphOf(operation.source as 'DEFAULT' | RDF.NamedNode);
      const target = graphOf(operation.destination as 'DEFAULT' | RDF.NamedNode);
      if (source.equals(target)) return undefined;
      const variables = ['s', 'p', 'o'].map((name) => factory.variable(name)) as [RDF.Variable, RDF.Variable, RDF.Variable];
      const pattern = (graph: RDF.Term): Algebra.Pattern =>
        ({ type: 'pattern', termType: 'Quad', value: '', subject: variables[0], predicate: variables[1], object: variables[2], graph }) as unknown as Algebra.Pattern;
      const rows = await solutions(pattern(source) as Operation, environment);
      const quads = outgoing(new Template([pattern(target)], factory).quads(rows), environment);
      if (operation.type !== 'add') await destination.clear([target]);
      await destination.apply(undefined, quads);
      if (operation.type === 'move') await destination.clear([source]);
      return undefined;
    }
    default:
      throw new Error(`Unknown update: ${(operation as { type: string }).type}`);
  }
}

async function solutions(where: Operation, environment: UpdateEnvironment): Promise<Row[]> {
  const { operation, view } = splitQuery(where);
  const { unionDefaultGraph } = environment.context;
  return new Evaluator(environment, unionDefaultGraph ? { ...view, unionDefaultGraph } : view).table(operation);
}

/** The quads for the destination. Blank nodes that come from there get the labels that they have there. */
function outgoing(quads: Iterable<RDF.Quad>, { destination, destinationSource, factory }: UpdateEnvironment): RDF.Quad[] {
  const own = (part: RDF.Term): RDF.Term => {
    const iri = part.termType === 'NamedNode' ? part.value : (part as Partial<BlankNodeScoped>).skolemized?.value;
    const origin = iri === undefined ? undefined : parseSkolemIri(iri);
    return origin && origin.source === destinationSource ? factory.blankNode(origin.label) : part;
  };
  const result: RDF.Quad[] = [];
  for (const quad of quads) {
    const subject = mapTerm(quad.subject, factory, own) as RDF.Quad_Subject;
    const object = mapTerm(quad.object, factory, own) as RDF.Quad_Object;
    const graph = mapTerm(quad.graph, factory, own) as RDF.Quad_Graph;
    result.push(subject === quad.subject && object === quad.object && graph === quad.graph
      ? quad
      : factory.quad(subject, quad.predicate, object, graph));
  }
  // A store in memory finds out by itself whether it has a quad already.
  return destination instanceof RdfJsDestination ? result : [...distinctQuads()(result)];
}

/** Changes that are given as quads instead of as an update. */
export async function applyChanges(changes: {
  insert?: RDF.Quad[] | undefined;
  delete?: RDF.Quad[] | undefined;
  clear?: GraphChoice | undefined;
  create?: { graphs: RDF.NamedNode[]; requireNonExistence: boolean } | undefined;
}, destination: Destination): Promise<void> {
  if (changes.create?.requireNonExistence) {
    for (const graph of changes.create.graphs) {
      if (await destination.has(graph)) throw new Error(`Unable to create graph ${graph.value} as it already exists`);
    }
  }
  if (changes.clear) await destination.clear(changes.clear);
  if (changes.delete || changes.insert) await destination.apply(changes.delete, changes.insert);
}
