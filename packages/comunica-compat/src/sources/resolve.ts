/** Finds out what the sources of a query are, and opens them. */
import type * as RDF from '@rdfjs/types';
import { SparqStore } from '@sparq-org/sparq';
import { readContext } from '../context.js';
import { acceptHeader, contextForLink, linkTo, splitCredentials, type HttpClient } from '../http.js';
import { isTriplesOnly, mediaTypeOfPath, readableMediaTypes, readDocument, storeOf, type Body } from '../rdf.js';
import { defaultFactory, type TermFactory } from '../terms.js';
import type { QueryContext, SourceObject, SourceType } from '../types.js';
import { EndpointSource } from './endpoint.js';
import { FragmentsSource, PageCache, type Page } from './fragments.js';
import { readHypermedia, type Hypermedia } from './hypermedia.js';
import { isRdfJsSource, RdfJsSource, StoreSource, storeBehind } from './memory.js';
import type { Source } from './source.js';

/** A source that is ready to use. Every query gives it an id of its own. */
type Opened = (id: string, factory: TermFactory) => Source;
/** The same for a source that is kept for later queries, each with its own options for requests. */
type Kept = (id: string, factory: TermFactory, context: QueryContext) => Source;

interface Document extends Hypermedia {
  store: SparqStore;
  mediaType: string;
  url: string;
  headers: Headers;
}

/** Reads a local file. Only the engine for files has it. */
export type FileReader = (path: string) => Promise<{ body: Uint8Array; url: string }>;

const EVERYTHING = { subject: undefined, predicate: undefined, object: undefined, graph: undefined };
const KEPT_DOCUMENTS = 100;
/** Options that can change what a server answers. */
const IDENTITY_OPTIONS = ['httpAuth', 'httpIncludeCredentials', 'fetch', 'datetime', 'httpProxyHandler', 'recoverBrokenLinks', 'lenient', 'fileBaseIRI'] as const;
/** Servers whose web pages are often the front page of an endpoint, which itself says nothing about it. */
const SPARQL_SERVERS = /Virtuoso|Fuseki/;

export class SourceResolver {
  /** The documents that were read, for as long as their servers allow. */
  readonly #documents = new Map<string, { url: string; opened: Promise<Kept>; freshUntil: number; lastUse: symbol }>();
  readonly #serialized = new WeakMap<SourceObject, { text: string; store: Promise<SparqStore> }>();
  readonly #jsonLdContexts = new Map<string, { url: string; loaded: Promise<unknown> }>();
  readonly #objectIds = new WeakMap<object, number>();
  /** Endpoints that failed to count, and until when not to ask them again. */
  readonly #uncountable = new Map<string, number>();
  #nextObjectId = 0;

  constructor(private readonly http: HttpClient, private readonly readFile?: FileReader) {}

  /** Forgets one document, or all of them. */
  invalidate(url?: string): void {
    if (url === undefined) {
      this.#documents.clear();
      this.#jsonLdContexts.clear();
      this.#uncountable.clear();
      return;
    }
    this.#uncountable.delete(url);
    for (const cache of [this.#documents, this.#jsonLdContexts]) {
      for (const [key, entry] of cache) if (entry.url === url) cache.delete(key);
    }
  }

  /** Opens the sources of a query. The ids count up from 0, and equal sources share one. */
  async all(sources: readonly SourceType[], context: QueryContext, factory: TermFactory): Promise<Source[]> {
    const query = Symbol('query');
    const distinct = new Map<unknown, SourceType>();
    for (const source of sources) if (!distinct.has(sourceValue(source))) distinct.set(sourceValue(source), source);
    return Promise.all([...distinct.values()].map(async (source, index) => (await this.#open(source, context, query))(String(index), factory)));
  }

  /** Opens the source that a SERVICE clause names. Files need the caller's permission. */
  async service(iri: string, sources: readonly SourceType[], context: QueryContext, factory: TermFactory): Promise<Source> {
    const { url } = splitCredentials(iri);
    // Credentials that the caller gave for a source also count for that source as a service.
    const own = sources.find((source): source is SourceObject => typeof source === 'object' && 'value' in source && source.value === url);
    const source = { value: iri, context: { ...(own?.context ? { httpAuth: readContext(own.context).httpAuth } : {}) } };
    const open = await this.#open(source, context, Symbol('query'), context.serviceAllowFileTargets === true);
    // The id goes into the labels of blank nodes, which can't hold every character of an IRI.
    return open(`service_${iri.replace(/\W+/g, '_')}`, factory);
  }

  /** Reads a document for LOAD. */
  async document(url: string, context: QueryContext): Promise<Iterable<Iterable<RDF.Quad>>> {
    const { store } = await this.#fetchDocument(url, context, true);
    return new StoreSource('', store).match(EVERYTHING);
  }

  /** Finds out how the page at a URL can be changed. */
  async inspect(address: string, context: QueryContext): Promise<{ url: string; exists: boolean; headers: Headers; endpoint?: string | undefined }> {
    const response = await this.http.fetch(address, { headers: { accept: acceptHeader(await readableMediaTypes()) } }, context);
    const { headers } = response;
    if (response.status !== 200) {
      await response.body?.cancel();
      return { url: address, exists: false, headers };
    }
    try {
      const { store, url, endpoint } = await this.#read(response, address, context);
      store.free();
      return { url, exists: true, headers, endpoint };
    } catch {
      return { url: response.url || address, exists: true, headers };
    }
  }

  async #open(source: SourceType, outer: QueryContext, query: symbol, allowFiles = true): Promise<Opened> {
    if (typeof source === 'string') return this.#openUrl(source, undefined, outer, query, allowFiles);
    const store = storeBehind(source);
    if (store) return (id, factory) => new StoreSource(id, store, factory);
    if (isRdfJsSource(source)) return (id) => new RdfJsSource(id, source);

    const object = source as SourceObject;
    const context = object.context ? { ...outer, ...definedOnly(readContext(object.context)) } : outer;
    if (object.type === 'serialized' || (object.type === undefined && object.mediaType !== undefined)) {
      const document = await this.#readSerialized(object, context);
      return (id, factory) => new StoreSource(id, document, factory);
    }
    if (object.type === 'compositefile') {
      const documents = await Promise.all((object.value as SourceType[]).map(async (part) => {
        const url = typeof part === 'string' ? part : String((part as SourceObject).value);
        return new StoreSource('', (await this.#fetchDocument(url, context, allowFiles)).store).match(EVERYTHING);
      }));
      const merged = await storeOf(...documents.map(flat));
      return (id, factory) => new StoreSource(id, merged, factory);
    }
    if (typeof object.value === 'string') return this.#openUrl(object.value, object.type, context, query, allowFiles);
    const inner = object.value as SourceType;
    if (typeof inner === 'object' && inner !== null && (storeBehind(inner) || isRdfJsSource(inner))) return this.#open(inner, context, query);
    throw new Error(`Query source identification failed: none of the configured actors were able to identify ${String(object.value)}`);
  }

  #readSerialized(object: SourceObject, context: QueryContext): Promise<SparqStore> {
    const text = JSON.stringify([object.value, object.mediaType, object.baseIRI]);
    const known = this.#serialized.get(object);
    if (known?.text === text) return known.store;
    const store = readDocument(object.value as string, object.mediaType, {
      baseIRI: object.baseIRI,
      name: object.baseIRI ? `a serialized source with base IRI ${object.baseIRI}` : 'a serialized source',
      loadContext: (url) => this.jsonLdContext(url, url, context),
    });
    this.#serialized.set(object, { text, store });
    return store;
  }

  // --- Sources with an address -----------------------------------------------------------------

  async #openUrl(address: string, type: string | undefined, outer: QueryContext, query: symbol, allowFiles: boolean): Promise<Opened> {
    const { url, httpAuth } = splitCredentials(address);
    const context = httpAuth === undefined || outer.httpAuth ? outer : { ...outer, httpAuth };
    // Asking the endpoint for a description of itself would cost a request and change nothing.
    if (type === 'sparql' || (type === undefined && /^https?:.*\/sparql\/?$/.test(url))) return bindTo(this.#endpoint({ url, givenUrl: url }), context);
    if (type !== undefined && !['file', 'hypermedia', 'qpf', 'brtpf'].includes(type)) {
      throw new Error(`Query source identification failed: none of the configured actors were able to identify ${url}`);
    }
    const key = this.#key([type, url, allowFiles], context);
    const known = this.#documents.get(key);
    // Within a query the same document is only read once, even if the server allows no caching.
    if (known && (known.lastUse === query || known.freshUntil > Date.now())) {
      known.lastUse = query;
      return bindTo(await known.opened, context);
    }
    const entry = { url, opened: undefined as unknown as Promise<Kept>, freshUntil: Number.POSITIVE_INFINITY, lastUse: query };
    entry.opened = (async () => {
      const [opened, headers] = await this.#identify(url, type, context, allowFiles);
      entry.freshUntil = Date.now() + freshness(headers);
      return opened;
    })();
    entry.opened.catch(() => this.#documents.delete(key));
    this.#documents.delete(key);
    if (this.#documents.size >= KEPT_DOCUMENTS) this.#documents.delete(this.#documents.keys().next().value!);
    this.#documents.set(key, entry);
    return bindTo(await entry.opened, context);
  }

  #key(parts: unknown[], context: QueryContext): string {
    return JSON.stringify([...parts, ...IDENTITY_OPTIONS.map((option) => this.#identity(context[option]))]);
  }

  #identity(option: unknown): unknown {
    if ((typeof option !== 'object' && typeof option !== 'function') || option === null) return option;
    if (option instanceof Date) return option.toISOString();
    let id = this.#objectIds.get(option);
    if (id === undefined) this.#objectIds.set(option, id = this.#nextObjectId++);
    return { object: id };
  }

  #endpoint(description: ConstructorParameters<typeof EndpointSource>[1]): Kept {
    return (id, factory, context) =>
      new EndpointSource(id, description, this.http, contextForLink(description.givenUrl, description.url, context), factory, this.#uncountable);
  }

  async #identify(url: string, type: string | undefined, context: QueryContext, allowFiles: boolean): Promise<[Kept, Headers]> {
    let document: Document;
    try {
      document = await this.#fetchDocument(url, context, allowFiles);
    } catch (error) {
      if (type === undefined && error instanceof UnreadableDocument && isSparqlServer(error.headers)) {
        return [this.#endpoint({ url, givenUrl: url }), error.headers];
      }
      throw error;
    }
    if (type === undefined && document.endpoint === undefined && !document.form && /html/.test(document.mediaType) && isSparqlServer(document.headers)) {
      document.store.free();
      return [this.#endpoint({ url, givenUrl: url }), document.headers];
    }
    const { store, headers, form, next, metadataGraph } = document;
    if (document.corrected) {
      context.log?.warn(`Invalid metadata detected in ${url}: controls are exposed under the http protocol instead of https. These have been corrected, but the server should be reconfigured with a valid base URL.`);
    }
    const asFile: Kept = (id, factory) => new StoreSource(id, store, factory);
    if (type === 'file') return [asFile, headers];
    if (document.endpoint !== undefined && type !== 'qpf' && type !== 'brtpf') {
      return [this.#endpoint({
        url: document.endpoint,
        givenUrl: url,
        queryMethod: headers.get('accept-query')?.includes('application/sparql-query') ?? false,
        directPost: headers.has('accept-post') && !headers.get('accept-post')!.includes('application/x-www-form-urlencoded'),
      }), headers];
    }
    if (form) {
      const pages = new PageCache();
      pages.add(document.url, pageOf(document));
      return [(id, factory, own) => new FragmentsSource(id, form, document.defaultGraph, document.pageSize, factory, (address) =>
        pages.get(address, () => this.#fetchPage(address, contextForLink(url, address, own)))), headers];
    }
    if (type === 'qpf' || type === 'brtpf') throw new Error(`No search form for triple patterns was found in ${url}`);

    if (next === undefined && metadataGraph === undefined) return [asFile, headers];
    // A collection in several pages.
    const parts = [contentOf(document)];
    const seen = new Set([document.url]);
    for (let page = next; page !== undefined && !seen.has(page);) {
      seen.add(page);
      const { quads, next: following } = await this.#fetchPage(page, contextForLink(url, page, context));
      parts.push(quads);
      page = following;
    }
    const merged = await storeOf(...parts);
    return [(id, factory) => new StoreSource(id, merged, factory), headers];
  }

  async #fetchPage(url: string, context: QueryContext): Promise<Page> {
    return pageOf(await this.#fetchDocument(url, context, false));
  }

  async #fetchDocument(address: string, context: QueryContext, allowFiles: boolean): Promise<Document> {
    try {
      const isHttp = /^https?:/i.test(address);
      if (!isHttp) return await this.#readFile(address, context, allowFiles);
      const { url, httpAuth } = splitCredentials(address);
      return await this.#request(url, httpAuth === undefined ? context : { ...context, httpAuth });
    } catch (error) {
      if (!context.lenient) throw error;
      if ((error as Error).name !== 'AbortError') context.log?.warn((error as Error).message, { url: address });
      return { store: await SparqStore.empty(), mediaType: '', url: address, headers: new Headers() };
    }
  }

  async #request(address: string, context: QueryContext): Promise<Document> {
    const response = await this.http.fetch(address, { headers: { accept: acceptHeader(await readableMediaTypes()) } }, context);
    if (response.status !== 200) {
      const body = response.body ? await response.text() : 'empty response';
      throw new Error(`Could not retrieve ${address} (HTTP status ${response.status}):\n${body}`);
    }
    return this.#read(response, address, context);
  }

  async #read(response: Response, address: string, context: QueryContext): Promise<Document> {
    // After a redirect, relative IRIs count from the new address.
    const url = response.url ? new URL(response.url, address).href : address;
    const { headers } = response;
    const contentType = headers.get('content-type') ?? '';
    const given = /^[^ ;]*/.exec(contentType)![0].toLowerCase();
    const mediaType = given === '' || given === 'text/plain' || given === 'application/octet-stream' ? mediaTypeOfPath(url) : given;
    let store: SparqStore;
    try {
      if (mediaType === undefined) {
        throw new Error(contentType
          ? `Could not determine the media type of ${url} from its content type (${contentType}) or the extension of its URL`
          : `Could not determine the media type of ${url}, as it has no content type, and the extension of its URL is not recognized`);
      }
      store = await readDocument((response.body ?? '') as Body, mediaType, {
        baseIRI: url,
        name: url,
        loadContext: (contextUrl) => this.jsonLdContext(contextUrl, url, context),
        linkedContext: linkTo(headers.get('link'), 'http://www.w3.org/ns/json-ld#context'),
      });
    } catch (error) {
      await response.body?.cancel().catch(() => undefined);
      throw new UnreadableDocument((error as Error).message, headers, { cause: error });
    }
    const hypermedia = readHypermedia(store, url);
    if (isTriplesOnly(mediaType)) delete hypermedia.metadataGraph;
    return { ...hypermedia, store, mediaType, url, headers };
  }

  async #readFile(address: string, context: QueryContext, allowFiles: boolean): Promise<Document> {
    if (!this.readFile) {
      throw new Error(`Dereferencing failed: none of the configured actors were able to handle ${address}`);
    }
    if (!allowFiles) throw new Error(`Dereferencing the local file '${address}' is not allowed within this scope. `);
    const { body, url } = await this.readFile(address);
    const mediaType = mediaTypeOfPath(address);
    if (mediaType === undefined) {
      throw new Error(`Could not determine the media type of ${url}, as it has no content type, and the extension of its URL is not recognized`);
    }
    const store = await readDocument(body, mediaType, {
      baseIRI: context.fileBaseIRI ?? url,
      name: url,
      loadContext: (contextUrl) => this.jsonLdContext(contextUrl, contextUrl, context),
    });
    return { store, mediaType, url, headers: new Headers({ 'cache-control': 'no-store' }) };
  }

  /** Fetches a JSON-LD context that the document at another URL needs. */
  jsonLdContext(url: string, documentUrl: string, outer: QueryContext): Promise<unknown> {
    const context = contextForLink(documentUrl, url, outer);
    const key = this.#key([url], context);
    let loaded = this.#jsonLdContexts.get(key)?.loaded;
    if (!loaded) {
      loaded = (async () => {
        const response = await this.http.fetch(url, { headers: { accept: 'application/ld+json' } }, context);
        if (!response.ok) throw new Error(`Could not retrieve ${url} (HTTP status ${response.status})`);
        return JSON.parse(await response.text()) as unknown;
      })();
      loaded.catch(() => this.#jsonLdContexts.delete(key));
      if (this.#jsonLdContexts.size >= KEPT_DOCUMENTS) this.#jsonLdContexts.delete(this.#jsonLdContexts.keys().next().value!);
      this.#jsonLdContexts.set(key, { url, loaded });
    }
    return loaded;
  }
}

/** The server answered, but not with RDF. */
class UnreadableDocument extends Error {
  constructor(message: string, readonly headers: Headers, options: ErrorOptions) {
    super(message, options);
  }
}

/** What a source is, without the options around it. */
export function sourceValue(source: SourceType): unknown {
  return typeof source === 'object' && 'value' in source && !isRdfJsSource(source) ? source.value : source;
}

/** The quads of a document, without those that are about the document itself. */
function contentOf({ store, metadataGraph }: Document): RDF.Quad[] {
  const quads = [...flat(new StoreSource('', store, defaultFactory).match(EVERYTHING))];
  return metadataGraph === undefined ? quads : quads.filter(({ graph }) => graph.value !== metadataGraph);
}

/** Takes the quads of a page out of the memory of the engine. */
function pageOf(document: Document): Page {
  const { store, ...hypermedia } = document;
  try {
    return { ...hypermedia, quads: contentOf(document) };
  } finally {
    store.free();
  }
}

function bindTo(kept: Kept, context: QueryContext): Opened {
  return (id, factory) => kept(id, factory, context);
}

function isSparqlServer(headers: Headers): boolean {
  return SPARQL_SERVERS.test(headers.get('server') ?? '');
}

function* flat<T>(batches: Iterable<Iterable<T>>): Generator<T> {
  for (const batch of batches) yield* batch;
}

function definedOnly<T extends object>(value: T): T {
  return Object.fromEntries(Object.entries(value).filter(([, entry]) => entry !== undefined)) as T;
}

/** For how many milliseconds a response may be used again without asking the server. */
function freshness(headers: Headers): number {
  const control = headers.get('cache-control')?.toLowerCase() ?? '';
  if (/no-store|no-cache/.test(control) || headers.get('vary') === '*') return 0;
  const maxAge = /max-age=(\d+)/.exec(control)?.[1];
  if (maxAge !== undefined) return Math.max(0, Number(maxAge) - Number(headers.get('age') ?? 0)) * 1000;
  const expires = Date.parse(headers.get('expires') ?? '');
  return Number.isNaN(expires) ? 0 : Math.max(0, expires - Date.now());
}
