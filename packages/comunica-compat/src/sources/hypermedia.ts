/** What a document says about itself: links to more pages, a search form, or a SPARQL endpoint. */
import type * as RDF from '@rdfjs/types';
import type { SparqStore } from '@sparq-org/sparq';
import { selectRows, type JsonRow } from '../rows.js';
import { writeIri } from '../terms.js';

const HYDRA = 'http://www.w3.org/ns/hydra/core#';
const SD = 'http://www.w3.org/ns/sparql-service-description#';
const VOID = 'http://rdfs.org/ns/void#';
const PRIMARY_TOPIC = 'http://xmlns.com/foaf/0.1/primaryTopic';
const RDF_NS = 'http://www.w3.org/1999/02/22-rdf-syntax-ns#';

const PREDICATES = [
  ...['search', 'template', 'mapping', 'variable', 'property', 'next', 'nextPage', 'totalItems', 'itemsPerPage'].map((name) => HYDRA + name),
  ...['endpoint', 'defaultDataset', 'defaultGraph', 'feature', 'extensionFunction', 'extensionAggregate'].map((name) => SD + name),
  `${VOID}subset`,
  `${VOID}triples`,
  PRIMARY_TOPIC,
];

/** A form that finds the quads of a pattern: a Triple or Quad Pattern Fragments interface. */
export interface SearchForm {
  template: string;
  subject: string;
  predicate: string;
  object: string;
  graph?: string;
}

export interface Hypermedia {
  form?: SearchForm;
  next?: string;
  count?: number;
  pageSize?: number;
  /** The endpoint of a service description. */
  endpoint?: string;
  /** The graph in the data that stands for the default graph of a fragment. */
  defaultGraph?: string;
  /** The graph that only holds data about the document, and is not part of its content. */
  metadataGraph?: string;
  /** Whether links said http:// where the page itself has https://, and were corrected. */
  corrected?: boolean;
}

interface Statement {
  subject: string;
  blank: boolean;
  predicate: string;
  object: string;
  graph: string;
}

const text = (term: JsonRow[string] | undefined): string => (typeof term?.value === 'string' ? term.value : '');

function readStatements(store: SparqStore): Statement[] {
  const pattern = '?s ?p ?o';
  const query = `SELECT * WHERE { VALUES ?p { ${PREDICATES.map(writeIri).join(' ')} } { ${pattern} } UNION { GRAPH ?g { ${pattern} } } }`;
  const result: Statement[] = [];
  for (const rows of selectRows(store, query)) {
    for (const { s, p, o, g } of rows) {
      // Links and counts are never triple terms.
      if (o!.type === 'triple') continue;
      result.push({ subject: text(s), blank: s!.type === 'bnode', predicate: text(p), object: text(o), graph: text(g) });
    }
  }
  return result;
}

/** Reads the controls of a document. `url` is where it was found. */
export function readHypermedia(store: SparqStore, url: string): Hypermedia {
  let statements = readStatements(store);
  if (statements.length === 0) return {};
  const result: Hypermedia = {};
  const samePage = (other: string): boolean => other === url || (other.startsWith('http://') && url === `https://${other.slice(7)}`);

  // Fragments keep the data about a page in a graph of its own. Its primary topic is the dataset.
  const dataset = statements.find(({ predicate, object }) => predicate === `${VOID}subset` && samePage(object))?.subject;
  const about = dataset === undefined ? undefined : statements.find(({ predicate, object }) => predicate === PRIMARY_TOPIC && object === dataset)?.subject;
  if (about !== undefined && statements.some(({ graph }) => graph === about)) {
    result.metadataGraph = about;
    statements = statements.filter(({ graph }) => graph === about);
  }

  // Servers behind a proxy often give their links with http:// where the page itself has https://.
  const origin = /^https:(\/\/[^/]+\/)/.exec(url)?.[1];
  const fixed = (link: string): string => (origin && link.startsWith(`http:${origin}`) ? `https:${link.slice(5)}` : link);
  const control = (link: string): string => {
    const right = fixed(link);
    if (right !== link) result.corrected = true;
    return right;
  };
  const objects = (subject: string, predicate: string): string[] =>
    statements.filter((statement) => statement.predicate === predicate && fixed(statement.subject) === subject).map(({ object }) => object);

  const next = objects(url, `${HYDRA}next`)[0] ?? objects(url, `${HYDRA}nextPage`)[0];
  if (next !== undefined) result.next = control(next);
  for (const { predicate, object } of statements) {
    if (predicate === `${HYDRA}totalItems` || predicate === `${VOID}triples`) result.count ??= Number.parseInt(object, 10);
    if (predicate === `${HYDRA}itemsPerPage`) result.pageSize ??= Number.parseInt(object, 10);
  }

  for (const search of statements.filter(({ predicate }) => predicate === `${HYDRA}search`)) {
    const [template] = objects(search.object, `${HYDRA}template`);
    if (template === undefined) continue;
    const variables: Record<string, string> = {};
    for (const mapping of objects(search.object, `${HYDRA}mapping`)) {
      const [variable] = objects(mapping, `${HYDRA}variable`);
      const [property] = objects(mapping, `${HYDRA}property`);
      if (variable !== undefined && property !== undefined) variables[property] = variable;
    }
    const subject = variables[`${RDF_NS}subject`];
    const predicate = variables[`${RDF_NS}predicate`];
    const object = variables[`${RDF_NS}object`];
    const graph = variables[`${SD}graph`];
    if (!subject || !predicate || !object || Object.keys(variables).length !== (graph ? 4 : 3)) continue;
    // A form with graphs says more than one without.
    if (!result.form || graph) result.form = { template: control(template), subject, predicate, object, ...(graph ? { graph } : {}) };
  }

  const subjects = new Set([url, dataset, ...statements.filter(({ predicate }) => predicate === `${SD}defaultDataset`).map(({ object }) => object)]);
  for (const { subject, blank, predicate, object } of statements) {
    if (!blank && !subjects.has(subject)) continue;
    if (predicate === `${SD}endpoint`) {
      let endpoint = new URL(object, url).href;
      if (url.startsWith('https:') && endpoint.startsWith('http:')) endpoint = `https:${endpoint.slice(5)}`;
      // Some servers give the address that they have inside their own network.
      result.endpoint = isLocal(endpoint) && !isLocal(url) ? url : endpoint;
    } else if (predicate === `${SD}defaultGraph`) result.defaultGraph = object;
  }
  return result;
}

function isLocal(url: string): boolean {
  const { hostname } = new URL(url);
  return hostname === 'localhost' || hostname === '[::1]' || hostname.startsWith('127.');
}

/** Fills a URI template with query parameters, such as `http://example.org/{?subject,object}`. */
export function expandTemplate(template: string, values: Record<string, string>): string {
  return template.replace(/\{([?&+#]?)([^{}]*)\}/g, (_, operator: string, names: string) => {
    const given = names.split(',').map((name) => name.trim()).filter((name) => values[name] !== undefined);
    if (given.length === 0) return '';
    const encode = (text: string): string => encodeURIComponent(text).replace(/[!'()*]/g, (char) => `%${char.charCodeAt(0).toString(16).toUpperCase()}`);
    if (operator === '?' || operator === '&') return operator + given.map((name) => `${name}=${encode(values[name]!)}`).join('&');
    const plain = given.map((name) => (operator === '' ? encode(values[name]!) : encodeURI(values[name]!))).join(',');
    return operator === '#' ? `#${plain}` : plain;
  });
}

/** Writes a term as the parameter of a search form. */
export function formValue(term: RDF.Term): string {
  if (term.termType === 'BlankNode') return `_:${term.value}`;
  if (term.termType === 'Quad') return `<<${formValue(term.subject)} ${formValue(term.predicate)} ${formValue(term.object)}>>`;
  if (term.termType !== 'Literal') return term.value;
  if (term.language) return `"${term.value}"@${term.language}${term.direction ? `--${term.direction}` : ''}`;
  const { value: datatype } = term.datatype;
  return `"${term.value}"${datatype === 'http://www.w3.org/2001/XMLSchema#string' ? '' : `^^${datatype}`}`;
}
