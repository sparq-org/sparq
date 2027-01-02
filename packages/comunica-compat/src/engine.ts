/** The query engine: the public methods, and the steps from a query to its result. */
import type * as RDF from '@rdfjs/types';
import type { AsyncIterator } from 'asynciterator';
import { expandNodes, make, mapChildren, resultTypeOf, visit, type Expression, type Operation } from './algebra.js';
import { BatchIterator } from './bindings.js';
import { readContext } from './context.js';
import {
  EndpointDestination, RdfJsDestination, ResourceDestination, StoreDestination,
  type Destination, type GraphChoice,
} from './destination.js';
import { Evaluator, Functions, toBindings, type Environment, type Solutions } from './evaluate.js';
import { explainPlan } from './explain.js';
import { HttpClient, splitCredentials } from './http.js';
import { applyInitialBindings } from './initial-bindings.js';
import type { DatasetView } from './loader.js';
import { distinctQuads, selectQuads, splitQuery } from './query.js';
import { readDocument, type Body } from './rdf.js';
import { resultMediaTypeFormats, resultMediaTypes, writeResult } from './results.js';
import { NamedGraphSource, readStream, StoreSource, isRdfJsSource } from './sources/memory.js';
import { SourceResolver, sourceValue, type FileReader } from './sources/resolve.js';
import type { Row, Source } from './sources/source.js';
import { parseQuery, writeQuery } from './sparql.js';
import { defaultFactory, type TermFactory } from './terms.js';
import type {
  BindingsMetadata, BindingsStream, Cardinality, ExplainMode, QuadsMetadata, QuadStream, QuadUpdate, QueryBindings, QueryBoolean,
  QueryContext, QueryExplained, QueryFormat, QueryQuads, QueryType, QueryVoid, SourceObject, SourceType,
} from './types.js';
import { applyChanges, runUpdate } from './update.js';

/** A query with everything that was found out before it runs. */
interface Prepared {
  readonly context: QueryContext;
  readonly factory: TermFactory;
  readonly operation: Operation;
  readonly view: DatasetView;
  readonly environment: Environment;
}

type AnyContext = Record<string, any> | { toJS(): Record<string, unknown> };

export class QueryEngine {
  readonly #http = new HttpClient();
  readonly #sources: SourceResolver;

  /** @param readFile Reads local files. The engine of `./file` gives it, this one refuses files. */
  constructor(readFile?: FileReader) {
    this.#sources = new SourceResolver(this.#http, readFile);
  }

  // --- Queries ---------------------------------------------------------------------------------

  /** Runs a SELECT query. */
  async queryBindings(query: QueryFormat, context?: AnyContext): Promise<BindingsStream> {
    return (await this.#queryOf<QueryBindings>('bindings', query, context)).execute();
  }

  /** Runs a CONSTRUCT or DESCRIBE query. */
  async queryQuads(query: QueryFormat, context?: AnyContext): Promise<QuadStream> {
    return (await this.#queryOf<QueryQuads>('quads', query, context)).execute();
  }

  /** Runs an ASK query. */
  async queryBoolean(query: QueryFormat, context?: AnyContext): Promise<boolean> {
    return (await this.#queryOf<QueryBoolean>('boolean', query, context)).execute();
  }

  /** Runs an update. */
  async queryVoid(query: QueryFormat, context?: AnyContext): Promise<void> {
    return (await this.#queryOf<QueryVoid>('void', query, context)).execute();
  }

  async #queryOf<T extends QueryType>(expected: T['resultType'], query: QueryFormat, context?: AnyContext): Promise<T> {
    const result = await this.query(query, context);
    if (result.resultType === expected) return result as T;
    throw new Error(`Query result type '${expected}' was expected, while '${result.resultType}' was found.`);
  }

  /** Prepares a query of any kind. It runs when `execute()` of the result is called. */
  async query(query: QueryFormat, context?: AnyContext): Promise<QueryType> {
    const output = await this.queryOrExplain(query, context);
    if ('explain' in output) throw new Error('Tried to explain a query when in query-only mode');
    return output;
  }

  async explain(query: QueryFormat, context: AnyContext, mode: ExplainMode): Promise<QueryExplained> {
    return await this.queryOrExplain(query, { ...readContext(context), explain: mode }) as QueryExplained;
  }

  async queryOrExplain(query: QueryFormat, rawContext?: AnyContext): Promise<QueryType | QueryExplained> {
    const given = await this.#context(rawContext);
    const { operation: parsed, baseIRI } = this.#parse(query, given);
    if (given.explain === 'parsed') return { explain: true, type: 'parsed', data: parsed };
    const context = baseIRI === undefined ? given : { ...given, baseIRI };

    const prepared = await this.#prepare(parsed, context);
    switch (context.explain) {
      case undefined:
        return this.#result(prepared, rawContext);
      case 'logical':
        return { explain: true, type: 'logical', data: prepared.operation };
      case 'query':
        return { explain: true, type: 'query', data: writeQuery(prepared.operation) };
      default:
        return { explain: true, type: context.explain, data: await explainPlan(context.explain, prepared, this.#result(prepared, rawContext)) };
    }
  }

  async #context(rawContext: AnyContext | undefined): Promise<QueryContext> {
    const context = readContext(rawContext);
    if (context.invalidateCache) await this.invalidateHttpCache();
    return context;
  }

  #parse(query: QueryFormat, context: QueryContext): { operation: Operation; baseIRI?: string } {
    Functions.check(context);
    if (typeof query !== 'string') return { operation: expandNodes(query as Operation, factoryOf(context)) };
    const { language } = context.queryFormat ?? { language: 'sparql' };
    if (language !== 'sparql') {
      throw new Error(`Query parsing failed: none of the configured parsers were able to parse the query in language "${language}"`);
    }
    const aggregate = Functions.aggregateLookup(context);
    return parseQuery(query, {
      ...(context.baseIRI === undefined ? {} : { baseIRI: context.baseIRI }),
      factory: factoryOf(context),
      ...(aggregate ? { isAggregate: (iri: string) => aggregate(defaultFactory.namedNode(iri)) !== undefined } : {}),
    });
  }

  async #prepare(parsed: Operation, context: QueryContext): Promise<Prepared> {
    const factory = factoryOf(context);
    const bound = context.initialBindings ? applyInitialBindings(parsed, context.initialBindings, factory) : parsed;
    let { operation, view } = splitQuery(bound);
    const given = context.sources ?? [];
    let sources: Source[];
    const elsewhere = context.destination !== undefined && !given.map(sourceValue).includes(sourceValue(context.destination));
    if (elsewhere && !readsSources(operation)) {
      // Such an update only writes, so it doesn't matter whether its sources exist.
      sources = [];
    } else if (context.dereferenceFromNamed && (view.defaultGraphs || view.namedGraphs)) {
      sources = await this.#withDataset(given, view, context, factory);
      view = {};
    } else {
      sources = await this.#sources.all(given, context, factory);
    }
    if (context.unionDefaultGraph) view = { ...view, unionDefaultGraph: true };

    const isEndpoint = sources.length === 1 && sources[0]!.endpoint !== undefined;
    // Parts of a query can run one after the other, and still have to agree on the time.
    if (context.queryTimestamp || !isEndpoint) operation = withTime(operation, context.queryTimestamp ?? new Date(), factory);
    if (sources.length === 0) requireNoData(operation);

    const functions = await Functions.collect(operation, context, isEndpoint);
    return {
      context,
      factory,
      operation,
      view,
      environment: {
        context,
        factory,
        sources,
        functions,
        service: (name) => this.#sources.service(name.value, given, context, factory),
      },
    };
  }

  /** The sources of a query whose FROM clauses name documents to read. */
  async #withDataset(given: readonly SourceType[], view: DatasetView, context: QueryContext, factory: TermFactory): Promise<Source[]> {
    const named = view.namedGraphs ?? [];
    const [sources, graphs] = await Promise.all([
      this.#sources.all([...given, ...(view.defaultGraphs ?? []).map(({ value }) => value)], context, factory),
      Promise.all(named.map(async ({ value }) => (await this.#sources.all([value], context, factory))[0]!)),
    ]);
    const mode = context.dereferenceFromNamedConflictMode ?? (() => 'error' as const);
    return [
      ...sources,
      ...graphs.map((source, index) => new NamedGraphSource(String(sources.length + index), source, named[index]!, factory, mode)),
    ];
  }

  // --- Results ---------------------------------------------------------------------------------

  #result(prepared: Prepared, rawContext: AnyContext | undefined): QueryType {
    const { operation } = prepared;
    const shared = rawContext === undefined ? {} : { context: rawContext };
    switch (resultTypeOf(operation)) {
      case 'bindings':
        return { ...shared, ...this.#bindings(prepared) };
      case 'quads':
        return { ...shared, ...this.#quads(prepared) };
      case 'boolean':
        return { ...shared, resultType: 'boolean', execute: once(async () => {
          const result = await this.#evaluator(prepared).ask(operation);
          prepared.context.log?.flush?.();
          return result;
        }) };
      default: {
        if (prepared.context.readOnly) throw new Error('Attempted a write operation in read-only mode');
        return { ...shared, resultType: 'void', execute: once(async () => {
          await this.#update(prepared);
          prepared.context.log?.flush?.();
        }) };
      }
    }
  }

  #evaluator({ environment, view }: Prepared): Evaluator {
    return new Evaluator(environment, view);
  }

  #bindings(prepared: Prepared): QueryBindings {
    const { operation, factory, context } = prepared;
    const solutions = once(() => this.#evaluator(prepared).select(operation));
    let read = 0;
    let state: 'open' | 'finished' | 'stopped' = 'open';
    const count = counter(solutions, () => ({ read, state }));
    return {
      resultType: 'bindings',
      execute: once(async () => {
        const found = await solutions();
        const stream = new BatchIterator<Row, RDF.Bindings>(found.rows(), (row) => {
          read++;
          return toBindings(row, factory);
        }, (complete) => {
          state = complete ? 'finished' : 'stopped';
          found.release();
          context.log?.flush?.();
        });
        return stream as unknown as BindingsStream;
      }),
      metadata: async (): Promise<BindingsMetadata> => {
        const { variables } = await solutions();
        const cardinality = await count();
        return Object.defineProperties({}, {
          cardinality: { enumerable: true, get: cardinality },
          variables: { enumerable: true, value: [...variables] },
        }) as BindingsMetadata;
      },
    };
  }

  #quads(prepared: Prepared): QueryQuads {
    const { operation, factory, context } = prepared;
    let read = 0;
    let finished = false;
    return {
      resultType: 'quads',
      execute: once(async () => {
        const { batches, release } = await selectQuads(operation, this.#evaluator(prepared), factory);
        const distinct = context.distinctConstruct ? distinctQuads() : undefined;
        const parts = !distinct ? batches : (async function* () {
          for await (const batch of batches) yield distinct(batch);
        })();
        const stream = new BatchIterator<RDF.Quad>(parts, (quad) => {
          read++;
          return quad;
        }, (complete) => {
          finished = complete;
          release();
          context.log?.flush?.();
        });
        return stream as unknown as QuadStream;
      }),
      metadata: async (): Promise<QuadsMetadata> => ({
        cardinality: finished ? { type: 'exact', value: read } : { type: 'estimate', value: Number.POSITIVE_INFINITY },
      }),
    };
  }

  // --- Updates ---------------------------------------------------------------------------------

  async #update({ context, environment, operation }: Prepared): Promise<void> {
    const { destination, value, url } = await this.#destination(context);
    const position = [...new Set((context.sources ?? []).map(sourceValue))].indexOf(value);
    try {
      await runUpdate(operation, {
        ...environment,
        destination,
        destinationSource: position < 0 ? undefined : String(position),
        load: (address, silent) => this.#sources.document(address, silent ? { ...context, lenient: true } : context),
      });
    } finally {
      if (url !== undefined) this.#sources.invalidate(url);
    }
  }

  /** Where an update writes: the destination of the context, or else its only source. */
  async #destination(outer: QueryContext): Promise<{ destination: Destination; value: unknown; url?: string }> {
    const target = outer.destination ?? (outer.sources?.length === 1 ? outer.sources[0] : undefined);
    const refuse = (): never => {
      throw new Error('RDF updating failed: none of the configured actors were able to handle an update');
    };
    if (target === undefined) return refuse();
    const value = sourceValue(target);
    const { type, context: own } = (value === target ? {} : target) as Partial<SourceObject>;
    const store = StoreDestination.behind(value);
    if (store) return { destination: store, value };
    if (isRdfJsSource(value)) return { destination: new RdfJsDestination(value as RDF.Store, factoryOf(outer)), value };
    if (typeof value !== 'string' || !/^https?:/i.test(value)) return refuse();

    const { url, httpAuth } = splitCredentials(value);
    const context = { ...outer, ...(httpAuth === undefined ? {} : { httpAuth }), ...readContext(own) };
    const endpoint = (address: string) => ({ destination: new EndpointDestination(address, this.#http, context), value, url });
    const resource = (address: string, patch: boolean) =>
      ({ destination: new ResourceDestination(address, patch, this.#http, context), value, url });
    if (type === 'sparql' || (type === undefined && /\/(?:sparql|update)\/?$/.test(url))) return endpoint(url);
    if (type === 'patchSparqlUpdate' || type === 'putLdp') return resource(url, type === 'patchSparqlUpdate');

    const page = await this.#sources.inspect(url, context);
    if (page.endpoint !== undefined) return endpoint(page.endpoint);
    if (page.exists && page.headers.get('accept-patch')?.includes('application/sparql-update')) return resource(page.url, true);
    if (!page.exists && page.headers.get('allow')?.toUpperCase().includes('PUT')) return resource(page.url, false);
    return refuse();
  }

  /** Changes the destination by quads and graphs instead of by an update query. */
  async updateQuads(update: QuadUpdate, rawContext?: AnyContext): Promise<void> {
    const context = await this.#context(rawContext);
    if (context.readOnly) throw new Error('Attempted a write operation in read-only mode');
    const { destination, url } = await this.#destination(context);
    const [insert, remove] = await Promise.all([collect(update.quadStreamInsert), collect(update.quadStreamDelete)]);
    const graphs = update.deleteGraphs?.graphs;
    await applyChanges({
      insert,
      delete: remove,
      clear: graphs === undefined || typeof graphs === 'string' || Array.isArray(graphs)
        ? graphs as GraphChoice | undefined
        : [graphs as RDF.DefaultGraph],
      create: update.createGraphs,
    }, destination);
    if (url !== undefined) this.#sources.invalidate(url);
    context.log?.flush?.();
  }

  // --- Other methods ---------------------------------------------------------------------------

  /** Reads a stream of text as RDF. */
  async parseRdf(
    stream: NodeJS.ReadableStream | AsyncIterable<Uint8Array | string>,
    options: AnyContext & { contentType: string; baseIRI?: string },
  ): Promise<RDF.Stream & AsyncIterator<RDF.Quad>> {
    if (!options.contentType) throw new Error('Missing \'contentType\' option while parsing.');
    const { contentType, baseIRI } = options;
    const context = await this.#context(options);
    const store = await readDocument(stream as Body, contentType, {
      baseIRI,
      name: baseIRI ?? 'a stream',
      loadContext: (url) => this.#sources.jsonLdContext(url, url, context),
    });
    const quads = new StoreSource('', store, factoryOf(context))
      .match({ subject: undefined, predicate: undefined, object: undefined, graph: undefined });
    return new BatchIterator<RDF.Quad>(quads, (quad) => quad, () => {
      store.free();
      context.log?.flush?.();
    }) as unknown as RDF.Stream & AsyncIterator<RDF.Quad>;
  }

  /** Runs a few queries over the sources, so that the engine is loaded and compiled when the first real one comes. */
  async warmup(
    context: AnyContext,
    options: { executions?: number; budget?: number; signal?: AbortSignal },
  ): Promise<{ executions: number }> {
    const { executions: limit, budget, signal } = options;
    if (limit === undefined && budget === undefined && signal === undefined) {
      throw new Error('Warming up requires a maximum number of executions, a budget, or a signal');
    }
    const start = performance.now();
    const readOnly = { ...readContext(context), readOnly: true };
    let executions = 0;
    for (;;) {
      // Lets the signal, and everything else that waits, have its turn.
      await new Promise((resolve) => setTimeout(resolve));
      if (executions >= (limit ?? Number.POSITIVE_INFINITY) || signal?.aborted) break;
      if (budget !== undefined && performance.now() - start >= budget) break;
      await (await this.queryBindings(WARMUP_QUERIES[executions % WARMUP_QUERIES.length]!, readOnly)).toArray();
      executions++;
    }
    return { executions };
  }

  /** The formats that {@link resultToString} can write. A higher number is a better choice. */
  async getResultMediaTypes(_context?: AnyContext): Promise<Record<string, number>> {
    return resultMediaTypes();
  }

  async getResultMediaTypeFormats(_context?: AnyContext): Promise<Record<string, string>> {
    return resultMediaTypeFormats();
  }

  /** Writes a result as a stream of text. */
  async resultToString(result: RDF.Query<any> | QueryType, mediaType?: string, rawContext?: AnyContext): Promise<{ data: NodeJS.ReadableStream }> {
    const context = readContext(rawContext);
    const { resultType } = result;
    const chosen = mediaType ?? (resultType === 'bindings' ? 'application/json' : resultType === 'quads' ? 'application/trig' : 'simple');
    const text = writeResult(result as QueryType, chosen, {
      prefixes: context.rdfSerializationPrefixes,
      startTime: context.queryTimestampHighResolution ?? performance.now(),
      requests: () => this.#http.requests,
    });
    const { Readable } = await import('readable-stream');
    return { data: Readable.from(text, { objectMode: false }) as unknown as NodeJS.ReadableStream };
  }

  /** Forgets what was read from a URL, or from all of them. */
  async invalidateHttpCache(url?: string, _context?: AnyContext): Promise<void> {
    this.#sources.invalidate(url);
  }
}

const WARMUP_QUERIES = [
  'SELECT * WHERE { ?s ?p ?o } LIMIT 100',
  'SELECT ?s ?o ?o2 WHERE { ?s ?p ?o. ?o ?p2 ?o2 } LIMIT 100',
  'SELECT ?p (COUNT(?s) AS ?count) WHERE { { SELECT ?s ?p WHERE { ?s ?p ?o } LIMIT 100 } } GROUP BY ?p ORDER BY DESC(?count)',
  'SELECT DISTINCT ?s WHERE { ?s ?p ?o. OPTIONAL { ?o ?p2 ?o2 } FILTER(isIRI(?s)) } LIMIT 100',
];

function factoryOf(context: QueryContext): TermFactory {
  return (context.dataFactory as TermFactory | undefined) ?? defaultFactory;
}

function once<T>(run: () => Promise<T>): () => Promise<T> {
  let result: Promise<T> | undefined;
  return () => (result ??= run());
}

async function collect(stream: AsyncIterator<RDF.Quad> | undefined): Promise<RDF.Quad[] | undefined> {
  if (!stream) return undefined;
  const quads: RDF.Quad[] = [];
  for await (const batch of readStream(stream as unknown as RDF.Stream)) for (const quad of batch) quads.push(quad);
  return quads;
}

/** Counts solutions, but only when somebody looks: it can cost as much as the query itself. */
function counter(
  solutions: () => Promise<Solutions>,
  progress: () => { read: number; state: 'open' | 'finished' | 'stopped' },
): () => Promise<() => Cardinality> {
  let known: Cardinality | undefined;
  return async () => {
    const found = await solutions();
    return () => {
      if (known) return known;
      const { read, state } = progress();
      const count = state === 'finished' ? read : state === 'open' ? found.count() : undefined;
      if (count === undefined) return { type: 'estimate', value: Number.POSITIVE_INFINITY };
      return known = { type: 'exact', value: count };
    };
  };
}

function withTime(operation: Operation, time: Date, factory: TermFactory): Operation {
  let found = false;
  visit(operation, (child) => {
    if (child.type === 'expression' && child.subType === 'operator' && child.operator === 'now') found = true;
    return !found;
  });
  if (!found) return operation;
  const now = make.term(factory.literal(time.toISOString(), factory.namedNode('http://www.w3.org/2001/XMLSchema#dateTime')));
  const rewrite = <T extends Operation>(child: T): T => {
    if (child.type === 'expression' && child.subType === 'operator' && child.operator === 'now') return now as unknown as T;
    return mapChildren(child, rewrite, rewrite as (expression: Expression) => Expression) as T;
  };
  return rewrite(operation);
}

/** Whether an update looks at the sources of the query. The others only write to the destination. */
function readsSources(operation: Operation): boolean {
  if (operation.type === 'compositeupdate') return operation.updates.some((update) => readsSources(update as Operation));
  if (operation.type === 'deleteinsert') return operation.where !== undefined;
  return !['load', 'clear', 'create', 'drop'].includes(operation.type);
}

/** A query without sources can compute, but a pattern has nothing that it could match. */
function requireNoData(operation: Operation): void {
  visit(operation, (child) => {
    if (child.type === 'service') return false;
    if (child.type === 'pattern' || child.type === 'path' || (child.type === 'bgp' && child.patterns.length > 0)) {
      const type = child.type === 'bgp' ? 'pattern' : child.type;
      throw new Error(`Query operation processing failed: none of the configured actors were able to handle the operation type ${type}`);
    }
    return true;
  });
}
