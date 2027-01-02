# sparq-core

<p>
  <a href="https://crates.io/crates/sparq-core"><img src="https://img.shields.io/crates/v/sparq-core.svg" alt="crates.io"></a>
  <a href="https://docs.rs/sparq-core"><img src="https://docs.rs/sparq-core/badge.svg" alt="docs.rs"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

The **[RDF](https://www.w3.org/TR/rdf12-concepts/) triplestore** at the heart of
[sparq](../../README.md) — the storage substrate every other sparq crate builds on.

Load [RDF 1.2](https://www.w3.org/TR/rdf12-concepts/) with named graphs and triple terms.
Even after reopening a store, `Graph::has_raw_memory_indexes()` checks whether the
default graph's raw indexes and dictionary are held entirely in memory.

## 🚀 Quickstart

```rust
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use sparq_core::Graph;

let turtle = r#"<http://example.org/alice> a <http://schema.org/Person> ."#;
let g = Graph::load_str(turtle, "turtle")?;

let count = g.len();
assert_eq!(count, 1);
# Ok(()) }
```

## Literal validation and evaluation caches

`numeric_literal_valid(value, datatype)` checks raw lexicals and integer facets independently of arithmetic capacity.
`numeric_literal_f64` gives a possibly rounded image within arithmetic capacity. `numeric_cache_value`
also excludes NaN and decimals flagged by `decimal_needs_exact_comparison`. Check `Graph::has_decimal_needing_exact_comparison` before a cache-only scan to avoid dropping valid exact values.

`temporal::ExactTimeline` / `Graph::exact_temporal_value` borrow exact fractional keys with checked calendar/timezone parsing; `ExactTimeline::whole_micros` abbreviates one to an integer sort key, and `ExactTimeline::fraction` gives its digits; initialized keys survive dictionary appends, which parse only new temporal IDs. Legacy epoch caches remain approximate.
Raw lexicals preserve whitespace; dateTimeStamp requires a timezone. Malformed input returns `None`; [API details](../../skills/data-formats/SKILL.md) cover range and cost.
Pair `ExactTimeline::equality_key()` with `ExactTemporal::kind` for exact equality.

**Legacy mmap archives:** `Graph::open` ignores the old unversioned
`numerics.bin`/`temporals.bin` and both v2 caches, rebuilding in memory while
preserving RDF terms and triples. Writers use `numerics-v3.bin` (header `SPQNUM3a` to `SPQNUM3d`; earlier `SPQNUM03` files stay mapped) and `temporals-v4.bin`.
Older numeric headers, missing files and wrong-sized caches trigger rebuilds.
Legacy opens cost a dictionary scan and cache allocation until migrated with
`Graph::open(old)?.save(new)?`. Current compatible caches remain memory-mapped.
Versions mark semantic compatibility, not integrity; the trusted-storage contract
still applies. A directory has one writable holder (`dir_lock`); read-only opens share it among
readers. A second conflicting holder gets `WouldBlock`. Journal checkpoints append named-slot changes, fold manifest history as it grows, and store new slots with an empty-base marker and a WAL. Compaction packs eligible small child bases while preserving dictionary IDs. With the outside lock held, compaction also migrates eligible full bases in a clean image and preserves the index encoding of bases that stay full. Removing a child from memory keeps its persisted entry. Writable opens check write access to existing logs, check that missing logs can be created, and validate the layout before cleaning undeclared slots. Read-only opens leave undeclared slots alone. Full saves and builds sync their index files and caches. `Graph::compact_named_slot` compacts one named graph and leaves the others alone; it syncs the new files one by one. Whole compaction, vacuum and restore write the new base beside the store and make it durable once, before the swap: with a single `syncfs` on ext4 or xfs (Linux 5.8 or later), and file by file elsewhere. That `syncfs` also flushes other pending writes on the filesystem, so it takes longer beside a busy writer, and a write error there that has nothing to do with the store can refuse one compaction: the store is left as it was, and the call can be repeated. Compaction and restore then return while a background thread removes the replaced base (Windows removes it first), so its disk space is freed a little later. The next swap, `vacuum`, `close` and dropping the graph wait for that thread.
Ownership checks are advisory; concurrently creating nested stores or racing filesystem changes is unsupported. See the [data-formats guide](../../skills/data-formats/SKILL.md).

## ✨ Features

- **RDF parsing & ingest** — load Turtle, N-Triples, N-Quads and TriG from `&str` or `Read`. Opt into `jsonld` or `rdfxml` for JSON-LD or RDF/XML.
  With `mmap`, `Graph::load_file` folds named graphs into the default graph. On Unix with `parallel`, chunks require a regular file of at least 8 MiB at offset zero.
  N-Triples works on any thread count. Turtle needs one thread, `native-ttl` off, one statement per line after any directives and the first statement within 2 MiB.
  A line can fill a whole chunk or file. Two batches of dictionaries and rows can coexist with the graph. A failed row reservation is skipped.
  On failure `load_file` buffers the file. `Graph::load_file_in_chunks` returns `None` instead. Supply your own decoder to [stream compressed input](../../skills/data-formats/SKILL.md).
- **Opt-in validated fast ingest** — the `iri-fast` feature (OFF by default) has the byte-level
  N-Triples/N-Quads loader validate every IRI against RFC-3987 through a prefix-memoized fast
  path in front of `oxiri` — accepting *exactly* what `oxiri` accepts (a mandatory
  differential-fuzz equivalence gate), so the parallel loader reaches conformance parity with
  the serial oxttl path at fast-path cost. Zero new dependency (`oxiri` is already in-tree).
- **Opt-in native Turtle parser** — the `native-ttl` feature (OFF by default) replaces the oxttl
  Turtle path with a hand-rolled byte-level tokenizer/parser (full grammar: prefixes/base,
  collections, blank-node property lists, predicate-object lists, numeric/boolean/triple-quoted
  literals, RDF 1.2 reifiers/triple-terms/annotations). It is a byte-identical drop-in — IRI
  resolution delegates to the same `oxiri` automaton oxttl uses, so resolved terms match, and the
  full W3C rdf-turtle suite passes an *identical* pass/fail set (a differential + conformance
  ratchet pin this). Only anonymous blank-node labels differ, as they do between two oxttl runs.
- **Triple-pattern scans** — query any pattern, including on reopened `compact-index` stores. `graph.store().has_perm(perm)` checks whether an order is available without reading rows. `scan_perm` and `scan_perm_batches` return `None` for unavailable orders or invalid prefixes. `graph.store().is_compressed()` reports whether any base index uses block compression. `graph.store().scan_batches` lends nonempty batches in index order. A miss produces no callbacks. Callers can stop before the next compressed block, even when deletions leave a partial batch. Native `Graph::scan_string_objects` can skip raw predicate blocks using lexical bounds learned on a complete scan. One scan per store can build bounds at a time. If the builder is busy or the index is full, scans of new predicates read every block. See the [scan contract](../../skills/data-formats/SKILL.md#plain-string-object-scans).
- **Incremental updates** — start from `Graph::new()` / `Graph::default()` (an empty graph) and
  `insert_triple(s, p, o)` / `remove_triple(s, p, o)` a single triple from `oxrdf` terms, or apply
  a whole batch with `apply_delta` — in place, with an optional write-ahead log.
- **Pending changes** — `graph.store().has_pending(&pattern)` checks both insertions and
  deletions. Unchanged raw ranges still borrow their base rows. Ordered scans merge
  changes with runs of base rows. A scan covering all deletions caches their order
  immediately. Other reads count toward a threshold of `ilog2(deletion_count)`
  linear passes, including the cost of partial sorts. The default-off
  `overlay-deleted-projections` feature sets this threshold to zero. The first
  `estimate` or `has_pending` after an update can sort pending changes in its order.
  Forks and snapshots share built projections of additions and deletions. Each
  holder counts them in `heap_bytes`. Changing the deletion set resets its caches.
- **Out-of-core store** — query datasets larger than RAM from a memory-mapped on-disk store,
  with optional block compression and near-zero resident heap. The opt-in `block-bloom` feature
  adds per-block Bloom filters on high-NDV columns to skip the block decode on equality-bound
  point lookups for an id that is ABSENT from the permutation (result-equivalent, never
  serialised; for a PRESENT id the zone map already narrows the candidate window to about one
  block, so there is little left to skip).
  Predicate statistics save in deterministic order. Older unordered files remain readable.
  Check `graph.store().has_exact_pred_stat(predicate)` before using that predicate's counts to prove uniqueness. Use `has_exact_pred_stats()` for the entire store.
- **Compressed-seek column codecs (prototype)** — the opt-in `elias-fano` feature adds
  Elias-Fano and Partitioned-Elias-Fano codecs whose `next_geq(target)` answers a successor
  query *directly on the compressed data*, without the whole-block decode the varint block codec
  needs. It is a measurement-gated spike: not routed into the store, not called by any join, and
  carrying its own **native-only** A/B harness against the incumbent codec (it times with
  `std::time::Instant`, so the `wasm32` half of the comparison is unresolved). Pure `std`, no new
  dependency.
- **Named graphs & RDF 1.2** — full quad storage and
  [triple terms](https://www.w3.org/TR/rdf12-concepts/).
- **Thread-safe sharing** — `Graph` is `Send + Sync`, so one store serves many server threads;
  the opt-in `shared` feature adds an ergonomic `SharedGraph` handle for axum/actix state.

## 📚 Learn more

- **How-to** — [`skills/data-formats/SKILL.md`](../../skills/data-formats/SKILL.md) (ingest)
  and [`skills/sparql-query/SKILL.md`](../../skills/sparql-query/SKILL.md) (Rust API).
- **API reference** — [docs.rs/sparq-core](https://docs.rs/sparq-core).
- **Design** — [`research/ARCHITECTURE.md`](../../research/ARCHITECTURE.md); the indexing,
  compression and parsing verdicts live across the [`research/`](../../research) tree.
- **Performance** — numbers are not baked into docs; see the
  [benchmarks dashboard](https://sparq.jeswr.org/dev/bench).
- **Contribute** — [`AGENTS.md`](../../AGENTS.md) and [`CONTRIBUTING.md`](../../CONTRIBUTING.md).

## License

[MIT](../../LICENSE).
