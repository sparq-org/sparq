---
name: jsonld
description: Parse, expand, flatten, compact, and frame W3C JSON-LD 1.1 with sparq — the native document-level pipeline in the `sparq-jsonld` crate (expand/flatten/compact/frame/toRdf/fromRdf over a JSON AST, deny-by-default document loader) and how each surface exposes it (native CLI `dump … jsonld-compact --context` / `jsonld-framed --frame`, Python `Graph.serialize` and `sparq.expand/compact/flatten/frame`, the HTTP server's `application/ld+json` content-negotiation, the Solid/LWS server's profile-aware expanded/compacted negotiation, the wasm `serializeCompact`, the engine's RDF-first writer matrix). Use when converting JSON-LD document forms, choosing a surface, or reasoning about the honest conformance / remote-loading posture.
license: MIT
metadata:
  version: "0.1.0"
  homepage: https://github.com/sparq-org/sparq
---

# sparq JSON-LD 1.1

How to move a JSON-LD 1.1 document between its four output forms — **expanded**,
**flattened**, **compacted**, **framed** — and how each sparq surface exposes them.

JSON-LD document processing, RDF writing and Graph ingest are distinct surfaces:

1. **The native document-level pipeline** — the `sparq-jsonld` crate implements the
   W3C JSON-LD 1.1 API + Framing algorithms with zero mandatory dependencies. It
   operates on JSON trees (`expand`, `flatten`, `compact`, `frame`, `to_rdf`, `from_rdf`).
   This is the Rust API you call directly for document-form conversion.
2. **The engine's RDF-first writer matrix** — `sparq_engine::serialize::*` behind the
   `serialize-rdf` feature. sparq always holds RDF, so the CLI / server / wasm surfaces
   serialise **from a `Graph`** through this writer (see
   `skills/data-formats/SKILL.md`, recipe 6). The engine-serialize cutover (bead
   `sq-oy1f.41`) has joined the two paths for the **full-algorithm** forms:
   `graph_to_jsonld_compact` / `graph_to_jsonld_framed` are now thin `from_rdf ∘ compact` /
   `from_rdf ∘ frame` adapters over the native pipeline, so "what the CLI emits" for
   `jsonld-compact` and "what `sparq_jsonld::compact` produces" are the same code. The
   `JsonLdForm::{Expanded, Flattened, Compacted}` writer (the prefix-only `@context` form) is
   still the engine's own, so this skill says which is which for every surface.
3. **Graph JSON-LD ingest** — `Graph::load_str`, `load_file`, `load_dataset` and their variants
   run the native conversion, with random labels for unlabelled blank nodes. So do the CLI
   and the server, for files too. They refuse remote contexts. `Graph::load_jsonld_with_loader`, and
   `load_jsonld_dataset_with_loader` to keep named graphs, take a `DocumentLoader` for them. A string with a language and a base direction becomes an RDF 1.2
   `rdf:dirLangString`. `Graph::load_reader` reads the
   whole document first. The conversion's own limits apply to every loader: nesting and chains
   of term definitions of about 128, context work, memory for very many small values, and the
   text that the quads repeat (`rdf_text`). `JsonLdError::limit_message()` names the limit that a document passed.

## Native pipeline — the `sparq-jsonld` crate

`sparq-jsonld` is `#![forbid(unsafe_code)]`, has **zero mandatory dependencies**, and
is published to crates.io as part of `sparq-engine`'s dependency closure.
Its `html` feature is **off by default** and adds HTML/XHTML script extraction using
html5ever and quick-xml. JSON document processing has no mandatory dependencies.

The hidden `sparq_jsonld::sort` module exports `sort_by` and `sort_by_cached_key`
for use across sparq crates. Both preserve the order of equal items. On wasm32
they share a routine that sorts positions to reduce bundle size. These internal
helpers may change, so use Rust's slice methods in application code.

Enable the default-off `oxrdf` feature to collect checked RDF 1.2 quads.
Supply an absolute base IRI or `None`. The loader controls all remote access.

```rust
use sparq_jsonld::{quads::to_quads, to_rdf::ToRdfLimits, NoopLoader};

let text = r#"{"@id":"card","urn:name":"Alice"}"#;
let quads = to_quads(text, Some("https://pod.example/"), &NoopLoader,
                     ToRdfLimits::for_input_len(text.len()))?;
assert_eq!(quads[0].subject.to_string(), "<https://pod.example/card>");
# Ok::<(), sparq_jsonld::JsonLdError>(())
```

The result preserves graph names and traversal order. Quads can repeat. Valid blank
node labels survive. Each other label gets one fresh blank node per document. Language
and direction together give an RDF 1.2 directional string. Invalid resource IRIs and
language tags drop affected statements. An invalid base or literal datatype aborts
conversion. The sink also bounds the text of the emitted quads.

Documents that name the same context by URL share the processed context, across calls and
threads, as long as the loader returns the same text. The loader is asked each time.

For documents that share a vocabulary and repeat nested or scoped contexts,
enable `sparq-jsonld`'s `context-cache` Cargo feature (off by default).
The same `expand`, `flatten`, `compact` and `frame` calls then reuse successful
self-contained context applications on the same thread. The cache keeps up to
eight additional entries, including their parent term maps. It excludes contexts
with remote references or imports and results that change the previous context
link. Compaction can still reuse matching scopes within a call. The existing
root context cache works with either setting.

The value type is the crate's own tiny `Json` AST (no `serde_json`). Parse with
`Json::parse(&str)`, render with `value.write(&mut String)`; `json::write_string(&str, &mut String)`
appends one quoted JSON string without building a value. `Json::parse` rejects arrays
and objects nested deeper than `json::MAX_DEPTH` with a `JsonParseError`, so the recursive
walks over a parsed value stay within the stack. The crate's own processor
bounds itself. Before handing untrusted bytes to another that recurses (such as `oxjsonld`), run `untrusted::check_untrusted_jsonld(bytes)`:
an iterative check that refuses, with a `JsonParseError` instead of a stack overflow, arrays
and objects nested more than `json::MAX_UNTRUSTED_NESTING` (128) deep and term definitions in
a `@context` that chain more than 128 long (`{"t0": "t1:x", "t1": "t2:x", …}`), a `@context`
array of more than 128 entries, and `@import` (which merges another document's terms into a
context, so neither document alone shows a chain). It also refuses a document that would make
`oxjsonld` hold memory or do work out of proportion to its size, such as one long `@vocab` written out
for thousands of keys, or a large array deep inside other objects; pass the length of a long base IRI
with `check_untrusted_jsonld_with_base`. And it refuses `@list` or `@set` directly inside a term whose
`@container` is `@graph`, on which `oxjsonld` panics, a `@context` that puts a keyword together from
parts, such as `"@vocab": "@"`, and a term whose IRI is empty. `untrusted::is_limit(message)` tells such a refusal from a syntax error. Then read the parser's quads through `untrusted::limited(bytes.len(), quads)`,
which stops when their text passes the same limit. `rdf_text` has the same text limits for Turtle,
TriG, N-Triples, N-Quads and N3. The check returns a `RecursionCost`; when remote contexts are loaded,
check each and add their `total()`s, and check the document with
`check_untrusted_jsonld_with_contexts`, which takes the context documents too.
`json::check_nesting` / `json::NestingCheck` check nesting alone, the latter over input that
arrives in pieces. The Solid/LWS server runs the check on every JSON-LD document, ahead of this crate's
processor, and `untrusted::check_unique_keys(bytes)`, which refuses an object with the same key twice
(`Json::parse` keeps the last one). The
`sparq-core` loaders, and with them the wasm ones, use this crate's processor and its limits instead.

### The four operations

Every entry point takes the processing `options` and a `loader` (deny-by-default —
see below), and returns `Result<Json, JsonLdError>`:

```rust
use sparq_jsonld::{expand, flatten, Json, JsonLdOptions, NoopLoader};
use sparq_jsonld::compact::compact;
use sparq_jsonld::frame::{frame, FrameOptions};

let options = JsonLdOptions::default();   // the spec defaults (processingMode = json-ld-1.1)
let loader = NoopLoader;                   // no ambient network

// EXPAND — compact document -> canonical expanded array of node objects.
let expanded = expand(&input, &options, &loader)?;

// FLATTEN — expand, then node-map + fold named graphs, sorted by @id (an array).
let flattened = flatten(&input, &options, &loader)?;

// COMPACT — expand `input`, then compact the expanded form against a caller `context`
// (the context is embedded under @context in the result unless it is empty).
let compacted = compact(&input, &context, &options, &loader)?;

// FRAME — expand input + frame, run frame matching, compact against the frame's @context.
let framed = frame(&input, &frame_doc, &options, &FrameOptions::default(), &loader)?;
```

Signatures (exact, from `crates/sparq-jsonld/src/`):

```rust
pub fn expand(input: &Json, options: &JsonLdOptions, loader: &dyn DocumentLoader)
    -> Result<Json, JsonLdError>;
pub fn flatten(input: &Json, options: &JsonLdOptions, loader: &dyn DocumentLoader)
    -> Result<Json, JsonLdError>;
pub fn compact::compact(input: &Json, context: &Json, options: &JsonLdOptions,
    loader: &dyn DocumentLoader) -> Result<Json, JsonLdError>;
pub fn frame::frame(input: &Json, frame_doc: &Json, options: &JsonLdOptions,
    frame_options: &FrameOptions, loader: &dyn DocumentLoader) -> Result<Json, JsonLdError>;
```

If you already hold the expanded form, skip re-expansion with the `_expanded` variants:
`flatten_expanded(&expanded) -> Json` (infallible), `compact::compact_expanded(&expanded,
&context, &options, &loader)`, and `frame::frame_expanded(&expanded_input,
&expanded_frame, &options, &frame_options)`.

`frame::frame` is also split into its two halves, so a caller can hold or inspect the framed
expanded form before compacting it: `frame::frame_match(input, frame_doc, options,
frame_options, loader)` returns the framed **expanded** output, and
`frame::compact_framed(&framed, &context, options, frame_options, loader)` compacts it. When the
input is already `from_rdf` output, `frame::frame_match_from_rdf(from_rdf, frame_doc, options,
frame_options, loader)` takes it by value and regroups its graph map directly instead of
re-expanding and re-running node map generation, keeping its blank-node labels.

### End-to-end composition

The four operations compose as a full expand → flatten → compact → frame pipeline over
an inline document (the crate ships no stand-alone demo example; its only example,
`jsonld_conformance`, is the W3C suite scoreboard runner):

```rust
let input = Json::parse(DOCUMENT).expect("valid JSON");
let context = Json::parse(CONTEXT).expect("valid JSON");
let frame_document = Json::parse(FRAME).expect("valid JSON");
let options = JsonLdOptions::default();
let loader = NoopLoader;

let expanded = expand(&input, &options, &loader)?;
let flattened = flatten(&expanded, &options, &loader)?;   // expanded is already an array
let compacted = compact(&flattened, &context, &options, &loader)?;
let framed = frame(&compacted, &frame_document, &options, &FrameOptions::default(), &loader)?;
```

### Serialize RDF as JSON-LD (`fromRdf`)

`from_rdf::from_rdf` turns an RDF dataset into an expanded JSON-LD document. Its RDF
model is crate-local and dependency-free (`RdfTerm` / `RdfQuad`, constructed via
`RdfTerm::iri` / `blank` / `literal` / `typed_literal` / `lang_literal`), configured by
`FromRdfOptions` (`useNativeTypes` / `useRdfType`, `rdfDirection`). These are reached
via the module path, not a lib re-export:

```rust
use sparq_jsonld::from_rdf::{from_rdf, FromRdfOptions, RdfQuad, RdfTerm};
let expanded = from_rdf(&quads, &FromRdfOptions::default())?;
```

For native JSON-LD → RDF, call `to_rdf::to_rdf(&input, &options, &loader)`.
It returns `Result<Vec<RdfQuad>, JsonLdError>`, using the same crate-local RDF model.
It expands first, validates conflicting indexes, and converts named graphs, lists,
JSON literals and scalar values. `rdf_direction` supports both direction encodings;
`produce_generalized_rdf` defaults to false and enables blank-node predicates when true.
Blank-node subjects, objects, types and ordinary/reverse predicates share the same
identifier issuer, preserving their identity when relabeled.
`Graph::load_str(doc, "jsonld")` runs the same conversion.

To bound conversion, pass a `ToRdfLimits` value as the final argument to
`to_rdf_with_limits`. The ordinary `to_rdf` call uses `ToRdfLimits::default()`.
For example, to restrict the number of quads produced by a document, including
list cells and compound literals before deduplication, use

```rust
use sparq_jsonld::to_rdf::{to_rdf_with_limits, ToRdfLimits};
let limits = ToRdfLimits { max_quads: 4096, ..Default::default() };
let quads = to_rdf_with_limits(&input, &options, &NoopLoader, limits)?;
```

The defaults bound input container depth to 64, context work to `1 << 24`, emitted
quads to `1 << 22`, and each payload stage to `256 << 20` bytes. The processor's
recursion and context ceilings still apply when callers raise limits.
`ToRdfLimits::for_input_len(len)`, which the Graph loaders use, instead grows with the
document: it refuses none for its size alone, but still one whose contexts expand it far
beyond that, one that applies a large context, or the scoped contexts of its terms, in very
many different ways, and a large one that is little else than tiny values.
`max_context_work` charges term definitions (four each), copies of a term table (one for
every four terms) and the longer IRIs that contexts build or references resolve to. A
conversion applies a context once however many nodes use it on the same active context,
unless it has too many to remember. `max_memory`, which only `for_input_len` sets, estimates
the memory of the input, its expansion and the term definitions in use, one item at a time
if the document is read item by item. `max_bytes` counts keys and scalar bytes plus one per
JSON value, with separate allowances for input (including the expansion context, base and
loader bodies, each URL once), expansion and RDF term text. Expansion counts each retained
property name once per object, even when aliases merge. An `@index` map that adds the same
index to several items pays for each copy. During expansion, the processor counts retained
value objects, graph wrappers and list wrappers. If a loader validates a response with
`expand` or `to_rdf`, that temporary expansion uses none of the caller's expanded byte
allowance. Context work remains shared. The returned body still counts against the caller's
input byte and depth limits. These logical limits exclude allocator overhead. Bound raw
input before calling `Json::parse`. Exhaustion returns a `JsonLdError` with the
`ContextOverflow` code and a diagnostic, including when loading a scoped context. The
dataset is discarded. Errors returned by a context loader keep the usual context error
mapping regardless of their diagnostic text.

To load a store without an intermediate `Vec<RdfQuad>`, implement `to_rdf::RdfSink`
and call `to_rdf_sink(&input, &options, &loader, limits, &mut sink)`. The sink makes
its own term for each IRI, blank node and literal, keeps the document's blank-node
labels (any string, so check them) apart from fresh ones, and receives the quads as the
document is walked, those of a nested node before the quad that links to it. It must
tolerate a repeated quad, and must discard what it holds if the call fails.
`to_rdf_sink_str` takes the document's text instead, and holds one item at a time of a
top-level array, or of the `@graph` array in an object with only a `@context` before it. The
sink gets the quads of the items before a mistake in the JSON, too. If the sink keeps each term once, set `RdfSink::INTERNS`: then
`max_bytes` counts the input and the expanded document, but not the terms of every quad.
A sink that returns `true` from `stopped` ends the conversion with an error after that quad.

For compacted flattening, call
`flatten::flatten_with_context(&input, Some(&context), &options, &loader)`.
It retains the graph envelope while honoring property-level `compact_arrays`.
`None` or a JSON null context returns expanded flattened output. `flatten` and
`to_rdf` reject conflicting indexes with `conflicting indexes`; framing does too.
`node_map::try_generate_node_map(&expanded)` exposes that validation directly.
The existing infallible `generate_node_map` and `flatten_expanded` helpers retain
no error return; use the fallible operations when validating documents.

### Options and errors

`JsonLdOptions::default()` carries the specification defaults: `processing_mode =
JsonLd11`, `compact_arrays = true`, `compact_to_relative = true`, `ordered = false`,
`frame_expansion = false`, and the framing flag defaults (`embed = Once`, `explicit =
false`, `omit_default = false`, `require_all = false`). Adjust the fields you need
(`base`, `expand_context`, `rdf_direction`, etc.). Framing-only knobs live on
`FrameOptions`. For `omit_graph` and `prune_blank_node_identifiers`, `None`
uses the default for the active processing mode. The boolean `frame_default = false`
selects the merged graph unless the frame has a top-level `@graph`.

Every operation returns a `JsonLdError` carrying a `JsonLdErrorCode` — the full W3C
error-code registry, whose `as_str()` is the exact spec string (e.g. `"invalid frame"`,
`"invalid @embed value"`, `"loading document failed"`), so negative-test assertions are
exact. A selected compact IRI may validly have the original IRI spelling; prefix
confusion in JSON-LD 1.1 mode is checked only after term, vocabulary and compact-IRI
selection fail, before base-relative compaction. JSON-LD 1.0 compatibility mode
retains the legacy behavior without that error, including a property whose IRI
spelling becomes a compact IRI under a frame's context.

Compaction keeps the data where the recommendation would change it: a value whose
`@direction` a `@language` container cannot give back uses another term or the full IRI,
and an IRI that no relative reference resolves back to stays absolute. The same holds for
what a `@json` or `@list` term would read differently, such as a second JSON literal or a
list with an `@index`. A `@json` term takes its whole value as one JSON literal, whatever its
`@container`; under a map container, where some other processors read an object as a map,
compaction gives an object literal another term. Where the full IRI is itself a term whose `@container` or `@json` type
can read the value differently, compaction fails with `invalid set or list object`.

### Document loading is deny-by-default

Remote `@context` / `@import` / remote-document references are dereferenced **only**
through a `DocumentLoader`. The default `NoopLoader` **refuses every load** and raises
`JsonLdErrorCode::LoadingDocumentFailed`, so merely enabling JSON-LD grants a surface
**no ambient network**. `FsLoader` maps URL prefixes to **trusted local fixtures** only
(never attacker-supplied URLs). Applications supply their own loader for remote
documents and contexts. The CLI's `remote-contexts` feature adds an HTTP loader for
`dump` templates. Pass `--allow-remote-contexts <host[:port],…>` to allow the listed
hosts for `--context` and `--frame`. This does not enable fetching for input data.
An absolute IRI carried as `Json::Str` is loaded as a document by `expand`, and by
operations that expand their input. Non-IRI string scalars still expand to an empty array.

`RemoteDocument` carries raw `document` text, final `document_url`, `content_type`,
`context_url`, and optional `profile`. A loader performs redirects, reports HTTP failures,
selects alternate links, and rejects multiple context link headers with
`multiple context link headers`. The processor accepts `application/json`, JSON media
types ending in `+json`, and a missing content type as JSON-LD for compatibility.
Unsupported types and invalid JSON raise `loading document failed`, or
`loading remote context failed` in a context, also one to `@import`. `invalid remote context`
means JSON without a `@context` at the top. Context links apply to JSON other than `application/ld+json`; they are ignored for JSON-LD and HTML/XHTML.
Relative links and remote contexts resolve against the final document URL, even when
`options.base` overrides the base used for node identifiers.

With `features = ["html"]`, loaded `text/html` and `application/xhtml+xml` documents
support script extraction. The default selects the first JSON-LD script; a context comes from
the first one with the profile `http://www.w3.org/ns/json-ld#context`, if there is one.
`extract_all_scripts = true` merges all scripts, flattening their outer arrays.
A percent-decoded URL fragment selects the matching script `id` regardless of that flag.
Missing targets, wrong element types, and no script with the default option raise
`loading document failed`. Invalid script JSON raises `invalid script element`;
legacy HTML comment wrappers are not stripped. HTML character references inside script
text remain literal; XHTML uses XML character references and CDATA.
The first `<base href>` resolves against the final document URL (or explicit base
fallback) and supplies the base for extracted content. See
[loader and HTML examples](references/loading.md).

```rust
use sparq_jsonld::{DocumentLoader, JsonLdErrorCode, NoopLoader};
let err = NoopLoader.load_document("https://ex/ctx").unwrap_err();
assert_eq!(err.code(), JsonLdErrorCode::LoadingDocumentFailed);
```

## Surfaces — which form each one exposes

Every surface below serialises **from a `Graph`** through the engine's RDF-first writer, except
where noted; for the full-Compaction and Framing forms that writer is itself an adapter over the
native pipeline (`sq-oy1f.41`, above). Source of truth: `research/jsonld-interop-matrix.md`.

### Workbench (browser and desktop)

Choose JSON-LD when pasting into Import. The [workbench](../../gui/README.md#credentials)
resolves credential v1/v2, DID v1, Data Integrity v1/v2 and Multikey v1 context URLs
from bundled documents. It preserves named graphs, including proof graphs. Inline
other contexts or import Turtle or N-Quads. Credentials lists and queries the RDF
without checking signatures or decoding JWTs.

### Native CLI (`sparq-cli`, `jsonld` default-on)

The `jsonld` feature is **on by default** in the CLI binary (a maintainer-directed
exception, `sq-oy1f.4`), so JSON-LD read/write works out of the box; drop it with
`--no-default-features`. For these `dump` commands, put `sparq-cli` on your
`PATH` or use `target/debug/sparq-cli` after `cargo build -p sparq-cli` at the workspace root.

```sh
# out-format: turtle | turtle-pretty | trig | trig-pretty | nquads | ntriples
#           | jsonld[-expanded|-flattened|-compacted]
#           | jsonld-pretty[-expanded|-flattened|-compacted]
#           | jsonld-compact[-pretty]   (FULL W3C Compaction; needs --context <ctx.jsonld>)
#           | jsonld-framed[-pretty]    (W3C Framing; needs --frame <frame.jsonld>)
printf '%s\n' '<urn:alice> <urn:name> "Alice" .' > data.ttl
printf '%s\n' '{"name":"urn:name"}' > ctx.jsonld
printf '%s\n' '{"@context":{"name":"urn:name"},"@id":"urn:alice"}' > frame.jsonld
sparq-cli dump data.ttl turtle jsonld-flattened
sparq-cli dump data.ttl turtle jsonld-compact --context ctx.jsonld
sparq-cli dump data.ttl turtle jsonld-framed --frame frame.jsonld
```

Bare `jsonld` == `jsonld-expanded`. `jsonld-compacted` is the *light* prefix-only
`@context` (CURIE abbreviation); `jsonld-compact --context` runs the **full** W3C
Compaction Algorithm against your own context, and `jsonld-framed --frame` runs Framing.
Both files must contain a JSON object. Malformed JSON or a non-object gives a file error
and exit 1. If the processor rejects the object, the CLI exits 1 with the specification's error code.
`--jsonld-base`, `--rdf-direction` and the opt-in `--allow-remote-contexts` set the
processor options; see `skills/cli/SKILL.md`.

### HTTP server (`sparq-server`, `jsonld` default-on)

The server negotiates `application/ld+json` (gated on the `jsonld` feature, which the
server default build enables). A CONSTRUCT/DESCRIBE or Graph Store read requested as
`application/ld+json` returns the engine's **flattened** JSON-LD serialisation. A
`profile` on the range (`Accept: application/ld+json;profile="http://www.w3.org/ns/json-ld#…"`)
selects `expanded`, `flattened`, `compacted` or `framed`. Compaction uses common prefixes
unless you send `Link: <IRI>; rel="http://www.w3.org/ns/json-ld#context"`. Framing
requires `Link: <IRI>; rel="http://www.w3.org/ns/json-ld#frame"`. Each IRI must name
a file the operator supplied with `--jsonld-document IRI PATH`. See "Document forms" in
`skills/http-server/SKILL.md`.

### Solid/LWS server (`sparq-lws-core`, experimental)

The experimental Solid/LDP server reads JSON-LD through `quads::to_quads` with
`NoopLoader` after the iterative untrusted-input check. Its local writer groups
consecutive triples by subject and predicate. It honours the JSON-LD `profile` media-type parameter on
an explicit `Accept: application/ld+json;profile="…"` range, for the LDP and identity
read paths. The honoured profile is echoed back quoted in the response `Content-Type`
(`NegotiatedFormat::content_type`; `JsonLdProfileParam::iri` pins the canonical IRIs).
`expanded` is honoured byte-identically — the serialiser's default output IS the
expanded document form — while `compacted` applies a local, **context-free** structural
compaction over that output (`serialize_triples_negotiated` in
`sparq_lws_core::ldp::content`): no context is used or fetched, preserving the crate's
no-remote-context SSRF posture. This is a document-form step scoped to the server's own
serialiser shape, **not** the full W3C Compaction Algorithm (that lives in
`sparq-jsonld`). An honoured profile never serves stored bytes verbatim and derives a
profile-specific variant ETag exactly when the bytes differ
(`NegotiatedFormat::serves_stored_verbatim` / `variant_suffix`).

### wasm / npm (`@sparq-org/sparq`, JSON-LD opt-in)

The `jsonld-contexts` feature in the default npm builds accepts context documents
as `[[url, documentText], …]`. Call `Store.loadDatasetWithContexts(text, contexts)`
to keep named graphs or `Store.loadJsonLdWithContexts(text, contexts)` to fold them
into the default graph. Both throw on missing context URLs and never fetch them.

For custom `sparq-wasm` builds, enable `jsonld` for ingest and `serialize-rdf` for output.
Both are off by default. With `serialize-rdf`, a raw wasm `Store` instance exposes
`serializeCompact(context, pretty, indent?)` for a context object supplied as JSON text.
It throws on malformed JSON or a non-object. Like the engine's `graph_to_jsonld_compact`,
it returns expanded JSON-LD if the processor rejects the object. The expanded / flattened / compacted forms
come from the engine writer via the store's serialize methods.
`serializeFramed(frame, pretty, indent?, documentLoader?)` frames the store and throws the
specification's error for a rejected frame. Remote contexts are answered only by the
caller's synchronous `documentLoader`. See `skills/javascript-wasm/SKILL.md`.

### Python (`sparq-rdf`, JSON-LD default-on)

The Python wheel reads and writes JSON-LD by default. `Graph.serialize(format=…)` takes the
CLI's out-format names, with `context=` and `frame=` as Python values. `sparq.expand`,
`sparq.compact`, `sparq.flatten` and `sparq.frame` transform JSON-LD documents with pyld's
signatures and option names. They fetch nothing unless `options["documentLoader"]` is given.
See `skills/python/SKILL.md`.

## Honest conformance status

sparq drives the official `w3c/json-ld-api` and the separate `w3c/json-ld-framing`
suites through eight ratcheted lanes.
Floors are measured minimum pass counts at the pinned revision and may only rise.
The JSON-LD EARL report measures JSON-LD 1.1 API operations via `sparq-jsonld`
(expand, compact, flatten, frame, toRdf, fromRdf). `sparq-core`'s Graph loaders run the
same conversion. These counts do not measure
HTTP negotiation, CLI flags, Python bindings, or wasm bundle contents.

| Lane | Measured floor | Oracle |
| ---- | -------------: | ------ |
| toRdf | 460 / 467 | native RDF dataset comparison, which each entry's load into a Graph must equal |
| fromRdf | 52 / 53 | native document comparison + RDF round-trip |
| expand | 381 / 385 | native document comparison |
| flatten | 55 / 58 | native document comparison, including context and negative cases |
| compact | 244 / 246 | native normative document comparison |
| frame | 92 / 92 | native normative document comparison |
| html | 49 / 50 | native expand/compact/flatten/toRdf with HTML/XHTML extraction |
| remote-doc | 18 / 18 | native expansion through virtual manifest responses |

The Graph comparison gives the processor the raw input and base only, as the loader has no
options and refuses remote contexts. The toRdf lane's 460 passes include legacy 1.0-only
entries, which run in the processor's 1.0 mode; its EARL subset is 448 / 448, within the API report's 1295 / 1296 applicable entries.

The authoritative constants are in `crates/sparq-conformance/src/floors/`.
EARL excludes only JSON-LD 1.0-only entries. All other unexecuted entries fail;
HTML `#tr006` remains a reported failure because its expected empty dataset contradicts
Process HTML step 4's required loading error when no script exists and
`extractAllScripts` is false. The HTML failure ceiling is one; remote-doc's is zero.
The in-memory manifest loader maps suite URLs to local files and models media types,
status, redirects, context links and alternates without sockets or network access.
Fetch the pinned suites with `scripts/fetch-jsonld-tests.sh` and
`scripts/fetch-jsonld-framing-tests.sh`, then run the test from the workspace root.

```sh
cargo test -p sparq-conformance --features jsonld-suite --test jsonld_suite
```

The same test binary runs a non-EARL ingest differential. Add
`differential -- --nocapture` to the command above to see per-case disagreements.
The repository and fuzz corpora run offline even without the W3C checkout.

## See also

- `skills/data-formats/SKILL.md` — the engine's RDF-first writer matrix (recipe 6),
  `Graph::load_str(doc, "jsonld")` ingest, and pretty JSON-LD.
- `research/jsonld-interop-matrix.md` — the evidence-indexed, surface-by-surface
  landed-state inventory (the source of truth for the surface table above).
- `research/jsonld-1.1-design.md` — the document-level pipeline design record (epic
  `sq-oy1f`).
- JSON-LD 1.1 API: <https://www.w3.org/TR/json-ld11-api/> · Framing:
  <https://www.w3.org/TR/json-ld11-framing/>
