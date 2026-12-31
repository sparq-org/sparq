/** Writing query results as text, in the formats that Comunica has. */
import type * as RDF from '@rdfjs/types';
import { writeRdf, writableMediaTypes } from './rdf-writer.js';
import { readStream } from './sources/memory.js';
import type { QueryType } from './types.js';

/** The formats for solutions, booleans and updates. The numbers say which one a server should prefer. */
const FORMATS: Record<string, { priority: number; format: string }> = {
  stats: { priority: 0.5, format: 'https://comunica.linkeddatafragments.org/#results_stats' },
  'application/sparql-results+json': { priority: 0.8, format: 'http://www.w3.org/ns/formats/SPARQL_Results_JSON' },
  tree: { priority: 0.5, format: 'https://comunica.linkeddatafragments.org/#results_tree' },
  table: { priority: 0.6, format: 'https://comunica.linkeddatafragments.org/#results_table' },
  'application/sparql-results+xml': { priority: 0.8, format: 'http://www.w3.org/ns/formats/SPARQL_Results_XML' },
  'text/tab-separated-values': { priority: 0.75, format: 'http://www.w3.org/ns/formats/SPARQL_Results_TSV' },
  'text/csv': { priority: 0.75, format: 'http://www.w3.org/ns/formats/SPARQL_Results_CSV' },
  simple: { priority: 0.9, format: 'https://comunica.linkeddatafragments.org/#results_simple' },
  'application/json': { priority: 0.78, format: 'https://comunica.linkeddatafragments.org/#results_JSON' },
};

export async function resultMediaTypes(): Promise<Record<string, number>> {
  return {
    ...Object.fromEntries(Object.entries(FORMATS).map(([name, { priority }]) => [name, priority])),
    ...Object.fromEntries(Object.entries(await writableMediaTypes()).map(([name, { priority }]) => [name, priority])),
  };
}

export async function resultMediaTypeFormats(): Promise<Record<string, string>> {
  return Object.fromEntries([...Object.entries(FORMATS), ...Object.entries(await writableMediaTypes())]
    .map(([name, { format }]) => [name, format]));
}

export interface WriteOptions {
  prefixes?: Record<string, string> | undefined;
  /** When the query started, on the clock of `performance.now()`. */
  startTime: number;
  /** How many HTTP requests the engine has made. */
  requests: () => number;
}

/** Writes a result, one piece of text for each batch of items. */
export function writeResult(result: QueryType, mediaType: string, options: WriteOptions): AsyncIterable<string> {
  switch (result.resultType) {
    case 'bindings':
      switch (mediaType) {
        case 'application/json': return writeList(items<RDF.Bindings>(result.execute()), (bindings) => JSON.stringify(record(bindings, termString)));
        case 'application/sparql-results+json': return writeSparqlJson(result, options);
        case 'application/sparql-results+xml': return writeSparqlXml(result);
        case 'text/csv': return writeSeparated(result, (name) => name, csvTerm, ',', '\r\n');
        case 'text/tab-separated-values': return writeSeparated(result, (name) => `?${name}`, tsvTerm, '\t', '\n');
        case 'simple': return writeEach(items<RDF.Bindings>(result.execute()), (bindings) =>
          `${[...bindings].map(([{ value }, term]) => `?${value}: ${plainTerm(term)}`).join('\n')}\n\n`);
        case 'table': return writeTable(result);
        case 'tree': return writeTree(result);
        case 'stats': return writeStats(items(result.execute()), options);
        default: break;
      }
      break;
    case 'quads':
      switch (mediaType) {
        case 'application/json': return writeList(items<RDF.Quad>(result.execute()), (quad) => JSON.stringify(quadRecord(quad)));
        case 'simple': return writeEach(items<RDF.Quad>(result.execute()), (quad) =>
          `${QUAD_TERMS.map((name) => `${name}: ${plainTerm(quad[name])}`).join('\n')}\n\n`);
        case 'table': return writeTable(result);
        case 'stats': return writeStats(items(result.execute()), options);
        default: return writeRdf(items<RDF.Quad>(result.execute()), mediaType, options.prefixes);
      }
    case 'boolean':
      switch (mediaType) {
        case 'application/json':
        case 'simple':
          return once(async () => `${await result.execute()}\n`);
        case 'application/sparql-results+json':
          return once(async () => `{"head": {},\n"boolean":${await result.execute()}\n}\n`);
        case 'application/sparql-results+xml':
          return once(async () => `${XML_START}  <head>\n  </head>\n  <boolean>${await result.execute()}</boolean>\n</sparql>\n`);
        default: break;
      }
      break;
    default:
      if (mediaType === 'simple') {
        return once(async () => {
          await result.execute();
          return 'ok\n';
        });
      }
  }
  throw new Error(`Query result serialization failed: none of the configured actors were able to serialize for type ${result.resultType}, media type ${mediaType}`);
}

const QUAD_TERMS = ['subject', 'predicate', 'object', 'graph'] as const;

/** The items of a result stream, in the batches in which they arrive. */
async function* items<T>(stream: Promise<unknown>): AsyncGenerator<T[]> {
  yield* readStream(await stream as RDF.Stream) as unknown as AsyncIterable<T[]>;
}

async function* once(write: () => Promise<string>): AsyncGenerator<string> {
  yield await write();
}

async function* writeEach<T>(batches: AsyncIterable<T[]>, write: (item: T) => string): AsyncGenerator<string> {
  for await (const batch of batches) yield batch.map(write).join('');
}

async function* writeList<T>(batches: AsyncIterable<T[]>, write: (item: T) => string): AsyncGenerator<string> {
  let separator = '[\n';
  for await (const batch of batches) {
    if (batch.length === 0) continue;
    yield separator + batch.map(write).join(',\n');
    separator = ',\n';
  }
  yield `${separator === '[\n' ? '[' : ''}\n]\n`;
}

async function variablesOf(result: QueryType): Promise<string[]> {
  const { variables } = await (result as Extract<QueryType, { resultType: 'bindings' }>).metadata() as { variables: RDF.Variable[] };
  return variables.map(({ value }) => value);
}

function record<T>(bindings: RDF.Bindings, write: (term: RDF.Term) => T): Record<string, T> {
  return Object.fromEntries([...bindings].map(([{ value }, term]) => [value, write(term)]));
}

// --- Terms ---------------------------------------------------------------------------------------

const XSD_STRING = 'http://www.w3.org/2001/XMLSchema#string';

/** A term as a string, in the notation of the package `rdf-string`. */
function termString(term: RDF.Term): string {
  switch (term.termType) {
    case 'BlankNode':
      return `_:${term.value}`;
    case 'Variable':
      return `?${term.value}`;
    case 'Literal': {
      const { value, language, direction, datatype } = term;
      if (language) return `"${value}"@${language}${direction ? `--${direction}` : ''}`;
      return datatype.value === XSD_STRING ? `"${value}"` : `"${value}"^^${datatype.value}`;
    }
    case 'Quad': {
      const { subject, predicate, object, graph } = term;
      return `<<${[subject, predicate, object, ...(graph.termType === 'DefaultGraph' ? [] : [graph])].map(termString).join(' ')}>>`;
    }
    default:
      return term.value;
  }
}

function quadRecord(quad: RDF.Quad): Record<string, string> {
  return Object.fromEntries(QUAD_TERMS.map((name) => [name, termString(quad[name])]));
}

function plainTerm(term: RDF.Term): string {
  return term.termType === 'Quad' ? termString(term) : term.value;
}

function jsonTerm(term: RDF.Term): object {
  switch (term.termType) {
    case 'Literal': {
      const { value, language, direction, datatype } = term;
      return {
        value,
        type: 'literal',
        ...(language ? { 'xml:lang': language, ...(direction ? { 'its:dir': direction } : {}) } : {}),
        ...(!language && datatype.value !== XSD_STRING ? { datatype: datatype.value } : {}),
      };
    }
    case 'BlankNode':
      return { value: term.value, type: 'bnode' };
    case 'Quad':
      return { value: { subject: jsonTerm(term.subject), predicate: jsonTerm(term.predicate), object: jsonTerm(term.object) }, type: 'triple' };
    default:
      return { value: term.value, type: 'uri' };
  }
}

function csvTerm(term: RDF.Term | undefined): string {
  if (!term) return '';
  let text = term.value;
  if (term.termType === 'BlankNode') text = `_:${text}`;
  else if (term.termType === 'Quad') {
    const object = term.object.termType === 'Literal' ? `"${csvTerm(term.object).replaceAll('"', '""')}"` : csvTerm(term.object);
    text = `<<( ${csvTerm(term.subject)} ${csvTerm(term.predicate)} ${object} )>>`;
  }
  return /[",\n\r]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

function tsvTerm(term: RDF.Term | undefined): string {
  return term ? termString(term).replaceAll('\t', '\\t').replaceAll('\n', '\\n').replaceAll('\r', '\\r') : '';
}

// --- Formats for solutions -----------------------------------------------------------------------

async function* writeSparqlJson(result: QueryType, options: WriteOptions): AsyncGenerator<string> {
  const vars = await variablesOf(result);
  yield `{"head": ${JSON.stringify(vars.length > 0 ? { vars } : {})},\n"results": { "bindings": [\n`;
  let separator = '';
  for await (const batch of items<RDF.Bindings>((result as Extract<QueryType, { resultType: 'bindings' }>).execute())) {
    if (batch.length === 0) continue;
    yield separator + batch.map((bindings) => JSON.stringify(record(bindings, jsonTerm))).join(',\n');
    separator = ',\n';
  }
  yield `\n]},\n"metadata": { "httpRequests": ${options.requests()} }}\n`;
}

const XML_START = '<?xml version="1.0" encoding="UTF-8"?>\n<sparql xmlns="http://www.w3.org/2005/sparql-results#" xmlns:its="http://www.w3.org/2005/11/its" its:version="2.0">\n';
const XML_ESCAPES: Record<string, string> = { '<': '&lt;', '>': '&gt;', '&': '&amp;', '\'': '&apos;', '"': '&quot;' };

function escapeXml(text: string): string {
  // XML has no way to write most control characters.
  return text.replace(/["&'<>\u0000-\u0008\u000B\u000C\u000E-\u001F\uD800-\uDFFF\uFFFE\uFFFF]/gu, (character) => XML_ESCAPES[character] ?? '\uFFFD');
}

function xmlTerm(term: RDF.Term, indent: string): string {
  const element = (name: string, attributes = ''): string => `${indent}<${name}${attributes}>${escapeXml(term.value)}</${name}>\n`;
  switch (term.termType) {
    case 'Literal': {
      const { language, direction, datatype } = term;
      if (language) return element('literal', ` xml:lang="${escapeXml(language)}"${direction ? ` its:dir="${direction}"` : ''}`);
      return element('literal', datatype.value === XSD_STRING ? '' : ` datatype="${escapeXml(datatype.value)}"`);
    }
    case 'BlankNode':
      return element('bnode');
    case 'Quad': {
      const parts = (['subject', 'predicate', 'object'] as const).map((name) =>
        `${indent}  <${name}>\n${xmlTerm(term[name], `${indent}    `)}${indent}  </${name}>\n`);
      return `${indent}<triple>\n${parts.join('')}${indent}</triple>\n`;
    }
    default:
      return element('uri');
  }
}

async function* writeSparqlXml(result: Extract<QueryType, { resultType: 'bindings' }>): AsyncGenerator<string> {
  const names = await variablesOf(result);
  yield `${XML_START}  <head>\n${names.map((name) => `    <variable name="${escapeXml(name)}"/>\n`).join('')}  </head>\n  <results>\n`;
  yield* writeEach(items<RDF.Bindings>(result.execute()), (bindings) => `    <result>\n${[...bindings].map(([{ value }, term]) =>
    `      <binding name="${escapeXml(value)}">\n${xmlTerm(term, '        ')}      </binding>\n`).join('')}    </result>\n`);
  yield '  </results>\n</sparql>\n';
}

async function* writeSeparated(
  result: Extract<QueryType, { resultType: 'bindings' }>,
  head: (name: string) => string,
  write: (term: RDF.Term | undefined) => string,
  separator: string,
  lineEnd: string,
): AsyncGenerator<string> {
  const names = await variablesOf(result);
  yield names.map(head).join(separator) + lineEnd;
  yield* writeEach(items<RDF.Bindings>(result.execute()), (bindings) =>
    names.map((name) => write(bindings.get(name))).join(separator) + lineEnd);
}

const COLUMN_WIDTH = 50;

async function* writeTable(result: Extract<QueryType, { resultType: 'bindings' | 'quads' }>): AsyncGenerator<string> {
  const pad = (text: string): string => (text.length <= COLUMN_WIDTH ? text.padEnd(COLUMN_WIDTH) : `${text.slice(0, COLUMN_WIDTH - 1)}…`);
  const line = (cells: string[]): string => cells.map(pad).join(' ');
  const names = result.resultType === 'bindings' ? await variablesOf(result) : [...QUAD_TERMS];
  const header = line(names);
  yield `${header}\n${'-'.repeat(header.length)}\n`;
  yield* writeEach(items<RDF.Bindings | RDF.Quad>(result.execute()), (item) => `${line(names.map((name) => {
    const term = result.resultType === 'bindings' ? (item as RDF.Bindings).get(name) : (item as RDF.Quad)[name as (typeof QUAD_TERMS)[number]];
    return term ? plainTerm(term) : '';
  }))}\n`);
}

async function* writeStats(batches: AsyncIterable<unknown[]>, { startTime, requests }: WriteOptions): AsyncGenerator<string> {
  const line = (label: string | number): string => `${label},${performance.now() - startTime},${requests()}\n`;
  yield `Result,Delay (ms),HTTP requests\n${line('PLANNING')}`;
  let count = 0;
  for await (const batch of batches) yield batch.map(() => line(++count)).join('');
  yield line('TOTAL');
}

// --- Solutions as a tree: `?a_b` is the field `b` inside `a` --------------------------------------

type Tree = { [key: string]: (RDF.Term | Tree)[] };
/** Without a prototype, so that a variable can have the name of a member of every object, such as `constructor`. */
const newTree = (fields: Tree = {}): Tree => Object.assign(Object.create(null) as Tree, fields);
const isTerm = (node: RDF.Term | Tree): node is RDF.Term => typeof (node as RDF.Term).termType === 'string';

async function* writeTree(result: Extract<QueryType, { resultType: 'bindings' }>): AsyncGenerator<string> {
  const roots: Tree[] = [];
  for await (const batch of items<RDF.Bindings>(result.execute())) {
    for (const bindings of batch) {
      const tree = newTree();
      for (const [{ value }, term] of bindings) {
        const path = value.split('_');
        let node = tree;
        for (const key of path.slice(0, -1)) {
          node[key] ??= [newTree()];
          node = node[key][0] as Tree;
        }
        (node[path.at(-1)!] ??= []).push(term);
      }
      if (!mergeInto(roots, tree)) roots.push(tree);
    }
  }
  yield JSON.stringify(roots.map(rawTree), null, '  ');
}

/** Merges a tree into every node that can take it. Says whether there was one. */
function mergeInto(nodes: (RDF.Term | Tree)[], added: RDF.Term | Tree): boolean {
  let merged = false;
  for (const [index, node] of nodes.entries()) {
    const result = mergeTrees(node, added);
    if (result) {
      nodes[index] = result;
      merged = true;
    }
  }
  return merged;
}

/** Puts two trees together. Fields with different values get both. Terms only go together if they are equal. */
function mergeTrees(left: RDF.Term | Tree, right: RDF.Term | Tree): RDF.Term | Tree | undefined {
  if (isTerm(left) || isTerm(right)) return isTerm(left) && isTerm(right) && left.equals(right) ? left : undefined;
  const result = newTree(right);
  for (const [key, values] of Object.entries(left)) {
    const others = right[key];
    const list = [...values];
    if (others && !mergeInto(list, others[0]!)) list.push(...others);
    result[key] = list;
  }
  return result;
}

function rawTree(node: RDF.Term | Tree): unknown {
  if (isTerm(node)) return rawTerm(node);
  return Object.fromEntries(Object.entries(node).map(([key, values]) => [key, values.map(rawTree)]));
}

const XSD = 'http://www.w3.org/2001/XMLSchema#';

/** The value that a term has in JSON. */
function rawTerm(term: RDF.Term): unknown {
  if (term.termType !== 'Literal' || !term.datatype.value.startsWith(XSD)) return term.value;
  const { value } = term;
  switch (term.datatype.value.slice(XSD.length)) {
    case 'boolean':
      return value === 'true' || value === '1';
    case 'integer': case 'long': case 'int': case 'byte': case 'short':
    case 'negativeInteger': case 'nonNegativeInteger': case 'nonPositiveInteger': case 'positiveInteger':
    case 'unsignedByte': case 'unsignedInt': case 'unsignedLong': case 'unsignedShort':
    case 'double': case 'decimal': case 'float':
      return Number(value);
    case 'dateTime': case 'date':
      return new Date(value);
    default:
      return value;
  }
}
