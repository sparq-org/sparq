/** SPARQL endpoints: as the source of a whole query, and as one of several sources. */
import type * as RDF from '@rdfjs/types';
import { SparqlJsonRowsParser } from '@sparq-org/sparq';
import type { Operation } from '../algebra.js';
import type { HttpClient } from '../http.js';
import { readDocument } from '../rdf.js';
import type { JsonRow } from '../rows.js';
import { originalText, writeQuery } from '../sparql.js';
import { TermReader, type TermFactory } from '../terms.js';
import type { QueryContext } from '../types.js';
import { parseXmlResults } from '../xml-results.js';
import { StoreSource } from './memory.js';
import { hasBlankNode, patternQuery, rowToQuad } from './pattern-query.js';
import { matches, patternKey, type Endpoint, type Position, type QuadPattern, type Row, type Source } from './source.js';

const RESULTS = 'application/sparql-results+json;q=1.0,application/sparql-results+xml;q=0.7';
/** Queries longer than this are sent in the body of a POST request. */
const MAX_GET_LENGTH = 600;
/** Public endpoints cut long results at a round number, so such a result may have more pages. */
const PAGE_MULTIPLE = 1000;
const COUNT_TIMEOUT = 3000;
/** For how long an endpoint that failed to count is not asked again. */
const COUNT_PAUSE = 3_600_000;
/** How many values go in one query, and how many of these queries run at the same time. */
const VALUES_PER_QUERY = 100;
const PARALLEL_QUERIES = 4;

export interface EndpointDescription {
  /** Where queries go, according to the service description. */
  url: string;
  /** The URL that the caller gave, for when the service description is wrong. */
  givenUrl: string;
  /** Whether the endpoint takes the HTTP method QUERY. */
  queryMethod?: boolean;
  /** Whether POST needs the bare query instead of a form. */
  directPost?: boolean;
}

export class EndpointSource implements Source, Endpoint {
  readonly lookupCost = 2;
  readonly endpoint = this;
  /** Reads the results of whole queries, whose blank nodes then say that they are from this source. */
  readonly #terms: TermReader;
  /** Reads quads. As for every source, their blank nodes have the labels that they have here. */
  readonly #ownTerms: TermReader;
  readonly #counts = new Map<string, Promise<number | undefined>>();
  readonly #description: EndpointDescription;

  constructor(
    readonly id: string,
    description: EndpointDescription,
    private readonly http: HttpClient,
    private readonly context: QueryContext,
    factory: TermFactory,
    /** Endpoints that failed to count, and until when not to ask them again. Queries share it. */
    private readonly uncountable: Map<string, number>,
  ) {
    this.#description = { ...description };
    this.#terms = new TermReader(factory, (label) => ({ source: id, label }));
    this.#ownTerms = new TermReader(factory, () => undefined);
  }

  get url(): string {
    return this.#description.url;
  }

  // --- Whole queries ---------------------------------------------------------------------------

  async* select(operation: Operation): AsyncIterable<Row[]> {
    for await (const rows of this.#rows(originalText(operation) ?? writeQuery(operation, this.context.baseIRI))) {
      yield rows.map((row) => new Map(Object.entries(row).map(([name, term]) => [name, this.#terms.read(term)])));
    }
  }

  async ask(operation: Operation): Promise<boolean> {
    const response = await this.#send(originalText(operation) ?? writeQuery(operation, this.context.baseIRI), RESULTS);
    const text = await response.text();
    if (mediaTypeOf(response) === 'application/sparql-results+xml') return parseXmlResults(text).boolean === true;
    return (JSON.parse(text) as { boolean?: unknown }).boolean === true;
  }

  async* quads(operation: Operation): AsyncIterable<Iterable<RDF.Quad>> {
    const response = await this.#send(originalText(operation) ?? writeQuery(operation, this.context.baseIRI), 'text/turtle');
    const store = await readDocument(response.body ?? '', mediaTypeOf(response), {
      baseIRI: this.url,
      name: this.url,
      loadContext: async (url) => (await this.http.fetch(url, { headers: { accept: 'application/ld+json' } }, this.context)).json(),
    });
    try {
      const { factory } = this.#terms;
      const quads = new StoreSource(this.id, store, factory)
        .match({ subject: undefined, predicate: undefined, object: undefined, graph: factory.defaultGraph() });
      for await (const batch of quads) {
        yield Array.from(batch, ({ subject, predicate, object }) => factory.quad(
          this.#terms.scope(subject, this.id) as RDF.Quad_Subject,
          predicate,
          this.#terms.scope(object, this.id) as RDF.Quad_Object,
        ));
      }
    } finally {
      store.free();
    }
  }

  // --- Quads of a pattern ----------------------------------------------------------------------

  async* match(pattern: QuadPattern): AsyncIterable<RDF.Quad[]> {
    yield* this.#quads(pattern);
  }

  async* matchMany(pattern: QuadPattern, position: Position, values: readonly RDF.Term[]): AsyncIterable<RDF.Quad[]> {
    const blank = values.filter(hasBlankNode);
    // A query can't name a blank node of the endpoint, so ask for all quads and look at the labels.
    if (blank.length > 0) {
      const wanted = new Set(blank.map((term) => patternKey({ ...pattern, [position]: term })));
      for await (const quads of this.#quads(pattern)) {
        yield quads.filter((quad) => wanted.has(patternKey({ ...pattern, [position]: quad[position] })));
      }
    }
    const plain = blank.length > 0 ? values.filter((term) => !hasBlankNode(term)) : values;
    const chunks: (readonly RDF.Term[])[] = [];
    for (let start = 0; start < plain.length; start += VALUES_PER_QUERY) chunks.push(plain.slice(start, start + VALUES_PER_QUERY));
    for (let start = 0; start < chunks.length; start += PARALLEL_QUERIES) {
      yield* await Promise.all(chunks.slice(start, start + PARALLEL_QUERIES).map(async (terms) => {
        const quads: RDF.Quad[] = [];
        for await (const batch of this.#quads(pattern, { position, terms })) quads.push(...batch);
        return quads;
      }));
    }
  }

  async* #quads(pattern: QuadPattern, values?: { position: Position; terms: readonly RDF.Term[] }): AsyncIterable<RDF.Quad[]> {
    const { query, exact } = patternQuery(pattern, values);
    let offset = 0;
    for (let pageSize = 0; ;) {
      let count = 0;
      for await (const rows of this.#rows(offset === 0 ? query : `${query} OFFSET ${offset} LIMIT ${pageSize}`)) {
        count += rows.length;
        const quads = rows.map((row) => rowToQuad(row, pattern, this.#ownTerms));
        yield exact ? quads : quads.filter((quad) => matches(pattern, quad));
      }
      const full = pageSize === 0 ? count > 0 && count % PAGE_MULTIPLE === 0 : count === pageSize;
      if (!full) return;
      offset += count;
      pageSize = count;
    }
  }

  count(pattern: QuadPattern): Promise<number | undefined> {
    const key = patternKey(pattern);
    let count = this.#counts.get(key);
    if (!count) {
      count = (this.uncountable.get(this.url) ?? 0) > Date.now() ? Promise.resolve(undefined) : this.#count(pattern);
      this.#counts.set(key, count);
    }
    return count;
  }

  async #count(pattern: QuadPattern): Promise<number | undefined> {
    const { query } = patternQuery(pattern);
    const timeout = Math.min(this.context.httpTimeout || COUNT_TIMEOUT, COUNT_TIMEOUT);
    try {
      const context = { ...this.context, httpTimeout: timeout, httpBodyTimeout: true };
      for await (const [row] of this.#rows(query.replace('SELECT *', 'SELECT (COUNT(*) AS ?count)'), context)) {
        const count = Number.parseInt(String(row?.count?.value ?? ''), 10);
        if (!Number.isNaN(count)) return count;
      }
    } catch (error) {
      if (this.context.httpAbortSignal?.aborted) throw error;
      if (!this.uncountable.has(this.url)) {
        this.context.log?.warn(`Not sending COUNT queries to ${this.url} for ${COUNT_PAUSE} ms, as one failed or took longer than ${timeout} ms`);
      }
      this.uncountable.set(this.url, Date.now() + COUNT_PAUSE);
    }
    return undefined;
  }

  async exist(patterns: readonly QuadPattern[]): Promise<boolean[]> {
    const fields = patterns.map((pattern, index) => `(EXISTS { ${patternQuery(pattern).body} } AS ?e${index})`);
    try {
      for await (const [row] of this.#rows(`SELECT ${fields.join(' ')} WHERE { }`)) {
        if (row) return patterns.map((_, index) => row[`e${index}`]?.value !== 'false');
      }
    } catch (error) {
      if (this.context.httpAbortSignal?.aborted) throw error;
    }
    // Without an answer, the patterns themselves have to be asked for.
    return patterns.map(() => true);
  }

  async* graphs(): AsyncIterable<RDF.Term> {
    for await (const rows of this.#rows('SELECT DISTINCT ?g WHERE { GRAPH ?g { ?s ?p ?o } }')) for (const row of rows) yield this.#ownTerms.read(row.g!);
  }

  // --- Requests --------------------------------------------------------------------------------

  async* #rows(query: string, context = this.context): AsyncIterable<JsonRow[]> {
    const response = await this.#send(query, RESULTS, context);
    if (mediaTypeOf(response) === 'application/sparql-results+xml') {
      yield parseXmlResults(await response.text()).rows;
      return;
    }
    const parser = new SparqlJsonRowsParser();
    const decoder = new TextDecoder();
    for await (const chunk of chunksOf(response.body)) {
      const rows = parser.push(decoder.decode(chunk, { stream: true }));
      if (rows.length > 0) yield rows;
    }
  }

  async #send(query: string, accept: string, context = this.context): Promise<Response> {
    const { queryMethod, directPost } = this.#description;
    const getUrl = `${this.url}${this.url.includes('?') ? '&' : '?'}query=${encodeURIComponent(query)}`;
    let response: Response;
    if (queryMethod) {
      response = await this.#fetch(this.url, { method: 'QUERY', headers: { accept, 'content-type': 'application/sparql-query' }, body: query }, context);
      if (response.status === 405 || response.status === 501) {
        this.#description.queryMethod = false;
        await response.body?.cancel();
        return this.#send(query, accept, context);
      }
    } else if (getUrl.length < MAX_GET_LENGTH) {
      response = await this.#fetch(getUrl, { method: 'GET', headers: { accept } }, context);
    } else if (directPost) {
      response = await this.#fetch(this.url, { method: 'POST', headers: { accept, 'content-type': 'application/sparql-query' }, body: query }, context);
    } else {
      const headers = { accept, 'content-type': 'application/x-www-form-urlencoded' };
      response = await this.#fetch(this.url, { method: 'POST', headers, body: new URLSearchParams({ query }) }, context);
    }
    return this.#check(response);
  }

  async #fetch(url: string, init: RequestInit, context = this.context): Promise<Response> {
    const response = await this.http.fetch(url, init, context);
    const { givenUrl, url: described } = this.#description;
    if (response.status !== 404 || givenUrl === described) return response;
    context.log?.warn(`Encountered a 404 when requesting ${described} according to the service description of ${givenUrl}. Using ${givenUrl} instead.`);
    this.#description.url = givenUrl;
    await response.body?.cancel();
    return this.http.fetch(`${givenUrl}${url.slice(described.length)}`, init, context);
  }

  async #check(response: Response): Promise<Response> {
    if (response.ok) return response;
    const body = response.body ? await response.text() : 'empty response';
    throw new Error(`Invalid SPARQL endpoint response from ${this.url.split('?')[0]} (HTTP status ${response.status}):\n${body}`);
  }
}

function mediaTypeOf(response: Response): string {
  return (response.headers.get('content-type') ?? '').split(';')[0]!.trim().toLowerCase();
}

async function* chunksOf(body: Response['body']): AsyncIterable<Uint8Array> {
  if (!body) return;
  const reader = (body as ReadableStream<Uint8Array>).getReader();
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) return;
      yield value;
    }
  } finally {
    await reader.cancel().catch(() => undefined);
  }
}
