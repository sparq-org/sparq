/**
 * `SparqStore`: an RDF/JS-flavoured wrapper around the sparq wasm engine — an
 * immutable-index, dictionary-encoded in-memory store with SPARQL SELECT/ASK
 * (both evaluated natively by the engine) and SPARQL Update / quad-level
 * deltas (applied in place through the engine's delta overlay, O(batch)).
 */
import type * as RDF from '@rdfjs/types';
import { Bindings } from './bindings.js';
import { decodeUtf8, decompress, type CompressionCodec } from './decompress.js';
import { matchQuery, type MatchQuery, type MatchTerm } from './match.js';
import { checkOwlDl, normaliseOwlDlOptions, type OwlDlOptions, type OwlDlResult } from './owl-dl.js';
import {
  detectQueryForm,
  parseNTriples,
  quadsToNQuads,
  SparqlJsonRowsParser,
  termFromSparqlJson,
  type SparqlJsonTerm,
} from './sparql.js';
import { SparqSource, type SparqSourceOptions } from './source.js';
import { asResultStream, ResultStream, type SparqResultStream } from './result-stream.js';
import { DataFactory, Quad, Variable } from './terms.js';
import { init, WasmStore, WasmStoreLoader } from './wasm.js';

// [OPUS-4.8] sq-dvyi: `'jsonld'` added — the engine parses JSON-LD when the
// wasm bundle is built with the OPT-IN `jsonld` feature, which the published `@sparq-org/sparq`
// bundle and the site REPL both enable (js `build:wasm`). The JS surface accepts it like
// the other syntaxes; the default lean wasm bundle leaves that parser out (perf-gate floor).
export type RdfFormat = 'turtle' | 'ntriples' | 'nquads' | 'trig' | 'jsonld';

/**
 * [OPUS-4.8] sq-u78ol (#1117 / #1129): the output syntax {@link SparqStore.serialize} /
 * {@link SparqStore.dump} writes the store as. `'turtle'` is the default graph; `'trig'`
 * the whole dataset (named graphs as `GRAPH <g> { … }` blocks); the JSON-LD forms emit the
 * whole dataset (`'jsonld'` ≡ `'jsonld-expanded'`). Aliases (`'ttl'`, media types,
 * `'json-ld'`) are accepted by the underlying engine writer too.
 */
export type SerializeFormat =
  | 'turtle'
  | 'trig'
  | 'jsonld'
  | 'jsonld-expanded'
  | 'jsonld-flattened'
  | 'jsonld-compacted';

/**
 * [OPUS-4.8] sq-u78ol (#1117 / #1129): options for {@link SparqStore.serialize} /
 * {@link SparqStore.dump}. All optional with sensible defaults (pretty, two-space indent,
 * abbreviated IRIs, engine default prefixes).
 */
export interface SerializeOptions {
  /**
   * Indent the output (default `true`): Turtle/TriG use the sorted, blank-line-separated
   * pretty shape; JSON-LD is structurally re-indented. `false` selects the compact/minified
   * writer.
   */
  pretty?: boolean;
  /** The indent unit for the pretty writer (default `'  '`, two spaces). Ignored when `pretty` is `false`. */
  indent?: string;
  /**
   * Turtle/TriG only (default `true`): emit a sorted `@prefix` header and compact IRIs to
   * `prefix:local`. `false` keeps every IRI in full `<…>` form. Ignored for JSON-LD (form
   * selects compaction).
   */
  abbreviate?: boolean;
  /**
   * An optional caller-supplied prefix map (`[[prefix, iri], …]`) driving Turtle/TriG
   * `@prefix` compaction and the JSON-LD compacted `@context`. Omit for the engine's
   * well-known defaults (`rdf`/`rdfs`/`xsd`/`owl`/`schema`/`foaf`/`dc`/`skos`/`sh`).
   * `prefixes` from `#1129` — supply your own namespace policy to get byte-parity output.
   */
  prefixes?: ReadonlyArray<readonly [string, string]>;
}

/**
 * [OPUS-4.8] sq-pxls (#162): one SHACL validation result — the per-violation
 * shape PSS's ADR-0014 `ShaclValidator` seam consumes (a drop-in for
 * `rdf-validate-shacl`'s result records). `focusNode`/`value`/`sourceShape`
 * are N-Triples term strings (the lexical form sparq's `Term` `Display`
 * produces); `path` is a SHACL Turtle path expression;
 * `sourceConstraintComponent`/`severity` are full IRIs (e.g.
 * `http://www.w3.org/ns/shacl#Violation`); `message` is the first declared
 * `sh:message` text or a generated default. `path`/`value`/`message` are
 * `null` when the underlying result carries none.
 */
export interface ValidationResult {
  focusNode: string;
  path: string | null;
  value: string | null;
  sourceShape: string;
  sourceConstraintComponent: string;
  severity: string;
  message: string | null;
}

/**
 * [OPUS-4.8] sq-pxls (#162): a SHACL validation report — the typed parse of
 * the JSON the wasm `Store.validate` binding returns. `conforms` counts EVERY
 * result regardless of severity (the W3C-suite notion); filter `results` by
 * `severity` for a violations-only gate.
 */
export interface ValidationReport {
  conforms: boolean;
  results: ValidationResult[];
}

/** Options of {@link SparqStore.serializeFramed}. */
export interface FrameOptions {
  /** Indent the output (default `true`). */
  pretty?: boolean;
  /** The indent unit (default two spaces). */
  indent?: string;
  /**
   * Answers the remote contexts that the frame names by URL; without it they are refused.
   * It must be synchronous, so fetch the contexts first. It returns the document text, or a
   * jsonld.js-style object whose `document` is text or parsed JSON. Throw to refuse a URL.
   */
  documentLoader?: (url: string) =>
    | string
    | { document: string | object; documentUrl?: string; contentType?: string; contextUrl?: string };
}

/** The byte chunks {@link SparqStore.fromStream} reads: a `fetch` body or any iterable. */
export type ByteChunks =
  | ReadableStream<Uint8Array>
  | AsyncIterable<Uint8Array>
  | Iterable<Uint8Array>;

export interface SparqStoreOptions {
  /**
   * Store the index block-compressed (~half the index memory at a bounded
   * per-scan decode cost) — the right default when RAM, not CPU, binds.
   */
  compressed?: boolean;
  /**
   * Preserve named graphs from N-Quads / TriG (or `fromQuads`) as separate
   * graphs instead of folding them into the default graph — enables
   * `GRAPH <iri> { … }` / `GRAPH ?g { … }`, `FROM (NAMED)` and updates with
   * `GRAPH` blocks, and makes `match()` graph-aware. For a document with graph names
   * it is not combinable with `compressed` (the engine has no compressed dataset
   * loader yet).
   */
  dataset?: boolean;
  /**
   * [OPUS-4.8] sq-f66jz (#1115): a base IRI to resolve the document's RELATIVE
   * IRIs against — for a document fetched from a URL (or a shapes graph / test
   * manifest addressed by its location) that carries relative IRIs and no
   * `@base` of its own. A document-level `@base` directive still overrides it;
   * the line-based formats (`ntriples` / `nquads`) allow only absolute IRIs, so
   * `baseIri` has no effect on them. An invalid base IRI throws. Not combinable
   * with `compressed`, nor with `dataset` for JSON-LD (the engine has no such
   * loaders yet).
   */
  baseIri?: string;
}

/**
 * The chunks of `source`. Browsers differ on whether a `ReadableStream` is async iterable, so
 * its reader is used. Leaving the loop early cancels the stream.
 */
async function* byteChunks(source: ByteChunks): AsyncGenerator<Uint8Array> {
  if (!('getReader' in source)) {
    yield* source;
    return;
  }
  const reader = source.getReader();
  let done = false;
  try {
    for (;;) {
      const next = await reader.read();
      done = next.done;
      if (next.done) return;
      yield next.value;
    }
  } finally {
    // Not awaited: one branch of a teed stream (`response.clone()`) settles its cancel only
    // when the other branch is cancelled too, which would hold back the parse error.
    if (!done) reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

/** Throws unless `value` is a `Uint8Array`: the wasm binding reads anything else, an `ArrayBuffer` included, as no bytes. */
function assertBytes(value: unknown, message: string): void {
  if (Object.prototype.toString.call(value) !== '[object Uint8Array]') throw new TypeError(message);
}

/** One SPARQL-JSON solution row as an RDF/JS `Bindings`. */
function bindingsFromRow(row: Record<string, SparqlJsonTerm>): Bindings {
  const entries: [RDF.Variable, RDF.Term][] = [];
  for (const [name, term] of Object.entries(row)) {
    entries.push([new Variable(name), termFromSparqlJson(term)]);
  }
  return new Bindings(entries);
}

/** `quads` as text and its syntax: N-Triples unless a graph name needs N-Quads, because it loads several times faster. */
function documentOf(quads: Iterable<RDF.Quad>): [text: string, format: RdfFormat] {
  let named = false;
  const text = quadsToNQuads(
    (function* () {
      for (const quad of quads) {
        named ||= quad.graph.termType !== 'DefaultGraph';
        yield quad;
      }
    })(),
  );
  return [text, named ? 'nquads' : 'ntriples'];
}

/** Whether documents in this format can have graph names. */
const hasGraphNames = (format: RdfFormat): boolean => format !== 'turtle' && format !== 'ntriples';

export class SparqStore implements RDF.StringSparqlQueryable<RDF.BindingsResultSupport> {
  #inner: WasmStore;
  #freed = false;

  private constructor(inner: WasmStore) {
    this.#inner = inner;
  }

  /**
   * Selects the right wasm `Store` factory for `options` and builds the inner store.
   * All loaders of whole documents share it, so they refuse the same combinations of options.
   */
  static #buildInner(data: string, format: RdfFormat, options: SparqStoreOptions): WasmStore {
    // Text read from a file, unlike that of `Response.text()`, can start with a byte order mark.
    if (data.startsWith('\ufeff')) data = data.slice(1);
    const { baseIri, compressed } = options;
    const dataset = options.dataset && hasGraphNames(format);
    if (compressed && dataset) {
      throw new Error(`cannot keep the named graphs of ${format} in a compressed store: pass { dataset: false } to fold them into the default graph`);
    }
    if (compressed && baseIri !== undefined) {
      throw new Error('options.baseIri cannot be combined with options.compressed (no compressed loader with a base IRI yet)');
    }
    if (dataset && baseIri !== undefined) {
      if (format === 'jsonld') {
        throw new Error('cannot keep the named graphs of JSON-LD when options.baseIri is given: pass { dataset: false } to fold them into the default graph');
      }
      return SparqStore.#loadDatasetBytes(new TextEncoder().encode(data), format, baseIri);
    }
    if (baseIri !== undefined) return WasmStore.loadWithBase(data, format, baseIri);
    if (dataset) return WasmStore.loadDataset(data, format);
    if (compressed) return WasmStore.loadCompressed(data, format);
    return WasmStore.load(data, format);
  }

  /** Loads through the loader for streams, the only one that takes bytes or a base IRI and keeps the named graphs. */
  static #loadDatasetBytes(bytes: Uint8Array, format: RdfFormat, baseIri: string | undefined): WasmStore {
    const loader = new WasmStoreLoader(format, baseIri, true);
    try {
      loader.push(bytes);
      return loader.finish();
    } finally {
      loader.free();
    }
  }

  /**
   * [OPUS-4.8] sq-ty78o (#1114): an empty, mutable store — the ergonomic counterpart to a
   * `load`, for building a graph up from nothing with {@link update} / {@link addQuads} /
   * {@link applyDelta}. Wraps the wasm `new Store()` constructor.
   *
   * Named graphs work out of the box: the delta overlay creates a named graph on the first
   * insert targeting it, so `store.update('INSERT DATA { GRAPH <g> { … } }')` followed by a
   * `GRAPH ?g { … }` query returns the rows — no `dataset` flag is needed for an *empty*
   * store (dataset mode only matters when *loading* a document whose named graphs would
   * otherwise fold into the default graph; see {@link fromString}'s `options.dataset`).
   */
  static async empty(): Promise<SparqStore> {
    await init();
    return new SparqStore(new WasmStore());
  }

  /**
   * [OPUS-4.8] sq-ty78o (#1114): {@link empty} SYNCHRONOUSLY — the wasm engine must ALREADY
   * be initialised (a prior `await init()` / `await SparqStore.from*()` resolved), as with
   * {@link fromStringSync}; otherwise the wasm binding throws. Prefer async {@link empty} for
   * first construction.
   */
  static emptySync(): SparqStore {
    return new SparqStore(new WasmStore());
  }

  /**
   * Parses an RDF document into a store.
   * `format`: `"turtle"` (default) | `"ntriples"` | `"nquads"` | `"trig"` | `"jsonld"`.
   * Named graphs (N-Quads / TriG / a JSON-LD `@graph`) are folded into the default
   * graph unless `options.dataset` is set, in which case they are preserved as
   * separate graphs. Pass `options.baseIri` to resolve the document's relative IRIs
   * against a base (e.g. a document fetched from a URL). A leading byte order mark is
   * skipped.
   */
  static async fromString(data: string, format: RdfFormat = 'turtle', options: SparqStoreOptions = {}): Promise<SparqStore> {
    await init();
    return new SparqStore(SparqStore.#buildInner(data, format, options));
  }

  /**
   * [SONNET-4.6] sq-3ul2n.5: parses UTF-8 RDF bytes without first building a JS string.
   * This is the cheap ingest path for fetch/File sources:
   * `SparqStore.fromBytes(new Uint8Array(await response.arrayBuffer()), format)`.
   * Invalid UTF-8 is an error, and a leading byte order mark is skipped. Only
   * `options.compressed`, and `options.dataset` for JSON-LD, still build the string.
   */
  static async fromBytes(
    bytes: Uint8Array,
    format: RdfFormat = 'turtle',
    options: SparqStoreOptions = {},
  ): Promise<SparqStore> {
    assertBytes(bytes, 'fromBytes needs a Uint8Array');
    await init();
    const dataset = options.dataset && hasGraphNames(format);
    // A lean bundle, built without the `bytes-ingest` feature, reads only strings.
    const needsString = options.compressed || (dataset && format === 'jsonld') || typeof WasmStore.loadBytes !== 'function';
    if (needsString) return SparqStore.fromStringSync(decodeUtf8(bytes), format, options);
    if (dataset) return new SparqStore(SparqStore.#loadDatasetBytes(bytes, format, options.baseIri));
    if (bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) bytes = bytes.subarray(3); // byte order mark
    const inner = options.baseIri === undefined
      ? WasmStore.loadBytes(bytes, format)
      : WasmStore.loadBytesWithBase(bytes, format, options.baseIri);
    return new SparqStore(inner);
  }

  /**
   * Parses an RDF document from byte chunks as they arrive, so that the document is never
   * held whole: `SparqStore.fromStream(response.body, 'turtle', { baseIri: response.url })`.
   * A chunk may end anywhere, also inside a UTF-8 character. The result is the store
   * {@link fromString} builds from the whole text; a leading byte order mark is skipped.
   *
   * `format` is `'turtle'`, `'trig'`, `'ntriples'` or `'nquads'`; JSON-LD cannot be
   * streamed. `options.dataset` and `options.baseIri` can be combined here. A syntax error,
   * invalid UTF-8 or a failing source rejects the promise and cancels a `ReadableStream`.
   */
  static async fromStream(
    source: ByteChunks,
    format: Exclude<RdfFormat, 'jsonld'> = 'turtle',
    options: Pick<SparqStoreOptions, 'baseIri' | 'dataset'> = {},
  ): Promise<SparqStore> {
    await init();
    const loader = new WasmStoreLoader(format, options.baseIri, options.dataset);
    try {
      for await (const chunk of byteChunks(source)) {
        assertBytes(chunk, 'fromStream needs Uint8Array chunks');
        loader.push(chunk);
      }
      return new SparqStore(loader.finish());
    } finally {
      loader.free();
    }
  }

  /**
   * [OPUS-4.8] sq-lii76: parses an RDF document into a store SYNCHRONOUSLY — the same as
   * {@link fromString} but WITHOUT the `await init()`. The wasm engine must ALREADY be
   * initialised (a prior `await init()` / `await SparqStore.fromString(...)` has resolved),
   * otherwise the wasm binding throws. This is the building block for the synchronous RDF/JS
   * `DatasetCore` members ({@link Dataset.match}), where the engine is guaranteed already up;
   * prefer the async {@link fromString} for first construction.
   */
  static fromStringSync(data: string, format: RdfFormat = 'turtle', options: SparqStoreOptions = {}): SparqStore {
    return new SparqStore(SparqStore.#buildInner(data, format, options));
  }

  /**
   * [OPUS-4.8] sq-lii76: builds a store from RDF/JS quads SYNCHRONOUSLY (see
   * {@link fromStringSync} — the wasm engine must already be initialised).
   */
  static fromQuadsSync(quads: Iterable<RDF.Quad>, options: SparqStoreOptions = {}): SparqStore {
    return SparqStore.fromStringSync(...documentOf(quads), options);
  }

  /** Builds a store from RDF/JS quads (serialised internally to N-Triples or N-Quads). */
  static async fromQuads(quads: Iterable<RDF.Quad>, options: SparqStoreOptions = {}): Promise<SparqStore> {
    return SparqStore.fromString(...documentOf(quads), options);
  }

  /**
   * Parses a COMPRESSED RDF document — `.nt.zst` / `.ttl.gz` / the
   * multi-frame zstd streams sparq's `CompressedSink` emits — decompressing
   * on the JS side (zstd via pure-JS `fzstd`, dynamically imported; gzip via
   * the platform) and loading with [`fromString`]. The codec is sniffed from
   * the payload's magic number unless `options.codec` names it.
   */
  static async fromCompressed(
    bytes: Uint8Array,
    format: RdfFormat = 'turtle',
    options: SparqStoreOptions & { codec?: CompressionCodec } = {},
  ): Promise<SparqStore> {
    const { codec, ...rest } = options;
    return SparqStore.fromBytes(await decompress(bytes, codec), format, rest);
  }

  /**
   * The number of (deduplicated) triples in the DEFAULT graph. For a store
   * loaded with `options.dataset`, count the whole dataset with
   * `countQuads()` (whose graph wildcard spans named graphs too).
   */
  get size(): number {
    return this.#inner.size;
  }

  /** A rough estimate of the store's in-memory footprint, in bytes (default graph). */
  heapBytes(): number {
    return this.#inner.heapBytes();
  }

  /**
   * Runs a SPARQL query: returns `Bindings[]` for SELECT, `boolean` for ASK.
   * For the graph-valued forms (CONSTRUCT / DESCRIBE) use {@link queryQuads}
   * (or {@link queryQuadsString} for the raw N-Triples) — routing one through
   * `query()` throws, since this method only yields solution tables.
   */
  query(sparql: string): Bindings[] | boolean {
    const form = detectQueryForm(sparql)?.form;
    if (form === 'ASK') return this.queryBoolean(sparql);
    return [...this.queryBindingsStream(sparql)];
  }

  /**
   * [GPT-5] sq-7lk — RDF/JS `StringSparqlQueryable.queryBindings`: resolves to a lazy
   * `ResultStream<Bindings>` backed by {@link queryBindingsStream}'s wasm cursor. Adding a
   * `data` listener starts flowing; `pause()` / `resume()` provide backpressure, `read()` pulls
   * one row manually, and terminal failures are delivered through `error` without a following
   * `end`. `destroy()` deterministically frees a paused/abandoned cursor. Use {@link query} when
   * a synchronous materialised array is more convenient. The optional RDF/JS context accepts the
   * default SPARQL 1.1 query format; sources, base IRIs, query timestamps, and format extensions
   * are rejected because the wasm cursor cannot apply them.
   */
  async queryBindings(
    sparql: string,
    context?: RDF.QueryStringContext,
  ): Promise<SparqResultStream<Bindings>> {
    // [GPT-5.6] #3429: reject on presence so an explicitly empty source override is not ignored.
    if (context?.sources !== undefined) {
      throw new Error('queryBindings context.sources is not supported');
    }
    if (context?.baseIRI !== undefined || context?.queryTimestamp !== undefined) {
      throw new Error('queryBindings context.baseIRI and context.queryTimestamp are not supported');
    }
    const format = context?.queryFormat;
    if (
      format &&
      (format.language.toLowerCase() !== 'sparql' ||
        format.version !== '1.1' ||
        (format.extensions?.length ?? 0) > 0)
    ) {
      throw new Error('queryBindings context.queryFormat must be unextended SPARQL 1.1');
    }
    return asResultStream(new ResultStream(() => this.queryBindingsStream(sparql)));
  }

  /**
   * [OPUS-4.8] #1123 — runs a SELECT query and returns the solutions in the OXIGRAPH JS shape:
   * an array of plain `Map<string, Term>`, each keyed on the variable NAME (no `?`) with RDF/JS
   * `Term` values — exactly what Oxigraph's `Store.query` yields for a SELECT, so Oxigraph code
   * (`for (const binding of store.querySolutions(q)) binding.get("s").value`) ports unchanged.
   *
   * It is a thin O(n) re-view of {@link queryBindingsStream}'s RDF/JS `Bindings` (one `Map`
   * allocation per solution, no extra wasm round-trip), so the cursor path — not a second query
   * implementation — stays the single source of truth. Prefer {@link queryBindings} for an
   * RDF/JS event-stream pipeline; use this for synchronous Oxigraph migration.
   */
  querySolutions(sparql: string): Map<string, RDF.Term>[] {
    return [...this.queryBindingsStream(sparql)].map((b) => b.toMap());
  }

  /**
   * [OPUS-4.8] #1123 — the streaming counterpart of {@link querySolutions}: yields one
   * Oxigraph-shaped `Map<string, Term>` solution at a time without materialising the whole
   * result (see {@link queryBindingsStream} for the streaming contract). For porting Oxigraph
   * code that iterates `store.query(...)` lazily.
   */
  *querySolutionsStream(sparql: string): Generator<Map<string, RDF.Term>, void, undefined> {
    for (const b of this.queryBindingsStream(sparql)) yield b.toMap();
  }

  /**
   * Streams a SELECT query's solutions as RDF/JS `Bindings`, one at a time,
   * without ever materialising the whole result on the JS side — neither as
   * one JSON string nor as one `Bindings[]`. The engine serialises in ~64 KiB
   * chunks that cross the wasm boundary piecewise; at most one chunk (plus
   * one partial row) is held at a time. Works with both `for…of` and
   * `for await…of`; abandoning the iterator early (`break`) frees the
   * wasm-side cursor.
   */
  *queryBindingsStream(sparql: string): Generator<Bindings, void, undefined> {
    const cursor = this.#inner.queryChunks(sparql);
    try {
      const parser = new SparqlJsonRowsParser();
      for (;;) {
        const chunk = cursor.next();
        if (chunk === undefined) break;
        for (const row of parser.push(chunk)) yield bindingsFromRow(row);
      }
      if (parser.boolean !== undefined) {
        throw new Error('queryBindingsStream() requires a SELECT query (got an ASK boolean result)');
      }
    } finally {
      cursor.free();
    }
  }

  /**
   * Streams the raw SPARQL 1.1 JSON results document as the engine's chunk
   * sequence (~64 KiB each, split only at solution-row boundaries); the
   * concatenation of the chunks is byte-identical to `queryJson()`. For
   * forwarding large results to a network sink or incremental parser with no
   * JS-side term materialisation.
   */
  *queryJsonChunks(sparql: string): Generator<string, void, undefined> {
    const cursor = this.#inner.queryChunks(sparql);
    try {
      for (;;) {
        const chunk = cursor.next();
        if (chunk === undefined) break;
        yield chunk;
      }
    } finally {
      cursor.free();
    }
  }

  /**
   * Runs an ASK query through the engine's NATIVE ask path: evaluation
   * early-exits at the first solution (the pattern runs under an implicit
   * `LIMIT 1`), a single-pattern ASK is answered straight from the index, and
   * the result crosses the wasm boundary as a plain `boolean` — no SELECT is
   * materialised, no SPARQL-JSON string is built or parsed. A non-ASK query is
   * rejected with a clear error.
   */
  queryBoolean(sparql: string): boolean {
    return this.#inner.ask(sparql);
  }

  /**
   * The raw engine output for a SELECT or ASK query: a SPARQL 1.1 JSON
   * results string (`application/sparql-results+json` — the boolean form for
   * ASK), with no JS-side term materialisation.
   */
  queryJson(sparql: string): string {
    return this.#inner.query(sparql);
  }

  /**
   * [OPUS-4.8] sq-1gkw: runs a graph-valued query (CONSTRUCT / DESCRIBE),
   * returning the constructed/described graph as RDF/JS {@link Quad}s in the
   * default graph. CONSTRUCT instantiates its template once per WHERE solution
   * (template blank nodes freshened per solution; triples with unbound or
   * RDF-illegal slots dropped per SPARQL §16.2); DESCRIBE returns each
   * resource's concise bounded description. A SELECT / ASK query is rejected
   * with a clear error — use {@link query} / {@link queryBindings} /
   * {@link queryBoolean} for those. For a large graph, stream it with
   * {@link queryQuadsStream}, or get the raw N-Triples with
   * {@link queryQuadsString}.
   */
  queryQuads(sparql: string): Quad[] {
    return parseNTriples(this.#inner.queryQuads(sparql));
  }

  /**
   * Like {@link queryQuads} but returns the constructed/described graph as the
   * engine's raw N-Triples string (a syntactic subset of Turtle, so also a
   * valid `text/turtle` document) — for forwarding to a serializer sink or
   * writing to a file without RDF/JS term materialisation.
   */
  queryQuadsString(sparql: string): string {
    return this.#inner.queryQuads(sparql);
  }

  /**
   * Streams a graph-valued query's result as RDF/JS {@link Quad}s, one at a
   * time, with the constructed graph crossing the wasm boundary in batches of
   * `batchSize` triples (default 1024) so a large graph is never held whole on
   * the JS side. Works with both `for…of` and `for await…of`; abandoning the
   * iterator early (`break`) frees the wasm-side cursor. (Caveat: the engine
   * materialises the full graph inside wasm before the first batch; the bound
   * is on the JS-side copy.)
   */
  *queryQuadsStream(sparql: string, batchSize = 1024): Generator<Quad, void, undefined> {
    const cursor = this.#inner.queryQuadsChunks(sparql, batchSize);
    try {
      for (;;) {
        const chunk = cursor.next();
        if (chunk === undefined) break;
        yield* parseNTriples(chunk);
      }
    } finally {
      cursor.free();
    }
  }

  /**
   * Counts the solutions of a SELECT query without materialising them
   * (read straight from the index where possible).
   */
  count(sparql: string): number {
    return this.#inner.count(sparql);
  }

  /**
   * [OPUS-4.8] sq-u78ol (#1117 / #1129): serialises the store's contents to a **Turtle**,
   * **TriG**, or **JSON-LD** document string.
   *
   * Where {@link queryQuadsString} writes a CONSTRUCT/DESCRIBE *result graph* as flat
   * N-Triples, this writes the **store itself** in a readable syntax — `'turtle'` (the
   * default graph), `'trig'` (the whole dataset, named graphs as `GRAPH <g> { … }` blocks),
   * or JSON-LD (`'jsonld'` ≡ `'jsonld-expanded'`, plus `'jsonld-flattened'` /
   * `'jsonld-compacted'`; the whole dataset). It calls straight through to `sparq-engine`'s
   * writers, so the output is byte-identical to the native serialiser.
   *
   * `options` (all optional): `pretty` (default `true`) indents the output; `indent`
   * (default `'  '`) is the indent unit; `abbreviate` (Turtle/TriG only, default `true`)
   * emits a `@prefix` header and `prefix:local` CURIEs; `prefixes` (#1129) is an optional
   * `[[prefix, iri], …]` map driving `@prefix`/`@context` compaction (omit for the engine
   * defaults). An unrecognised `format` (or a malformed `prefixes`) throws.
   *
   * Requires a `serialize-rdf`-enabled wasm bundle (the published `@sparq-org/sparq` ships one);
   * a `serialize-rdf`-less custom build throws a clear error here rather than a cryptic
   * "not a function". (The full W3C JSON-LD 1.1 Compaction against a caller `@context` is the
   * sibling raw-`Store` `serializeCompact` binding — see the javascript-wasm SKILL.)
   */
  serialize(format: SerializeFormat | string = 'turtle', options: SerializeOptions = {}): string {
    if (typeof this.#inner.serialize !== 'function') {
      throw new Error(
        'SparqStore.serialize requires a serialize-rdf-enabled wasm bundle (build sparq-wasm with --features serialize-rdf)',
      );
    }
    const pretty = options.pretty ?? true;
    const indent = options.indent ?? '  ';
    const abbreviate = options.abbreviate ?? true;
    // The wasm binding takes a mutable `Array<[prefix, iri]>`; copy the readonly pairs.
    const prefixes = options.prefixes ? options.prefixes.map(([p, iri]) => [p, iri]) : undefined;
    return this.#inner.serialize(format, pretty, indent, abbreviate, prefixes);
  }

  /**
   * [OPUS-4.8] sq-u78ol (#1117): alias for {@link serialize} — the `dump(format)` spelling the
   * issue asked for. Identical behaviour and requirements.
   */
  dump(format: SerializeFormat | string = 'turtle', options: SerializeOptions = {}): string {
    return this.serialize(format, options);
  }

  /**
   * Serialises the store as **framed** JSON-LD 1.1: the nodes that match `frame`, nested in
   * the shape the frame gives and compacted against its `@context`. `frame` is JSON text or a
   * plain object. A frame or context the processor rejects throws, with the specification's
   * error code first in the message. Needs the `serialize-rdf` bundle feature, like
   * {@link serialize}.
   */
  serializeFramed(frame: string | object, options: FrameOptions = {}): string {
    if (typeof this.#inner.serializeFramed !== 'function') {
      throw new Error(
        'SparqStore.serializeFramed requires a serialize-rdf-enabled wasm bundle (build sparq-wasm with --features serialize-rdf)',
      );
    }
    const text = typeof frame === 'string' ? frame : JSON.stringify(frame);
    return this.#inner.serializeFramed(text, options.pretty ?? true, options.indent, options.documentLoader);
  }

  /**
   * OWL 2 DL check of the store's **default graph** as the TBox, plus an optional `abox`
   * document (Turtle or N-Triples): consistency, the OWL 2 DL profile check, unsatisfiable
   * classes and inferred subsumptions. A convenience over the free {@link checkOwlDl} — the
   * default graph is serialised to Turtle and both documents are parsed as Turtle (N-Triples
   * is a subset). Named graphs are not included. Lazily loads the separate DL wasm bundle on
   * first use.
   */
  async checkOwlDl(abox?: string, options?: Omit<OwlDlOptions, 'format'>): Promise<OwlDlResult> {
    // Same strict validation as the free function, but `format` is not an option here.
    const { options: validated } = normaliseOwlDlOptions(options, false);
    const tbox = this.serialize('turtle', { pretty: false });
    // Forward the canonical, validated configuration, never the caller's object.
    return checkOwlDl(tbox, abox, validated);
  }

  /**
   * [OPUS-4.8] sq-pxls (#162): validates an RDF **data graph** against a SHACL
   * **shapes graph**, returning a typed SHACL {@link ValidationReport}.
   *
   * Both arguments are RDF documents in the same `format` {@link fromString}
   * accepts (`"turtle"` (default) | `"ntriples"` | `"nquads"` | `"trig"`);
   * they are parsed identically (named graphs folded into the default graph).
   * This is a **stateless one-shot** — it does NOT consult the receiver's
   * stored triples — so it is the ergonomic drop-in for `rdf-validate-shacl`'s
   * `validate(dataDataset, { shapes })`, running through `sparq-shacl`'s SHACL
   * Core + SHACL-SPARQL (`sh:sparql`, §5.2) engine inside wasm. The JSON the
   * binding returns is parsed into the typed report here, so the caller never
   * touches the raw string.
   *
   * `report.conforms` counts EVERY result regardless of severity (the W3C-suite
   * notion); filter `report.results` by `severity` for a violations-only gate.
   * Throws only if a graph fails to parse; malformed shapes are skipped by the
   * engine, never surfaced. Validation is in-process and best for small
   * documents (~10–100 triples); validate large graphs server-side via the
   * `sparq-server` HTTP `validate` path instead (the other half of #162).
   *
   * Requires a `shacl`-enabled wasm bundle (the published `@sparq-org/sparq` ships
   * one); a `shacl`-less custom build throws a clear error here rather than a
   * cryptic "not a function".
   */
  validate(data: string, shapes: string, format: RdfFormat = 'turtle'): ValidationReport {
    if (typeof this.#inner.validate !== 'function') {
      throw new Error(
        'SparqStore.validate requires a SHACL-enabled wasm bundle (build sparq-wasm with --features shacl)',
      );
    }
    return JSON.parse(this.#inner.validate(data, shapes, format)) as ValidationReport;
  }

  /**
   * RDF/JS `match`-style quad lookup via a generated SELECT.
   * `null`/`undefined`/Variable positions are wildcards (the graph wildcard
   * spans the default graph and all named graphs); blank-node positions are
   * matched by label (scanned as a variable and filtered, since SPARQL cannot
   * name a specific bnode). Stores loaded without `options.dataset` hold all
   * quads in the default graph, so a named `graph` argument matches nothing
   * there. Neither does a term in a position where RDF has no such term, for
   * example a literal as the predicate. An RDF 1.2 triple term is a `Quad` in
   * the default graph.
   */
  match(subject?: MatchTerm, predicate?: MatchTerm, object?: MatchTerm, graph?: MatchTerm): Quad[] {
    return [...this.matchStream(subject, predicate, object, graph)];
  }

  /**
   * [OPUS-4.8] sq-iwhl8 (#1116): the LAZY counterpart of {@link match} — a generator that yields
   * one matching {@link Quad} at a time, PULLING solutions from the engine via
   * {@link queryBindingsStream} (which crosses the wasm boundary in ~64 KiB chunks) instead of
   * materialising the whole result. The semantics are identical to {@link match} (`match` is
   * `[...matchStream(...)]`); the difference is that a very large match is never held whole on the
   * JS side. This backs the RDF/JS `Source.match` quad `Stream`, which pulls quads on demand.
   * `null`/`undefined`/Variable positions are wildcards; blank-node positions are matched by label.
   */
  *matchStream(subject?: MatchTerm, predicate?: MatchTerm, object?: MatchTerm, graph?: MatchTerm): Generator<Quad, void, undefined> {
    const query = matchQuery(subject, predicate, object, graph);
    if (!query) return;
    for (const row of this.#rowsOf(query)) {
      const quad = query.quad(row);
      if (quad) yield quad;
    }
  }

  *#rowsOf(query: MatchQuery): Generator<Bindings, void, undefined> {
    let rows = this.queryBindingsStream(`SELECT * WHERE ${query.where}`);
    let first: IteratorResult<Bindings, void>;
    try {
      first = rows.next();
    } catch {
      // The N-Triples loader keeps addresses such as <http://e/[x]>, which SPARQL refuses.
      rows = this.queryBindingsStream(`SELECT * WHERE ${query.scan}`);
      first = rows.next();
    }
    try {
      if (first.done) return;
      yield first.value;
      yield* rows;
    } finally {
      rows.return(); // frees the cursor if the reader stopped after the first row
    }
  }

  /** `match(…).length` without materialising terms where possible. */
  countQuads(subject?: MatchTerm, predicate?: MatchTerm, object?: MatchTerm, graph?: MatchTerm): number {
    const query = matchQuery(subject, predicate, object, graph);
    if (!query) return 0;
    if (query.exact) {
      try {
        return this.#inner.count(`SELECT * WHERE ${query.where}`);
      } catch {
        // An address that SPARQL refuses: see #rowsOf.
      }
    }
    let count = 0;
    for (const row of this.#rowsOf(query)) if (query.quad(row)) count++;
    return count;
  }

  /**
   * Applies a SPARQL 1.1 Update (`INSERT DATA`, `DELETE DATA`, `CLEAR`,
   * `DELETE/INSERT … WHERE`, `DROP`/`CREATE`/`ADD`/`COPY`/`MOVE`) over the
   * full dataset — `GRAPH` blocks and graph templates address named graphs
   * (load with `options.dataset` to start from a dataset). Applied IN PLACE
   * through the engine's delta overlay: data operations are O(batch) per
   * target graph (no index rebuild), and the dictionary grows append-only.
   */
  update(sparql: string): void {
    this.#inner.updateInPlace(sparql);
  }

  /**
   * Incremental quad-level delta, mirroring the Rust `Graph::apply_delta`
   * API: applies `deletes` first, then `inserts`, as one O(batch) batch
   * through the delta overlay — no index rebuild — routed per graph (named
   * graphs are auto-created on first insert; load with `options.dataset` for
   * named-graph data to be addressable). Unlike SPARQL `DELETE DATA`, blank
   * nodes here denote concrete nodes BY LABEL, so bnode triples can be
   * retracted.
   */
  applyDelta(inserts: Iterable<RDF.Quad>, deletes: Iterable<RDF.Quad> = []): void {
    this.#inner.applyDelta(quadsToNQuads(inserts), quadsToNQuads(deletes));
  }

  /** `applyDelta(quads, [])` — incremental O(batch) insertion. */
  addQuads(quads: Iterable<RDF.Quad>): void {
    this.applyDelta(quads, []);
  }

  /** `applyDelta([], quads)` — incremental O(batch) removal (bnodes by label). */
  removeQuads(quads: Iterable<RDF.Quad>): void {
    this.applyDelta([], quads);
  }

  /**
   * Rebuilds the store in place without the space that deleted triples still take: `update`
   * and `applyDelta` mask deleted triples and never remove a term. Queries keep their
   * solutions, though rows without an `ORDER BY` may come in another order. The freed space is reused by later writes and {@link heapBytes} falls, but
   * WebAssembly memory never shrinks, so the tab keeps the pages it has already grown to.
   * Costs O(store): call it after a batch of deletes, not after each write.
   */
  compact(): void {
    if (typeof this.#inner.compact !== 'function') {
      throw new Error(
        'SparqStore.compact requires a wasm bundle built with the compact feature (build sparq-wasm with --features compact)',
      );
    }
    this.#inner.compact();
  }

  /**
   * [OPUS-4.8] sq-iwhl8 (#1116) — a view of this store as an RDF/JS **`Source`** / **`Sink`** /
   * **`Store`** (the Stream spec, https://rdf.js.org/stream-spec/): `match(...)` yields a quad
   * `Stream` (events, not the synchronous `Quad[]` this class returns), and `import` / `remove` /
   * `removeMatches` / `deleteGraph` consume/mutate via streams. The backing store stays the
   * source of truth; the adapter only re-views its primitives as the streaming interface, so a
   * sparq store drops into any RDF/JS Stream pipeline.
   *
   * @param options see `SparqSourceOptions` — `chunkSize` sets the quads-per-delta the adapter
   *   applies while consuming an incoming stream (1024; `0` buffers the whole stream).
   */
  asSource(options: SparqSourceOptions = {}): SparqSource {
    return new SparqSource(this, options);
  }

  /** Releases the wasm-side memory. The store must not be used afterwards; a second `free()` does nothing. */
  free(): void {
    if (this.#freed) return;
    this.#freed = true;
    this.#inner.free();
  }

  [Symbol.dispose](): void {
    this.free();
  }
}

export { Bindings, DataFactory, SparqSource };
