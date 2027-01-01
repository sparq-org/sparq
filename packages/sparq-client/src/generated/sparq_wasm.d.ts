/* tslint:disable */
/* eslint-disable */

/**
 * A forward-only cursor over the N-Triples lines of a CONSTRUCT/DESCRIBE result graph
 * (see [`Store::query_quads_chunks`]): each [`next`](Self::next) yields the next batch of
 * up to `batch_size` triples as an N-Triples fragment (which is also valid Turtle —
 * N-Triples ⊂ Turtle). The cursor holds all serialised batches in wasm up front
 * and transfers one to JS per call. An empty graph yields no batches.
 */
export class QuadChunks {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    /**
     * The next N-Triples fragment, or `undefined` when the graph is exhausted.
     */
    next(): string | undefined;
}

/**
 * The ordered chunk sequence of one query result (see [`Store::query_chunks`]):
 * concatenating the chunks gives one JSON document in [`Store::query`]'s format. Chunks
 * split only at solution-row boundaries (~64 KiB flushes), so a consumer can parse
 * rows incrementally without ever holding the whole result as one JS string.
 */
export class QueryChunks {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    /**
     * The next chunk, or `undefined` when the sequence is exhausted.
     */
    next(): string | undefined;
}

/**
 * A forward-only cursor over SELECT or ASK solution rows (see
 * [`Store::query_cursor`]): each [`next`](Self::next) yields the next *batch* of up to
 * `batch_size` solutions as a **self-contained** SPARQL 1.1 JSON document — vars in
 * `head`, just that batch's rows in `results.bindings` — so the consumer can `JSON.parse`
 * each batch on its own and process (then drop) it before pulling the next. Unlike
 * [`QueryChunks`], which splits a single JSON document at row boundaries,
 * every cursor batch is independently valid. The result is
 * materialised once inside wasm (the engine has no lazy solution iterator at this layer),
 * but each batch's JSON string is built lazily on demand and never retained, so the heavy
 * JS-side string copy is bounded to one batch at a time — never the whole result at once.
 */
export class SolutionCursor {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    /**
     * The configured batch size (max solutions per [`next`](Self::next)).
     */
    batchSize(): number;
    /**
     * The next batch as a standalone SPARQL 1.1 JSON results document, or `undefined`
     * once every solution has been yielded. A query with zero solutions yields exactly
     * one batch (the empty-`bindings` document) and is then exhausted, so a caller can
     * distinguish "no rows" (one empty batch) from "fully drained" (`undefined`).
     */
    next(): string | undefined;
    /**
     * The total number of solution rows in the (already materialised) result.
     */
    rowCount(): number;
    /**
     * The projected variable names, in order — the `head.vars` shared by every batch.
     */
    vars(): string[];
}

/**
 * A mutable, dictionary-encoded RDF store queryable with SPARQL.
 */
export class Store {
    free(): void;
    [Symbol.dispose](): void;
    /**
     * Applies a quad-level delta with `Graph::apply_delta_nquads`. Parses
     * `inserts` and `deletes` as N-Quads (N-Triples for default-graph data) and
     * applies them as ONE batch — deletes first, then inserts, routed per graph
     * (named graphs auto-created on first insert). Duplicate inserts and deletes of
     * absent triples have no effect. Blank nodes denote concrete nodes by label, so
     * triples with blank nodes can be retracted (unlike SPARQL `DELETE DATA`).
     */
    applyDelta(inserts: string, deletes: string): void;
    /**
     * Answers an **ASK** query as a plain `boolean`, evaluated through the engine's
     * native ask path ([`sparq_engine::ask`]). The engine can answer from an index
     * count or evaluate with `LIMIT 1`. Intermediate results may still be materialised.
     * No JSON string crosses the boundary. This is the
     * right entry point for an existence check on a memory-constrained device: prefer
     * it over routing an ASK through [`query`](Self::query) (which would build and
     * serialise the boolean results document) or, worse, rewriting it to a counted
     * `SELECT *`. A non-ASK query (SELECT / CONSTRUCT / DESCRIBE / UPDATE) is rejected
     * with a clear error — use [`query`](Self::query) / [`queryQuads`](Self::query_quads).
     */
    ask(sparql: string): boolean;
    /**
     * Like [`ask`](Self::ask) with a cooperative row limit. A checked result over
     * `maxRows` raises `"query budget exceeded (max-rows)"`. The limit counts rows,
     * not bytes. An index count can answer ASK without materialising any rows, even
     * with `maxRows` set to zero.
     */
    askWithMaxRows(sparql: string, max_rows: number): boolean;
    /**
     * Rebuilds the store in place without the space that deleted triples still take.
     *
     * `updateInPlace` and `applyDelta` can leave unused terms and masked base
     * triples in the store. `compact()` merges the pending
     * changes into fresh indexes and drops every term that no triple uses, in the default
     * graph and in each named graph. Queries keep their solutions, blank node labels
     * included, though rows without an `ORDER BY` may come in another order. A store
     * loaded with `loadCompressed` stays compressed, and one with nothing to reclaim is
     * left as it is.
     *
     * **WebAssembly memory never shrinks.** The freed space goes back to this module's
     * allocator, so later writes can reuse it and `heapBytes()` may fall, but the tab keeps the
     * pages it has already grown to. To return those, drop the whole wasm instance.
     *
     * The rebuild is O(store) and holds the old and new forms of one graph at a time, so
     * call it when a batch of deletes is done rather than after each write.
     */
    compact(): void;
    /**
     * Counts SELECT solution rows or returns 1 for true and 0 for false on ASK.
     * The engine uses index counts when possible and otherwise may materialise rows.
     */
    count(sparql: string): number;
    /**
     * Derives a `FormDescription` from serialized data and shapes.
     * Validation requires the separate forms workspace.
     *
     * `data` / `shapes` are RDF documents in `format` (the syntaxes
     * [`Store::load`] accepts; named graphs are preserved dataset-style).
     * `focus` is an absolute IRI or a `_:`-prefixed blank-node label.
     * `options_json` accepts `mode` (`"edit"` by default or `"view"`), `shape` and
     * `blank_nodes` (`"renamed"` by default or `"source"`). Setting `validate` to
     * `true` throws. The receiver's stored triples are not consulted.
     *
     * Returns the derived `FormDescription` as its serde JSON string, verbatim
     * (`JSON.parse` it on the JS side; the frontend must not reconstruct keys,
     * groups, or widgets). Errors — an unparseable graph, focus, shape, or
     * options document — throw a `JsError`; there is no demo-data fallback.
     *
     * Available with the `forms` feature.
     */
    deriveForm(data: string, shapes: string, focus: string, format: string, options_json: string): string;
    /**
     * sq-ncvq.14: query-plan introspection — `EXPLAIN`.
     *
     * Returns the engine's plan for `sparql` as a human-readable string — the
     * algebra tree plus, per BGP, the chosen join order with cardinality
     * estimates, per-step join strategy and pushed-down filters — **without
     * executing the query** (a planning-only dry run; cheap regardless of the
     * query's run cost). This is the same plan text the Rust API
     * (`sparq_engine::explain`) and the HTTP endpoint (`explain` / `explain=plan`
     * query parameter, or `Accept: text/x-sparq-explain`) return, now exposed to
     * JS consumers so the browser/JS surface has the same plan introspection.
     * Works for every query form (SELECT / ASK / CONSTRUCT / DESCRIBE); use
     * [`explainAnalyze`](Self::explain_analyze) to also run and trace it.
     */
    explain(sparql: string): string;
    /**
     * sq-ncvq.14: query-plan introspection — `EXPLAIN ANALYZE`.
     *
     * Like [`explain`](Self::explain) but **executes** the query (SELECT / ASK
     * only) and appends a per-operator execution trace — output row count per
     * operator, plus totals — after the plan. The returned string matches the
     * Rust API (`sparq_engine::explain_analyze`) and the HTTP `explain=analyze`
     * response. Wall times read 0 on `wasm32` (no monotonic clock — `Instant` is
     * unusable there); the row counts are exact. A CONSTRUCT / DESCRIBE / UPDATE
     * query is rejected with a clear error — use [`explain`](Self::explain) for
     * the graph-valued forms.
     */
    explainAnalyze(sparql: string): string;
    /**
     * STRUCTURED `EXPLAIN ANALYZE` — executes the query (SELECT / ASK only) and
     * returns the typed plan tree as camelCase JSON with each operator's `actual`
     * output rows, wall `nanos` (0 on `wasm32` — no monotonic clock), and `qError`
     * (the larger of estimate/actual and actual/estimate). `qError` is `null` for
     * missing or zero counts and for joins marked as stopped at a cap. An empty
     * execution trace raises an error.
     *
     * A CONSTRUCT / DESCRIBE / UPDATE query is rejected with a clear error — use
     * [`explainPlanJson`](Self::explain_plan_json) for the graph-valued forms.
     */
    explainPlanAnalyzeJson(sparql: string): string;
    /**
     * STRUCTURED planning-only `EXPLAIN` — the typed plan tree as camelCase JSON
     * (`operator` / `estimated` / `actual` / `nanos` / `qError` / `children`).
     *
     * A dry run: nothing executes, so every node's `actual` / `nanos` / `qError` is
     * `null` and only the planner's `estimated` cardinalities are populated. Works
     * for every query form (SELECT / ASK / CONSTRUCT / DESCRIBE); a malformed query
     * is rejected with the parser's error.
     */
    explainPlanJson(sparql: string): string;
    /**
     * Estimated bytes for the default graph and the named graph index. Excludes the
     * individual named graphs' stores.
     */
    heapBytes(): number;
    /**
     * Parses an RDF document into a store. `format`: `"turtle"` | `"ntriples"` |
     * `"nquads"` | `"trig"` | `"jsonld"` (also `"json-ld"` / `"application/ld+json"`,
     * available only when the crate is built with the OPT-IN `jsonld` feature — the
     * site REPL bundle enables it; the lean default bundle does not).
     * Named graphs (from N-Quads / TriG / JSON-LD `@graph`) are folded into the default
     * graph — use [`loadDataset`](Self::load_dataset) to preserve them.
     */
    static load(text: string, format: string): Store;
    /**
     * sq-3ul2n.3: like [`load`](Self::load) but ingests **raw bytes** (a JS
     * `Uint8Array`) instead of a JS string, skipping the UTF-16 string round-trip.
     *
     * Pass the `Uint8Array` you already hold — e.g. `new Uint8Array(await
     * response.arrayBuffer())` or `new Uint8Array(await file.arrayBuffer())`. The bytes
     * are copied ONCE into wasm linear memory (no intermediate UTF-16 JS string), then
     * validated as UTF-8 and parsed through the same path as [`load`](Self::load).
     * `format` is the same set [`load`](Self::load) accepts (`"turtle"` |
     * `"ntriples"` | `"nquads"` | `"trig"` | `"jsonld"` with the opt-in `jsonld` feature).
     * Named graphs are folded into the default graph (as [`load`](Self::load)).
     *
     * Invalid UTF-8 throws a `JsError` in wasm without replacing malformed bytes.
     * On native targets, constructing that error can panic.
     */
    static loadBytes(data: Uint8Array, format: string): Store;
    /**
     * sq-3ul2n.3: the byte-ingest counterpart to
     * [`loadWithBase`](Self::load_with_base) — ingests raw bytes (a `Uint8Array`) and
     * resolves the document's RELATIVE IRIs against `base`.
     *
     * Identical semantics to [`loadWithBase`](Self::load_with_base) (a document-level
     * `@base` still overrides the supplied `base`; the line-based formats
     * `"ntriples"` / `"nquads"` ignore `base`, while formats that use it reject an
     * invalid IRI with a `JsError`). Invalid UTF-8 is rejected exactly as in
     * [`loadBytes`](Self::load_bytes).
     */
    static loadBytesWithBase(data: Uint8Array, format: string, base: string): Store;
    /**
     * Like [`load`](Self::load) but stores the index BLOCK-COMPRESSED (~4-6 B/triple vs
     * 12 — roughly half the index memory, measured −49% on the 6-perm set / −60% on the
     * 3-perm compact set the browser uses). Query results are identical; scans pay a
     * bounded per-block decode (+10–33% on large materialised queries). The right default
     * when the device's RAM, not its CPU, is the binding constraint — i.e. fitting a
     * bigger graph in the tab.
     */
    static loadCompressed(text: string, format: string): Store;
    /**
     * Like [`load`](Self::load) but preserves NAMED GRAPHS from N-Quads / TriG / a
     * JSON-LD `@graph` (with an outer `@id`) as
     * separate sub-graphs, so `GRAPH <iri> { … }` / `GRAPH ?g { … }` patterns,
     * `FROM` / `FROM NAMED` dataset clauses, and SPARQL Updates with `GRAPH`
     * blocks (including `CLEAR GRAPH` / `DROP GRAPH`) all see the dataset.
     * Formats without named graphs ("turtle" / "ntriples") load as [`load`](Self::load).
     * [`size`](Self::size) counts only default graph triples. Use `GRAPH ?g` to query
     * named graphs separately.
     */
    static loadDataset(text: string, format: string): Store;
    /**
     * Load JSON-LD with named graphs preserved as in [`loadDataset`](Self::load_dataset).
     * Accepts the same `[url, documentText]` pairs and applies the same input limits as
     * [`loadJsonLdWithContexts`](Self::load_jsonld_with_contexts). A missing context throws
     * an error naming its URL. No network requests are made.
     */
    static loadDatasetWithContexts(text: string, contexts: Array<any>): Store;
    /**
     * sq-yz27r (#3251): parses a JSON-LD document whose `@context` is given
     * **by URL**, resolving those URLs from a caller-supplied `contexts` map.
     *
     * `contexts` is an ordered array of `[url, documentText]` string pairs — the context
     * documents the host has already retrieved:
     *
     * ```js
     * // The host fetches (async, under its OWN same-origin / allowlist policy) …
     * const url = "https://www.w3.org/2018/credentials/v1";
     * const ctx = await (await fetch(url)).text();
     * // … and this binding parses, with no network of its own.
     * const store = Store.loadJsonLdWithContexts(vcJsonText, [[url, ctx]]);
     * ```
     *
     * **Fail-closed.** A `@context` URL the document references but `contexts` does not
     * carry is an `Err` (`JsError`) naming that URL — the module has no network, so it
     * cannot and does not go and get it. The supplied map is the whole allowlist.
     * Consequently this method never performs I/O; it is the *parse* half of a
     * fetch-then-parse split forced by a synchronous `DocumentLoader`.
     * Each entry must be an array starting with two strings. Extra elements are
     * ignored. For duplicate URLs the last document wins.
     *
     * This folds named graphs into the default graph, like [`load`](Self::load).
     * Use [`loadDatasetWithContexts`](Self::load_dataset_with_contexts) to keep them.
     * Plain `Store.load(text, "jsonld")` accepts inline contexts.
     *
     * Compiled in only with the opt-in `jsonld-contexts` bundle feature; on a bundle
     * without it this method is absent.
     */
    static loadJsonLdWithContexts(text: string, contexts: Array<any>): Store;
    /**
     * sq-f66jz (#1115): like [`load`](Self::load) but resolves the document's
     * RELATIVE IRIs against `base`.
     *
     * A document fetched from a URL (or a SHACL shapes graph / W3C test manifest addressed
     * by its location) often carries relative IRIs and no `@base` of its own; `base` is the
     * base IRI those resolve against — e.g. `loadWithBase("<a> <p> <o> .", "turtle",
     * "http://example.org/dir/")` interns `<http://example.org/dir/a>` etc. A document-level
     * `@base` directive still overrides the supplied `base` (standard Turtle/TriG scoping).
     * The line-based formats (`"ntriples"` / `"nquads"`) allow only absolute IRIs, so `base`
     * is ignored for both. Formats that use `base` reject an invalid IRI with a
     * `JsError`. Calls straight through to `sparq_core::Graph::load_str_with_base`,
     * so the resolution is byte-identical to the native loader. Named graphs are folded into
     * the default graph as in [`load`](Self::load). To keep TriG named graphs with a
     * base, use `new StoreLoader("trig", base, true)` with the `stream-ingest` feature.
     */
    static loadWithBase(text: string, format: string, base: string): Store;
    /**
     * Creates an empty, mutable store. Use [`updateInPlace`](Self::update_in_place)
     * or [`applyDelta`](Self::apply_delta) to add data.
     *
     * **Named graphs work out of the box.** The overlay creates a named graph on the first
     * insert that targets it, so `new Store()` then
     * `updateInPlace("INSERT DATA { GRAPH <urn:g> { <urn:s> <urn:p> 1 } }")` followed by
     * a `GRAPH ?g { … }` query returns the inserted row. No dataset flag is needed for an empty
     * store. (Dataset mode matters only when *loading* an existing document whose named
     * graphs would otherwise be folded into the default graph — use
     * [`loadDataset`](Self::load_dataset) for that.) Equivalent to `Store.load("", "turtle")`,
     * surfaced as a `constructor`.
     */
    constructor();
    /**
     * sq-quly (#796): parses a **SHACL Compact Syntax (SCS)** document
     * into the equivalent SHACL **shapes graph** and returns it as a **pretty
     * Turtle** string.
     *
     * `text` is an SCS document (the W3C compact syntax — `shape`/`shapeClass`,
     * path expressions, `[min..max]`, `nodeKind`, `@`shape-refs, `param=value`,
     * `!`/`|`, nested `{…}` and `[…]`, directives — and its RDF 1.2 additions, such
     * as triple terms; the extended constructs of `sparq-shaclc` are refused). `base`
     * (optional) is the absolute base IRI that relative IRIs and the `owl:Ontology`
     * subject resolve against; pass `undefined`/`null` for the SCS no-`BASE` convention
     * (`urn:x-base:default`). A document-level `BASE` directive overrides it.
     *
     * The returned Turtle is byte-for-byte what [`serialize`](Self::serialize)
     * produces for the same graph with `("turtle", pretty=true, indent="  ",
     * abbreviate=true)` — a sorted, blank-line-separated, `@prefix`-headed document
     * (the `sh:` / `rdf:` / `rdfs:` / `xsd:` / `owl:` well-known prefixes are
     * compacted). It re-parses as standard Turtle, and the shapes it carries
     * validate data **identically** to the equivalent hand-written Turtle shapes —
     * it is the same triples [`validate`](Self::validate) consumes. This is the
     * SCS *input* counterpart for the playground's "Compact → shapes" mode.
     *
     * This is a **stateless** one-shot — it does not consult the receiver's stored
     * triples (build a throwaway store with `Store.load("", "turtle")` to call it).
     * Errors only when SCS parsing fails (a `JsError` carrying the parser's message
     * + 1-based line) or `base` is not an absolute IRI; serialising the parsed graph
     * is infallible. Available only
     * when the crate is built with the OPT-IN `scs` feature (which implies `shacl`
     * + `serialize-rdf`) — the site REPL bundle enables it; the lean default bundle
     * does not.
     */
    parseShaclCompact(text: string, base?: string | null): string;
    /**
     * Runs SELECT or ASK and returns a SPARQL 1.1 JSON string (`application/sparql-results+json`)
     * with solution bindings or a `boolean`, respectively. Other query forms throw.
     */
    query(sparql: string): string;
    /**
     * Like [`query`](Self::query) but returns the SPARQL 1.1 JSON document as an
     * ordered sequence of ~64 KiB chunks (split only at solution-row boundaries)
     * instead of one string — so large results cross the wasm boundary piecewise
     * and the caller can surface rows incrementally. The chunk sequence is
     * produced eagerly inside wasm (the engine's chunked serialiser, which never
     * concatenates a whole-result string); the streaming win is on the JS side,
     * which holds at most one chunk at a time.
     */
    queryChunks(sparql: string): QueryChunks;
    /**
     * Runs a SELECT (or ASK) query and returns a [`SolutionCursor`] that yields the
     * solutions in batches of at most `batchSize` rows, each batch a self-contained
     * SPARQL 1.1 JSON document the caller can `JSON.parse` on its own. ASK yields
     * one empty binding for true and no bindings for false, with no projected variables.
     * Use [`query`](Self::query) for a JSON `boolean`. `batchSize` is clamped to at
     * least 1. Caveat: the engine materialises the full result inside wasm before the
     * first batch — there is no lazy engine-level solution iterator at this layer — so the
     * bound is on the JS-side string copy, not on wasm working set.
     */
    queryCursor(sparql: string, batch_size: number): SolutionCursor;
    /**
     * Runs a **CONSTRUCT or DESCRIBE** query and returns the resulting RDF graph
     * serialised as **N-Triples** (one `s p o .` line per triple). N-Triples is a
     * syntactic subset of Turtle, so the returned string is also a valid `text/turtle`
     * document. Each distinct triple appears once, without a graph name.
     * CONSTRUCT instantiates its template once
     * per WHERE solution (template blank nodes are freshened per solution, and triples
     * with unbound or RDF-illegal terms are dropped per SPARQL §16.2); DESCRIBE returns
     * the concise bounded description of each described resource. A SELECT/ASK query is
     * rejected here — use [`query`](Self::query) / [`queryChunks`](Self::query_chunks).
     */
    queryQuads(sparql: string): string;
    /**
     * Like [`queryQuads`](Self::query_quads) but returns a [`QuadChunks`] cursor that
     * yields the constructed graph in batches of at most `batchSize` triples (each an
     * N-Triples fragment), so a large constructed/described graph crosses the wasm
     * boundary piecewise. The cursor builds all fragments in wasm up front.
     * Concatenate them to get the document for this execution. A separate call to
     * `queryQuads` may generate different blank node labels. `batchSize` is clamped
     * to at least 1.
     */
    queryQuadsChunks(sparql: string, batch_size: number): QuadChunks;
    /**
     * sq-fe1s / sq-ixc3.5: serialises the store's contents to a **Turtle**,
     * **TriG**, or **JSON-LD** document string.
     *
     * `format` (case-insensitive) is one of:
     * * `"turtle"` (aliases `"ttl"`, `"text/turtle"`) — the default graph only.
     * * `"trig"` (alias `"application/trig"`) — the whole dataset: default graph at
     *   top level, named graphs as `GRAPH <g> { … }` blocks.
     * * `"jsonld"` / `"json-ld"` / `"application/ld+json"` — JSON-LD 1.1, **expanded**
     *   form by default; `"jsonld-expanded"` / `"jsonld-flattened"` /
     *   `"jsonld-compacted"` pick the form explicitly (`json-ld-…` accepted too).
     *   JSON-LD includes named graphs. RDF 1.2 triple terms become opaque `@id`
     *   strings and cannot round-trip through JSON-LD.
     *
     * When `pretty` is `true` the output is indented: Turtle/TriG use the
     * blank-line-separated, **sorted** (emission-order-independent) `prettyTurtle`
     * shape; JSON-LD uses the structurally re-indented document. The `indent` arg is
     * the indent unit (`undefined`/`null` ⇒ two spaces). When `pretty` is `false` the
     * compact / minified writer is used and `indent` is ignored.
     *
     * `abbreviate` applies to **Turtle/TriG only**: `true` emits a sorted `@prefix`
     * header and compacts IRIs to `prefix:local`; `false` keeps every IRI in full
     * `<…>` form. It is **ignored for JSON-LD** — IRI abbreviation there is selected by
     * the `jsonld-compacted` form (which carries a prefix `@context`), not this flag.
     *
     * `prefixes` is an OPTIONAL caller-supplied prefix map: a JS array of
     * `[prefix, iri]` pairs (e.g. `[["ex", "http://example.org/"], ["schema",
     * "https://schema.org/"]]`). When omitted (`undefined` / `null`) the engine's
     * well-known defaults (`rdf`, `rdfs`, `xsd`, `owl`, `schema` → `http://schema.org/`,
     * `foaf`, `dc`, `skos`, `sh`) are used — **byte-for-byte the prior behaviour**. When
     * supplied, those prefixes drive Turtle/TriG `@prefix` compaction and the JSON-LD
     * compacted `@context` instead, so a caller can match its OWN prefix policy (the
     * site's `COMMON_PREFIXES` with `https://schema.org/` + `dcterms`/`prov`/`geo`/`void`/
     * `ex`, or a query's declared `PREFIX` lines) and get byte-parity output. Each
     * entry must be an array starting with two strings, even when compaction is off.
     * Extra elements are ignored. The last mapping for each prefix wins.
     *
     * This is the document-export counterpart to [`query_quads`](Self::query_quads),
     * which returns a CONSTRUCT/DESCRIBE *result graph* as flat N-Triples: `serialize`
     * writes the **store itself** in a readable syntax. Errors only if `format` is
     * not one of the recognised values, or `prefixes` is malformed (a `JsError`);
     * serialisation itself is infallible. Available only when the crate is built with the
     * OPT-IN `serialize-rdf` feature — the site REPL bundle enables it; the lean default
     * bundle does not. (JSON-LD *serialise-out* needs no extra feature: the writers
     * live under `serialize-rdf`; the `jsonld` feature is INGEST-only.)
     */
    serialize(format: string, pretty: boolean, indent: string | null | undefined, abbreviate: boolean, prefixes?: Array<any> | null): string;
    /**
     * sq-oy1f.5: serialises the store as a **full W3C JSON-LD 1.1 Compaction**
     * document against a caller-supplied `@context`.
     *
     * Where [`serialize`](Self::serialize)`("jsonld-compacted", …)` only abbreviates IRIs
     * to `prefix:local` CURIEs from a `[prefix, iri]` map (a *prefix-only* `@context`), this
     * applies the real **W3C JSON-LD 1.1 Compaction Algorithm** against the `@context` JSON
     * you pass: **term definitions** (`{"name":"http://…/name"}` or the expanded
     * `{"@id"/"@reverse","@type","@language","@container"}` form), **`@vocab`**, **type
     * coercion** (a term `@type` matching a datatype collapses the value object;
     * `@type":"@id"`/`@vocab` collapse a node reference to a bare IRI string), **language
     * coercion**, **`@container`** (`@set`/`@list`/`@language`/`@index`), **`@reverse`**
     * terms, and `@id`/`@type` keyword aliasing — value + node + IRI compaction against the
     * active context. The whole dataset is emitted (named graphs as nested `@graph` nodes).
     *
     * `context` is the `@context` **JSON text** — e.g. `'{"@vocab":"http://schema.org/"}'`
     * or `'{"name":"http://xmlns.com/foaf/0.1/name"}'`. Malformed JSON and
     * non-object values throw a `JsError`. If the processor rejects the context
     * object, the writer returns expanded JSON-LD instead.
     *
     * `pretty` selects the indented multi-line shape (whitespace-only re-indentation of the
     * minified document); `indent` is the indent unit (`undefined`/`null` ⇒ two spaces,
     * ignored when `pretty` is `false`).
     *
     * The `sparq-jsonld` writer represents RDF 1.2 triple terms as opaque `@id`
     * strings. These terms cannot round-trip through JSON-LD. Requires `serialize-rdf`
     * only. The `jsonld` feature controls input.
     */
    serializeCompact(context: string, pretty: boolean, indent?: string | null): string;
    /**
     * Serialises the store as a **framed** JSON-LD 1.1 document: the nodes that match
     * `frame`, nested in the shape the frame gives and compacted against its `@context`.
     *
     * `frame` is the frame's JSON text, an object such as
     * `{"@context":{"@vocab":"http://ex/"},"@type":"Book"}`. The whole dataset is framed as
     * the JSON-LD specification defines it: a frame without a top-level `@graph` sees all
     * graphs merged. `pretty` and `indent` work as in
     * [`serializeCompact`](Self::serialize_compact).
     *
     * Malformed JSON and non-object frames throw before processing. Processor errors
     * start with the specification's error code, such as `invalid frame`.
     *
     * **Remote contexts.** This module never fetches. A frame that names a context by URL
     * throws unless `documentLoader` is given: a **synchronous** function that takes the URL
     * and returns the document text, or a jsonld.js-style object `{ document, documentUrl?,
     * contentType?, contextUrl? }` whose `document` is text or parsed JSON. It decides which
     * URLs to answer, so fetch the contexts you trust first and look them up in it. An error
     * it throws refuses the URL.
     */
    serializeFramed(frame: string, pretty: boolean, indent?: string | null, documentLoader?: Function | null): string;
    /**
     * Applies a SPARQL 1.1 Update to the default or named graphs and returns a **new**
     * store. The receiver is unchanged even on error. For in-place changes without a
     * full rebuild, use [`updateInPlace`](Self::update_in_place).
     */
    update(sparql: string): Store;
    /**
     * Applies a SPARQL 1.1 Update IN PLACE through the store's delta overlay
     * (`sparq_engine::update_in_place`). Data operations avoid an index rebuild.
     * `GRAPH` blocks / graph templates / `CLEAR` /
     * `DROP` / `CREATE` address named graphs. The dictionary grows append-only,
     * so existing term ids stay valid. If a later operation fails, earlier operations
     * in the same request remain applied.
     */
    updateInPlace(sparql: string): void;
    /**
     * sq-yqi1 (#162): validates an RDF **data graph** against a SHACL
     * **shapes graph**, returning a SHACL validation report as a JSON string.
     *
     * `data` and `shapes` use the same `format`, any syntax [`Store::load`] accepts,
     * including JSON-LD with the `jsonld` feature. Both loads fold named graphs into
     * the default graph. This stateless call ignores the receiver's stored triples and
     * uses `sparq-shacl`'s SHACL Core + SHACL-SPARQL (`sh:sparql`, §5.2) engine. To
     * validate the triples the store already holds instead, use
     * [`validate_store`](Self::validate_store) (`validateStore`).
     *
     * Returns a JSON string encoding `{ conforms: boolean, results: [...] }`. Each result
     * has `focusNode`, `path`, `value`, `sourceShape`,
     * `sourceConstraintComponent`, `severity` and `message`. `path` and `value` can
     * be `null`. A result fails conformance if its severity is in `sh:conformanceDisallows`,
     * which defaults to `sh:Violation`, `sh:Warning` and `sh:Info`. An incomplete
     * shapes model can also give `conforms: false` with no results. This JSON omits
     * diagnostics, including rule failures with `shacl-af`.
     *
     * Errors only if a graph fails to parse (a `JsError` carrying the parse
     * error) — malformed shapes are skipped by the engine, never surfaced as an
     * error. Small-document write-validation (~10–100 triples) sits far below
     * the wasm linear-memory ceiling; very large data graphs should use the
     * server-side HTTP `validate` path instead (#162 path (c)).
     *
     * The method borrows both input strings and drops the parsed graphs on return.
     */
    validate(data: string, shapes: string, format: string): string;
    /**
     * gh-2520: validates the triples **already loaded in this
     * store** against a SHACL shapes document, returning the same JSON report
     * [`validate`](Self::validate) does.
     *
     * This is the stateful counterpart of [`validate`](Self::validate): the data
     * graph is the receiver's own contents (whatever `load` / `loadDataset` /
     * `update` / `applyDelta` left in it), so a repeat validation — the same
     * store re-checked as shapes are edited — parses only the *shapes* document
     * per call instead of re-parsing the data document every time. `shapes` is an
     * RDF document in any syntax [`Store::load`] accepts. Only a failure to load
     * that document throws. For data loaded with `load`, the results match
     * [`validate`](Self::validate) up to blank node labels. Labels for anonymous
     * shapes can change between calls.
     *
     * **Scope:** validation observes the store's **default graph** only. Triples
     * loaded into named graphs by [`load_dataset`](Self::load_dataset) are not
     * focus-node candidates or value nodes here — `load` folds named graphs into
     * the default graph, so a store built that way validates in full. The wasm
     * linear-memory ceiling still applies: validating a very large store is
     * better done server-side (the `sparq-server` HTTP `validate` path).
     */
    validateStore(shapes: string, format: string): string;
    /**
     * The number of distinct triples in the default graph.
     */
    readonly size: number;
}

/**
 * Builds a [`Store`] from the chunks of one RDF document.
 *
 * ```js
 * const loader = new StoreLoader("turtle", response.url);
 * for await (const chunk of response.body) loader.push(chunk); // Uint8Array
 * const store = loader.finish();
 * ```
 *
 * A chunk may end anywhere, even inside a token or a UTF-8 character. By default
 * the loader folds named graphs into the default graph. Triple terms may nest
 * 128 deep. `Store.load` may reject nested Turtle collections that this loader accepts. This
 * refuses a `"""` or `'''` string inside a triple term, which `Store.load` may accept.
 */
export class StoreLoader {
    free(): void;
    [Symbol.dispose](): void;
    /**
     * Ends the document and returns its store.
     *
     * Throws if the document stops in the middle of a statement or a UTF-8 character, if an
     * earlier `push` threw, or if the loader has already finished.
     */
    finish(): Store;
    /**
     * Starts a document of `format`: `"turtle"` | `"trig"` | `"ntriples"` | `"nquads"`, or
     * one of the aliases `Store.load` takes. JSON-LD needs its whole document, so it is
     * refused here.
     *
     * `base` resolves relative IRIs in Turtle and TriG. The other formats ignore it.
     * With `dataset` true, named graphs are kept as `Store.loadDataset`
     * keeps them; otherwise their triples go into the default graph.
     */
    constructor(format: string, base?: string | null, dataset?: boolean | null);
    /**
     * Parses the next chunk of the document.
     *
     * Throws after `finish()` or on a parse, UTF-8 or input limit error. After an
     * error every later call throws the same error, so a partial document never
     * becomes a store.
     */
    push(chunk: Uint8Array): void;
}

/**
 * Canonicalizes an **N-Quads document** and returns its RDFC-1.0 canonical
 * N-Quads (canonically sorted, one quad per line, blank nodes relabelled to
 * `_:c14nN`, each line `\n`-terminated). Two N-Quads documents that denote
 * RDF-isomorphic datasets — i.e. differ only in blank-node labels and/or quad
 * order — produce byte-identical output, so a caller can hash / compare the
 * result for an isomorphism-aware dataset `equals` / `contains` / content hash.
 *
 * `input` is parsed as N-Quads (the default graph is a 3-term line; named
 * graphs carry their graph term). Duplicate quads count once. Empty input yields
 * an empty string. Malformed input, RDF 1.2 triple terms and canonicalization
 * limit errors return a `JsError` in wasm.
 */
export function canonicalizeNQuads(input: string): string;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_quadchunks_free: (a: number, b: number) => void;
    readonly __wbg_solutioncursor_free: (a: number, b: number) => void;
    readonly __wbg_store_free: (a: number, b: number) => void;
    readonly __wbg_storeloader_free: (a: number, b: number) => void;
    readonly canonicalizeNQuads: (a: number, b: number) => [number, number, number, number];
    readonly quadchunks_next: (a: number) => [number, number];
    readonly solutioncursor_batchSize: (a: number) => number;
    readonly solutioncursor_next: (a: number) => [number, number];
    readonly solutioncursor_rowCount: (a: number) => number;
    readonly solutioncursor_vars: (a: number) => [number, number];
    readonly store_applyDelta: (a: number, b: number, c: number, d: number, e: number) => [number, number];
    readonly store_ask: (a: number, b: number, c: number) => [number, number, number];
    readonly store_askWithMaxRows: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly store_compact: (a: number) => [number, number];
    readonly store_count: (a: number, b: number, c: number) => [number, number, number];
    readonly store_deriveForm: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number) => [number, number, number, number];
    readonly store_explain: (a: number, b: number, c: number) => [number, number, number, number];
    readonly store_explainAnalyze: (a: number, b: number, c: number) => [number, number, number, number];
    readonly store_explainPlanAnalyzeJson: (a: number, b: number, c: number) => [number, number, number, number];
    readonly store_explainPlanJson: (a: number, b: number, c: number) => [number, number, number, number];
    readonly store_heapBytes: (a: number) => number;
    readonly store_load: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly store_loadBytes: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly store_loadBytesWithBase: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number];
    readonly store_loadCompressed: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly store_loadDataset: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly store_loadDatasetWithContexts: (a: number, b: number, c: any) => [number, number, number];
    readonly store_loadJsonLdWithContexts: (a: number, b: number, c: any) => [number, number, number];
    readonly store_loadWithBase: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number];
    readonly store_new: () => [number, number, number];
    readonly store_parseShaclCompact: (a: number, b: number, c: number, d: number, e: number) => [number, number, number, number];
    readonly store_query: (a: number, b: number, c: number) => [number, number, number, number];
    readonly store_queryChunks: (a: number, b: number, c: number) => [number, number, number];
    readonly store_queryCursor: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly store_queryQuads: (a: number, b: number, c: number) => [number, number, number, number];
    readonly store_queryQuadsChunks: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly store_serialize: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => [number, number, number, number];
    readonly store_serializeCompact: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number, number];
    readonly store_serializeFramed: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number, number, number];
    readonly store_size: (a: number) => number;
    readonly store_update: (a: number, b: number, c: number) => [number, number, number];
    readonly store_updateInPlace: (a: number, b: number, c: number) => [number, number];
    readonly store_validate: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number, number, number];
    readonly store_validateStore: (a: number, b: number, c: number, d: number, e: number) => [number, number, number, number];
    readonly storeloader_finish: (a: number) => [number, number, number];
    readonly storeloader_new: (a: number, b: number, c: number, d: number, e: number) => [number, number, number];
    readonly storeloader_push: (a: number, b: number, c: number) => [number, number];
    readonly querychunks_next: (a: number) => [number, number];
    readonly __wbg_querychunks_free: (a: number, b: number) => void;
    readonly __wbindgen_malloc: (a: number, b: number) => number;
    readonly __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_exn_store: (a: number) => void;
    readonly __externref_table_alloc: () => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __externref_table_dealloc: (a: number) => void;
    readonly __wbindgen_free: (a: number, b: number, c: number) => void;
    readonly __externref_drop_slice: (a: number, b: number) => void;
    readonly __wbindgen_start: () => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
