/**
 * The types of the public API. They have the same shape as those of `@comunica/types`, so a value
 * of one can be used as the other, without this package depending on Comunica.
 */
import type * as RDF from '@rdfjs/types';
import type { SparqStore } from '@sparq-org/sparq';
import type { AsyncIterator } from 'asynciterator';
import type { Algebra } from './algebra.js';

export type BindingsStream = AsyncIterator<RDF.Bindings> & RDF.ResultStream<RDF.Bindings>;
export type QuadStream = AsyncIterator<RDF.Quad> & RDF.ResultStream<RDF.Quad>;

/** Anything that Comunica takes as a source, or one of sparq's own stores. */
export type SourceType =
  | string
  | RDF.Source
  | RDF.Store
  | RDF.DatasetCore
  | SparqStore
  | SourceObject;

export interface SourceObject {
  /** `file`, `sparql`, `qpf`, `hypermedia`, `serialized`, `rdfjs` or `compositefile`. Found out if left out. */
  type?: string;
  value: unknown;
  /** The format of a `serialized` source. */
  mediaType?: string;
  baseIRI?: string;
  /** Options that apply to this source only, such as `fetch`. */
  context?: unknown;
}

export interface Logger {
  trace(message: string, data?: unknown): void;
  debug(message: string, data?: unknown): void;
  info(message: string, data?: unknown): void;
  warn(message: string, data?: unknown): void;
  error(message: string, data?: unknown): void;
  fatal(message: string, data?: unknown): void;
  flush?(): void;
}

export type ExtensionFunction = (args: RDF.Term[]) => Promise<RDF.Term> | RDF.Term;

export interface ExtensionAggregate {
  put(args: RDF.Term[]): void | Promise<void>;
  result(): RDF.Term | undefined | Promise<RDF.Term | undefined>;
}

export interface ServiceExecutor {
  execute(
    operation: Algebra.Service,
    bindings: RDF.Bindings | undefined,
    context: unknown,
  ): Promise<BindingsStream | Iterable<RDF.Bindings>>;
}

export interface QueryContext {
  sources?: SourceType[];
  destination?: SourceType;
  initialBindings?: RDF.Bindings;
  queryFormat?: RDF.QueryFormat;
  baseIRI?: string;
  fileBaseIRI?: string;
  log?: Logger;
  queryTimestamp?: Date;
  /** When the query started, on the clock of `performance.now()`. For the result format `stats`. */
  queryTimestampHighResolution?: number;
  lenient?: boolean;
  readOnly?: boolean;
  unionDefaultGraph?: boolean;
  dereferenceFromNamed?: boolean;
  dereferenceFromNamedConflictMode?: (quad: RDF.Quad) => 'error' | 'preferNamed' | 'keepSource';
  distinctConstruct?: boolean;
  invalidateCache?: boolean;
  explain?: ExplainMode;
  dataFactory?: RDF.DataFactory;
  rdfSerializationPrefixes?: Record<string, string>;

  extensionFunctions?: Record<string, ExtensionFunction>;
  extensionFunctionCreator?: (name: RDF.NamedNode) => ExtensionFunction | null | undefined | Promise<ExtensionFunction | null | undefined>;
  extensionAggregators?: Record<string, () => ExtensionAggregate>;
  extensionAggregatorCreator?: (name: RDF.NamedNode) => (() => ExtensionAggregate) | undefined;
  serviceExecutors?: Record<string, ServiceExecutor>;
  serviceExecutorCreator?: (name: RDF.NamedNode) => ServiceExecutor | undefined;
  serviceAllowFileTargets?: boolean;
  serviceAllowVariableTargets?: boolean;

  fetch?: typeof fetch;
  httpAuth?: string;
  httpIncludeCredentials?: boolean;
  httpTimeout?: number;
  httpBodyTimeout?: boolean;
  httpRetryCount?: number;
  httpRetryDelayFallback?: number;
  httpRetryDelayLimit?: number;
  httpRetryStatusCodes?: number[];
  httpRetryBodyCount?: number;
  httpRetryBodyDelayFallback?: number;
  httpRetryBodyAllowUnsafe?: boolean;
  httpAbortSignal?: AbortSignal;
  httpProxyHandler?: { getProxy(request: { url: string; init?: RequestInit }): Promise<{ url: string; init?: RequestInit }> };
  recoverBrokenLinks?: boolean;
  datetime?: Date;
}

/** The text of a query, or its algebra: an `Operation`, also one that another package made. */
export type QueryFormat = string | { type: string; subType?: string };

/** The number of results, which is only an estimate unless the whole result is known. */
export interface Cardinality {
  type: 'exact' | 'estimate';
  value: number;
}

export interface BindingsMetadata {
  cardinality: Cardinality;
  variables: RDF.Variable[];
}

export interface QuadsMetadata {
  cardinality: Cardinality;
}

export interface QueryBindings {
  resultType: 'bindings';
  execute(): Promise<BindingsStream>;
  metadata(): Promise<any>;
  context?: any;
}

export interface QueryQuads {
  resultType: 'quads';
  execute(): Promise<QuadStream>;
  metadata(): Promise<any>;
  context?: any;
}

export interface QueryBoolean {
  resultType: 'boolean';
  execute(): Promise<boolean>;
  context?: any;
}

export interface QueryVoid {
  resultType: 'void';
  execute(): Promise<void>;
  context?: any;
}

export type QueryType = QueryBindings | QueryQuads | QueryBoolean | QueryVoid;

export type ExplainMode = 'parsed' | 'logical' | 'query' | 'physical' | 'physical-stats' | 'physical-json';

export interface QueryExplained {
  explain: true;
  type: ExplainMode;
  data: any;
}

export interface QuadUpdate {
  quadStreamInsert?: AsyncIterator<RDF.Quad>;
  quadStreamDelete?: AsyncIterator<RDF.Quad>;
  deleteGraphs?: {
    graphs: RDF.DefaultGraph | 'NAMED' | 'ALL' | RDF.NamedNode[];
    requireExistence: boolean;
    dropGraphs: boolean;
  };
  createGraphs?: {
    graphs: RDF.NamedNode[];
    requireNonExistence: boolean;
  };
}
