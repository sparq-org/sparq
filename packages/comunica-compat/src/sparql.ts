/** Parsing SPARQL into algebra and writing algebra as SPARQL. */
import type * as RDF from '@rdfjs/types';
import { toAlgebra, toAst } from '@traqula/algebra-sparql-1-2';
import { traqulaIndentation } from '@traqula/core';
import { Generator } from '@traqula/generator-sparql-1-2';
import { Parser } from '@traqula/parser-sparql-1-2';
import { make, mapChildren, mapTerms, visit, type Expression, type Operation, type Pattern } from './algebra.js';
import { defaultFactory, engineIri, pinBlankNode, writeIri, type TermFactory } from './terms.js';

/** Prefixes that a query can use without declaring them, the same as in Comunica. */
export const DEFAULT_PREFIXES: Readonly<Record<string, string>> = Object.freeze({
  rdf: 'http://www.w3.org/1999/02/22-rdf-syntax-ns#',
  rdfs: 'http://www.w3.org/2000/01/rdf-schema#',
  owl: 'http://www.w3.org/2002/07/owl#',
  xsd: 'http://www.w3.org/2001/XMLSchema#',
  dc: 'http://purl.org/dc/terms/',
  dcterms: 'http://purl.org/dc/terms/',
  dc11: 'http://purl.org/dc/elements/1.1/',
  foaf: 'http://xmlns.com/foaf/0.1/',
  geo: 'http://www.w3.org/2003/01/geo/wgs84_pos#',
  dbpedia: 'http://dbpedia.org/resource/',
  'dbpedia-owl': 'http://dbpedia.org/ontology/',
  dbpprop: 'http://dbpedia.org/property/',
  schema: 'http://schema.org/',
  skos: 'http://www.w3.org/2008/05/skos#',
});

export interface ParseOptions {
  baseIRI?: string;
  factory?: TermFactory;
  /** Says which function IRIs are extension aggregates. The grammar can't tell them apart. */
  isAggregate?: (iri: string) => boolean;
}

export interface ParsedQuery {
  operation: Operation;
  /** The base IRI that the query itself declares. */
  baseIRI?: string;
}

const texts = new WeakMap<Operation, string>();

/** The text that an operation was parsed from, to send it on to an endpoint as it was written. */
export function originalText(operation: Operation): string | undefined {
  return texts.get(operation);
}

let parser: Parser | undefined;
let generator: Generator | undefined;

export function parseQuery(query: string, options: ParseOptions = {}): ParsedQuery {
  parser ??= new Parser();
  const shared = {
    prefixes: { ...DEFAULT_PREFIXES },
    ...(options.baseIRI === undefined ? {} : { baseIRI: options.baseIRI }),
    ...(options.isAggregate ? { namedAggregatorCallback: options.isAggregate } : {}),
  };
  const ast = parser.parse(query, shared);
  let baseIRI: string | undefined;
  if ('context' in ast && Array.isArray(ast.context)) {
    for (const definition of ast.context as { subType?: string; value?: { value?: string } }[]) {
      if (definition.subType === 'base') baseIRI = definition.value?.value;
    }
  }
  const operation = toAlgebra(ast, {
    ...shared,
    prefixes: { ...DEFAULT_PREFIXES },
    quads: true,
    blankToVariable: true,
    dataFactory: options.factory ?? defaultFactory,
  } as Parameters<typeof toAlgebra>[1]);
  // A text without a query, such as an empty one, is an empty update. Comunica gives it one empty solution.
  if ((operation as { type: string }).type === 'nop') return { operation: make.project(make.bgp([]), []) };
  // Without the base, the text alone would mean something else.
  if (options.baseIRI === undefined) texts.set(operation, query);
  return baseIRI === undefined ? { operation } : { operation, baseIRI };
}

/** Writes algebra as SPARQL text. The base is for `IRI()`, which resolves its argument while the query runs. */
export function writeQuery(operation: Operation, baseIRI?: string): string {
  if (baseIRI !== undefined) {
    let used = false;
    visit(operation, (child) => {
      used ||= child.type === 'expression' && child.subType === 'operator' && (child.operator === 'iri' || child.operator === 'uri');
      return !used;
    });
    if (used) return `BASE ${writeIri(baseIRI)} ${writeQuery(operation)}`;
  }
  generator ??= new Generator();
  // Without line breaks and indents, so that more queries fit in a URL.
  return generator.generate(toAst((isAmbiguous(operation) ? wrapGraphs(operation) : operation) as Parameters<typeof toAst>[0]), { [traqulaIndentation]: -1, indentInc: 0 }).trim();
}

/**
 * Whether parts of the operation don't say in which graph they are. The algebra has the graph only
 * at the patterns, and Traqula puts a `GRAPH` around all neighbours that it takes to be in the same
 * one. A subquery over the default graph can then end up inside, or an empty group next to an
 * OPTIONAL or MINUS.
 */
function isAmbiguous(operation: Operation): boolean {
  let main = operation;
  while (main.type === 'slice' || main.type === 'distinct' || main.type === 'reduced') main = main.input;
  let found = false;
  visit(main, (child) => {
    found ||= (child.type === 'project' && child !== main) || child.type === 'values' || child.type === 'service'
      || (child.type === 'bgp' && child.patterns.length === 0);
    return !found;
  });
  return found;
}

/** Puts each pattern of a named graph in a `GRAPH` of its own. */
function wrapGraphs(operation: Operation): Operation {
  const inDefaultGraph = <T extends Operation>(child: T): T => ({ ...child, graph: defaultFactory.defaultGraph() });
  switch (operation.type) {
    case 'bgp': {
      const groups = new Map<string, Pattern[]>();
      for (const pattern of operation.patterns) {
        const key = `${pattern.graph.termType} ${pattern.graph.value}`;
        groups.set(key, [...groups.get(key) ?? [], pattern]);
      }
      const parts = [...groups.values()].map((patterns) => {
        const { graph } = patterns[0]!;
        const group = make.bgp(patterns.map(inDefaultGraph));
        return graph.termType === 'DefaultGraph' ? group : make.graph(group, graph);
      });
      return parts.length === 1 ? parts[0]! : make.join(parts);
    }
    case 'pattern':
    case 'path':
      return operation.graph.termType === 'DefaultGraph' ? operation : make.graph(inDefaultGraph(operation), operation.graph);
    default:
      return mapChildren(operation, wrapGraphs, wrapGraphs as (expression: Expression) => Expression);
  }
}

/**
 * Prepares algebra for the engine. IRIs that the engine would refuse get the same encoding as in
 * the data, and blank nodes (which algebra can hold, and SPARQL text can't) become the IRI that
 * stands for them.
 */
export function encodeTerms(operation: Operation, factory: TermFactory): Operation {
  return mapTerms(operation, function encode(term): RDF.Term {
    switch (term.termType) {
      case 'NamedNode': {
        const iri = engineIri(term.value);
        return iri === term.value ? term : factory.namedNode(iri);
      }
      case 'BlankNode':
        return factory.namedNode(engineIri(pinBlankNode(term)));
      case 'Quad':
        return factory.quad(
          encode(term.subject) as RDF.Quad_Subject,
          encode(term.predicate) as RDF.Quad_Predicate,
          encode(term.object) as RDF.Quad_Object,
          term.graph as RDF.Quad_Graph,
        ) as unknown as RDF.Term;
      default:
        return term;
    }
  });
}
