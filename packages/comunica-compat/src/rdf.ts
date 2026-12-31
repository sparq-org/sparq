/** Reading RDF documents into stores of the engine. */
import type * as RDF from '@rdfjs/types';
import { SparqStore, type RdfFormat } from '@sparq-org/sparq';
import { readStream } from './sources/memory.js';
import { writeTerm } from './terms.js';

export type Body = string | Uint8Array | ReadableStream<Uint8Array> | AsyncIterable<Uint8Array | string>;

/** What the engine reads itself. */
const ENGINE_FORMATS: Record<string, Exclude<RdfFormat, 'jsonld'>> = {
  'application/n-quads': 'nquads',
  'application/trig': 'trig',
  'application/n-triples': 'ntriples',
  'text/turtle': 'turtle',
  // Most documents of this type hold plain Turtle. Formulas and rules are refused as syntax errors.
  'text/n3': 'turtle',
};
const ENGINE_MEDIA_TYPES: Record<string, number> = {
  'application/n-quads': 1,
  'application/trig': 0.95,
  'application/ld+json': 0.9,
  'application/n-triples': 0.8,
  'text/turtle': 0.6,
  'text/n3': 0.35,
  'application/json': 0.135,
};
/** What the optional package `rdf-parse` adds. */
const EXTRA_MEDIA_TYPES: Record<string, number> = {
  'application/rdf+xml': 0.5,
  'application/xml': 0.3,
  'image/svg+xml': 0.3,
  'text/xml': 0.3,
  'text/html': 0.2,
  'application/xhtml+xml': 0.18,
  'text/shaclc': 0.1,
  'text/shaclc-ext': 0.05,
};
const EXTENSIONS: Record<string, string> = {
  ttl: 'text/turtle',
  turtle: 'text/turtle',
  shaclc: 'text/shaclc',
  shc: 'text/shaclc',
  shaclce: 'text/shaclc-ext',
  shce: 'text/shaclc-ext',
  nt: 'application/n-triples',
  ntriples: 'application/n-triples',
  nq: 'application/n-quads',
  nquads: 'application/n-quads',
  rdf: 'application/rdf+xml',
  rdfxml: 'application/rdf+xml',
  owl: 'application/rdf+xml',
  n3: 'text/n3',
  trig: 'application/trig',
  jsonld: 'application/ld+json',
  json: 'application/json',
  html: 'text/html',
  htm: 'text/html',
  xhtml: 'application/xhtml+xml',
  xht: 'application/xhtml+xml',
  xml: 'application/xml',
  svg: 'image/svg+xml',
  svgz: 'image/svg+xml',
};

export function mediaTypeOfPath(path: string): string | undefined {
  return EXTENSIONS[path.slice(path.lastIndexOf('.') + 1)];
}

type RdfParser = typeof import('rdf-parse')['rdfParser'];
let extraParser: Promise<RdfParser | undefined> | undefined;

function loadExtraParser(): Promise<RdfParser | undefined> {
  extraParser ??= import('rdf-parse').then(({ rdfParser }) => rdfParser, () => undefined);
  return extraParser;
}

/** The media types that can be read, with the preference for each. */
export async function readableMediaTypes(): Promise<Record<string, number>> {
  return await loadExtraParser() ? { ...ENGINE_MEDIA_TYPES, ...EXTRA_MEDIA_TYPES } : ENGINE_MEDIA_TYPES;
}

const isJson = (mediaType: string): boolean => mediaType === 'application/json' || mediaType.endsWith('+json');

/** Whether a document of this type can only describe a single graph. */
export function isTriplesOnly(mediaType: string | undefined): boolean {
  return mediaType !== undefined && mediaType !== 'application/trig' && mediaType !== 'application/n-quads' && !isJson(mediaType);
}

export interface ReadOptions {
  baseIRI?: string | undefined;
  /** Names the document in errors. */
  name: string;
  /** Fetches the JSON of a remote JSON-LD context. */
  loadContext: (url: string) => Promise<unknown>;
  /** The JSON-LD context that the response gave in a `Link` header. */
  linkedContext?: string | undefined;
}

/** Reads a document into a store of its own. */
export async function readDocument(body: Body, mediaType: string | undefined, options: ReadOptions): Promise<SparqStore> {
  const { baseIRI } = options;
  const format = mediaType === undefined ? undefined : ENGINE_FORMATS[mediaType];
  if (format) {
    const engineOptions = { dataset: true, ...(baseIRI ? { baseIri: baseIRI } : {}) };
    const read = SparqStore.fromStream(chunksOf(body), format, engineOptions);
    if (format !== 'turtle' || typeof body !== 'string') return read;
    // Comunica also takes text with graphs under the media type of Turtle.
    return read.catch((error: unknown) => SparqStore.fromStream(chunksOf(body), 'trig', engineOptions).catch(() => {
      throw error;
    }));
  }
  if (mediaType !== undefined && isJson(mediaType)) {
    const document = await inlineContexts(JSON.parse(await textOf(body)), baseIRI, options.loadContext);
    const contexts: unknown[] = baseIRI ? [{ '@base': baseIRI }] : [];
    if (options.linkedContext && mediaType !== 'application/ld+json') {
      const url = new URL(options.linkedContext, baseIRI).href;
      contexts.push(...toList(await remoteContext(url, options.loadContext, [])));
    }
    return SparqStore.fromString(JSON.stringify(withContexts(document, contexts)), 'jsonld', { dataset: true });
  }
  if (mediaType !== undefined && mediaType in EXTRA_MEDIA_TYPES) {
    const parser = await loadExtraParser();
    if (!parser) {
      throw new Error(`Reading ${mediaType} for ${options.name} needs the package rdf-parse, which is not installed`);
    }
    const { Readable } = await import('readable-stream');
    const stream = parser.parse(Readable.from([await textOf(body)]), { contentType: mediaType, ...(baseIRI ? { baseIRI } : {}) });
    const quads: RDF.Quad[] = [];
    for await (const batch of readStream(stream)) for (const quad of batch) quads.push(quad);
    return storeOf(quads);
  }
  throw new Error(`RDF parsing failed: none of the configured parsers were able to handle the media type ${mediaType} for ${options.name}`);
}

/**
 * Puts quads of any RDF/JS library in a store. Each list has its own blank nodes: the same label
 * in two lists stands for two nodes.
 */
export function storeOf(...documents: Iterable<RDF.Quad>[]): Promise<SparqStore> {
  const triples: string[] = [];
  const named: string[] = [];
  for (const [index, quads] of documents.entries()) {
    const labels = new Map<string, string>();
    const blank = (label: string): string => {
      let text = labels.get(label);
      if (text === undefined) labels.set(label, text = index === 0 && /^[A-Za-z0-9]\w*$/.test(label) ? `_:${label}` : `_:x${index}_${labels.size}`);
      return text;
    };
    for (const { subject, predicate, object, graph } of quads) {
      const triple = [subject, predicate, object].map((term) => writeTerm(term, blank)).join(' ');
      if (graph.termType === 'DefaultGraph') triples.push(`${triple} .`);
      else named.push(`${triple} ${writeTerm(graph, blank)} .`);
    }
  }
  return storeOfLines(triples, named);
}

/** Puts lines of N-Triples and N-Quads in a store. */
export function storeOfLines(triples: readonly string[], named: readonly string[]): Promise<SparqStore> {
  // The engine reads N-Triples several times faster.
  return named.length === 0
    ? SparqStore.fromString(triples.join('\n'), 'ntriples')
    : SparqStore.fromString([...triples, ...named].join('\n'), 'nquads', { dataset: true });
}

async function* chunksOf(body: Body): AsyncGenerator<Uint8Array> {
  const encoder = new TextEncoder();
  if (typeof body === 'string') yield encoder.encode(body);
  else if (body instanceof Uint8Array) yield body;
  else if ('getReader' in body) {
    // Not every browser can iterate over a stream.
    const reader = body.getReader();
    try {
      for (let next = await reader.read(); !next.done; next = await reader.read()) yield next.value;
    } finally {
      await reader.cancel().catch(() => undefined);
    }
  } else {
    for await (const chunk of body) yield typeof chunk === 'string' ? encoder.encode(chunk) : chunk;
  }
}

async function textOf(body: Body): Promise<string> {
  if (typeof body === 'string') return body;
  const decoder = new TextDecoder();
  let text = '';
  for await (const chunk of chunksOf(body)) text += decoder.decode(chunk, { stream: true });
  return text + decoder.decode();
}

// --- JSON-LD: the engine can't fetch contexts, so they are put into the document ----------------

type LoadContext = ReadOptions['loadContext'];
const toList = (value: unknown): unknown[] => (Array.isArray(value) ? value : [value]);

function withContexts(document: unknown, contexts: unknown[]): unknown {
  if (contexts.length === 0) return document;
  if (Array.isArray(document)) return document.map((part) => withContexts(part, contexts));
  if (typeof document !== 'object' || document === null) return document;
  const { '@context': own, ...rest } = document as Record<string, unknown>;
  // `null` forgets all contexts before it, so the base has to come after it.
  const list = own === undefined ? [] : toList(own);
  const reset = list.lastIndexOf(null) + 1;
  return { '@context': [...list.slice(0, reset), ...contexts, ...list.slice(reset)], ...rest };
}

async function inlineContexts(node: unknown, base: string | undefined, load: LoadContext, within: string[] = []): Promise<unknown> {
  if (Array.isArray(node)) return Promise.all(node.map((part) => inlineContexts(part, base, load, within)));
  if (typeof node !== 'object' || node === null) return node;
  const entries = await Promise.all(Object.entries(node).map(async ([key, value]) => [key, key === '@context'
    ? await inlineContext(value, base, load, within)
    : await inlineContexts(value, base, load, within)] as const));
  return Object.fromEntries(entries);
}

async function inlineContext(context: unknown, base: string | undefined, load: LoadContext, within: string[]): Promise<unknown> {
  if (typeof context === 'string') return remoteContext(new URL(context, base).href, load, within);
  if (Array.isArray(context)) return (await Promise.all(context.map((part) => inlineContext(part, base, load, within)))).flat();
  if (typeof context !== 'object' || context === null) return context;
  // Terms can have contexts of their own.
  const { '@import': imported, ...own } = await inlineContexts(context, base, load, within) as Record<string, unknown>;
  if (typeof imported !== 'string') return own;
  return { ...await remoteContext(new URL(imported, base).href, load, within) as object, ...own };
}

async function remoteContext(url: string, load: LoadContext, within: string[]): Promise<unknown> {
  // A context that names itself for one of its terms is in force there already.
  if (within.includes(url)) return {};
  const document = await load(url);
  if (typeof document !== 'object' || document === null || !('@context' in document)) {
    throw new Error(`Missing @context in remote context at ${url}`);
  }
  return inlineContext(document['@context'], url, load, [...within, url]);
}
