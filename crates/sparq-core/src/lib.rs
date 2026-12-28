#![doc = include_str!("../README.md")]
// MS-G2 (sq-8wbn): make `// SAFETY:` mandatory on every first-party unsafe
// block. Mechanically enforces the per-site argument the unsafe-register documents.
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod accept;
#[path = "accept/specificity.rs"]
mod accept_specificity;
pub mod baseenc;
#[cfg(feature = "mmap")]
mod backing;
pub mod civil;
pub mod compress;
pub mod dict;
pub mod hex;
#[cfg(feature = "dict-spill")]
pub mod dictspill;
// sq-96hp1 (survey §A2 / research/data-structures.md §B1): the OPT-IN Elias-Fano
// / Partitioned-Elias-Fano column codecs with compressed `next_geq` seek. OFF by default — it is
// a MEASUREMENT-GATED prototype plus its A/B harness, deliberately NOT routed as a `PermData`
// variant and not called by any join, so the shipped store keeps the varint block codec
// bit-exactly and the lean default / wasm build pays nothing. Pure `std`, no new dependency.
#[cfg(feature = "elias-fano")]
pub mod eliasfano;
#[cfg(feature = "mmap")]
pub mod dir_lock;
#[cfg(all(test, feature = "mmap"))]
mod fault;
#[cfg(feature = "mmap")]
mod checkpoint;
#[cfg(feature = "mmap")]
mod child_base;
#[cfg(feature = "mmap")]
mod named_append;
#[cfg(feature = "mmap")]
mod group;
#[cfg(all(test, feature = "mmap"))]
mod crash;
#[cfg(all(test, feature = "mmap"))]
mod journal_tests;
#[cfg(all(test, feature = "mmap"))]
mod swap_tests;
#[cfg(feature = "mmap")]
pub mod extsort;
// (sq-7d3dj.18) Prefix-memoized IRI-validation fast path in FRONT of the full
// `oxiri` RFC-3987 automaton. OPT-IN behind `iri-fast` (OFF by default) so the lean default /
// wasm build never names `oxiri` as a direct dep and pays nothing; when on, the parallel
// N-Triples / N-Quads loader validates each IRI through it (fast path, oxiri-equivalent).
#[cfg(feature = "iri-fast")]
pub mod iri;
pub mod json;
#[cfg(feature = "mmap")]
mod load_file;
pub mod meter;
mod metered;
mod named_index;
#[cfg(test)]
mod named_index_tests;
pub mod net;
mod nt;
pub mod percent;
// sq-jocpn: the opt-in native byte-level Turtle parser. OFF by default (it names
// `oxiri` as a dep for byte-identical base resolution) so the lean default / wasm build never
// links it and the incumbent oxttl Turtle path stays shipped until this drop-in is A/B-validated.
#[cfg(feature = "native-ttl")]
mod ttl;
// sq-yj76l (gh #1121): the opt-in `SharedGraph` server-sharing handle. OFF by
// default so the lean default / wasm build never links it (it is `std::sync` only — no new
// dep — but the surface stays out of the default API).
#[cfg(feature = "shared")]
pub mod shared;
pub mod store;
pub mod strdist;
pub mod temporal;
#[cfg(feature = "untrusted-rdf")]
pub mod untrusted;

use dict::{Dict, Id};
use temporal::Temporal;

/// Per-chunk parse output: a partial dictionary + that chunk's local-id triples, one
/// element per parallel chunk (the parallelizable half of ingest, merged downstream).
//
// Match the gating of the parallel parsers and merge helpers so builds
// without the feature avoid an unused type alias.
#[cfg(feature = "parallel")]
type ChunkPartials = Vec<(Dict, Vec<[Id; 3]>)>;
// sq-dvyi: JSON-LD parser is OPT-IN behind the `jsonld` feature so the
// default (lean) wasm bundle never links `oxjsonld`.
#[cfg(feature = "jsonld")]
use oxjsonld::JsonLdParser;
// sq-f47w1 (survey §B1): RDF/XML parser is OPT-IN behind the `rdfxml` feature
// so the default (lean) wasm bundle never links `oxrdfxml` (which pulls `quick-xml`).
#[cfg(feature = "rdfxml")]
use oxrdfxml::RdfXmlParser;
use oxrdf::vocab::xsd;
use oxrdf::{Literal, NamedNode, Term};
use oxttl::{NQuadsParser, NTriplesParser, TriGParser, TurtleParser};
use store::{Pattern, TripleStore};

// Semantic cache versions: legacy files may contain values admitted by
// older lexical/facet/calendar rules. Their layouts still decode, so length is
// insufficient to establish compatibility. Missing current files are rebuilt
// in memory by Graph::open; dictionary and permutation files remain unchanged.
#[cfg(feature = "mmap")]
const NUMERIC_CACHE_FILE: &str = "numerics-v3.bin";
#[cfg(feature = "mmap")]
// V2 cached padded raw lexicals and timezone-less dateTimeStamp values; V3 rejected
// the XSD 1.1 year zero.
const TEMPORAL_CACHE_FILE: &str = "temporals-v4.bin";

#[cfg(test)]
mod precision_gate_cost {
    std::thread_local! {
        pub static SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
}

/// An immutable, dictionary-encoded RDF graph ready for querying.
pub struct Graph {
    /// Term dictionary ([`dict`](Self::dict) reads it). Private: a directory-backed graph's
    /// dictionary maps the store's files, which are reachable only through the graph. Use
    /// [`Self::from_parts`] to build a graph from a dictionary and its matching ID triples.
    dict: Dict,
    /// Indexes using the dictionary's IDs ([`store`](Self::store) reads them). Private, like
    /// the dictionary.
    store: TripleStore,
    /// Parallel to the dictionary: cached numeric images (NaN for cache misses).
    /// Lets the engine evaluate numeric filters / comparisons
    /// / ORDER BY without materialising the term and parsing its string each time
    /// — a lightweight, u32-id-preserving stand-in for QLever's inline ValueIds.
    numerics: NumData,
    /// Approximate persisted epoch values, retained for representation APIs and
    /// temporal classification. Exact comparison keys live in `exact_temporals`.
    temporals: TempData,
    /// Lazy sparse exact keys. Fraction offsets borrow dictionary storage;
    /// no extra allocation is made for graphs that never query a temporal value.
    exact_temporals: std::sync::OnceLock<rustc_hash::FxHashMap<Id, temporal::ExactCacheCell>>,
    /// (sq-lr2ii) Memoised guard against the engine's f64 sargable-FILTER fast
    /// path deciding a comparison wrongly for an f64-inexact decimal or an uncached
    /// valid exact numeric. The low two bits encode `0` = not computed, `1` = safe,
    /// `2` = unsafe (decline pushdown). The upper bits hold the highest dictionary ID
    /// proved safe. Packing both into one atomic gives forks a consistent snapshot,
    /// even while another reader initializes the memo. A safe memo checks only appended
    /// IDs on growth; an unsafe verdict is sticky because terms are never removed.
    /// Interior-mutable so a shared `&Graph` can populate this correctness gate.
    decimal_needs_exact_comparison: std::sync::atomic::AtomicU64,
    /// Whether the graph holds any `xsd:float` literal (`0` = not computed,
    /// `1` = absent, `2` = present); reset on dictionary growth. Filled lazily by
    /// [`has_float_literal`](Self::has_float_literal).
    float_literal: std::sync::atomic::AtomicU8,
    /// Named graphs (each a self-contained `Graph`), keyed by their name term. Empty for the
    /// usual single-default-graph load; populated by [`load_dataset`](Self::load_dataset) from
    /// N-Quads / TriG so the engine can evaluate `GRAPH <iri> { … }` / `GRAPH ?g { … }`.
    ///
    /// This Vec is POSITIONAL — the on-disk named sub-tree (`named/<i>/`) and the manifest are
    /// indexed by position, so it must NEVER be reordered. A prefix/range index over the graph
    /// IRIs is therefore a SEPARATE sorted side structure
    /// ([`for_named_graphs_with_prefix`](Self::for_named_graphs_with_prefix)), never a reordering
    /// of this Vec.
    ///
    /// Private: read it with [`named`](Self::named) / [`named_graph`](Self::named_graph). A
    /// directory-backed graph's named graphs are its store's (declared slots, logged, under its
    /// lock), so they change only through the durable methods
    /// ([`ensure_named`](Self::ensure_named), [`apply_delta_to_named`](Self::apply_delta_to_named),
    /// [`clear_named_durable`](Self::clear_named_durable),
    /// [`drop_named_durable`](Self::drop_named_durable)) and are never taken out; an in-memory
    /// graph's are added, replaced and removed with [`add_named`](Self::add_named),
    /// [`set_named`](Self::set_named), [`remove_named`](Self::remove_named) and the like, which
    /// refuse a directory-backed graph on either side.
    named: Vec<(Term, Graph)>,
    /// Exact term identity to Vec positions; independent of the prefix index and durable slots.
    named_index: named_index::NamedIndex,
    /// (sq-zz8z, gh-51) Lazily-built sorted permutation of `named` indices, ordered by
    /// the UTF-8 bytes of each graph's IRI string, enabling a binary-search RANGE SCAN for a
    /// prefix-scoped `GRAPH ?g … FILTER(STRSTARTS(STR(?g), prefix))` instead of an O(graphs) full
    /// scan (PSS multi-tenant `usage(prefix)`). Cached and keyed by `named.len()`: adding or
    /// removing a named graph changes the length (the only operations that change the SET of graph
    /// IRIs — an in-place `apply_delta` to an EXISTING graph changes neither its name nor the
    /// length), so a stale cache is detected and rebuilt. Interior-mutable so a shared `&Graph`
    /// can populate it; never observable in results (pure acceleration).
    graph_prefix_index: std::sync::Mutex<Option<(usize, Vec<u32>)>>,
    /// Durable backing and write-ahead-log state.
    #[cfg(feature = "mmap")]
    wal: WriteState,
    /// (sq-ycle) The parent-level REDO JOURNAL (`dir/txn.log`) for a DIRECTORY-BACKED
    /// graph — the SINGLE atomic commit point for a whole multi-operation SPARQL UPDATE body. The
    /// resolved per-slot quad-delta of one `apply_effects` call is recorded here as ONE fsync'd
    /// frame BEFORE it is materialised across the per-graph WALs, so a crash mid-body can never
    /// leave a PARTIAL durable write (e.g. parent containment without the child graph). On the next
    /// `open` committed frames are redone in order and the journal checkpointed. `None` for
    /// in-memory graphs (the per-`apply_effects` commit/finish are then no-ops). See [`TxnJournal`].
    #[cfg(feature = "mmap")]
    txn: Option<TxnJournal>,
    /// Shared durable-write and layout state for this graph tree.
    #[cfg(feature = "mmap")]
    tree: std::sync::Arc<TreeState>,
    /// Layout generation associated with this handle.
    #[cfg(feature = "mmap")]
    generation: u64,
    /// Next named-graph slot id to reserve.
    #[cfg(feature = "mmap")]
    next_slot: u32,
    /// The exclusive lock on the directory this graph was opened from ([`dir_lock`]), held
    /// while the graph lives: `None` for an in-memory graph. A named sub-graph of a
    /// directory-backed graph holds its root's lock (the same `Arc`), so a sub-graph taken out
    /// of [`named`](Self::named) keeps the root directory locked while it lives.
    #[cfg(feature = "mmap")]
    lock: Option<std::sync::Arc<dir_lock::DirLock>>,
    /// Why this graph refuses every write: it was opened read-only
    /// ([`open_read_only`](Self::open_read_only)), or a failed directory swap left it without
    /// a log it can trust (see [`restore_in_place`](Self::restore_in_place)). `None` normally.
    #[cfg(feature = "mmap")]
    detached: Option<Detached>,
}

/// Why a graph refuses every write ([`Graph::check_writable`]).
#[cfg(feature = "mmap")]
#[derive(Clone, Debug)]
struct Detached {
    why: String,
    /// A failed directory swap froze it ([`Graph::is_frozen`]), as opposed to a read-only open.
    frozen: bool,
}

/// (sq-5lf) An IMMUTABLE, logically-independent point-in-time view of a
/// [`Graph`], produced cheaply by [`Graph::snapshot`] (O(pending delta), never
/// O(triples)) via the structural fork — the immutable base storage is `Arc`-shared, so
/// a snapshot duplicates neither the permutation indexes nor the dictionary arena.
///
/// A `GraphSnapshot` reads exactly the triples present when it was taken and is
/// unaffected by any later mutation of the source graph; equally, the source can never
/// be reached through the snapshot. It [`Deref`](std::ops::Deref)s to `&Graph` (so every
/// graph READ method — `len`, `id_of`, `pattern`, `iter_ids`, `store`/`dict` access for
/// the query engine — is available and a `&GraphSnapshot` is usable anywhere a `&Graph`
/// is) but deliberately exposes NO `DerefMut` and no mutating method: the snapshot cannot
/// be mutated, so it cannot drift from its point-in-time state. It is [`Send`] + [`Sync`]
/// (a `Graph` is), so it can be published across threads — the production serving pattern
/// (one mutable master + a cheap immutable snapshot per commit / per closed RSP window).
///
/// If you need a snapshot you can then keep mutating, use [`Graph::fork`] (it returns a
/// `Graph`); `snapshot` is the read-only surface layered on top of it.
pub struct GraphSnapshot {
    graph: Graph,
}

impl GraphSnapshot {
    /// Consumes the snapshot, yielding the underlying point-in-time [`Graph`] as an
    /// independently mutable graph (it already carries its own `Arc`-shared base + delta —
    /// this is just dropping the read-only wrapper, O(1)). Use when a consumer that took an
    /// immutable snapshot now wants to apply further updates to that exact state, e.g.
    /// sparq-py's `Graph.copy()` returning a mutable copy.
    #[inline]
    pub fn into_graph(self) -> Graph {
        self.graph
    }

    /// Borrows the underlying [`Graph`] (also reachable via the [`Deref`](std::ops::Deref)
    /// impl; this is the explicit form for call sites that prefer it).
    #[inline]
    pub fn as_graph(&self) -> &Graph {
        &self.graph
    }
}

impl std::ops::Deref for GraphSnapshot {
    type Target = Graph;
    #[inline]
    fn deref(&self) -> &Graph {
        &self.graph
    }
}

// (sq-yj76l, gh #1121) GUARANTEE — for all feature states — that a `Graph` and its
// read-only `GraphSnapshot` stay `Send` + `Sync`, so they can be shared across the threads of a
// multi-threaded server (axum/actix) directly or via [`shared::SharedGraph`]. This is a
// zero-cost compile-time check: adding a future non-`Send`/non-`Sync` field (e.g. an `Rc` or a
// bare interior-mutable cell) to `Graph` would fail the build HERE rather than silently breaking
// downstream multi-threaded users. The `mmap`/`dict-spill`-gated fields (`File`, `Mmap`,
// `TxnJournal`) are themselves `Send + Sync`, so this holds with every feature on too.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Graph>();
    assert_send_sync::<GraphSnapshot>();
};

/// Backing storage for the numeric-value cache (`numerics[id-1]` = f64 value of term
/// `id`, NaN for non-numeric): owned dense in RAM, mmap'd from disk (out-of-core), or
/// SPARSE — only the numeric terms in a hash map. Most RDF terms are IRIs/strings (NaN),
/// and small integers inline (carrying their own value, never cached), so the dense
/// cache is mostly — often entirely — NaN; the sparse form stores only the few real
/// numeric literals, the right shape for the memory-bound browser store.
enum NumData {
    Owned(Vec<f64>),
    /// The mmap'd dense cache, plus a small side map for terms APPENDED after open
    /// (delta-overlay updates) — the mmap'd file cannot grow, the dictionary can.
    #[cfg(feature = "mmap")]
    Mapped(memmap2::Mmap, rustc_hash::FxHashMap<Id, f64>),
    Sparse(rustc_hash::FxHashMap<Id, f64>),
    /// A FORKED graph's cache: the base graph's cache SHARED immutably (Arc) plus a
    /// small side map for terms interned after the fork — the in-RAM twin of
    /// `Mapped`'s grow-over-immutable-base shape. Lookup: base first, side map as the
    /// fallback (the side map only ever holds ids the base does not cover).
    /// INVARIANT: the inner cache is never itself `Forked` (fork flattens one level).
    Forked { base: std::sync::Arc<NumData>, extra: rustc_hash::FxHashMap<Id, f64> },
}

impl NumData {
    /// The cached numeric value of a 1-based dictionary id, or `None` if it is not a
    /// (cached) numeric literal. The engine's O(1) numeric fast path.
    // Keep the dominant dense-cache probe small enough that LTO reliably places it
    // inside numeric gather loops; the larger storage-variant dispatch stays outlined.
    #[inline(always)]
    fn lookup(&self, id: Id) -> Option<f64> {
        if let NumData::Owned(values) = self {
            let value = *values.get((id - 1) as usize)?;
            return (!value.is_nan()).then_some(value);
        }
        self.lookup_non_owned(id)
    }

    #[inline(never)]
    fn lookup_non_owned(&self, id: Id) -> Option<f64> {
        match self {
            NumData::Sparse(m) => m.get(&id).copied(),
            #[cfg(feature = "mmap")]
            NumData::Mapped(_, extra) => match self.as_slice().get((id - 1) as usize) {
                Some(v) if !v.is_nan() => Some(*v),
                Some(_) => None,
                // Beyond the mmap'd dense cache: a term appended after open.
                None => extra.get(&id).copied(),
            },
            NumData::Owned(_) => unreachable!("Owned handled by lookup"),
            NumData::Forked { base, extra } => {
                base.lookup(id).or_else(|| extra.get(&id).copied())
            }
        }
    }

    /// Appends cache entries for freshly interned dictionary ids `old_len+1 ..= dict.len()`
    /// (delta-overlay growth): the dense backing extends in place; the sparse / mmap'd
    /// backings record only the real numeric values in their side map.
    fn extend_for(&mut self, dict: &Dict, old_len: usize) {
        for i in old_len..dict.len() {
            let id = i as Id + 1;
            let v = numeric_of(&dict.term(id));
            match self {
                NumData::Owned(vec) => vec.push(v),
                NumData::Sparse(m) => {
                    if !v.is_nan() {
                        m.insert(id, v);
                    }
                }
                #[cfg(feature = "mmap")]
                NumData::Mapped(_, extra) => {
                    if !v.is_nan() {
                        extra.insert(id, v);
                    }
                }
                NumData::Forked { extra, .. } => {
                    if !v.is_nan() {
                        extra.insert(id, v);
                    }
                }
            }
        }
    }

    /// The cache for a structurally FORKED graph: the base cache shared immutably,
    /// new terms recorded in a per-fork side map. Forking a fork shares the same
    /// base Arc and copies the (small) side map; the FIRST fork of a flat cache
    /// pays a one-time O(n) copy to freeze the shareable base (the mmap'd backing
    /// is materialised — an `Mmap` cannot be cloned; forked graphs are in-memory).
    fn fork(&self) -> NumData {
        match self {
            NumData::Forked { base, extra } => NumData::Forked {
                base: std::sync::Arc::clone(base),
                extra: extra.clone(),
            },
            NumData::Owned(v) => NumData::Forked {
                base: std::sync::Arc::new(NumData::Owned(v.clone())),
                extra: rustc_hash::FxHashMap::default(),
            },
            NumData::Sparse(m) => NumData::Forked {
                base: std::sync::Arc::new(NumData::Sparse(m.clone())),
                extra: rustc_hash::FxHashMap::default(),
            },
            #[cfg(feature = "mmap")]
            NumData::Mapped(_, extra) => NumData::Forked {
                // Materialise the mmap'd dense part (an `Mmap` cannot be cloned);
                // ids the file does not cover stay in the carried side map.
                base: std::sync::Arc::new(NumData::Owned(self.as_slice().to_vec())),
                extra: extra.clone(),
            },
        }
    }

    /// Folds a forked cache's side map into a FRESH shared base (compaction): one
    /// dense/sparse backing covering the whole dictionary, kept in the SHAREABLE
    /// `Forked` shape (Arc base + empty side map) — so the side map stops growing
    /// AND the next fork is still an Arc bump, never an O(dict) re-freeze.
    /// Non-forked backings are returned as-is.
    fn fold(self, dict_len: usize) -> NumData {
        match self {
            NumData::Forked { base, extra } => {
                let folded = match &*base {
                    NumData::Owned(v) => {
                        let mut dense = v.clone();
                        dense.resize(dict_len, f64::NAN);
                        for (&id, &val) in &extra {
                            dense[(id - 1) as usize] = val;
                        }
                        NumData::Owned(dense)
                    }
                    NumData::Sparse(m) => {
                        let mut m = m.clone();
                        m.extend(extra);
                        NumData::Sparse(m)
                    }
                    // `fork` never freezes a Forked or Mapped base (invariant above).
                    _ => unreachable!("a forked numeric cache's base is Owned or Sparse"),
                };
                NumData::Forked { base: std::sync::Arc::new(folded), extra: rustc_hash::FxHashMap::default() }
            }
            other => other,
        }
    }

    /// The dense f64 slice — valid only for the Owned/Mapped backings (the ones `save`
    /// persists); the sparse backing is never written to disk. Only the mmap (save /
    /// mapped-lookup) paths need it.
    #[cfg(feature = "mmap")]
    #[inline]
    fn as_slice(&self) -> &[f64] {
        match self {
            NumData::Owned(v) => v,
            #[cfg(feature = "mmap")]
            NumData::Mapped(m, _) => {
                // `Graph::open` maps only a file that is the 8-byte `NUMERICS_MAGIC` header
                // followed by a whole number of f64 (it recomputes anything else).
                let body = &m[NUMERICS_MAGIC.len()..];
                let n = body.len() / std::mem::size_of::<f64>();
                // SAFETY: `body` is a whole number of f64 starting 8 bytes past the
                // page-aligned mmap base, so it is 8-byte (f64) aligned.
                unsafe { std::slice::from_raw_parts(body.as_ptr().cast::<f64>(), n) }
            }
            NumData::Sparse(_) => unreachable!("as_slice on a sparse numeric cache"),
            NumData::Forked { .. } => unreachable!("as_slice on a forked numeric cache"),
        }
    }

    /// Resident heap bytes (a memory-mapped cache contributes 0 — it is page cache).
    #[inline]
    fn heap_bytes(&self) -> usize {
        match self {
            NumData::Owned(v) => v.capacity() * std::mem::size_of::<f64>(),
            #[cfg(feature = "mmap")]
            NumData::Mapped(_, extra) => extra.capacity() * 17,
            // hashbrown: ~(8-byte key + 8-byte f64 + 1 control byte) per slot.
            NumData::Sparse(m) => m.capacity() * 17,
            // Reachable footprint: the Arc-shared base is counted in full (like the
            // store's Arc-shared permutations), so a compacted graph — whose whole
            // cache lives in the folded base — still reports its memory. Forks that
            // share a base each report it (roborev 1945).
            NumData::Forked { base, extra } => base.heap_bytes() + extra.capacity() * 17,
        }
    }

    /// Converts a dense cache into the sparse form when it is mostly NaN (≥ 3/4 of terms
    /// non-numeric — almost always true), keeping only the real numeric literals. A no-op
    /// (kept dense) when numeric values are common enough that the map would not save.
    fn into_sparse_if_worthwhile(self) -> NumData {
        let dense = match &self {
            NumData::Owned(v) => v,
            _ => return self, // mmap'd/already-sparse: leave as is
        };
        let numeric = dense.iter().filter(|x| !x.is_nan()).count();
        if numeric * 4 > dense.len() {
            return self; // numeric-dense: the Vec is the better representation
        }
        let mut m: rustc_hash::FxHashMap<Id, f64> = rustc_hash::FxHashMap::default();
        m.reserve(numeric);
        for (i, &v) in dense.iter().enumerate() {
            if !v.is_nan() {
                m.insert(i as Id + 1, v);
            }
        }
        NumData::Sparse(m)
    }
}

/// Backing storage for the temporal-value cache, mirroring [`NumData`]: owned dense in
/// RAM (two parallel columns — a flag byte per term and an f64 instant per term), mmap'd
/// from `temporals-v4.bin` (out-of-core), or SPARSE (only the temporal literals, the right
/// shape for the memory-bound browser store — most terms are not dates).
enum TempData {
    /// `cells[id-1]` — flag (see [`temp_flag`]; 0 = not temporal) + instant in ONE
    /// 16-byte cell, so a cache probe touches a single cache line (the probes are
    /// random-access from row order; split columns would double the misses).
    Owned(Vec<TempCell>),
    /// The mmap'd dense cache (`temporals-v4.bin`: `n` little-endian f64 instants then `n`
    /// flag bytes), plus a side map for terms APPENDED after open (delta-overlay growth).
    #[cfg(feature = "mmap")]
    Mapped(memmap2::Mmap, rustc_hash::FxHashMap<Id, Temporal>),
    Sparse(rustc_hash::FxHashMap<Id, Temporal>),
    /// A FORKED graph's cache — see [`NumData::Forked`]: shared immutable base + a
    /// per-fork side map for terms interned after the fork.
    Forked { base: std::sync::Arc<TempData>, extra: rustc_hash::FxHashMap<Id, Temporal> },
}

/// Dense-cache flag byte of a temporal value: kind + timezone presence. 0 = not temporal.
fn temp_flag(t: Temporal) -> u8 {
    match (t.kind, t.has_tz) {
        (temporal::TemporalKind::DateTime, false) => 1,
        (temporal::TemporalKind::DateTime, true) => 2,
        (temporal::TemporalKind::Date, false) => 3,
        (temporal::TemporalKind::Date, true) => 4,
    }
}

/// Decodes a dense-cache cell back into the temporal value (`None` for flag 0).
fn temp_unflag(flag: u8, instant: f64) -> Option<Temporal> {
    let (kind, has_tz) = match flag {
        1 => (temporal::TemporalKind::DateTime, false),
        2 => (temporal::TemporalKind::DateTime, true),
        3 => (temporal::TemporalKind::Date, false),
        4 => (temporal::TemporalKind::Date, true),
        _ => return None,
    };
    Some(Temporal { instant, has_tz, kind })
}

impl TempData {
    /// The cached temporal value of a 1-based dictionary id, or `None` if it is not a
    /// (cached) dateTime/date literal. The engine's O(1) temporal fast path.
    #[inline]
    fn lookup(&self, id: Id) -> Option<Temporal> {
        let i = (id - 1) as usize;
        match self {
            TempData::Owned(cells) => cells.get(i).and_then(|c| temp_unflag(c.flag, c.instant)),
            TempData::Sparse(m) => m.get(&id).copied(),
            TempData::Forked { base, extra } => base.lookup(id).or_else(|| extra.get(&id).copied()),
            #[cfg(feature = "mmap")]
            TempData::Mapped(m, extra) => {
                let n = Self::mapped_len(m);
                if i < n {
                    // SAFETY: the instant section is `n` little-endian f64 at offset 0
                    // (page-aligned mmap base >= 8-byte alignment); flags follow at n*8.
                    let instant = unsafe { *m.as_ptr().cast::<f64>().add(i) };
                    temp_unflag(m[n * 8 + i], instant)
                } else {
                    extra.get(&id).copied() // appended after open
                }
            }
        }
    }

    // Walk only cached IDs for sparse/forked graphs, avoiding a full
    // dictionary scan when one temporal term appears in otherwise unrelated data.
    fn for_each_id(&self, visit: &mut impl FnMut(Id)) {
        match self {
            TempData::Owned(cells) => {
                for (index, cell) in cells.iter().enumerate() {
                    if matches!(cell.flag, 1..=4) { visit(index as Id + 1); }
                }
            }
            TempData::Sparse(cells) => cells.keys().copied().for_each(visit),
            TempData::Forked { base, extra } => {
                base.for_each_id(visit);
                extra.keys().copied().for_each(visit);
            }
            #[cfg(feature = "mmap")]
            TempData::Mapped(bytes, extra) => {
                let count = Self::mapped_len(bytes);
                for (index, flag) in bytes[count * 8..].iter().enumerate() {
                    if matches!(flag, 1..=4) { visit(index as Id + 1); }
                }
                extra.keys().copied().for_each(visit);
            }
        }
    }

    /// Number of terms covered by a mapped `temporals-v4.bin` (9 bytes per term).
    #[cfg(feature = "mmap")]
    #[inline]
    fn mapped_len(m: &memmap2::Mmap) -> usize {
        m.len() / 9
    }

    /// Appends cache entries for freshly interned dictionary ids `old_len+1 ..= dict.len()`
    /// (delta-overlay growth), mirroring [`NumData::extend_for`].
    fn extend_for(&mut self, dict: &Dict, old_len: usize) {
        for i in old_len..dict.len() {
            let id = i as Id + 1;
            let t = temporal_of_id(dict, id);
            match self {
                TempData::Owned(cells) => cells.push(match t {
                    Some(t) => TempCell { instant: t.instant, flag: temp_flag(t) },
                    None => TempCell { instant: f64::NAN, flag: 0 },
                }),
                TempData::Sparse(m) => {
                    if let Some(t) = t {
                        m.insert(id, t);
                    }
                }
                #[cfg(feature = "mmap")]
                TempData::Mapped(_, extra) => {
                    if let Some(t) = t {
                        extra.insert(id, t);
                    }
                }
                TempData::Forked { extra, .. } => {
                    if let Some(t) = t {
                        extra.insert(id, t);
                    }
                }
            }
        }
    }

    /// The cache for a structurally FORKED graph — mirror of [`NumData::fork`].
    fn fork(&self) -> TempData {
        match self {
            TempData::Forked { base, extra } => TempData::Forked {
                base: std::sync::Arc::clone(base),
                extra: extra.clone(),
            },
            TempData::Owned(cells) => TempData::Forked {
                base: std::sync::Arc::new(TempData::Owned(cells.clone())),
                extra: rustc_hash::FxHashMap::default(),
            },
            TempData::Sparse(m) => TempData::Forked {
                base: std::sync::Arc::new(TempData::Sparse(m.clone())),
                extra: rustc_hash::FxHashMap::default(),
            },
            #[cfg(feature = "mmap")]
            TempData::Mapped(m, extra) => {
                // Materialise the mmap'd cells (an `Mmap` cannot be cloned).
                let n = Self::mapped_len(m);
                // SAFETY: instants are `n` little-endian f64 at offset 0 (page-aligned).
                let instants = unsafe { std::slice::from_raw_parts(m.as_ptr().cast::<f64>(), n) };
                let cells: Vec<TempCell> = (0..n)
                    .map(|i| TempCell { instant: instants[i], flag: m[n * 8 + i] })
                    .collect();
                TempData::Forked {
                    base: std::sync::Arc::new(TempData::Owned(cells)),
                    extra: extra.clone(),
                }
            }
        }
    }

    /// Folds a forked cache's side map into a fresh shared base, keeping the
    /// shareable `Forked` shape — mirror of [`NumData::fold`].
    fn fold(self, dict_len: usize) -> TempData {
        match self {
            TempData::Forked { base, extra } => {
                let folded = match &*base {
                    TempData::Owned(cells) => {
                        let mut cells = cells.clone();
                        cells.resize(dict_len, TempCell { instant: f64::NAN, flag: 0 });
                        for (&id, &t) in &extra {
                            cells[(id - 1) as usize] = TempCell { instant: t.instant, flag: temp_flag(t) };
                        }
                        TempData::Owned(cells)
                    }
                    TempData::Sparse(m) => {
                        let mut m = m.clone();
                        m.extend(extra);
                        TempData::Sparse(m)
                    }
                    _ => unreachable!("a forked temporal cache's base is Owned or Sparse"),
                };
                TempData::Forked { base: std::sync::Arc::new(folded), extra: rustc_hash::FxHashMap::default() }
            }
            other => other,
        }
    }

    /// Resident heap bytes (a memory-mapped cache contributes 0 — it is page cache).
    #[inline]
    fn heap_bytes(&self) -> usize {
        match self {
            TempData::Owned(cells) => cells.capacity() * std::mem::size_of::<TempCell>(),
            #[cfg(feature = "mmap")]
            TempData::Mapped(_, extra) => extra.capacity() * 25,
            // hashbrown: ~(4-byte key pad to 8 + 16-byte Temporal + control) per slot.
            TempData::Sparse(m) => m.capacity() * 25,
            // Reachable footprint: the Arc-shared base is counted in full — see the
            // matching NumData::Forked arm (roborev 1945).
            TempData::Forked { base, extra } => base.heap_bytes() + extra.capacity() * 25,
        }
    }

    /// Converts a dense cache into the sparse form when it is mostly empty (≥ 3/4 of
    /// terms non-temporal — almost always true), mirroring the numerics cache.
    fn into_sparse_if_worthwhile(self) -> TempData {
        let cells = match &self {
            TempData::Owned(c) => c,
            _ => return self, // mmap'd/already-sparse: leave as is
        };
        let temporal = cells.iter().filter(|c| c.flag != 0).count();
        if temporal * 4 > cells.len() {
            return self; // temporal-dense: the cells are the better representation
        }
        let mut m: rustc_hash::FxHashMap<Id, Temporal> = rustc_hash::FxHashMap::default();
        m.reserve(temporal);
        for (i, c) in cells.iter().enumerate() {
            if let Some(t) = temp_unflag(c.flag, c.instant) {
                m.insert(i as Id + 1, t);
            }
        }
        TempData::Sparse(m)
    }
}

/// The cached temporal value of dictionary term `id`, parsed from its borrowed parts
/// (no `Term` materialisation). `None` for non-temporal terms and ill-formed lexicals.
fn temporal_of_id(dict: &Dict, id: Id) -> Option<Temporal> {
    match dict.term_parts(id) {
        dict::TermParts::Lit { value, datatype, lang: None } => Temporal::of_lit(value, datatype),
        _ => None,
    }
}

/// One dense temporal-cache cell: the flag (see [`temp_flag`]; 0 = not temporal) and
/// the precomputed instant, co-located so a probe is one cache-line touch.
#[derive(Clone, Copy)]
struct TempCell {
    instant: f64,
    flag: u8,
}

/// The temporal-value cache cells for a dictionary (see [`TempData::Owned`]).
/// Parallel when the `parallel` feature is on.
fn temporals_of(dict: &Dict) -> Vec<TempCell> {
    let n = dict.len();
    let cell = |i: usize| -> TempCell {
        match temporal_of_id(dict, i as Id + 1) {
            Some(t) => TempCell { instant: t.instant, flag: temp_flag(t) },
            None => TempCell { instant: f64::NAN, flag: 0 },
        }
    };
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        (0..n).into_par_iter().map(cell).collect()
    }
    #[cfg(not(feature = "parallel"))]
    {
        (0..n).map(cell).collect()
    }
}

/// Writes the temporal-value cache to disk (`n` little-endian f64 instants, then `n`
/// flag bytes) so it can be memory-mapped on open instead of recomputed.
#[cfg(feature = "mmap")]
fn write_temporals(path: &std::path::Path, flags: &[u8], instants: &[f64]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(FreshFile::create(path)?);
    // SAFETY: reinterpret the contiguous f64 column as bytes for writing.
    let ibytes = unsafe { std::slice::from_raw_parts(instants.as_ptr().cast::<u8>(), std::mem::size_of_val(instants)) };
    f.write_all(ibytes)?;
    f.write_all(flags)?;
    commit_fresh(f)
}

/// Parses an XSD floating-point lexical without normalizing whitespace.
///
/// This shared, datatype-agnostic parser rejects Rust-only spellings
/// such as `inf` and `infinity`. Raw RDF literals must additionally satisfy
/// their declared datatype's lexical space and facets. XPath string constructors
/// normalize XML whitespace before calling the target parser; raw typed literals
/// never receive that preprocessing.
/// Returns `None` for an ill-formed lexical.
#[inline]
pub fn parse_xsd_f64(v: &str) -> Option<f64> {
    match v {
        "NaN" => Some(f64::NAN),
        "INF" | "+INF" => Some(f64::INFINITY),
        "-INF" => Some(f64::NEG_INFINITY),
        // Only ASCII digits / sign / point / exponent letters reach Rust's parser, which
        // excludes every non-XSD spelling (`inf`/`infinity`/`nan`/hex/`_` separators …).
        _ if v.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.' | b'e' | b'E')) => v.parse::<f64>().ok(),
        _ => None,
    }
}

/// `true` iff `value` is a valid exact-numeric (integer-family or `xsd:decimal`)
/// lexical for `datatype`. Checks the two common datatypes before the subtype list.
#[inline]
pub fn exact_numeric_literal_valid(value: &str, datatype: &str) -> bool {
    if datatype == xsd::INTEGER.as_str() {
        let body = match value.as_bytes().first() {
            Some(b'+' | b'-') => &value[1..],
            _ => value,
        };
        return !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit());
    }
    (datatype == xsd::DECIMAL.as_str() || is_integer_datatype(datatype)) && numeric_literal_valid(value, datatype)
}

/// Validates numeric lexical forms and integer subtype facets.
///
/// This validates datatype membership, independently of the evaluator's
/// finite arithmetic capacity. A valid large integer/decimal can be numeric even
/// when it cannot be represented by the numeric cache or arithmetic value tower.
/// Raw RDF lexical forms are checked verbatim, including boundary whitespace.
/// String constructors must apply their own XML whitespace preprocessing first.
/// Unknown datatypes return `false`.
///
/// # Examples
/// ```
/// use sparq_core::numeric_literal_valid;
/// assert!(numeric_literal_valid("+007", "http://www.w3.org/2001/XMLSchema#integer"));
/// assert!(!numeric_literal_valid(" 1 ", "http://www.w3.org/2001/XMLSchema#integer"));
/// assert!(!numeric_literal_valid("1200", "http://www.w3.org/2001/XMLSchema#byte"));
/// assert!(!numeric_literal_valid("5.0", "http://www.w3.org/2001/XMLSchema#integer"));
/// ```
// Numeric facets retain XSD 1.1 unsigned lexical signs; temporal version rules are separate.
pub fn numeric_literal_valid(value: &str, datatype: &str) -> bool {
    let body = match value.as_bytes().first() {
        Some(b'+' | b'-') => &value[1..],
        _ => value,
    };
    if is_integer_datatype(datatype) {
        if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let zero = body.bytes().all(|b| b == b'0');
        let negative = value.starts_with('-') && !zero;
        if datatype == xsd::INTEGER.as_str() { return true; }
        if datatype == xsd::POSITIVE_INTEGER.as_str() { return !negative && !zero; }
        if datatype == xsd::NON_NEGATIVE_INTEGER.as_str() { return !negative; }
        if datatype == xsd::NEGATIVE_INTEGER.as_str() { return negative; }
        if datatype == xsd::NON_POSITIVE_INTEGER.as_str() { return negative || zero; }
        let Ok(n) = value.parse::<i128>() else { return false };
        if datatype == xsd::LONG.as_str() { return i64::try_from(n).is_ok(); }
        if datatype == xsd::INT.as_str() { return i32::try_from(n).is_ok(); }
        if datatype == xsd::SHORT.as_str() { return i16::try_from(n).is_ok(); }
        if datatype == xsd::BYTE.as_str() { return i8::try_from(n).is_ok(); }
        if datatype == xsd::UNSIGNED_LONG.as_str() { return u64::try_from(n).is_ok(); }
        if datatype == xsd::UNSIGNED_INT.as_str() { return u32::try_from(n).is_ok(); }
        if datatype == xsd::UNSIGNED_SHORT.as_str() { return u16::try_from(n).is_ok(); }
        return datatype == xsd::UNSIGNED_BYTE.as_str() && u8::try_from(n).is_ok();
    }
    if datatype == xsd::DECIMAL.as_str() {
        // At most one '.', and at least one digit on either side of it.
        let (mut dots, mut digits) = (0, 0);
        for b in body.bytes() {
            match b {
                b'.' => dots += 1,
                b'0'..=b'9' => digits += 1,
                _ => return false,
            }
        }
        return dots <= 1 && digits > 0;
    }
    (datatype == xsd::FLOAT.as_str() || datatype == xsd::DOUBLE.as_str())
        && parse_xsd_f64(value).is_some()
}

/// Converts a raw numeric literal within the arithmetic tower's capacity to
/// its floating-point image, including NaN. Checks lexical forms and facets.
/// Decimal conversion may round or underflow. Use this for approximate numeric
/// summaries and type promotion, and [`numeric_cache_value`] for cache admission.
pub fn numeric_literal_f64(value: &str, datatype: &str) -> Option<f64> {
    if datatype == xsd::FLOAT.as_str() || datatype == xsd::DOUBLE.as_str() {
        return numeric_lexical_f64(value, datatype);
    }
    if !exact_numeric_literal_valid(value, datatype) {
        return None;
    }
    // Match Dec::parse_lexical, including the written scale and i128::MIN.
    // The grammar check above already validated the sign, point and digits.
    let body = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut mantissa = 0_i128;
    for digit in body.bytes().filter(|&b| b != b'.') {
        mantissa = mantissa
            .checked_mul(10)?
            .checked_sub(i128::from(digit - b'0'))?;
    }
    if !value.starts_with('-') {
        mantissa.checked_neg()?;
    }
    value.parse().ok()
}

/// The `f64` image of a numeric lexical's VALUE (`v` already trimmed and accepted): the
/// nearest `f64` to the lexical, except for `xsd:float`, whose value is the `f32` nearest
/// the lexical, widened exactly (XPath compares an `xs:float` by promoting THAT value). The
/// nearest `f64` skips the `f32` rounding, so `"4611686293305294849"^^xsd:float` compared
/// unequal to its own value `"4611686568183201792"^^xsd:double` (#3825). Rust's decimal
/// parser is correctly rounded at both widths, so this is one rounding of the true value.
pub fn numeric_lexical_f64(v: &str, datatype: &str) -> Option<f64> {
    let wide = parse_xsd_f64(v)?;
    if datatype == xsd::FLOAT.as_str() && wide.is_finite() {
        // Overflow saturates to ±INF, which is the xs:float value of such a lexical.
        return v.parse::<f32>().ok().map(f64::from);
    }
    Some(wide)
}

/// Returns the same cached image as [`Graph::numeric_value`]. NaN, invalid
/// literals, values beyond capacity and decimals that require exact comparison
/// have no cache entry. Use [`numeric_literal_valid`] to check datatype membership.
pub fn numeric_cache_value(value: &str, datatype: &str) -> Option<f64> {
    let image = numeric_literal_f64(value, datatype)?;
    if image.is_nan()
        || (datatype == xsd::DECIMAL.as_str()
            && decimal_needs_exact_comparison_with_image(value, || image))
    {
        return None;
    }
    Some(image)
}

/// Dense caches use NaN to encode a missing entry.
#[inline]
pub(crate) fn cached_numeric_f64(value: &str, datatype: &str) -> f64 {
    numeric_cache_value(value, datatype).unwrap_or(f64::NAN)
}

fn numeric_of(term: &Term) -> f64 {
    match term {
        Term::Literal(l) if is_numeric_dt(l) => cached_numeric_f64(l.value(), l.datatype().as_str()),
        _ => f64::NAN,
    }
}

/// Whether a plain decimal lexical must bypass comparison through its cached `f64`.
///
/// Conservatively rejects more than [`f64::DIGITS`] significant decimal digits and
/// nonzero values whose `f64` image is zero or subnormal. Normal binary64 values
/// retain at least 15 decimal digits. Subnormals lose that guarantee below
/// [`f64::MIN_POSITIVE`]. Zero is safe at any scale, and `0.1` round-trips
/// despite its inexact binary representation. Overflowing plain decimals
/// already exceed the digit limit, which counts trailing integer zeros.
///
/// Invalid plain decimal lexicals also return `true`. This predicate does not
/// check arithmetic capacity or datatype facets.
pub fn decimal_needs_exact_comparison(value: &str) -> bool {
    !numeric_literal_valid(value, xsd::DECIMAL.as_str())
        || decimal_needs_exact_comparison_with_image(value, || {
            value.parse::<f64>().unwrap_or(f64::NAN)
        })
}

// One lexical decision for cached terms and constants. The image is lazy so
// unsafe precision, invalid lexicals and lexical zero never need a float parse.
// Cache construction supplies its already parsed image.
fn decimal_needs_exact_comparison_with_image(value: &str, image: impl FnOnce() -> f64) -> bool {
    let body = value.strip_prefix(['+', '-']).unwrap_or(value);
    let (int, frac) = body.split_once('.').unwrap_or((body, ""));
    let int = int.trim_start_matches('0');
    let frac = frac.trim_end_matches('0');
    let digits = if int.is_empty() {
        frac.trim_start_matches('0').len()
    } else {
        int.len() + frac.len()
    };
    // Test the lexical for zero because conversion can underflow.
    digits > f64::DIGITS as usize || (digits != 0 && !image().is_normal())
}

/// True for `xsd:integer` and its derived integer subtypes (NOT decimal/double/float) —
/// the datatypes whose values are exact integers (parseable as `i128`).
pub fn is_integer_datatype(dt: &str) -> bool {
    dt == xsd::INTEGER.as_str()
        || dt == xsd::LONG.as_str()
        || dt == xsd::INT.as_str()
        || dt == xsd::SHORT.as_str()
        || dt == xsd::BYTE.as_str()
        || dt == xsd::NON_NEGATIVE_INTEGER.as_str()
        || dt == xsd::POSITIVE_INTEGER.as_str()
        || dt == xsd::NON_POSITIVE_INTEGER.as_str()
        || dt == xsd::NEGATIVE_INTEGER.as_str()
        || dt == xsd::UNSIGNED_INT.as_str()
        || dt == xsd::UNSIGNED_LONG.as_str()
        || dt == xsd::UNSIGNED_SHORT.as_str()
        || dt == xsd::UNSIGNED_BYTE.as_str()
}

fn is_numeric_dt(l: &Literal) -> bool {
    is_numeric_datatype_str(l.datatype().as_str())
}

/// `is_numeric_dt` by datatype IRI string — shared with the spilled-dict build, which
/// computes the numeric cache from borrowed term components without an `oxrdf::Term`.
/// (A language-tagged literal's datatype is `rdf:langString`, never numeric.)
pub(crate) fn is_numeric_datatype_str(dt: &str) -> bool {
    dt == xsd::INTEGER.as_str()
        || dt == xsd::DECIMAL.as_str()
        || dt == xsd::DOUBLE.as_str()
        || dt == xsd::FLOAT.as_str()
        || dt == xsd::LONG.as_str()
        || dt == xsd::INT.as_str()
        || dt == xsd::SHORT.as_str()
        || dt == xsd::BYTE.as_str()
        || dt == xsd::NON_NEGATIVE_INTEGER.as_str()
        || dt == xsd::POSITIVE_INTEGER.as_str()
        || dt == xsd::NON_POSITIVE_INTEGER.as_str()
        || dt == xsd::NEGATIVE_INTEGER.as_str()
        || dt == xsd::UNSIGNED_INT.as_str()
        || dt == xsd::UNSIGNED_LONG.as_str()
        || dt == xsd::UNSIGNED_SHORT.as_str()
        || dt == xsd::UNSIGNED_BYTE.as_str()
}

impl Graph {
    /// Loads triples from an RDF document (default graph only for M1; named
    /// graphs from TriG/N-Quads are folded into the default graph). Returns the
    /// built graph. `format`: "turtle" | "ntriples" | "nquads" | "trig" | "jsonld"
    /// (plus the usual aliases — "ttl"/"text/turtle", "nt", "nq", "json-ld" /
    /// "application/ld+json", …). JSON-LD is recognised only when the crate is built with
    /// the OPT-IN `jsonld` feature (it links `oxjsonld`). (sq-m2pc) An
    /// UNRECOGNISED `format` is now an `Err` — it is NOT silently parsed as Turtle (so a
    /// "jsonld" string in a build without the feature errors rather than mis-parsing).
    /// JSON-LD `@graph` named graphs are folded into the default graph here; use
    /// [`load_dataset`](Self::load_dataset) to preserve them.
    pub fn load_str(text: &str, format: &str) -> Result<Graph, String> {
        let (dict, triples) = Self::parse_to_triples(text, format)?;
        Ok(Self::from_parts(dict, triples))
    }

    /// Parses an RDF document into its dictionary + interned triples WITHOUT building the
    /// indexes. The seam that opt-in reasoning hooks into: a caller (e.g. the CLI, which can
    /// depend on `sparq-reason`) parses, materializes the entailed triples, then calls
    /// [`from_parts`](Self::from_parts) — keeping all reasoning out of the core engine.
    pub fn parse_to_triples(text: &str, format: &str) -> Result<(Dict, Vec<[Id; 3]>), String> {
        Self::parse_utf8(text.as_bytes(), format)
    }

    // A file load can relinquish its validated bytes as soon as the chunks own their terms.
    fn parse_utf8(input: impl AsRef<[u8]>, format: &str) -> Result<(Dict, Vec<[Id; 3]>), String> {
        let mut dict = Dict::new();
        let mut triples: Vec<[Id; 3]> = Vec::new();
        let bytes = input.as_ref();

        macro_rules! push_triple {
            ($s:expr, $p:expr, $o:expr) => {{
                let s = dict.intern(&subject_term($s));
                let p = dict.intern(&Term::NamedNode($p.clone()));
                let o = dict.intern($o);
                triples.push([s, p, o]);
            }};
        }

        match format {
            // (sq-m2pc) `nt`/`application/n-triples` are accepted aliases (the
            // extension + media type) — previously they only "worked" by falling through the
            // catch-all and parsing N-Triples AS Turtle; now they take the fast N-Triples path.
            "ntriples" | "n-triples" | "nt" | "application/n-triples" => {
                // N-Triples is one statement per line, so the input can be split at
                // newline boundaries and parsed + interned in parallel (each thread
                // builds a partial dictionary, then the partials are merged).
                #[cfg(feature = "parallel")]
                {
                    return parse_ntriples_parallel(input);
                }
                #[cfg(not(feature = "parallel"))]
                {
                    let mut d = Dict::new();
                    let t = nt::parse_chunk(bytes, &mut d)?;
                    return Ok((d, t));
                }
            }
            "nquads" | "n-quads" | "nq" | "application/n-quads" => {
                for q in NQuadsParser::new().for_slice(bytes) {
                    let q = q.map_err(|e| e.to_string())?;
                    push_triple!(&q.subject, &q.predicate, &q.object);
                }
            }
            "trig" | "application/trig" => {
                for q in TriGParser::new().for_slice(bytes) {
                    let q = q.map_err(|e| e.to_string())?;
                    push_triple!(&q.subject, &q.predicate, &q.object);
                }
            }
            // sq-dvyi: JSON-LD. A whole-document JSON parse (NOT line-oriented,
            // so no parallel chunking applies) yielding quads; the quad's graph name is
            // FOLDED here (default-graph load) — `load_dataset` preserves it instead.
            // OPT-IN behind the `jsonld` feature (keeps the lean bundle free of oxjsonld).
            #[cfg(feature = "jsonld")]
            _ if is_jsonld_format(format) => {
                for q in jsonld_quads(bytes, None)? {
                    let q = q?;
                    push_triple!(&q.subject, &q.predicate, &q.object);
                }
            }
            // sq-f47w1 (survey §B1): RDF/XML. A whole-document XML parse (NOT
            // line-oriented, so no parallel chunking applies) yielding TRIPLES — RDF/XML has
            // no named-graph syntax, so nothing is folded. OPT-IN behind the `rdfxml` feature
            // (keeps the lean bundle free of oxrdfxml / quick-xml). Same proven parser the
            // sparq-server GSP write-body + conformance paths already use.
            #[cfg(feature = "rdfxml")]
            _ if is_rdfxml_format(format) => {
                untrusted::rdfxml::check_rdfxml(bytes, 0)?;
                let mut budget = sparq_jsonld::rdf_text::TextBudget::for_document(bytes.len());
                for t in RdfXmlParser::new().for_slice(bytes) {
                    let t = t.map_err(|e| e.to_string())?;
                    budget.count(&t)?;
                    push_triple!(&t.subject, &t.predicate, &t.object);
                }
            }
            // (sq-m2pc) Turtle is gated on its explicit alias set — NOT a
            // catch-all — so a typo'd or unsupported `format` errors below instead of
            // silently parsing as Turtle and returning `Ok`.
            _ if is_turtle_format(format) => {
                // Turtle is not line-oriented, but it splits at top-level statement
                // terminators (with the @prefix preamble shared into each chunk), parsed in
                // parallel with a serial fallback on any mis-split — see parse_turtle_parallel.
                #[cfg(feature = "parallel")]
                {
                    return parse_turtle_parallel(input);
                }
                // (sq-jocpn) The non-parallel build (e.g. wasm) also routes through the
                // native parser under `native-ttl` — a whole-document parse with no base.
                #[cfg(all(not(feature = "parallel"), feature = "native-ttl"))]
                {
                    let ids = ttl::parse(bytes, None, &mut dict)?;
                    triples.extend_from_slice(&ids);
                }
                #[cfg(all(not(feature = "parallel"), not(feature = "native-ttl")))]
                {
                    for t in TurtleParser::new().for_slice(bytes) {
                        let t = t.map_err(|e| e.to_string())?;
                        push_triple!(&t.subject, &t.predicate, &t.object);
                    }
                }
            }
            _ => return Err(unknown_format_err(format)),
        }

        Ok((dict, triples))
    }

    /// Like [`load_str`](Self::load_str) but resolves relative IRIs in the document
    /// against `base` — the entry point for documents that carry no `@base` of their
    /// own (e.g. SHACL shapes graphs addressed by their location, W3C test-suite
    /// manifests). `format`: as `load_str`; the line-based formats ("ntriples" /
    /// "nquads") only allow absolute IRIs, so `base` has no effect on them.
    pub fn load_str_with_base(text: &str, format: &str, base: &str) -> Result<Graph, String> {
        let (dict, triples) = Self::parse_to_triples_with_base(text, format, base)?;
        Ok(Self::from_parts(dict, triples))
    }

    /// [`parse_to_triples`](Self::parse_to_triples) with a base IRI for resolving the
    /// document's relative IRIs (Turtle / TriG; the line-based formats have no
    /// relative IRIs and ignore `base`). Parses serially — base-IRI documents are
    /// typically small (shapes graphs, manifests), so the parallel chunked path is
    /// not worth its base-rewriting complexity here.
    pub fn parse_to_triples_with_base(
        text: &str,
        format: &str,
        base: &str,
    ) -> Result<(Dict, Vec<[Id; 3]>), String> {
        let mut dict = Dict::new();
        let mut triples: Vec<[Id; 3]> = Vec::new();
        let bytes = text.as_bytes();

        macro_rules! push_triple {
            ($s:expr, $p:expr, $o:expr) => {{
                let s = dict.intern(&subject_term($s));
                let p = dict.intern(&Term::NamedNode($p.clone()));
                let o = dict.intern($o);
                triples.push([s, p, o]);
            }};
        }
        match format {
            "ntriples" | "n-triples" | "nt" | "application/n-triples" | "nquads" | "n-quads"
            | "nq" | "application/n-quads" => {
                return Self::parse_to_triples(text, format);
            }
            "trig" | "application/trig" => {
                let parser = TriGParser::new()
                    .with_base_iri(base)
                    .map_err(|e| format!("invalid base IRI {base:?}: {e}"))?;
                for q in parser.for_slice(bytes) {
                    let q = q.map_err(|e| e.to_string())?;
                    push_triple!(&q.subject, &q.predicate, &q.object);
                }
            }
            // sq-dvyi: JSON-LD with a document base — the URL load path (a
            // document fetched from a URL with relative IRIs). Graph name folded.
            // OPT-IN behind the `jsonld` feature (keeps the lean bundle free of oxjsonld).
            #[cfg(feature = "jsonld")]
            _ if is_jsonld_format(format) => {
                for q in jsonld_quads(bytes, Some(base))? {
                    let q = q?;
                    push_triple!(&q.subject, &q.predicate, &q.object);
                }
            }
            // sq-f47w1 (survey §B1): RDF/XML with a document base — `rdf:ID`
            // fragments and relative IRIs resolve against `base` (the URL load path). RDF/XML
            // has no named graphs, so nothing is folded. OPT-IN behind the `rdfxml` feature.
            #[cfg(feature = "rdfxml")]
            _ if is_rdfxml_format(format) => {
                untrusted::rdfxml::check_rdfxml(bytes, base.len())?;
                let parser = RdfXmlParser::new()
                    .with_base_iri(base)
                    .map_err(|e| format!("invalid base IRI {base:?}: {e}"))?;
                let mut budget = sparq_jsonld::rdf_text::TextBudget::for_document(bytes.len());
                for t in parser.for_slice(bytes) {
                    let t = t.map_err(|e| e.to_string())?;
                    budget.count(&t)?;
                    push_triple!(&t.subject, &t.predicate, &t.object);
                }
            }
            // (sq-m2pc) Turtle is gated on its explicit alias set, mirroring
            // `parse_to_triples`; an unknown `format` errors instead of parsing as Turtle.
            _ if is_turtle_format(format) => {
                // (sq-jocpn) Under `native-ttl`, the WITH-BASE serial Turtle path — the
                // one the W3C TurtleTests conformance ratchet drives (`turtle_suite.rs` calls
                // `parse_to_triples_with_base`) — runs through the native parser too, so the ratchet
                // pins the native parser's accept/reject + resolved-term set against oxttl's on the
                // whole W3C suite. Base resolution is delegated to the same `oxiri` automaton oxttl
                // uses, so resolved IRIs are byte-identical.
                #[cfg(feature = "native-ttl")]
                {
                    let ids = ttl::parse(bytes, Some(base), &mut dict)?;
                    triples.extend_from_slice(&ids);
                }
                #[cfg(not(feature = "native-ttl"))]
                {
                    let parser = TurtleParser::new()
                        .with_base_iri(base)
                        .map_err(|e| format!("invalid base IRI {base:?}: {e}"))?;
                    for t in parser.for_slice(bytes) {
                        let t = t.map_err(|e| e.to_string())?;
                        push_triple!(&t.subject, &t.predicate, &t.object);
                    }
                }
            }
            _ => return Err(unknown_format_err(format)),
        }

        Ok((dict, triples))
    }

    /// Load an RDF DATASET (N-Quads / TriG) preserving NAMED GRAPHS as separate sub-graphs, so the
    /// engine can evaluate `GRAPH <iri> { … }` / `GRAPH ?g { … }`. Default-graph triples form the
    /// main graph; each named graph becomes a [`named`](Self::named) entry. Formats without named
    /// graphs defer to [`load_str`](Self::load_str). In-memory only (the mmap path is triple-only).
    pub fn load_dataset(text: &str, format: &str) -> Result<Graph, String> {
        // sq-dvyi: JSON-LD carries named graphs (`@graph` with an outer `@id`),
        // so it must take the dataset path too — but it is a WHOLE-DOCUMENT JSON parse
        // (not line/statement chunkable), so it always goes through the serial loader.
        // OPT-IN behind the `jsonld` feature (keeps the lean bundle free of oxjsonld).
        #[cfg(feature = "jsonld")]
        if is_jsonld_format(format) {
            return Self::load_dataset_serial(text, format);
        }
        // (sq-01yr) The N-Quads/TriG dataset aliases — including `nq`/
        // `application/n-quads` (mirroring sq-m2pc) — take the dataset path so their named
        // graphs are preserved; everything else defers to `load_str` (which itself rejects
        // unknown formats under sq-m2pc rather than folding them into Turtle).
        if !is_dataset_format(format) {
            return Self::load_str(text, format);
        }
        // (sq-25r3) N-Quads is newline-delimited, so a byte-range chunk-parallel parse
        // is correct: the quad's 4th (graph) field just routes its triple to a per-graph bucket,
        // and each graph's buckets merge through the SAME dataset-scoped sharded/serial dict merge
        // the N-Triples fast path uses (one dict PER graph, mirroring the serial loader).
        //
        // (sq-ev37) TriG is NOT line-oriented (it nests `GRAPH g { … }` / `g { … }` /
        // `{ … }` blocks carrying Turtle's `@prefix`/`@base` scope and document-scoped blank-node
        // labels), so byte-range newline chunking is wrong. Instead it reuses the Turtle
        // statement-terminator chunking ([`trig_chunks`]): each chunk is a directive-snapshot + a
        // run of same-graph statements re-wrapped as `label { … }`, parsed back into per-graph
        // buckets and merged per graph exactly like N-Quads. The splitter is conservative and the
        // loader redoes the document serially on any per-chunk parse error, so the result equals
        // [`load_dataset_serial`] (up to anonymous blank-node ids, which differ run-to-run even
        // between two serial parses).
        #[cfg(feature = "parallel")]
        {
            if matches!(format, "nquads" | "n-quads" | "nq" | "application/n-quads") {
                Self::load_nquads_parallel(text.as_bytes())
            } else {
                Self::load_trig_parallel(text.as_bytes())
            }
        }
        #[cfg(not(feature = "parallel"))]
        {
            Self::load_dataset_serial(text, format)
        }
    }

    /// (sq-tonhr.2) Like [`load_dataset`](Self::load_dataset) but resolves the
    /// document's relative IRIs against `base` — the DATASET companion to
    /// [`load_str_with_base`](Self::load_str_with_base), preserving named graphs instead of
    /// folding them. The entry point for base-relative dataset documents addressed by their
    /// location (e.g. the W3C rdf-trig conformance suite, whose expectation files bake in the
    /// suite's canonical base). Parses serially — base-IRI documents are typically small
    /// (manifests, test actions), so the parallel chunked path is not worth base-rewriting
    /// complexity here (mirroring `parse_to_triples_with_base`). The line-based N-Quads format
    /// has no relative IRIs, so `base` has no effect on it; non-dataset formats defer to
    /// `load_str_with_base` (named-graph-free).
    pub fn load_dataset_with_base(text: &str, format: &str, base: &str) -> Result<Graph, String> {
        if !is_dataset_format(format) {
            #[cfg(feature = "jsonld")]
            if is_jsonld_format(format) {
                return Self::load_dataset_serial_base(text, format, Some(base));
            }
            return Self::load_str_with_base(text, format, base);
        }
        Self::load_dataset_serial_base(text, format, Some(base))
    }

    /// (sq-25r3) Serial dataset loader (the correctness reference + the non-`parallel`
    /// and TriG fallback). Routes each quad to a per-graph bucket and builds one sub-graph per
    /// graph, with the default graph as the main graph. Named graphs are emitted in
    /// FIRST-OCCURRENCE document order (deterministic — the old `HashMap` iteration order was not),
    /// so the parallel path can be a byte-identical drop-in.
    fn load_dataset_serial(text: &str, format: &str) -> Result<Graph, String> {
        Self::load_dataset_serial_base(text, format, None)
    }

    /// (sq-tonhr.2) [`load_dataset_serial`] with an optional base IRI — the shared
    /// body behind the no-base serial loader and [`load_dataset_with_base`].
    fn load_dataset_serial_base(text: &str, format: &str, base: Option<&str>) -> Result<Graph, String> {
        use oxrdf::GraphName;
        use std::collections::HashMap;
        let bytes = text.as_bytes();
        // `groups` is in first-occurrence order of graph keys; `index` maps a key to its slot so
        // repeated references to the same graph append to one bucket without re-ordering.
        let mut groups: Vec<(Option<Term>, Vec<[Term; 3]>)> = Vec::new();
        let mut index: HashMap<Option<Term>, usize> = HashMap::new();
        macro_rules! group {
            ($parser:expr) => {
                group!(@ $parser.for_slice(bytes).map(|q| q.map_err(|e| e.to_string())))
            };
            (@ $quads:expr) => {
                for q in $quads {
                    let q = q?;
                    let g = match q.graph_name {
                        GraphName::DefaultGraph => None,
                        GraphName::NamedNode(n) => Some(Term::NamedNode(n)),
                        GraphName::BlankNode(b) => Some(Term::BlankNode(b)),
                    };
                    let slot = *index.entry(g.clone()).or_insert_with(|| {
                        groups.push((g.clone(), Vec::new()));
                        groups.len() - 1
                    });
                    groups[slot]
                        .1
                        .push([subject_term(&q.subject), Term::NamedNode(q.predicate), q.object]);
                }
            };
        }
        // (sq-tonhr.2) Attach the optional base IRI to a parser that supports one.
        macro_rules! with_base {
            ($parser:expr) => {
                match base {
                    Some(b) => $parser
                        .with_base_iri(b)
                        .map_err(|e| format!("invalid base IRI {b:?}: {e}"))?,
                    None => $parser,
                }
            };
        }
        match format {
            // (sq-01yr) The N-Quads alias set (incl. `nq`/`application/n-quads`,
            // mirroring the `parse_to_triples` set from sq-m2pc) — single authority in
            // `is_nquads_format`. N-Quads has no relative IRIs, so `base` is ignored.
            _ if is_nquads_format(format) => group!(NQuadsParser::new()),
            // sq-dvyi: JSON-LD yields quads with a graph name, so the same
            // per-graph bucketing applies — `@graph`/`@id` named graphs are preserved.
            // OPT-IN behind the `jsonld` feature (keeps the lean bundle free of oxjsonld).
            #[cfg(feature = "jsonld")]
            _ if is_jsonld_format(format) => {
                group!(@ jsonld_quads(bytes, base)?)
            }
            // (sq-01yr) TriG is gated on its explicit alias set — NOT a catch-all —
            // mirroring the `parse_to_triples` Turtle fix (sq-m2pc). A typo'd or unsupported
            // dataset `format` now ERRORS here instead of silently parsing as TriG and
            // returning `Ok`. `load_dataset` already routes non-dataset formats to `load_str`,
            // but the direct callers (the `jsonld`/non-`parallel` paths and the TriG-parallel
            // serial fallback) inherited this independent silent fallback.
            _ if is_trig_format(format) => group!(with_base!(TriGParser::new())),
            _ => return Err(unknown_format_err(format)),
        }
        let build_terms = |triples: &[[Term; 3]]| -> Graph {
            let mut dict = Dict::new();
            let ids: Vec<[Id; 3]> =
                triples.iter().map(|[s, p, o]| [dict.intern(s), dict.intern(p), dict.intern(o)]).collect();
            Self::build(dict, ids)
        };
        let mut g: Option<Graph> = None;
        let mut named: Vec<(Term, Graph)> = Vec::new();
        for (name, triples) in &groups {
            match name {
                None => g = Some(build_terms(triples)),
                Some(name) => named.push((name.clone(), build_terms(triples))),
            }
        }
        let mut g = g.unwrap_or_else(|| build_terms(&[]));
        g.named = named;
        g.named_changed();
        Ok(g)
    }

    /// (sq-25r3) Chunk-parallel N-Quads dataset loader. Splits the buffer at newline
    /// boundaries, parses each range into per-graph partial dicts + local-id triples (no shared
    /// state), then — PER GRAPH — merges the partials through the same dict-merge the N-Triples
    /// fast path uses (sharded on ≥2 threads, serial `merge_remap` otherwise / when triple terms
    /// are present). Graphs are emitted in first-occurrence document order, byte-identical to
    /// [`load_dataset_serial`]. Cross-chunk blank-node identity (S/P/O AND graph names) survives:
    /// labels are kept verbatim and unify by label in each graph's dict merge, exactly as the
    /// serial dataset-scoped parse does.
    #[cfg(feature = "parallel")]
    fn load_nquads_parallel(bytes: &[u8]) -> Result<Graph, String> {
        let threads = rayon::current_num_threads().max(1);
        let target = (threads * 4).min(bytes.len() / 4096 + 1).max(1);
        Self::load_nquads_chunked(bytes, target)
    }

    /// [`load_nquads_parallel`] with an explicit chunk-count `target` — separated so the
    /// differential tests can force small documents to fan out across many ranges.
    #[cfg(feature = "parallel")]
    fn load_nquads_chunked(bytes: &[u8], target: usize) -> Result<Graph, String> {
        #[cfg(test)]
        crate::metered::note_parallel_dataset_parse();
        use rayon::prelude::*;
        let chunks = newline_chunk_bounds(bytes, target)
            .par_iter()
            .map(|&(start, end)| nt::parse_quads_chunk(&bytes[start..end]))
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self::from_nquads_chunks(chunks))
    }

    #[cfg(feature = "parallel")]
    fn parse_nquads_chunks_report(bytes: &[u8], target: usize) -> Vec<(usize, nt::QuadChunk)> {
        #[cfg(test)]
        crate::metered::note_parallel_dataset_parse();
        use rayon::prelude::*;
        // Split into newline-aligned ranges and parse each into per-graph buckets in parallel.
        let bounds = newline_chunk_bounds(bytes, target);
        bounds
            .par_iter()
            .map(|&(s, e)| {
                let mut chunk = nt::parse_quads_chunk_report(&bytes[s..e]);
                // Completed partials remain live for occurrence accounting and error
                // reconciliation; release their spare parser capacity before retaining them.
                for (_, dict, rows) in &mut chunk.buckets {
                    dict.shrink_term_capacity();
                    rows.shrink_to_fit();
                }
                (s, chunk)
            })
            .collect()
    }

    #[cfg(feature = "parallel")]
    fn from_nquads_chunks(per_chunk: impl IntoIterator<Item = nt::QuadBuckets>) -> Graph {
        use std::collections::HashMap;
        // Regroup the per-chunk buckets BY GRAPH, in first-occurrence document order (chunks are in
        // document order, and within a chunk buckets are already first-occurrence). For each graph
        // we accumulate its (Dict, triples) partials across all chunks — the exact input shape the
        // N-Triples sharded/serial merge consumes.
        let mut index: HashMap<Option<nt::GraphKey>, usize> = HashMap::new();
        let mut per_graph: Vec<(Option<nt::GraphKey>, ChunkPartials)> = Vec::new();
        for chunk in per_chunk {
            for (key, dict, triples) in chunk {
                let slot = *index.entry(key.clone()).or_insert_with(|| {
                    per_graph.push((key.clone(), Vec::new()));
                    per_graph.len() - 1
                });
                per_graph[slot].1.push((dict, triples));
            }
        }
        // Merge each graph's partials into one (Dict, triples) and build its sub-graph.
        let mut main: Option<Graph> = None;
        let mut named: Vec<(Term, Graph)> = Vec::new();
        for (key, partials) in per_graph {
            let (dict, ids) = merge_partials(partials);
            let sub = Self::build(dict, ids);
            match key {
                None => main = Some(sub),
                Some(k) => named.push((k.to_term(), sub)),
            }
        }
        let mut g = main.unwrap_or_else(|| Self::build(Dict::new(), Vec::new()));
        g.named = named;
        g.named_changed();
        g
    }

    /// (sq-ev37) Chunk-parallel TriG dataset loader. Splits the document with the
    /// TriG-aware statement chunker ([`trig_chunks`]) — directive-snapshot + a run of same-graph
    /// statements re-wrapped as `label { … }` per chunk — parses each chunk into per-graph buckets
    /// in parallel ([`parse_trig_chunk`]), then merges PER GRAPH through the SAME
    /// [`merge_partials`] the N-Quads/N-Triples fast paths use. Falls back to the serial oxttl path
    /// ([`load_dataset_serial`]) when the document is not safely splittable OR any chunk fails to
    /// re-parse, so the result always equals the serial parse (up to anonymous blank-node ids).
    #[cfg(feature = "parallel")]
    fn load_trig_parallel(bytes: &[u8]) -> Result<Graph, String> {
        // Below ~1 statement/thread or on a single thread, chunking is pure overhead — parse
        // serially. Otherwise aim for ~4 chunks/thread (the Turtle policy), capped by document size.
        let threads = rayon::current_num_threads().max(1);
        if threads == 1 {
            return Self::load_dataset_serial(std::str::from_utf8(bytes).map_err(|e| e.to_string())?, "trig");
        }
        let target = (threads * 4).min(bytes.len() / 8192 + 1).max(1);
        Self::load_trig_chunked(bytes, target)
    }

    /// [`load_trig_parallel`] with an explicit chunk-count `target` — separated so the differential
    /// tests can force small documents to fan out across many chunks (and so the splitter's
    /// per-graph routing + `label { … }` re-wrapping is exercised across genuine chunk boundaries).
    #[cfg(feature = "parallel")]
    fn load_trig_chunked(bytes: &[u8], target: usize) -> Result<Graph, String> {
        use rayon::prelude::*;
        use std::collections::HashMap;
        let serial = || {
            Self::load_dataset_serial(
                std::str::from_utf8(bytes).map_err(|e| e.to_string())?,
                "trig",
            )
        };
        let chunks = match trig_chunks(bytes, target) {
            Some(c) if c.len() > 1 => c,
            // Not safely splittable (or only one chunk): the serial path is the reference anyway.
            _ => return serial(),
        };
        type ChunkBuckets = Vec<(Option<nt::GraphKey>, Dict, Vec<[Id; 3]>)>;
        let per_chunk: Result<Vec<ChunkBuckets>, String> =
            chunks.par_iter().map(|chunk| parse_trig_chunk(chunk)).collect();
        let per_chunk = match per_chunk {
            Ok(p) => p,
            // An over-eager split produced invalid TriG — redo the whole document serially. This is
            // the safety net that makes any clean-but-wrong split observationally impossible.
            Err(_) => return serial(),
        };
        // Regroup per-chunk buckets BY GRAPH in first-occurrence document order (chunks are in
        // document order; within a chunk buckets are already first-occurrence) — the exact input
        // shape the per-graph merge consumes. Identical to the N-Quads loader's regroup.
        let mut index: HashMap<Option<nt::GraphKey>, usize> = HashMap::new();
        let mut per_graph: Vec<(Option<nt::GraphKey>, ChunkPartials)> = Vec::new();
        for chunk in per_chunk {
            for (key, dict, triples) in chunk {
                let slot = *index.entry(key.clone()).or_insert_with(|| {
                    per_graph.push((key.clone(), Vec::new()));
                    per_graph.len() - 1
                });
                per_graph[slot].1.push((dict, triples));
            }
        }
        let mut main: Option<Graph> = None;
        let mut named: Vec<(Term, Graph)> = Vec::new();
        for (key, partials) in per_graph {
            let (dict, ids) = merge_partials(partials);
            let sub = Self::build(dict, ids);
            match key {
                None => main = Some(sub),
                Some(k) => named.push((k.to_term(), sub)),
            }
        }
        let mut g = main.unwrap_or_else(|| Self::build(Dict::new(), Vec::new()));
        g.named = named;
        g.named_changed();
        Ok(g)
    }

    /// Builds a graph from an already-interned dictionary + triple set (e.g. after opt-in
    /// reasoning materialized additional triples). Public counterpart of the internal
    /// `build`. A memory-mapped dictionary brings its store's lock: the graph holds it as its
    /// own, so a [`save`](Self::save) into that directory is refused with the reason (it would
    /// rewrite the files the dictionary maps) instead of waiting on a lock it already holds.
    pub fn from_parts(dict: Dict, triples: Vec<[Id; 3]>) -> Graph {
        #[cfg(feature = "mmap")]
        let lock = dict.lock_pin();
        #[allow(unused_mut)]
        let mut g = Self::build(dict, triples);
        #[cfg(feature = "mmap")]
        {
            g.lock = lock;
        }
        g
    }

    /// The term dictionary: id <-> term, for reading. A memory-mapped dictionary keeps its
    /// store's lock for as long as it (or any clone of it) lives.
    #[inline]
    pub fn dict(&self) -> &Dict {
        &self.dict
    }

    /// The triple indexes (in the dictionary's ids), for reading.
    #[inline]
    pub fn store(&self) -> &TripleStore {
        &self.store
    }

    /// Consumes this graph for its term dictionary, so a rebuilt graph
    /// ([`from_parts`](Self::from_parts)) can reuse it. A memory-mapped dictionary carries its
    /// store's lock with it. Take the [`named`](Self::named) graphs out first to keep them.
    pub fn into_dict(self) -> Dict {
        self.dict
    }

    /// (gh-1118) An empty, in-memory graph — the trivial, INFALLIBLE constructor.
    ///
    /// Equivalent to [`from_parts`](Self::from_parts)`(Dict::new(), Vec::new())` but spelled the
    /// obvious way, so callers no longer reach for `Graph::load_str("", "turtle").unwrap()` (which
    /// parses an empty document and forces error handling for an operation that cannot fail) or the
    /// lower-level `from_parts` plumbing just to get an empty graph. Build it up incrementally with
    /// [`insert_triple`](Self::insert_triple) / [`apply_delta`](Self::apply_delta), or load into it
    /// via the `apply_delta_nquads` / `apply_delta` paths. This is an IN-MEMORY graph (no directory
    /// association, so `apply_delta` is overlay-only — there is no write-ahead log); use
    /// `open` for a durable directory-backed graph. Also reachable as
    /// [`Graph::default()`](Default::default).
    #[inline]
    pub fn new() -> Graph {
        Self::from_parts(Dict::new(), Vec::new())
    }

    /// (sq-zz8z, gh-51) The sort key the prefix index orders graph names by: the
    /// string returned by SPARQL `STR(?g)`. For a named-node graph (the only kind a dataset's
    /// `GRAPH ?g` ever binds) that is the IRI itself; defined for any `Term` so the index is
    /// total. Keeping this ONE function makes the index's ordering and a query's
    /// `STRSTARTS(STR(?g), …)` use the SAME notion of the graph's string — they cannot diverge.
    fn graph_name_str(t: &Term) -> &str {
        match t {
            Term::NamedNode(n) => n.as_str(),
            Term::BlankNode(b) => b.as_str(),
            Term::Literal(l) => l.value(),
            #[allow(unreachable_patterns)]
            _ => "",
        }
    }

    /// (sq-zz8z, gh-51) Invokes `f` once for every named graph whose `STR(name)` starts
    /// with `prefix`, IN UNSPECIFIED ORDER, via a binary-search RANGE SCAN over a cached sorted
    /// index of the graph IRIs — O(log G + matches) instead of the O(G) full scan that a
    /// `GRAPH ?g … FILTER(STRSTARTS(STR(?g), prefix))` would otherwise perform over ALL named
    /// graphs (the PSS multi-tenant `usage(prefix)` cost cliff, gh-51).
    ///
    /// The result is EXACTLY the set of graphs a full scan + `STRSTARTS(STR(?g), prefix)` filter
    /// would keep (an empty prefix matches every graph; a no-match prefix yields nothing), so the
    /// indexed path is observationally identical to the unindexed one — see the equivalence tests.
    /// The index is built lazily on first use and cached. Named graph mutations invalidate it;
    /// the stored length also detects a changed member count.
    pub fn for_named_graphs_with_prefix<F: FnMut(&Term, &Graph)>(&self, prefix: &str, mut f: F) {
        let n = self.named.len();
        if n == 0 {
            return;
        }
        // Empty prefix matches everything — no point building/consulting the index.
        if prefix.is_empty() {
            for (name, sub) in &self.named {
                f(name, sub);
            }
            return;
        }
        // Collect the matching `named` indices UNDER the lock, then drop the guard BEFORE
        // invoking the caller-provided `f`. Holding the mutex across `f` would needlessly
        // serialize concurrent readers and could deadlock if `f` (directly or indirectly)
        // re-entered a path that locks the same mutex. The snapshot of matches is taken
        // while the lock is held, so correctness is preserved.
        let matches: Vec<u32> = {
            let mut guard = self.graph_prefix_index.lock().unwrap_or_else(|e| e.into_inner());
            let order: &Vec<u32> = match guard.as_ref() {
                Some((len, idx)) if *len == n => idx,
                _ => {
                    // (Re)build: a permutation of `named` indices sorted by `STR(name)` bytes.
                    let mut idx: Vec<u32> = (0..n as u32).collect();
                    idx.sort_by(|&a, &b| {
                        Self::graph_name_str(&self.named[a as usize].0)
                            .cmp(Self::graph_name_str(&self.named[b as usize].0))
                    });
                    *guard = Some((n, idx));
                    &guard.as_ref().unwrap().1
                }
            };
            // Range scan: STRSTARTS(s, prefix) holds for a CONTIGUOUS block of the sorted order
            // (all strings >= prefix and < the prefix's successor). `partition_point` gives the
            // lower bound; we then walk while the name still starts with `prefix`.
            let key = |i: u32| Self::graph_name_str(&self.named[i as usize].0);
            let lo = order.partition_point(|&i| key(i) < prefix);
            let mut matches = Vec::new();
            for &i in &order[lo..] {
                let s = key(i);
                if !s.starts_with(prefix) {
                    break; // sorted: once a name no longer starts with prefix, none after it does
                }
                matches.push(i);
            }
            matches
            // `guard` dropped here, before `f` is invoked below.
        };
        for i in matches {
            let (name, sub) = &self.named[i as usize];
            f(name, sub);
        }
    }

    /// (sq-quuu) Returns the named graph whose name term is exactly `name`, or
    /// `None` if this dataset has no such named graph. Each named graph is itself a
    /// self-contained [`Graph`] (its own dictionary + permutation indexes), so the returned
    /// `&Graph` can be passed anywhere a `&Graph` is accepted — in particular to the read-only
    /// GenAI crates (`sparq-introspect`, `sparq-sim`, `sparq-vectors`), which operate over the
    /// store of whatever `Graph` they are handed. This is the per-name way to scope those crates
    /// to a single named graph instead of the (default-graph) `self`.
    ///
    /// It is the per-name companion to
    /// [`for_named_graphs_with_prefix`](Self::for_named_graphs_with_prefix) (which is
    /// prefix-scoped). Exact names use a side index; duplicate names resolve to the first
    /// entry, as with [`named_graph_index`](Self::named_graph_index).
    ///
    /// The DEFAULT graph is `self` itself — it is not part of `named` and is not returned here;
    /// pass `&graph` directly to scope introspect/sim/vectors to the default graph.
    #[inline]
    pub fn named_graph(&self, name: &Term) -> Option<&Graph> {
        self.named_graph_index(name).map(|i| &self.named[i].1)
    }

    /// The first position of the exact name term in [`named`](Self::named), or `None`.
    /// Uses an in-memory hash index. A position can change after removal; it is not a
    /// durable slot id and must not be retained across changes to the named-graph list.
    #[inline]
    pub fn named_graph_index(&self, name: &Term) -> Option<usize> {
        self.named_index.positions(&self.named, name).map(|p| p.first)
    }

    /// The named graphs, in their (positional) order: each a self-contained `Graph`, keyed by
    /// its name term.
    #[inline]
    pub fn named(&self) -> &[(Term, Graph)] {
        &self.named
    }

    /// `Err` unless the named graphs from position `from` on may be removed or moved: none of
    /// them is directory-backed. A store's named graphs have manifest-recorded slots and
    /// are logged: they change only through the durable methods, such as
    /// [`ensure_named`](Self::ensure_named) and [`drop_named_durable`](Self::drop_named_durable),
    /// and are never taken out or shifted. In-memory named graphs (a view a caller added) may
    /// be removed as long as no store's named graph comes after them.
    fn check_named_movable_from(&self, from: usize) -> Result<(), String> {
        match self.named.iter().skip(from).find(|(_, g)| g.is_directory_backed()) {
            Some((name, _)) => Err(format!(
                "{name} is a named graph of this graph's store: it changes only through the \
                 durable methods (apply_delta_to_named, clear_named_durable, drop_named_durable), \
                 and is never taken out or moved"
            )),
            None => Ok(()),
        }
    }

    /// `Err` unless `g` may become a named graph of this graph: this graph accepts writes, and
    /// `g` is in memory (no directory, no log) and accepts writes too. A store's named graph
    /// never moves to another graph, or back into its own: it is logged in, and locked with,
    /// the store it came from. A directory-backed destination creates named graphs through
    /// `ensure_named` and writes their contents through logged inserts.
    fn check_named_insertable(&self, g: &Graph) -> Result<(), String> {
        self.refuse_if_detached()?;
        if self.is_directory_backed() {
            return Err(
                "a directory-backed dataset accepts named graphs through ensure_named \
                 and apply_delta_to_named: fork the dataset for in-memory views"
                    .to_owned(),
            );
        }
        if g.is_directory_backed() {
            return Err("a directory-backed graph cannot become a named graph of another graph \
                 (its updates are logged in its own store): fork it for an in-memory copy"
                .to_owned());
        }
        #[cfg(feature = "mmap")]
        if let Some(d) = &g.detached {
            return Err(format!(
                "a graph that refuses writes cannot become a named graph ({}): fork it for a \
                 writable in-memory copy",
                d.why
            ));
        }
        Ok(())
    }

    /// Bulk membership changes rebuild exact positions and invalidate the prefix order.
    fn named_changed(&mut self) {
        self.named_index = named_index::NamedIndex::from_named(&self.named);
        *self.graph_prefix_index.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn push_named(&mut self, name: Term, graph: Graph) {
        self.named.push((name, graph));
        self.named_index.append(&self.named);
        *self.graph_prefix_index.get_mut().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn remove_named_at(&mut self, i: usize) -> (Term, Graph) {
        self.named_index.remove(&self.named, i);
        let removed = self.named.remove(i);
        *self.graph_prefix_index.get_mut().unwrap_or_else(|e| e.into_inner()) = None;
        removed
    }

    #[cfg(all(test, feature = "mmap"))]
    fn pop_named(&mut self) -> Option<(Term, Graph)> {
        let i = self.named.len().checked_sub(1)?;
        Some(self.remove_named_at(i))
    }

    /// Adds the in-memory graph `g` as a named graph called `name`, after the others (a second
    /// graph of the same name is not merged). Refused when this graph refuses writes, and for a
    /// directory-backed destination (use [`ensure_named`](Self::ensure_named) and logged
    /// inserts), and for a `g` that is directory-backed or refuses writes.
    pub fn add_named(&mut self, name: Term, g: Graph) -> Result<(), String> {
        self.check_named_insertable(&g)?;
        self.push_named(name, g);
        Ok(())
    }

    /// Adds every `(name, graph)` of `graphs` as with [`add_named`](Self::add_named), all or
    /// none: refused, changing nothing, when any could not be added.
    pub fn extend_named(
        &mut self,
        graphs: impl IntoIterator<Item = (Term, Graph)>,
    ) -> Result<(), String> {
        self.refuse_if_detached()?;
        let graphs: Vec<_> = graphs.into_iter().collect();
        for (_, g) in &graphs {
            self.check_named_insertable(g)?;
        }
        self.named.extend(graphs);
        self.named_changed();
        Ok(())
    }

    /// Makes the in-memory graph `g` the named graph called `name`: in place of the first one
    /// of that name, returned, or after the others. Refused, changing nothing, when this graph
    /// refuses writes, when the one it would replace is a named graph of this graph's store
    /// (those change only through the durable methods), and when `g` is directory-backed (a
    /// store's named graph stays in its store: [`fork`](Self::fork) it for an in-memory copy)
    /// or refuses writes. A directory-backed destination uses [`ensure_named`](Self::ensure_named)
    /// and [`apply_delta_to_named`](Self::apply_delta_to_named) instead.
    pub fn set_named(&mut self, name: Term, g: Graph) -> Result<Option<Graph>, String> {
        self.check_named_insertable(&g)?;
        let old = match self.named_graph_index(&name) {
            Some(i) => {
                if self.named[i].1.is_directory_backed() {
                    return Err(format!(
                        "{name} is a named graph of this graph's store: it changes only through \
                         the durable methods"
                    ));
                }
                Some(std::mem::replace(&mut self.named[i].1, g))
            }
            None => {
                self.push_named(name, g);
                None
            }
        };
        Ok(old)
    }

    /// Removes the first named graph called `name` and returns it (`None` when there is none),
    /// keeping the others in order. Refused, changing nothing, when it, or any named graph
    /// after it, is a named graph of this graph's store (use
    /// [`drop_named_durable`](Self::drop_named_durable)), or this graph refuses writes.
    pub fn remove_named(&mut self, name: &Term) -> Result<Option<Graph>, String> {
        self.refuse_if_detached()?;
        let Some(i) = self.named_graph_index(name) else {
            return Ok(None);
        };
        self.check_named_movable_from(i)?;
        let removed = self.remove_named_at(i).1;
        Ok(Some(removed))
    }

    /// Keeps only the named graphs for which `keep(name, graph)` is true, in order. Refused,
    /// changing nothing, as [`remove_named`](Self::remove_named): when a graph it would drop,
    /// or one after it, is a named graph of this graph's store.
    pub fn retain_named(&mut self, mut keep: impl FnMut(&Term, &Graph) -> bool) -> Result<(), String> {
        self.refuse_if_detached()?;
        let keeps: Vec<bool> = self.named.iter().map(|(n, g)| keep(n, g)).collect();
        if let Some(first) = keeps.iter().position(|k| !k) {
            self.check_named_movable_from(first)?;
            let mut keeps = keeps.into_iter();
            self.named.retain(|_| keeps.next().unwrap_or(true));
            self.named_changed();
        }
        Ok(())
    }

    /// Takes every named graph out, in order, leaving none. Refused, changing nothing, when
    /// any is a named graph of this graph's store, as [`remove_named`](Self::remove_named).
    pub fn take_named(&mut self) -> Result<Vec<(Term, Graph)>, String> {
        self.refuse_if_detached()?;
        self.check_named_movable_from(0)?;
        let taken = std::mem::take(&mut self.named);
        self.named_changed();
        Ok(taken)
    }

    /// Applies a delta to the named graph at position `i` (in [`named`](Self::named)): logged
    /// first when it is a store's ([`apply_delta`](Self::apply_delta)). `Err` when there is no
    /// named graph at `i`, or when this graph, or that named graph, refuses writes.
    pub fn apply_delta_to_named(
        &mut self,
        i: usize,
        inserts: &[[Term; 3]],
        deletes: &[[Term; 3]],
    ) -> Result<(), String> {
        self.refuse_if_detached()?;
        let n = self.named.len();
        let (_, g) = self
            .named
            .get_mut(i)
            .ok_or_else(|| format!("no named graph at position {i} (there are {n})"))?;
        g.apply_delta(inserts, deletes)
    }

    /// Replaces this graph's default graph with the one `rebuild` makes from its dictionary and
    /// triples (in place: `rebuild` may add terms and triples, as a reasoner does), keeping its
    /// named graphs, and the lock of its directory while anything it maps lives. The rebuilt
    /// default graph is in memory: later updates to it are not logged. `Err`, changing
    /// nothing, when this graph refuses writes or has an active durable group.
    pub fn rebuild_default<R>(
        &mut self,
        rebuild: impl FnOnce(&mut Dict, &mut Vec<[Id; 3]>) -> R,
    ) -> Result<R, String> {
        self.refuse_group_replacement()?;
        self.refuse_if_detached()?;
        let mut triples: Vec<[Id; 3]> = self.iter_ids().collect();
        let mut dict = std::mem::take(&mut self.dict);
        let out = rebuild(&mut dict, &mut triples);
        self.replace_default_unchecked(Graph::from_parts(dict, triples));
        Ok(out)
    }

    /// Replaces this graph's default graph with `default`, an in-memory graph with no named
    /// graphs of its own, keeping this graph's named graphs and the lock of its directory. The
    /// new default graph is in memory: later updates to it are not logged. `Err`, changing
    /// nothing, when this graph refuses writes, or `default` has named graphs, is
    /// directory-backed or refuses writes. An active durable group also refuses replacement.
    pub fn replace_default(&mut self, default: Graph) -> Result<(), String> {
        self.refuse_group_replacement()?;
        self.check_named_insertable(&default)?;
        if !default.named.is_empty() {
            return Err("the new default graph has named graphs of its own".to_owned());
        }
        self.replace_default_unchecked(default);
        Ok(())
    }

    fn refuse_group_replacement(&self) -> Result<(), String> {
        #[cfg(feature = "mmap")]
        if self.tree.grouping() {
            return Err("commit the group before replacing its default graph".to_owned());
        }
        Ok(())
    }

    fn replace_default_unchecked(&mut self, mut default: Graph) {
        default.named = std::mem::take(&mut self.named);
        default.named_index = std::mem::take(&mut self.named_index);
        #[cfg(feature = "mmap")]
        if default.lock.is_none() {
            default.lock = self.lock.take();
        }
        *self = default;
    }

    /// Streaming loader: parses an RDF document incrementally from a reader (so a
    /// gzip / bzip2 decompression stream can be ingested without holding the whole
    /// document in memory). Same formats as [`load_str`](Self::load_str). The
    /// dictionary and triple buffer still grow in memory, so the full store only
    /// fits for datasets that fit in RAM; the streaming ingest *throughput*,
    /// however, is measurable on arbitrarily large inputs (see `sparq-cli ingest`).
    ///
    /// JSON-LD is the exception: it is read whole before parsing, so its recursion bound
    /// (`sparq_jsonld::untrusted`) can be checked first, as in the in-memory loaders.
    pub fn load_reader<R: std::io::Read>(reader: R, format: &str) -> Result<Graph, String> {
        let mut dict = Dict::new();
        let mut triples: Vec<[Id; 3]> = Vec::new();

        macro_rules! push_triple {
            ($s:expr, $p:expr, $o:expr) => {{
                let s = dict.intern(&subject_term($s));
                let p = dict.intern(&Term::NamedNode($p.clone()));
                let o = dict.intern($o);
                triples.push([s, p, o]);
            }};
        }

        match format {
            "nquads" | "n-quads" => {
                for q in NQuadsParser::new().for_reader(reader) {
                    let q = q.map_err(|e| e.to_string())?;
                    push_triple!(&q.subject, &q.predicate, &q.object);
                }
            }
            "trig" | "application/trig" => {
                for q in TriGParser::new().for_reader(reader) {
                    let q = q.map_err(|e| e.to_string())?;
                    push_triple!(&q.subject, &q.predicate, &q.object);
                }
            }
            "turtle" | "ttl" => {
                for t in TurtleParser::new().for_reader(reader) {
                    let t = t.map_err(|e| e.to_string())?;
                    push_triple!(&t.subject, &t.predicate, &t.object);
                }
            }
            // sq-dvyi: JSON-LD from a reader (the CLI's file path).
            // Graph name folded — `load_reader` is the triple-only entry point.
            // OPT-IN behind the `jsonld` feature (keeps the lean bundle free of oxjsonld).
            // The document is read whole first: its recursion bound (nesting and term-definition
            // chains, which can sit anywhere in it) must be checked before oxjsonld parses it.
            #[cfg(feature = "jsonld")]
            _ if is_jsonld_format(format) => {
                let mut bytes = Vec::new();
                let mut reader = reader;
                std::io::Read::read_to_end(&mut reader, &mut bytes).map_err(|e| e.to_string())?;
                for q in jsonld_quads(&bytes, None)? {
                    let q = q?;
                    push_triple!(&q.subject, &q.predicate, &q.object);
                }
            }
            _ => {
                for t in NTriplesParser::new().for_reader(reader) {
                    let t = t.map_err(|e| e.to_string())?;
                    push_triple!(&t.subject, &t.predicate, &t.object);
                }
            }
        }

        Ok(Self::build(dict, triples))
    }

    /// Streaming PARALLEL load: reads the (already-decompressed) `reader` in newline-aligned
    /// ~32 MiB blocks and parses each block in parallel, so the full decompressed document is
    /// NEVER materialised in memory — only a few blocks in flight plus the growing
    /// dictionary/triples. (The store itself must fit in RAM; this removes the redundant
    /// full-text copy a read-to-string load would hold alongside it.) For N-Triples; other
    /// formats defer to the serial streaming `load_reader`.
    ///
    /// The read/decompress runs PIPELINED on its own thread (same 3-stage design as the
    /// external build's `build_external_ntriples_parallel`): stage 1 fills full 32 MiB
    /// blocks from the reader (looping over short `read()`s — a gzip/zstd decompressor
    /// returns 0.4–1.6 MB per call, and flushing a parse+merge round per `read()` was the
    /// measured 3.5–5× streaming-ingest slowdown), stage 2 parses each block on the rayon
    /// pool, stage 3 (the caller's thread) merges dictionaries — so decode overlaps
    /// parse+merge and streaming ingest approaches max(decode, parse).
    #[cfg(feature = "parallel")]
    pub fn load_reader_parallel<R: std::io::Read + Send>(reader: R, format: &str) -> Result<Graph, String> {
        if !matches!(format, "ntriples" | "n-triples") {
            return Self::load_reader(reader, format);
        }
        Self::load_ntriples_pipelined(reader, 32 << 20)
    }

    /// The pipelined N-Triples loader behind [`load_reader_parallel`], with the block size
    /// as a parameter so tests can exercise the multi-block / boundary-straddling paths
    /// cheaply (production always passes 32 MiB).
    #[cfg(feature = "parallel")]
    fn load_ntriples_pipelined<R: std::io::Read + Send>(reader: R, block_size: usize) -> Result<Graph, String> {
        use std::sync::mpsc::sync_channel;
        // ≥2 rayon threads: ONE sharded dict spans all blocks, so the per-block dict merge
        // — the measured serial `merge_remap` that capped load scaling at ~1.8× on 4
        // identical cores — runs parallel across hash-shards; triples carry temporary
        // sharded ids until one parallel final remap. On one thread the proven serial
        // merge is kept (no sharding overhead).
        let sharded = rayon::current_num_threads() > 1;
        let mut sd = dict::ShardedDict::new(if sharded { default_shards() } else { 1 });
        let mut global = Dict::new();
        let mut all: Vec<[Id; 3]> = Vec::new();
        // Raw blocks flow read-thread -> parse; parsed partials flow parse-thread -> merge
        // (this thread). Bounds of 1 keep at most ~3 blocks (+1 block's partials) in
        // flight while letting decode, parse and merge overlap.
        let (tx, rx) = sync_channel::<Vec<u8>>(1);
        type Partials = Vec<(Dict, Vec<[Id; 3]>)>;
        let (ptx, prx) = sync_channel::<Partials>(1);
        std::thread::scope(|scope| -> Result<(), String> {
            // Stage 1 — read (the caller's decompressor) on its own thread, emitting
            // newline-aligned FULL blocks: loop `read()` until the block is full or EOF.
            let producer = scope.spawn(move || {
                read_line_blocks(reader, block_size, |block| tx.send(block).is_ok())
            });
            // Stage 2 — parse+intern each block in parallel (per-chunk local dicts, no
            // shared state), forwarding the partials to the merge stage.
            let parser = scope.spawn(move || -> Result<(), String> {
                for block in rx {
                    if block.is_empty() {
                        continue; // a liveness probe from a newline-free round
                    }
                    let partials = parse_block(&block)?;
                    if ptx.send(partials).is_err() {
                        return Ok(()); // the merge stage errored and dropped the receiver
                    }
                }
                Ok(())
            });
            // Stage 3 (this thread) — dict merge. Blocks arrive in document order, so id
            // assignment matches the non-pipelined load (deterministic).
            for partials in prx {
                if sharded {
                    // Propagate a malformed-triple-term error (the streaming sharded
                    // path is not triple-term-guarded) instead of panicking.
                    sharded_extend(&mut sd, partials, &mut all)?;
                } else {
                    for (pd, pt) in partials {
                        let remap = global.merge_remap(&pd);
                        remap_extend(&mut all, pt, &remap);
                    }
                }
            }
            // Join parse first (it feeds stage 3 — surface a parse error), then the producer.
            parser.join().map_err(|_| "parse thread panicked".to_string())??;
            producer.join().map_err(|_| "read thread panicked".to_string())?
        })?;
        if sharded {
            let (dict, ids) = finish_sharded(sd, all);
            return Ok(Self::build(dict, ids));
        }
        Ok(Self::build(global, all))
    }

    /// Builds the store + numeric cache from interned triples (shared by the
    /// string and streaming loaders).
    fn build(dict: Dict, triples: Vec<[Id; 3]>) -> Graph {
        let store = TripleStore::from_triples(triples);
        let numerics = NumData::Owned(numerics_of(&dict));
        // Unlike the numerics cache (dense f64 = 8 B/term), the dense temporal cells
        // are 16 B/term — go sparse straight away when temporals are rare (usually:
        // none at all -> an empty map, zero memory), keeping the load-time memory
        // metric flat for non-temporal datasets. Temporal-heavy data stays dense.
        let temporals = TempData::Owned(temporals_of(&dict)).into_sparse_if_worthwhile();
        Graph {
            dict,
            store,
            numerics,
            temporals,
            exact_temporals: std::sync::OnceLock::new(),
            decimal_needs_exact_comparison: std::sync::atomic::AtomicU64::new(0),
            float_literal: std::sync::atomic::AtomicU8::new(0),
            named: Vec::new(),
            named_index: named_index::NamedIndex::default(),
            graph_prefix_index: std::sync::Mutex::new(None),
            #[cfg(feature = "mmap")]
            wal: WriteState::Ephemeral,
            // (sq-ycle) In-memory graph: no parent-level redo journal.
            #[cfg(feature = "mmap")]
            txn: None,
            #[cfg(feature = "mmap")]
            tree: TreeState::detached(),
            #[cfg(feature = "mmap")]
            generation: 0,
            #[cfg(feature = "mmap")]
            next_slot: 0,
            #[cfg(feature = "mmap")]
            lock: None,
            #[cfg(feature = "mmap")]
            detached: None,
        }
    }

    /// Like [`load_str`](Self::load_str) but stores the permutation indexes
    /// BLOCK-COMPRESSED (~4-6 B/triple vs 12) — the memory-bound build for the browser,
    /// trading a bounded per-scan decode for ~2.5x more triples per byte of RAM. Query
    /// results are identical to the raw build.
    pub fn load_str_compressed(text: &str, format: &str) -> Result<Graph, String> {
        let g = Self::load_str(text, format)?;
        Ok(g.into_compressed())
    }

    /// Re-encodes into the memory-bound storage mode: the permutations BLOCK-COMPRESSED and
    /// the dictionary's id→term storage compacted to a single BLOB (no per-term `Box<str>`).
    /// Keeps the numeric cache and term ids. The browser/RAM-constrained path; identical
    /// query results, a small per-scan decode.
    pub fn into_compressed(self) -> Graph {
        let triples: Vec<[Id; 3]> = {
            let scan = self.store.scan(&[None, None, None]);
            scan.rows.iter().map(|r| scan.to_spo(r)).collect()
        };
        Graph {
            store: TripleStore::from_triples_compressed(triples),
            dict: self.dict.into_blob(),
            // The numeric cache is mostly (often entirely) NaN — keep only the real
            // numeric literals when sparse, freeing the dense f64-per-term Vec.
            numerics: self.numerics.into_sparse_if_worthwhile(),
            temporals: self.temporals.into_sparse_if_worthwhile(),
            // sq-lr2ii: re-encoding keeps the same values; recompute the guard lazily.
            exact_temporals: std::sync::OnceLock::new(),
            decimal_needs_exact_comparison: std::sync::atomic::AtomicU64::new(0),
            float_literal: std::sync::atomic::AtomicU8::new(0),
            named: self.named,
            named_index: self.named_index,
            graph_prefix_index: std::sync::Mutex::new(None),
            #[cfg(feature = "mmap")]
            wal: self.wal,
            // (sq-ycle) Re-encoding keeps the directory association — carry the redo
            // journal handle with the WAL, so a compressed graph stays atomically durable.
            #[cfg(feature = "mmap")]
            txn: self.txn,
            // Re-encoding keeps the tree association: the same poison flag still governs it.
            #[cfg(feature = "mmap")]
            tree: self.tree,
            #[cfg(feature = "mmap")]
            generation: self.generation,
            #[cfg(feature = "mmap")]
            next_slot: self.next_slot,
            #[cfg(feature = "mmap")]
            lock: self.lock,
            #[cfg(feature = "mmap")]
            detached: self.detached,
        }
    }

    /// Persists the graph to `dir` (the permutation indexes + the dictionary) so it can
    /// later be QUERIED with the indexes MEMORY-MAPPED via [`open`](Self::open) — the
    /// out-of-core path for datasets larger than RAM.
    ///
    /// (sq-3ui0, gh-45) NAMED GRAPHS are persisted too: each named graph is
    /// saved (recursively, identical format) under `dir/named/<i>/`, and a manifest
    /// `dir/named.bin` records every graph's name term in index order. `open` replays the
    /// manifest so a save→open round-trip is LOSSLESS for the whole dataset (every named
    /// graph's triples + its IRI). A default-graph-only graph writes NO `named/` subtree
    /// and NO `named.bin`, so its on-disk layout is byte-identical to before this change.
    ///
    /// The directory is locked ([`dir_lock`]) while it is written: `WouldBlock` when another
    /// holder has it. Saving into the directory this graph is open from (or a directory of one
    /// of its named graphs) is refused with `InvalidInput`, whatever the path's spelling: the
    /// graph still maps and logs into the files a save would truncate. Its directory already
    /// holds its state (base plus log): to replace that state with another image use
    /// [`restore_in_place`](Self::restore_in_place), to fold the log into the base
    /// [`compact`](Self::compact); [`is_backed_by`](Self::is_backed_by) tells the case apart. The
    /// directory of a named graph inside another graph (`<root>/named/<i>`) is refused too.
    #[cfg(feature = "mmap")]
    pub fn save(&self, dir: &std::path::Path) -> std::io::Result<()> {
        let owned = self.lock_to_write(dir)?;
        self.tree.checkpoint()?;
        self.save_unlocked(&owned.dir, Role::Root)
    }

    /// [`save`](Self::save) as a store of `role`, the directory's lock already held (by this
    /// graph or its root). The store marker is written first.
    #[cfg(feature = "mmap")]
    fn save_unlocked(&self, dir: &std::path::Path, role: Role) -> std::io::Result<()> {
        self.save_image(dir, role, ImageLayout::Full)
    }

    #[cfg(feature = "mmap")]
    fn save_image(
        &self,
        dir: &std::path::Path,
        role: Role,
        layout: ImageLayout,
    ) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        if matches!(layout, ImageLayout::Compact | ImageLayout::Migrate)
            && role == Role::Child
            && child_base::try_save(self, dir)?
        {
            return self.save_named(dir, layout);
        }
        write_store_marker(dir, role)?;
        let full_base = self.wal.log().filter(|wal| role == Role::Root || wal.full_child);
        match (layout, full_base) {
            (ImageLayout::Compressed, _) => self.store.save_compressed(dir)?,
            (ImageLayout::Migrate, Some(wal)) => self.store.copy_base_permutations(&wal.dir, dir)?,
            _ => self.store.save(dir)?, // folds any delta-overlay into the persisted permutations
        }
        self.dict.save_mmap(dir)?; // includes appended (delta-overlay) terms
        // (sq-7ph8) STREAM the numeric/temporal caches block-by-block straight from
        // the in-RAM cache instead of materialising a whole-dictionary dense intermediate
        // (`dense_numerics`/`dense_temporals`) first — bounding the finalize RSS peak for a
        // SPARSE/FORKED cache (the common non-numeric/non-temporal case).
        let n = self.dict.len();
        stream_write_numerics(&dir.join(NUMERIC_CACHE_FILE), n, &self.numerics)?;
        stream_write_temporals(&dir.join(TEMPORAL_CACHE_FILE), n, &self.temporals)?;
        self.save_named(dir, layout)
    }

    /// Like [`save`](Self::save) but persists the permutation indexes BLOCK-COMPRESSED
    /// (~3-5x smaller on disk; the dictionary/numerics files are unchanged). `open`
    /// auto-detects the format per file, serving compressed perms by lazy block-wise
    /// decode off the mapped file; call [`decompress_indexes`](Self::decompress_indexes)
    /// after open to trade RAM for exactly-raw query speed instead.
    #[cfg(feature = "mmap")]
    pub fn save_compressed(&self, dir: &std::path::Path) -> std::io::Result<()> {
        let owned = self.lock_to_write(dir)?;
        self.tree.checkpoint()?;
        self.save_compressed_unlocked(&owned.dir, Role::Root)
    }

    #[cfg(feature = "mmap")]
    fn save_compressed_unlocked(&self, dir: &std::path::Path, role: Role) -> std::io::Result<()> {
        self.save_image(dir, role, ImageLayout::Compressed)
    }

    /// The lock to hold while writing into `dir`, taken now. Refused when it is the lock this
    /// graph holds (by identity, not spelling): a save into the directory this graph, or the
    /// root it belongs to, is open from would truncate files it still maps and logs into.
    #[cfg(feature = "mmap")]
    fn lock_to_write(&self, dir: &std::path::Path) -> std::io::Result<Owned> {
        claim_store(dir, Claim::Write, |dir, location| {
            if self.is_backed_by(dir)
                || self
                    .lock
                    .as_ref()
                    .is_some_and(|held| held.is_at(location) || held.guards(dir))
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "{} is the directory this graph is open from (or a fork of it shares): a \
                         save would rewrite files it still maps; its directory already holds its \
                         state (`restore_in_place` replaces it, `compact` folds the log into the \
                         base), or save elsewhere",
                        dir.display()
                    ),
                ));
            }
            Ok(())
        })
    }

    /// Whether `dir` is the directory this graph is open from, by file identity (device and
    /// inode, or volume and file index), not by the spelling of the path: so a symbolic link,
    /// a `..` detour or a different drive-letter spelling of it count. `false` for an in-memory
    /// graph and for a directory that does not exist. A [`save`](Self::save) into it is
    /// refused; [`compact`](Self::compact) writes the graph's state there instead.
    #[cfg(feature = "mmap")]
    pub fn is_backed_by(&self, dir: &std::path::Path) -> bool {
        self.persist_dir()
            .is_some_and(|own| dir_lock::same_file(&own, dir))
    }

    /// (sq-3ui0, gh-45) Persists every named graph under `dir/named/<i>/` and
    /// writes the manifest `dir/named.bin` (slot ids and graph-name terms). Each
    /// sub-graph goes through the SAME [`save`](Self::save) / [`save_compressed`] machinery
    /// (so it round-trips losslessly, recursively, and carries its own per-graph WAL on
    /// `open`). No `named/` subtree and no `named.bin` are written when there are no named
    /// graphs, so the default-graph-only directory layout is unchanged (byte-identical).
    ///
    /// STALE-STATE HYGIENE: when there ARE named graphs we first remove any pre-existing
    /// `named/` subtree so a re-save into the same directory cannot leave orphaned old
    /// sub-graphs behind; when there are none we remove both the subtree and the manifest
    /// so a graph that lost all its named graphs persists as a clean default-only directory.
    #[cfg(feature = "mmap")]
    fn save_named(
        &self,
        dir: &std::path::Path,
        layout: ImageLayout,
    ) -> std::io::Result<()> {
        remove_replaced_wal(dir)?;
        let named_dir = dir.join(NAMED_SUBDIR);
        let manifest = dir.join(NAMED_MANIFEST);
        if self.named.is_empty() {
            // Default-graph-only: ensure no stale named state lingers, then write nothing.
            std::fs::remove_dir_all(&named_dir).ok();
            std::fs::remove_file(&manifest).ok();
            // Sync default-only output without publishing a named manifest.
            return fsync_files_in(dir);
        }
        // Rewrite the subtree from scratch so removed/renamed graphs cannot survive a re-save.
        std::fs::remove_dir_all(&named_dir).ok();
        std::fs::create_dir_all(&named_dir)?;
        for (i, (_, sub)) in self.named.iter().enumerate() {
            let sub_dir = named_dir.join(i.to_string());
            sub.save_image(&sub_dir, Role::Child, layout)?;
        }
        // Publish the manifest after syncing the complete fresh image. Fresh slot ids use
        // the saved graph order, with the next id following the last slot.
        let entries: Vec<(u32, Term)> = self
            .named
            .iter()
            .enumerate()
            .map(|(i, (n, _))| (i as u32, n.clone()))
            .collect();
        let next_slot = u32::try_from(self.named.len()).map_err(|_| {
            std::io::Error::other("more named graphs than a slot id can hold".to_string())
        })?;
        publish_named_manifest(dir, &[&named_dir], &entries, next_slot)
    }

    /// Opens manifest-declared named slots with their per-graph WALs and returns the next
    /// allocation id. A missing manifest denotes a default-only store. Malformed or
    /// unsupported manifests are refused.
    #[cfg(feature = "mmap")]
    fn open_named(
        dir: &std::path::Path,
        lock: &Option<std::sync::Arc<dir_lock::DirLock>>,
        writable: bool,
    ) -> std::io::Result<(Vec<(Term, Graph)>, u32)> {
        let named_dir = dir.join(NAMED_SUBDIR);
        check_named_container(&named_dir)?;
        let manifest = read_named_manifest_inner(&dir.join(NAMED_MANIFEST), writable)?
            .unwrap_or(NamedManifest { entries: Vec::new(), next_slot: 0 });
        // open_dir validated the declared tree before recovery. Each child's
        // open recovers its swap and checks the restored directory.
        let mut out = Vec::new();
        out.try_reserve(manifest.entries.len())
            .map_err(std::io::Error::other)?;
        for (slot, name) in manifest.entries {
            let sub_dir = named_dir.join(slot.to_string());
            let sub = Graph::open_dir_unswept(&sub_dir, lock.clone(), writable, Role::Child)?;
            out.push((name, sub));
        }
        Ok((out, manifest.next_slot))
    }

    /// Decodes any block-compressed permutation indexes into raw RAM (the load-time
    /// decompression mode for a compressed dir: one up-front decode, then scans are
    /// zero-cost slice borrows, identical to a raw store). No-op on raw/mapped indexes.
    pub fn decompress_indexes(&mut self) {
        self.store.decompress_to_ram();
    }

    /// Opens a graph saved by [`save`](Self::save), owning small dictionary, cache and
    /// permutation files in memory and mapping larger files (paged in on demand).
    /// Owned backing contributes to [`heap_bytes`](Self::heap_bytes).
    /// Missing, wrong-sized and legacy caches are recomputed in memory. The numeric
    /// header also invalidates caches written before decimal round-trip checks.
    /// Saving to a new directory persists current cache files without changing RDF.
    ///
    /// The directory is locked first ([`dir_lock`], with its inside lock and any available
    /// outside lock), before anything in it is recovered, read or
    /// replayed, and stays locked while the graph lives: `WouldBlock` when another holder (another
    /// process, or another open in this one) has it. Every open is a writable one (it replays
    /// and truncates the logs), so there is no unlocked open. Its named graphs hold the same
    /// lock. `dir` is resolved once (symbolic links and `.`/`..` resolved; a dangling symbolic
    /// link is an error) and that one path is used for the lock, the log, crash recovery and
    /// later swaps. The directory of a named graph inside another graph (`<root>/named/<i>`) is
    /// refused (`InvalidInput`): open its root.
    /// Writable open checks that existing logs can be written and that missing logs can be
    /// created. Missing logs in compact children remain absent until their first append.
    #[cfg(feature = "mmap")]
    pub fn open(dir: &std::path::Path) -> std::io::Result<Graph> {
        let owned = claim_store(dir, Claim::Open, |_, _| Ok(()))?;
        Self::open_dir(&owned.dir, Some(owned.lock), true, Role::Root)
    }

    /// [`open`](Self::open) the store in `dir`, first saving `seed` there when `dir` holds none
    /// (no dictionary file): the check, the save and the open under one hold of the lock, so
    /// two processes starting at once cannot both create it. A swap a crash interrupted is
    /// recovered before the check, so a store mid-swap is opened, never re-seeded.
    #[cfg(feature = "mmap")]
    pub fn open_or_create(dir: &std::path::Path, seed: &Graph) -> std::io::Result<Graph> {
        let owned = claim_store(dir, Claim::OpenOrCreate, |_, _| Ok(()))?;
        let dir = owned.dir;
        let lock = owned.lock;
        // Checked before recovery touches anything; `open_dir` checks again after it.
        check_store_internals(&dir)?;
        recover_compaction(&dir)?;
        recover_named_drop(&dir)?;
        if !(dir.join("dict-meta.bin").exists() || dir.join("dict.bin").exists()) {
            refuse_foreign_descendants(&dir)?;
            seed.save_unlocked(&dir, Role::Root)?;
        }
        Self::open_dir(&dir, Some(lock), true, Role::Root)
    }

    /// Opens a store read-only under shared directory locks.
    ///
    /// Readers share the available outside lock and the required inside lock, each created
    /// when missing and creatable. They exclude writable holders (`WouldBlock`). Pending WAL
    /// and transaction records are replayed in memory, including named graphs; log files and
    /// store contents are unchanged. Interrupted directory swaps or named-graph drops require
    /// recovery through a writable open first.
    ///
    /// The graph refuses every write and is not [directory-backed](Self::is_directory_backed).
    /// It can be saved to another directory.
    ///
    /// # Errors
    /// Returns an error for unavailable locks, unreadable store files or logs, or pending
    /// directory recovery.
    #[cfg(feature = "mmap")]
    pub fn open_read_only(dir: &std::path::Path) -> std::io::Result<Graph> {
        let owned = claim_store(dir, Claim::ReadOnly, |_, _| Ok(()))?;
        let resolved = owned.dir;
        let lock = owned.lock;
        // Under the shared lock no writer runs, so what is checked now stays true.
        if let Some(why) = needs_writable_open(&resolved)? {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "{} cannot be opened read-only: {why}. Open it writable once to recover \
                     the directory, then open it read-only; if recovery is unavailable, the \
                     writable open reports the required access",
                    dir.display()
                ),
            ));
        }
        let mut graph = Self::open_dir(&resolved, Some(lock), false, Role::Root)?;
        graph.replay_logs_in_memory(&resolved)?;
        Ok(graph)
    }

    /// Opens the store of `role` in the resolved `dir`, under `lock`, held by the caller (from
    /// [`claim_store`], or the root's for a named graph). Writable: crash residue is recovered,
    /// the logs replayed and attached for appends, and a legacy store without a marker gets
    /// one. Read-only: the base is opened without writing into `dir`, and the graph and its
    /// named graphs refuse writes. The caller replays logs in memory afterward. Either
    /// way the store's internals are checked first: no symbolic link among them, and no other
    /// hard link to a file written in place (its logs; on Unix).
    #[cfg(feature = "mmap")]
    fn open_dir(
        dir: &std::path::Path,
        lock: Option<std::sync::Arc<dir_lock::DirLock>>,
        writable: bool,
        role: Role,
    ) -> std::io::Result<Graph> {
        validate_declared_named_layout(dir)?;
        let graph = Self::open_dir_unswept(dir, lock, writable, role)?;
        if writable {
            graph.sweep_undeclared_named(dir)?;
        }
        Ok(graph)
    }

    /// Cleans residue only after every declared descendant has opened successfully.
    #[cfg(feature = "mmap")]
    fn sweep_undeclared_named(&self, dir: &std::path::Path) -> std::io::Result<()> {
        debug_assert!(self.lock.is_some());
        let named_dir = dir.join(NAMED_SUBDIR);
        let entries = read_named_manifest(dir)?
            .map(|m| m.entries)
            .unwrap_or_default();
        sweep_named_slots(&named_dir, &entries)?;
        for ((_, child), (slot, _)) in self.named.iter().zip(entries) {
            child.sweep_undeclared_named(&named_dir.join(slot.to_string()))?;
        }
        Ok(())
    }

    /// Opens and replays the complete declared tree before the caller starts its sweep.
    #[cfg(feature = "mmap")]
    fn open_dir_unswept(
        dir: &std::path::Path,
        lock: Option<std::sync::Arc<dir_lock::DirLock>>,
        writable: bool,
        role: Role,
    ) -> std::io::Result<Graph> {
        // The internals are checked before recovery touches anything (no link is followed),
        // and again on what recovery put back.
        check_store_internals(dir)?;
        if writable {
            // (review 1593) Finish or roll back any compaction directory swap that a
            // crash interrupted, so `dir` is always present (never lost in the rename window).
            let recovered = recover_compaction(dir)? != Recovered::Nothing;
            if recovered && role == Role::Child {
                check_named_slot(dir)?;
            }
            // (sq-glw2) Finish or roll back any named-graph DROP sub-tree swap a crash
            // interrupted, so `named/` is always consistent with the manifest before `open_named`.
            let recovered = recover_named_drop(dir)? || recovered;
            if recovered {
                check_store_internals(dir)?;
            }
        }
        let marker = read_marker(dir)?;
        if writable && marker.is_none() && holds_store_files(dir) {
            write_store_marker(dir, role)?;
        }
        let base = if role == Role::Child {
            marker.map_or(ChildBase::Full, |m| m.base)
        } else {
            ChildBase::Full
        };
        let (dict, store, numerics, temporals) = match base {
            ChildBase::Wal => (
                Dict::new(),
                TripleStore::from_triples(Vec::new()),
                NumData::Owned(Vec::new()),
                TempData::Owned(Vec::new()),
            ),
            ChildBase::Packed => {
                let (dict, store) = child_base::open(dir)?;
                let numerics = NumData::Owned(numerics_of(&dict));
                let temporals = TempData::Owned(temporals_of(&dict));
                (dict, store, numerics, temporals)
            }
            ChildBase::Full => Self::open_base(dir, &lock)?,
        };
        // Each named graph has its own base and WAL. A legacy default-only graph has no manifest.
        let (named, next_slot) = Self::open_named(dir, &lock, writable)?;
        let mut g = Graph {
            dict,
            store,
            numerics,
            temporals,
            exact_temporals: std::sync::OnceLock::new(),
            decimal_needs_exact_comparison: std::sync::atomic::AtomicU64::new(0),
            float_literal: std::sync::atomic::AtomicU8::new(0),
            named_index: named_index::NamedIndex::from_named(&named),
            named,
            graph_prefix_index: std::sync::Mutex::new(None),
            wal: WriteState::Ephemeral,
            txn: None,
            tree: TreeState::detached(),
            generation: 0,
            next_slot,
            lock,
            detached: None,
        };
        if !writable {
            g.detached = Some(Detached {
                why: "it was opened read-only".to_owned(),
                frozen: false,
            });
            return Ok(g);
        }
        // Compact children validate log creation once per directory and leave missing
        // logs absent until their first append.
        let checked_creation = std::cell::Cell::new(false);
        let replay = match base {
            ChildBase::Full => LogReplay::Writable,
            ChildBase::Wal | ChildBase::Packed => LogReplay::WritableLazy(&checked_creation),
        };
        for (insert, t) in Wal::read(dir, replay)? {
            if insert {
                g.apply_delta_mem(&[t], &[]);
            } else {
                g.apply_delta_mem(&[], &[t]);
            }
        }
        let (txn_ops, retained) = TxnJournal::read(dir, replay)?;
        let full_child = role == Role::Child && base == ChildBase::Full;
        g.wal = WriteState::Durable(Wal::new(dir, full_child));
        g.txn = Some(TxnJournal::new(dir, base != ChildBase::Full));
        g.share_tree();
        // WALs may contain prefixes of materialization. Redo the retained journal in order.
        if retained {
            g.tree.retain_journal(g.txn.as_ref().expect("attached journal"));
            g.tree.materializing.store(true, std::sync::atomic::Ordering::Release);
            for op in txn_ops {
                if let Err(e) = g.redo_txn_op(op) {
                    g.poison_txn();
                    return Err(std::io::Error::other(e));
                }
            }
            g.clear_txn().map_err(std::io::Error::other)?;
        }
        Ok(g)
    }

    #[cfg(feature = "mmap")]
    fn open_base(
        dir: &std::path::Path,
        lock: &Option<std::sync::Arc<dir_lock::DirLock>>,
    ) -> std::io::Result<(Dict, TripleStore, NumData, TempData)> {
        let store = TripleStore::open(dir, lock.clone())?;
        // (review 1325, sub-finding 2) Prefer the mmap dictionary format
        // (`dict-meta.bin`, written by `save_mmap`); fall back to the LEGACY single-file
        // `dict.bin` (written by the older `Dict::save`) so graph directories saved before
        // the mmap dictionary format still open. The legacy dict loads fully into RAM (no
        // mmap), which is the only difference — every term still round-trips.
        let dict = if dir.join("dict-meta.bin").exists() {
            Dict::open_mmap(dir, lock.clone())?
        } else {
            let legacy = dir.join("dict.bin");
            if legacy.exists() {
                Dict::open(&legacy)?
            } else {
                // Neither format present — surface the original mmap error (NotFound on
                // dict-meta.bin), matching the previous behaviour for a corrupt directory.
                Dict::open_mmap(dir, lock.clone())?
            }
        };
        let np = dir.join(NUMERIC_CACHE_FILE);
        // Map the cache only when it carries the CURRENT semantics marker and covers the
        // dictionary. Anything else — absent, stale-sized, or an unversioned cache written
        // before the marker existed (which valued an `xsd:float` lexical at the nearest f64,
        // not its f32 value) — is recomputed from the dictionary.
        let numerics = match std::fs::File::open(&np) {
            Ok(f) if f.metadata()?.len() as usize
                == NUMERICS_MAGIC.len() + dict.len() * std::mem::size_of::<f64>() =>
            {
                let m = backing::Backing::open_file(f, (NUMERICS_MAGIC.len() + dict.len() * std::mem::size_of::<f64>()) as u64)?;
                if m[..NUMERICS_MAGIC.len()] == NUMERICS_MAGIC {
                    match m {
                        backing::Backing::Owned(bytes) => NumData::Owned(bytes[NUMERICS_MAGIC.len()..]
                            .chunks_exact(8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).collect()),
                        backing::Backing::Mapped(m) => NumData::Mapped(m, rustc_hash::FxHashMap::default()),
                    }
                } else {
                    NumData::Owned(numerics_of(&dict))
                }
            }
            _ => NumData::Owned(numerics_of(&dict)),
        };
        let tp = dir.join(TEMPORAL_CACHE_FILE);
        let temporals = match std::fs::File::open(&tp) {
            Ok(f) if f.metadata()?.len() as usize == dict.len() * 9 => {
                let m = backing::Backing::open_file(f, (dict.len() * 9) as u64)?;
                match m {
                    backing::Backing::Owned(bytes) => {
                        let n = bytes.len() / 9;
                        TempData::Owned(bytes[..n * 8].chunks_exact(8).zip(&bytes[n * 8..])
                            .map(|(b, &flag)| TempCell { instant: f64::from_le_bytes(b.try_into().unwrap()), flag }).collect())
                    }
                    backing::Backing::Mapped(m) => TempData::Mapped(m, rustc_hash::FxHashMap::default()),
                }
            }
            // Absent or stale (a graph saved before this cache existed): recompute —
            // backward compatible, like the numerics cache.
            _ => TempData::Owned(temporals_of(&dict)),
        };
        Ok((dict, store, numerics, temporals))
    }

    /// Replays ordered journal operations through the deferred durable helpers. The
    /// caller checkpoints all WALs and the named layout before discarding the journal.
    ///
    /// Replays [`TxnOp::Create`] and [`TxnOp::Drop`] through the idempotent durable helpers.
    #[cfg(feature = "mmap")]
    fn redo_txn_op(&mut self, op: TxnOp) -> Result<(), String> {
        let (insert, slot, t) = match op {
            TxnOp::Insert { slot, triple } => (true, slot, triple),
            TxnOp::Delete { slot, triple } => (false, slot, triple),
            TxnOp::Create(name) => {
                self.ensure_named(&name)?;
                return Ok(());
            }
            TxnOp::Drop(name) => {
                self.drop_named_durable(&name)?;
                return Ok(());
            }
        };
        match slot {
            None => {
                if insert {
                    self.apply_delta(&[t], &[])?;
                } else {
                    self.apply_delta(&[], &[t])?;
                }
            }
            Some(name) => {
                // An insert into an absent named graph must materialise the graph (find-or-create);
                // a delete from an absent one is a no-op (nothing to retract).
                let idx = if insert {
                    Some(self.ensure_named(&name)?)
                } else {
                    self.named_graph_index(&name)
                };
                if let Some(i) = idx {
                    if insert {
                        self.named[i].1.apply_delta(&[t], &[])?;
                    } else {
                        self.named[i].1.apply_delta(&[], &[t])?;
                    }
                }
            }
        }
        Ok(())
    }

    /// EXTERNAL-MEMORY build: streams an RDF document and writes the on-disk permutation
    /// indexes + dictionary directly, sorting the triples through disk-backed runs so the
    /// dataset's indexes can be CONSTRUCTED without ever holding them all in RAM. Only one
    /// `chunk`-sized buffer of triples (plus the growing dictionary) is resident at a time;
    /// the rest lives in sorted run files that are k-way merged. The result is identical to
    /// `save()` of an in-memory `load`, but bounded-memory — the billion-scale ingest path.
    /// Open it with [`open`](Self::open).
    ///
    /// `chunk` is the number of triples per in-memory run (e.g. 8_000_000 ≈ 96 MB of ids).
    ///
    /// `dir` is locked ([`dir_lock`]) while it is built, as for [`save`](Self::save).
    #[cfg(feature = "mmap")]
    pub fn build_external<R: std::io::Read + Send>(
        reader: R,
        format: &str,
        dir: &std::path::Path,
        chunk: usize,
    ) -> Result<(), String> {
        let owned = lock_to_build(dir)?;
        let dir = owned.dir.as_path();
        Self::build_external_in(reader, format, dir, chunk)
    }

    #[cfg(feature = "mmap")]
    fn build_external_in<R: std::io::Read + Send>(
        reader: R,
        format: &str,
        dir: &std::path::Path,
        chunk: usize,
    ) -> Result<(), String> {
        // The SPILLED dictionary (`dict-spill` feature, env-gated via SPARQ_DICT_SPILL):
        // bounded-RSS builds for dictionaries larger than RAM. Output is byte-identical
        // to the (default) sharded path; N-Triples only, like the sharded path.
        #[cfg(feature = "dict-spill")]
        if matches!(format, "ntriples" | "n-triples") {
            if let Some(cfg) = dictspill::SpillConfig::from_env() {
                return Self::build_external_spill_in(reader, format, dir, chunk, &cfg);
            }
        }
        // The SHARDED-dict N-Triples ingest (parallel dict consolidation) is the DEFAULT
        // when it can run (parallel build, >1 rayon thread); `SPARQ_SHARDED_DICT=0` (or
        // `off`) opts out to the serial-merge path, `=1` keeps forcing it on (its id
        // assignment needs ≥2 threads' shard count to be meaningfully parallel, but it is
        // correct on any). The on-disk FORMAT is identical either way (same writers, same
        // record layouts — only term-id ASSIGNMENT differs), so no format-version bump:
        // stores built by either path open interchangeably.
        #[cfg(feature = "parallel")]
        let sharded = match std::env::var("SPARQ_SHARDED_DICT").as_deref() {
            Ok("0") | Ok("off") => false,
            Ok(_) => true,
            Err(_) => rayon::current_num_threads() > 1,
        };
        #[cfg(not(feature = "parallel"))]
        let sharded = false;
        Self::build_external_opts_in(reader, format, dir, chunk, sharded)
    }

    /// [`build_external`](Self::build_external) with the sharded-dict choice EXPLICIT
    /// (no env lookup) — for tests and embedders that need a specific path.
    #[cfg(feature = "mmap")]
    pub fn build_external_opts<R: std::io::Read + Send>(
        reader: R,
        format: &str,
        dir: &std::path::Path,
        chunk: usize,
        sharded: bool,
    ) -> Result<(), String> {
        let owned = lock_to_build(dir)?;
        let dir = owned.dir.as_path();
        Self::build_external_opts_in(reader, format, dir, chunk, sharded)
    }

    #[cfg(feature = "mmap")]
    fn build_external_opts_in<R: std::io::Read + Send>(
        reader: R,
        format: &str,
        dir: &std::path::Path,
        chunk: usize,
        sharded: bool,
    ) -> Result<(), String> {
        use store::{Perm, BUILT};
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        // The build's side files go in a private scratch directory made afresh (never through
        // anything already in `dir`), removed on every exit.
        let scratch = ScratchDir::create(dir, "build").map_err(|e| e.to_string())?;
        let tmp = scratch.path().to_path_buf();

        let mut dict = Dict::new();
        let mut buf: Vec<[Id; 3]> = Vec::with_capacity(chunk);
        let mut runs: Vec<std::path::PathBuf> = Vec::new();
        #[cfg(all(feature = "mmap", feature = "parallel"))]
        let _t_build = std::time::Instant::now();
        #[cfg(all(feature = "mmap", feature = "parallel"))]
        build_timing::reset();

        // Stream-parse + intern, spilling SPO-sorted runs to disk whenever the buffer fills.
        macro_rules! push_triple {
            ($s:expr, $p:expr, $o:expr) => {{
                let s = dict.intern(&subject_term($s));
                let p = dict.intern(&Term::NamedNode($p.clone()));
                let o = dict.intern($o);
                buf.push([s, p, o]);
                if buf.len() >= chunk {
                    extsort::spill_run(&mut buf, &mut runs, &tmp).map_err(|e| e.to_string())?;
                }
            }};
        }

        // PARALLEL sharded-dict ingest for N-Triples (the default — see `build_external`):
        // interns through N hash-shards (no serial `merge_remap`), spilling temporary
        // sharded ids that an order-preserving remap turns into final dense ids after the
        // SPO sort. When opted out (or for other formats / non-parallel builds), the
        // serial-merge path runs.
        #[cfg(all(feature = "mmap", feature = "parallel"))]
        let sharded = matches!(format, "ntriples" | "n-triples") && sharded;
        #[cfg(not(all(feature = "mmap", feature = "parallel")))]
        let sharded = {
            let _ = sharded;
            false
        };
        #[cfg(all(feature = "mmap", feature = "parallel"))]
        let mut sharded_remap: Option<(Vec<u64>, u32)> = None;
        // [sq-3l43] Serial dict-consolidation seconds (`into_merged`) on the sharded
        // default path, folded into the phase report so the FULL dict-consolidation bucket
        // (the one this rung-5 spike re-measures) appears on one honestly-labelled line.
        #[cfg(all(feature = "mmap", feature = "parallel"))]
        let mut cons_secs: Option<f64> = None;

        if sharded {
            #[cfg(all(feature = "mmap", feature = "parallel"))]
            {
                let mut sd = dict::ShardedDict::new(default_shards());
                build_external_ntriples_sharded(reader, &mut sd, &mut buf, &mut runs, &tmp, chunk)?;
                let t_cons = std::time::Instant::now();
                let (merged, base, stride) = sd.into_merged();
                let elapsed = t_cons.elapsed().as_secs_f64();
                if build_timing::enabled() {
                    eprintln!("[build-timing] dict consolidate (into_merged): {elapsed:.2}s");
                    cons_secs = Some(elapsed);
                }
                dict = merged;
                sharded_remap = Some((base, stride));
            }
        } else {
            match format {
                "nquads" | "n-quads" => {
                    for q in NQuadsParser::new().for_reader(reader) {
                        let q = q.map_err(|e| e.to_string())?;
                        push_triple!(&q.subject, &q.predicate, &q.object);
                    }
                }
                "trig" | "application/trig" => {
                    for q in TriGParser::new().for_reader(reader) {
                        let q = q.map_err(|e| e.to_string())?;
                        push_triple!(&q.subject, &q.predicate, &q.object);
                    }
                }
                "turtle" | "ttl" => {
                    for t in TurtleParser::new().for_reader(reader) {
                        let t = t.map_err(|e| e.to_string())?;
                        push_triple!(&t.subject, &t.predicate, &t.object);
                    }
                }
                _ => {
                    // N-Triples is the billion-scale bulk format: parse it with the custom
                    // byte parser over PARALLEL buffers (per-buffer partial dicts merged into
                    // the running dict), the user-requested "parallelise parsing of the file".
                    // Still bounded-memory: one ~64 MiB buffer + its partials at a time.
                    #[cfg(feature = "parallel")]
                    build_external_ntriples_parallel(reader, &mut dict, &mut buf, &mut runs, &tmp, chunk)?;
                    #[cfg(not(feature = "parallel"))]
                    for t in NTriplesParser::new().for_reader(reader) {
                        let t = t.map_err(|e| e.to_string())?;
                        push_triple!(&t.subject, &t.predicate, &t.object);
                    }
                }
            }
        }
        extsort::spill_run(&mut buf, &mut runs, &tmp).map_err(|e| e.to_string())?;
        buf.shrink_to_fit();
        #[cfg(all(feature = "mmap", feature = "parallel"))]
        if build_timing::enabled() {
            // [sq-3l43] The sharded default path's merge/remap buckets are PIPELINED
            // (parallel intern + overlapped remap), NOT the additive-serial `merge_remap`/
            // `triple-remap` of the non-sharded parallel build — label them accordingly so the
            // dict-consolidation bucket re-measurement reads correctly.
            let (kind, cons) = if sharded {
                (build_timing::PathKind::Pipelined, cons_secs)
            } else {
                (build_timing::PathKind::Serial, None)
            };
            build_timing::report("parse+intern+spill done", kind, cons, _t_build.elapsed().as_secs_f64());
        }

        // Merge the SPO runs into the SPO permutation file (deduplicating).
        let spo_path = dir.join(format!("perm{}.bin", Perm::Spo as usize));
        extsort::kway_merge(&runs, &spo_path).map_err(|e| e.to_string())?;
        #[cfg(all(feature = "mmap", feature = "parallel"))]
        if build_timing::enabled() {
            eprintln!("[build-timing] kway_merge SPO done | {:.2}s wall to here", _t_build.elapsed().as_secs_f64());
        }
        for r in &runs {
            std::fs::remove_file(r).ok();
        }
        // Sharded build: the SPO perm holds TEMPORARY sharded ids — remap them to final dense
        // ids in place (order-preserving, so it stays sorted+deduped) BEFORE the sibling sorts
        // read it, so the permutations and the merged dictionary agree on ids.
        #[cfg(all(feature = "mmap", feature = "parallel"))]
        if let Some((base, stride)) = &sharded_remap {
            remap_perm_file(&spo_path, base, *stride)?;
        }

        // Build the other BUILT permutations by external-sorting the SPO file into each
        // order (re-reading it memory-mapped, so this stays bounded-memory too).
        let (map, n) = extsort::map_perm(&spo_path).map_err(|e| e.to_string())?;
        // SAFETY: perm0 is a whole number of [u32;3] rows written above; map outlives the loop.
        let spo: &[[Id; 3]] =
            unsafe { std::slice::from_raw_parts(map.as_ptr().cast::<[Id; 3]>(), n) };
        let siblings: Vec<Perm> = BUILT.iter().copied().filter(|&p| p != Perm::Spo).collect();
        // sq-vkz7: opt-in compressed build — the sibling sorts write `SPQCPRM1`
        // straight from their merge tail, and SPO is re-encoded below. SPO itself must stay
        // RAW until the siblings finish, because they re-sort by mmapping it as `[[Id;3]]`.
        let compressed = build_compressed_perms();
        let sib_sort = |perm: Perm, sub: &std::path::Path, per: usize| -> Result<(), String> {
            if sub != tmp {
                std::fs::create_dir(sub).map_err(|e| e.to_string())?;
            }
            let out = dir.join(format!("perm{}.bin", perm as usize));
            if compressed {
                extsort::external_sort_compressed(spo.iter().copied(), perm.order(), &out, sub, per)
                    .map_err(|e| e.to_string())
            } else {
                extsort::external_sort(spo.iter().copied(), perm.order(), &out, sub, per).map_err(|e| e.to_string())
            }
        };
        // The sibling sorts are independent — run them CONCURRENTLY (each in its own tmp
        // subdir, so run files don't collide), sharing the chunk budget so total resident
        // memory stays ~`chunk`. The shared SPO mmap is read-only (paged, no extra RAM).
        // Persisting the DICTIONARY (save_mmap: the term blob + sorted-hash index) and the
        // numeric cache only needs `dict` — it is INDEPENDENT of the permutation sorts. Run
        // it CONCURRENTLY with the sibling sorts (on its own thread) so the multi-hundred-MB
        // dict write is hidden under the sort time instead of being a serial tail. Output is
        // byte-identical (same files); only the wall-clock ordering overlaps.
        std::thread::scope(|scope| -> Result<(), String> {
            let dict_ref = &dict;
            let finalize = scope.spawn(move || -> Result<(), String> {
                dict_ref.save_mmap(dir).map_err(|e| e.to_string())?;
                write_numerics(&dir.join(NUMERIC_CACHE_FILE), &numerics_of(dict_ref)).map_err(|e| e.to_string())?;
                let (tf, ti) = {
                    let cells = temporals_of(dict_ref);
                    (cells.iter().map(|c| c.flag).collect::<Vec<u8>>(), cells.iter().map(|c| c.instant).collect::<Vec<f64>>())
                };
                write_temporals(&dir.join(TEMPORAL_CACHE_FILE), &tf, &ti).map_err(|e| e.to_string())?;
                Ok(())
            });
            #[cfg(feature = "parallel")]
            {
                use rayon::prelude::*;
                let per = (chunk / siblings.len().max(1)).max(1 << 16);
                siblings
                    .par_iter()
                    .try_for_each(|&perm| sib_sort(perm, &tmp.join(format!("p{}", perm as usize)), per))?;
            }
            #[cfg(not(feature = "parallel"))]
            for &perm in &siblings {
                sib_sort(perm, &tmp, chunk)?;
            }
            finalize.join().map_err(|_| "dict-finalize thread panicked".to_string())??;
            Ok(())
        })?;
        // memmap2's non-unix stub has no Drop impl; on unix this unmaps the input.
        #[allow(clippy::drop_non_drop)]
        drop(map);
        #[cfg(all(feature = "mmap", feature = "parallel"))]
        if build_timing::enabled() {
            eprintln!("[build-timing] sibling sorts ∥ dict-save done | {:.2}s wall to here", _t_build.elapsed().as_secs_f64());
        }

        // sq-vkz7: the siblings are already `SPQCPRM1`; compress SPO LAST, now
        // that no sibling sort needs it raw. One streaming pass over the raw SPO perm (the
        // 1/6 we had to keep raw) — never the `open` + `decode_all` of ALL SIX perms the
        // separate `recompress` would do.
        if compressed {
            compress_perm_file_in_place(&spo_path)?;
        }

        finish_external_build(dir, scratch).map_err(|e| e.to_string())
    }

    /// (sq-5atq) EXTERNAL-MEMORY build for a DATASET WITH NAMED GRAPHS — the
    /// out-of-core twin of an in-RAM dataset `load_dataset` + [`save`](Self::save). Streams an
    /// N-Quads (`"nquads"`/`"n-quads"`) or TriG (`"trig"`) document and writes the SAME
    /// on-disk layout `save_named` emits — the default graph in `dir`
    /// itself plus each named graph under `dir/named/<i>/`, committed by the `dir/named.bin`
    /// manifest — so [`open`](Self::open) reads the whole dataset back LOSSLESSLY (mmap).
    ///
    /// BOUNDED MEMORY THROUGHOUT. We do NOT build the dataset in RAM. Instead the quad
    /// stream is read ONCE and PARTITIONED BY GRAPH NAME into per-graph on-disk N-Triples
    /// spill files (only the parser's buffer + small per-graph write buffers are resident);
    /// then each graph's spill is built INDEPENDENTLY through the existing single-graph
    /// external pipeline ([`build_external`](Self::build_external) → external SPO sort,
    /// disk-backed runs, k-way merge), each into its own directory with its own dictionary —
    /// exactly the per-sub-graph `save()` that `save_named` produces. Peak RAM is therefore
    /// bounded by the per-graph external build's `chunk`, not by the dataset size.
    ///
    /// Re-serialising each quad's triple to canonical N-Triples for the spill is LOSSLESS:
    /// the same escaping the parser accepts, blank-node labels preserved verbatim (and
    /// blank-node scope is per-graph in N-Quads/TriG, so a relabel-free round-trip through a
    /// single per-graph file preserves identity exactly as the in-RAM dataset loader does).
    ///
    /// Graph names are kept in FIRST-OCCURRENCE document order — the same order the in-RAM
    /// dataset loaders populate [`named`](Self::named) and that `save_named` then writes — so
    /// the on-disk `named/<i>/` indices + manifest match the in-RAM `save_named` path. The
    /// default-graph-only case writes no `named/` subtree and no manifest (byte-identical to
    /// [`build_external`](Self::build_external)), and an empty default graph still produces a
    /// valid (empty) store in `dir`.
    ///
    /// `chunk` is the per-graph external-build run size (see `build_external`).
    #[cfg(feature = "mmap")]
    pub fn build_external_quads<R: std::io::Read>(
        reader: R,
        format: &str,
        dir: &std::path::Path,
        chunk: usize,
    ) -> Result<(), String> {
        let owned = lock_to_build(dir)?;
        let dir = owned.dir.as_path();
        Self::build_external_quads_in(reader, format, dir, chunk)
    }

    #[cfg(feature = "mmap")]
    fn build_external_quads_in<R: std::io::Read>(
        reader: R,
        format: &str,
        dir: &std::path::Path,
        chunk: usize,
    ) -> Result<(), String> {
        use oxrdf::{GraphName, TripleRef};
        use std::io::Write;

        // VALIDATE CHEAP PRECONDITIONS BEFORE ANY DESTRUCTIVE FILESYSTEM MUTATION.
        // The stale-state hygiene below removes a prior build's named subtree/manifest; if we
        // did that first and only THEN rejected an unsupported `format`, we would have already
        // destroyed an existing dataset at `dir` (data loss) while returning `Err`. So the
        // format check happens up-front, before `create_dir_all`/`remove_dir_all`.
        if !matches!(
            format,
            "nquads" | "n-quads" | "trig" | "application/trig"
        ) {
            return Err(format!(
                "build_external_quads: unsupported quad format {format:?} (expected nquads or trig)"
            ));
        }

        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;

        // Per-graph N-Triples spill directory: a private scratch directory made afresh, removed
        // on EVERY exit path (parse error, IO error, per-graph build error, or success) so a
        // huge spill is never leaked when the build aborts mid-way.
        let spill = ScratchDir::create(dir, "quads-spill").map_err(|e| e.to_string())?;
        let spill_dir = spill.path().to_path_buf();

        // Stale-state hygiene mirroring `save_named`: a re-build into the same directory must
        // not inherit a previous build's named subtree/manifest. This is destructive, so it
        // runs AFTER the format validation above.
        std::fs::remove_dir_all(dir.join(NAMED_SUBDIR)).ok();
        std::fs::remove_file(dir.join(NAMED_MANIFEST)).ok();

        // First-occurrence order of named-graph names, and a BOUNDED pool of open writers.
        // The default graph is `default.nt`; named graph `i` (in first-occurrence order) is
        // `g<i>.nt`.
        //
        // FD BOUNDING: the out-of-core use case is "many named graphs", and holding one
        // `BufWriter<File>` open per graph would exhaust the process file-descriptor limit
        // (`ulimit -n`) on a large dataset. Instead `WriterPool` keeps at most `cap` files
        // open at once: routing to an evicted graph flushes+closes the least-recently-used
        // writer and REOPENS the target in APPEND mode, so every quad is still routed to the
        // right per-graph spill (correctness preserved) with O(cap) FDs regardless of graph
        // count. The default graph shares the same pool under slot `usize::MAX`.
        const DEFAULT_SLOT: usize = usize::MAX;
        let mut names: Vec<Term> = Vec::new();
        let mut index: std::collections::HashMap<Term, usize> = std::collections::HashMap::new();
        // The N-Triples low-level serializer is STATELESS (it just writes one canonical line
        // per triple to the writer it is handed), so a single instance serves every graph.
        let mut ser = oxttl::NTriplesSerializer::new().low_level();

        // A bounded LRU pool of open per-graph spill writers. `slot_path` maps a slot id to
        // its spill file; `open` lazily (re)opens it in append mode, evicting the LRU writer
        // when at capacity. A slot's file is `create`d on first open (truncating any stale
        // file) and `append`ed on every subsequent reopen.
        struct WriterPool {
            spill_dir: std::path::PathBuf,
            cap: usize,
            // (slot, writer) in LRU order: front = least-recently-used, back = most-recent.
            open: std::collections::VecDeque<(usize, std::io::BufWriter<std::fs::File>)>,
            // Slots that have been created at least once (so reopen uses append, not create).
            seen: std::collections::HashSet<usize>,
        }
        impl WriterPool {
            fn new(spill_dir: std::path::PathBuf, cap: usize) -> Self {
                WriterPool {
                    spill_dir,
                    cap: cap.max(1),
                    open: std::collections::VecDeque::new(),
                    seen: std::collections::HashSet::new(),
                }
            }
            fn slot_path(&self, slot: usize) -> std::path::PathBuf {
                if slot == DEFAULT_SLOT {
                    self.spill_dir.join("default.nt")
                } else {
                    self.spill_dir.join(format!("g{slot}.nt"))
                }
            }
            /// Make `slot`'s writer the most-recently-used open writer and return a mutable
            /// reference to it, evicting (flush+close) the LRU writer if at capacity.
            fn writer(
                &mut self,
                slot: usize,
            ) -> Result<&mut std::io::BufWriter<std::fs::File>, String> {
                // Already open: move to the back (most-recently-used).
                if let Some(pos) = self.open.iter().position(|(s, _)| *s == slot) {
                    let entry = self.open.remove(pos).expect("position just found");
                    self.open.push_back(entry);
                    return Ok(&mut self.open.back_mut().expect("just pushed").1);
                }
                // Not open: evict LRU if full.
                if self.open.len() >= self.cap {
                    if let Some((_, mut w)) = self.open.pop_front() {
                        w.flush().map_err(|e| e.to_string())?;
                        // `w` (the File) is dropped here, releasing its FD.
                    }
                }
                let path = self.slot_path(slot);
                let f = if self.seen.insert(slot) {
                    // First time we touch this slot: a new file (never written through).
                    create_scratch(&path).map_err(|e| e.to_string())?
                } else {
                    // Reopen a previously-evicted slot: append so prior lines survive.
                    std::fs::OpenOptions::new()
                        .append(true)
                        .open(&path)
                        .map_err(|e| e.to_string())?
                };
                self.open.push_back((slot, std::io::BufWriter::new(f)));
                Ok(&mut self.open.back_mut().expect("just pushed").1)
            }
            /// Flush+close every open writer (final flush before the per-graph builds).
            fn flush_all(&mut self) -> Result<(), String> {
                while let Some((_, mut w)) = self.open.pop_front() {
                    w.flush().map_err(|e| e.to_string())?;
                }
                Ok(())
            }
        }
        // Default open-writer budget. Generous enough to avoid thrashing on typical datasets
        // yet a small constant, so FD usage is O(1) in the graph count. Tests override this
        // via the env hook below to force eviction with only a few graphs.
        let pool_cap: usize = std::env::var("SPARQ_QUADS_SPILL_MAX_OPEN")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&c| c > 0)
            .unwrap_or(256);
        let mut pool = WriterPool::new(spill_dir.clone(), pool_cap);
        // Whether the default graph ever received a quad (decides whether `default.nt` exists).
        let mut have_default = false;

        macro_rules! route {
            ($q:expr) => {{
                let q = $q.map_err(|e| e.to_string())?;
                let triple =
                    TripleRef::new(&q.subject, q.predicate.as_ref(), q.object.as_ref());
                let slot = match q.graph_name {
                    GraphName::DefaultGraph => {
                        have_default = true;
                        DEFAULT_SLOT
                    }
                    other => {
                        let name = match other {
                            GraphName::NamedNode(n) => Term::NamedNode(n),
                            GraphName::BlankNode(b) => Term::BlankNode(b),
                            GraphName::DefaultGraph => unreachable!("matched above"),
                        };
                        match index.get(&name) {
                            Some(&i) => i,
                            None => {
                                let i = names.len();
                                index.insert(name.clone(), i);
                                names.push(name);
                                i
                            }
                        }
                    }
                };
                let w = pool.writer(slot)?;
                ser.serialize_triple(triple, &mut *w).map_err(|e| e.to_string())?;
            }};
        }

        match format {
            "nquads" | "n-quads" => {
                for q in NQuadsParser::new().for_reader(reader) {
                    route!(q);
                }
            }
            "trig" | "application/trig" => {
                for q in TriGParser::new().for_reader(reader) {
                    route!(q);
                }
            }
            // Unsupported formats are rejected up-front (before any mutation); unreachable here.
            _ => unreachable!("format validated above"),
        }

        // Flush every spill writer so the per-graph files are complete before we build them.
        pool.flush_all()?;

        // Build the DEFAULT graph in `dir` itself (even when empty — an empty `default.nt`
        // streams to a valid empty store, matching a default-graph-only `save`).
        let default_path = spill_dir.join("default.nt");
        if !have_default {
            // No default-graph quad was seen, so the file was never created — make an empty
            // one so the default store is a valid (empty) store.
            create_scratch(&default_path).map_err(|e| e.to_string())?;
        }
        let default_file = std::fs::File::open(&default_path).map_err(|e| e.to_string())?;
        Self::build_external_in(default_file, "ntriples", dir, chunk)?;

        // Build each NAMED graph into `dir/named/<i>/` (first-occurrence order = manifest
        // order), then commit the manifest LAST — the same ordering + commit point as
        // `save_named`, so `open`/`open_named` read the dataset back identically.
        if !names.is_empty() {
            let named_dir = dir.join(NAMED_SUBDIR);
            std::fs::create_dir_all(&named_dir).map_err(|e| e.to_string())?;
            for i in 0..names.len() {
                let f = std::fs::File::open(spill_dir.join(format!("g{i}.nt"))).map_err(|e| e.to_string())?;
                let sub_dir = named_dir.join(i.to_string());
                std::fs::create_dir_all(&sub_dir).map_err(|e| e.to_string())?;
                write_store_marker(&sub_dir, Role::Child).map_err(|e| e.to_string())?;
                Self::build_external_in(f, "ntriples", &sub_dir, chunk)?;
            }
            // Publish the fresh slot set through the shared durability barrier.
            let entries: Vec<(u32, Term)> = names
                .iter()
                .enumerate()
                .map(|(i, n)| (i as u32, n.clone()))
                .collect();
            let next_slot = u32::try_from(names.len())
                .map_err(|_| "more named graphs than a slot id can hold".to_string())?;
            publish_named_manifest(dir, &[&named_dir], &entries, next_slot)
                .map_err(|e| e.to_string())?;
        }

        drop(spill);
        Ok(())
    }

    /// External-memory build with the SPILLED term dictionary (`dict-spill` feature):
    /// peak RSS is bounded by `cfg.mem_budget` (dictionary included) instead of growing
    /// with the distinct-term count — terms spill to disk and are externally
    /// deduplicated/ranked into EXACTLY the ids the (default) sharded in-RAM
    /// consolidation assigns, so every output file is byte-identical to
    /// [`build_external`](Self::build_external)'s. N-Triples only (the same RDF 1.2 triple-term
    /// restriction as the sharded path). Design: research/external-dictionary.md.
    #[cfg(feature = "dict-spill")]
    pub fn build_external_spill<R: std::io::Read + Send>(
        reader: R,
        format: &str,
        dir: &std::path::Path,
        chunk: usize,
        cfg: &dictspill::SpillConfig,
    ) -> Result<(), String> {
        let owned = lock_to_build(dir)?;
        let dir = owned.dir.as_path();
        Self::build_external_spill_in(reader, format, dir, chunk, cfg)
    }

    #[cfg(feature = "dict-spill")]
    fn build_external_spill_in<R: std::io::Read + Send>(
        reader: R,
        format: &str,
        dir: &std::path::Path,
        chunk: usize,
        cfg: &dictspill::SpillConfig,
    ) -> Result<(), String> {
        use store::{Perm, BUILT};
        if !matches!(format, "ntriples" | "n-triples") {
            return Err("the dict-spill external build supports N-Triples only".to_string());
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        // The build's side files go in a private scratch directory made afresh (never through
        // anything already in `dir`), removed on every exit.
        let scratch = ScratchDir::create(dir, "build").map_err(|e| e.to_string())?;
        let tmp = scratch.path().to_path_buf();
        dictspill::ensure_disk(&tmp, cfg.disk_floor)?;
        let _t_build = std::time::Instant::now();
        build_timing::reset();

        // Stages 1-3: decompress + parallel parse + bounded-cache resolve + stage.
        let mut interner =
            dictspill::SpillInterner::new(default_shards(), &tmp, cfg).map_err(|e| e.to_string())?;
        build_external_ntriples_dictspill(reader, &mut interner)?;
        if build_timing::enabled() {
            // [sq-3l43] The spill path's "merge" bucket is the bounded PARALLEL
            // `intern_batch` occupancy (Pipelined), not a serial `merge_remap`. Consolidation
            // (`consolidate`) is a LATER phase, reported separately below, so `None` here.
            build_timing::report(
                "parse+route+stage done",
                build_timing::PathKind::Pipelined,
                None,
                _t_build.elapsed().as_secs_f64(),
            );
        }

        // Phases 2-4: external dedup/rank. The dictionary files and the numeric/temporal
        // caches are STREAM-written in final-id order here, so no dict-finalize thread
        // (and no resident dictionary) exists later.
        let t_cons = std::time::Instant::now();
        let plan = dictspill::consolidate(interner, dir, &tmp, cfg)?;
        if build_timing::enabled() {
            eprintln!("[build-timing] dict consolidate (spilled): {:.2}s", t_cons.elapsed().as_secs_f64());
        }

        // Phase 5: remap the staged triples to final dense ids, spilling SPO-sorted runs.
        let mut buf: Vec<[Id; 3]> = Vec::with_capacity(chunk.min(1 << 24));
        let mut runs: Vec<std::path::PathBuf> = Vec::new();
        dictspill::remap_staged(plan, &mut buf, &mut runs, &tmp, chunk)?;
        extsort::spill_run(&mut buf, &mut runs, &tmp).map_err(|e| e.to_string())?;
        drop(buf); // free the chunk buffer before the k-way merge + sibling sorts

        // Merge the SPO runs (ids are FINAL already — no `remap_perm_file` pass needed).
        let spo_path = dir.join(format!("perm{}.bin", Perm::Spo as usize));
        extsort::kway_merge(&runs, &spo_path).map_err(|e| e.to_string())?;
        if build_timing::enabled() {
            eprintln!("[build-timing] kway_merge SPO done | {:.2}s wall to here", _t_build.elapsed().as_secs_f64());
        }
        for r in &runs {
            std::fs::remove_file(r).ok();
        }

        // Sibling permutations: the same concurrent external sorts as
        // `build_external_opts` (minus its dict-finalize thread).
        let (map, n) = extsort::map_perm(&spo_path).map_err(|e| e.to_string())?;
        // SAFETY: perm0 is a whole number of [u32;3] rows written above; map outlives the loop.
        let spo: &[[Id; 3]] =
            unsafe { std::slice::from_raw_parts(map.as_ptr().cast::<[Id; 3]>(), n) };
        let siblings: Vec<Perm> = BUILT.iter().copied().filter(|&p| p != Perm::Spo).collect();
        // sq-vkz7: opt-in compressed build, same as `build_external_opts` —
        // siblings write `SPQCPRM1` directly; SPO is re-encoded after they finish.
        let compressed = build_compressed_perms();
        let sib_sort = |perm: Perm, sub: &std::path::Path, per: usize| -> Result<(), String> {
            if sub != tmp {
                std::fs::create_dir(sub).map_err(|e| e.to_string())?;
            }
            let out = dir.join(format!("perm{}.bin", perm as usize));
            if compressed {
                extsort::external_sort_compressed(spo.iter().copied(), perm.order(), &out, sub, per)
                    .map_err(|e| e.to_string())
            } else {
                extsort::external_sort(spo.iter().copied(), perm.order(), &out, sub, per).map_err(|e| e.to_string())
            }
        };
        {
            use rayon::prelude::*;
            let per = (chunk / siblings.len().max(1)).max(1 << 16);
            siblings
                .par_iter()
                .try_for_each(|&perm| sib_sort(perm, &tmp.join(format!("p{}", perm as usize)), per))?;
        }
        drop(map);
        if build_timing::enabled() {
            eprintln!("[build-timing] sibling sorts done | {:.2}s wall to here", _t_build.elapsed().as_secs_f64());
        }
        // SPO compressed last, now that no sibling sort needs it raw (see `build_external_opts`).
        if compressed {
            compress_perm_file_in_place(&spo_path)?;
        }

        finish_external_build(dir, scratch).map_err(|e| e.to_string())
    }

    /// The cached image of a term id, or `None` on a [`numeric_cache_value`] miss.
    /// O(1), no allocation — the engine's fast path for numeric filters. An inline
    /// integer id carries its value directly (no lookup); other ids use the cache.
    #[inline]
    pub fn numeric_value(&self, id: Id) -> Option<f64> {
        if dict::is_inline(id) {
            return Some((id - dict::INLINE_BASE) as f64);
        }
        self.numerics.lookup(id)
    }

    /// The temporal (xsd:dateTime / xsd:dateTimeStamp / xsd:date) value of a term id,
    /// or `None` if it is not a well-formed temporal literal. This O(1) legacy
    /// cache uses an approximate f64 epoch; it must not decide exact equality/order.
    /// Use [`exact_temporal_value`](Self::exact_temporal_value) for value decisions.
    #[inline]
    pub fn temporal_value(&self, id: Id) -> Option<Temporal> {
        if dict::is_inline(id) {
            return None; // inline ids are integers, never temporal
        }
        self.temporals.lookup(id)
    }

    /// Returns an exact temporal key from a lazily memoized sparse cache.
    ///
    /// The first temporal lookup parses valid temporal dictionary entries.
    /// Later lookups reuse checked seconds/flags and borrow fractional digits by
    /// offset. Whole-second values need no dictionary read. The cache is in memory
    /// only. Forks start cold; dictionary appends preserve initialized entries and
    /// parse only new temporal IDs. Source terms and persisted caches are unchanged.
    /// A cold mmap lookup still sweeps the temporal flags and parses all valid
    /// temporal IDs; this memo does not establish cold-read performance neutrality.
    pub fn exact_temporal_value(&self, id: Id) -> Option<temporal::ExactTemporal<'_>> {
        if id == dict::NO_ID || dict::is_inline(id) || self.temporals.lookup(id).is_none() {
            return None;
        }
        let cells = self.exact_temporals.get_or_init(|| {
            let mut cells = rustc_hash::FxHashMap::default();
            self.temporals.for_each_id(&mut |id| {
                if let dict::TermParts::Lit { value, datatype, lang: None } = self.dict.term_parts(id) {
                    if let Some(cell) = temporal::ExactCacheCell::of_lit(value, datatype) {
                        cells.insert(id, cell);
                    }
                }
            });
            cells
        });
        let cell = *cells.get(&id)?;
        if !cell.has_fraction() {
            return cell.borrow(None);
        }
        match self.dict.term_parts(id) {
            dict::TermParts::Lit { value, .. } => cell.borrow(Some(value)),
            _ => None,
        }
    }

    /// The lexical form of a term id IF it is an exact-valued numeric literal (an
    /// `xsd:integer` subtype or `xsd:decimal` — NOT float/double, whose value IS its f64).
    /// Used to disambiguate comparisons that the f64 fast path collapses (integers > 2^53,
    /// high-precision decimals) and to evaluate exact arithmetic comparisons. Invalid
    /// lexical forms and subtype facets return `None`. Inline integers format directly.
    pub fn exact_numeric_lexical(&self, id: Id) -> Option<String> {
        if dict::is_inline(id) {
            return Some((id - dict::INLINE_BASE).to_string());
        }
        match self.dict.term_parts(id) {
            dict::TermParts::Lit { value, datatype, lang: None }
                if exact_numeric_literal_valid(value, datatype) =>
            {
                Some(value.to_string())
            }
            _ => None,
        }
    }

    /// Whether a valid integer or decimal is missing from the numeric cache.
    /// This includes decimals rejected by [`decimal_needs_exact_comparison`]
    /// and exact values beyond arithmetic capacity. A cache-only scan would
    /// exclude these terms before the exact evaluator can compare them.
    /// Ill-typed literals and float/double values do not set the guard.
    ///
    /// The packed atomic holds both the verdict and the scanned dictionary prefix.
    /// Forks inherit one consistent snapshot. A safe graph eagerly checks only new
    /// dictionary IDs after a write. Unknown verdicts stay lazy. A single
    /// uncached exact term disables numeric pushdown for the whole graph.
    /// Warm reads load one atomic without inspecting the dictionary.
    #[inline]
    pub fn has_decimal_needing_exact_comparison(&self) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        match self.decimal_needs_exact_comparison.load(Relaxed) & 3 {
            2 => true,
            1 => false,
            _ => self.compute_decimal_needing_exact_comparison(),
        }
    }

    /// Deprecated alias for [`Self::has_decimal_needing_exact_comparison`].
    #[deprecated(note = "renamed to has_decimal_needing_exact_comparison")]
    pub fn has_high_precision_decimal(&self) -> bool {
        self.has_decimal_needing_exact_comparison()
    }

    // Keep dictionary inspection out of the warmed numeric scan eligibility path.
    #[cold]
    fn compute_decimal_needing_exact_comparison(&self) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        let scanned = (self.decimal_needs_exact_comparison.load(Relaxed) >> 2) as Id;
        let len = self.dict.len() as Id;
        let found = (scanned + 1..=len).any(|id| {
            #[cfg(test)]
            precision_gate_cost::SCANNED.with(|count| count.set(count.get() + 1));
            if self.numerics.lookup(id).is_some() {
                return false;
            }
            matches!(self.dict.term_parts(id),
                dict::TermParts::Lit { value, datatype, lang: None }
                    if exact_numeric_literal_valid(value, datatype))
        });
        self.decimal_needs_exact_comparison
            .store(if found { 2 } else { (u64::from(len) << 2) | 1 }, Relaxed);
        found
    }

    /// `true` if the graph holds any `xsd:float` literal. The engine's f64 sargable-FILTER
    /// fast path compares a scanned value against the constant as two `f64`s, but XPath
    /// compares an `xs:float` against an integer/decimal constant in the FLOAT tier (the
    /// constant rounded to `f32`): `"0.1"^^xsd:float = 0.1` is true although the two `f64`
    /// images differ. The engine consults this to decline that fast path for a constant the
    /// float tier would round (one not exactly an `f32`). Memoised and reset when the
    /// dictionary grows; unlike [`has_decimal_needing_exact_comparison`](Self::has_decimal_needing_exact_comparison),
    /// this guard recomputes over the whole dictionary.
    pub fn has_float_literal(&self) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        match self.float_literal.load(Relaxed) {
            2 => true,
            1 => false,
            _ => {
                let found = (1..=self.dict.len() as Id).any(|id| {
                    self.numerics.lookup(id).is_some()
                        && matches!(self.dict.term_parts(id),
                            dict::TermParts::Lit { datatype, lang: None, .. } if datatype == xsd::FLOAT.as_str())
                });
                self.float_literal.store(if found { 2 } else { 1 }, Relaxed);
                found
            }
        }
    }

    pub fn len(&self) -> usize {
        self.store.len()
    }

    pub fn is_empty(&self) -> bool {
        self.store.is_empty()
    }

    /// A rough estimate of the graph's in-memory footprint in bytes (dictionary +
    /// the six permutation indexes and the exact named-graph index), for benchmarking.
    pub fn heap_bytes(&self) -> usize {
        self.dict.heap_bytes() + self.store.heap_bytes() + self.numerics.heap_bytes() + self.temporals.heap_bytes()
            + self.named_index.heap_bytes()
            + self.exact_temporals.get().map_or(0, |cells| {
                cells.capacity() * (std::mem::size_of::<Id>() + std::mem::size_of::<temporal::ExactCacheCell>())
            })
    }

    /// Resolves a term to its id, or `None` if the term is absent (so a pattern
    /// bound to it cannot match).
    pub fn id_of(&self, term: &Term) -> Option<Id> {
        let id = self.dict.lookup(term);
        if id == dict::NO_ID {
            None
        } else {
            Some(id)
        }
    }

    /// (sq-1ivw7) Whether ANY triple with predicate `predicate` in the CURRENT store
    /// snapshot (base index MERGED with the pending update overlay) has a LITERAL object.
    ///
    /// Answers, against the live snapshot, the term-kind question the engine's predicate-range
    /// non-literal inference asks: a variable bound only as the OBJECT of patterns whose predicate
    /// is this constant IRI can be treated as non-literal (id-comparable for `=`/`!=`) for a query
    /// execution iff this returns `false`. It scans the predicate's object column with an EARLY
    /// EXIT on the first literal found — cheap when a literal is near the front, O(matches) when the
    /// predicate is genuinely literal-free (the case that fires the fast path). The result is only
    /// valid for THIS snapshot: an UPDATE inserting a literal object publishes a NEW generation, so
    /// a fresh evaluation re-checks against the new snapshot (there is no cross-snapshot memo).
    ///
    /// `predicate` is a raw dictionary id. An absent predicate (no triples) returns `false`
    /// (vacuously literal-free), which is correct: the object variable is then unbound anyway.
    ///
    /// SCOPE (load-bearing): this answers for the RECEIVER graph ONLY — it scans `self.store`,
    /// the receiver's own triples (a named graph is a self-contained sub-`Graph` with its own
    /// `store`/`dict`), and never `self.named`. A caller must invoke it on the SAME graph the
    /// object variable is bound from: an object under a `GRAPH <g>`/`GRAPH ?g` block is bound
    /// from the named sub-graph, so classifying it off the enclosing (default) graph's column is
    /// UNSOUND. The engine enforces this by staying conservative for object slots under any GRAPH
    /// block at an outer dispatch (see `collect_kind_positions`' `G::Graph` arm).
    pub fn predicate_has_literal_object(&self, predicate: Id) -> bool {
        if predicate == dict::NO_ID {
            return false;
        }
        let scan = self.store.scan(&[None, Some(predicate), None]);
        for row in scan.rows.iter() {
            let o = scan.to_spo(row)[2];
            if dict::is_literal_id(&self.dict, o) {
                return true;
            }
        }
        false
    }

    /// Builds an id pattern from optional terms; returns `None` if any bound
    /// term is absent from the dictionary.
    pub fn pattern(
        &self,
        s: Option<&Term>,
        p: Option<&NamedNode>,
        o: Option<&Term>,
    ) -> Option<Pattern> {
        let resolve = |t: Option<&Term>| -> Option<Option<Id>> {
            match t {
                None => Some(None),
                Some(t) => self.id_of(t).map(Some),
            }
        };
        let s = resolve(s)?;
        let p = match p {
            None => None,
            Some(n) => Some(self.id_of(&Term::NamedNode(n.clone()))?),
        };
        let o = resolve(o)?;
        Some([s, p, o])
    }

    /// Iterates every triple of the DEFAULT graph as canonical `[subject, predicate,
    /// object]` dictionary ids, in sorted (S, P, O) order — the borrowing triple
    /// iterator for downstream crates (validation, similarity, export) that today
    /// re-derive it from a raw `store.scan`. Zero allocation per row; resolve ids
    /// lazily with [`Dict::term`](dict::Dict::term) (always) or
    /// [`Dict::term_parts`](dict::Dict::term_parts) (real dictionary ids — see
    /// [`dict::is_inline`]). Because the order is subject-sorted, distinct subjects
    /// fall out of run boundaries; for distinct objects use
    /// [`iter_ids_sorted`](Self::iter_ids_sorted)`(2)`.
    pub fn iter_ids(&self) -> TripleIdIter<'_> {
        TripleIdIter { scan: self.store.scan(&[None, None, None]), i: 0 }
    }

    /// [`iter_ids`](Self::iter_ids) sorted by the canonical column `col`
    /// (0 = subject, 1 = predicate, 2 = object) — e.g. `iter_ids_sorted(2)` yields
    /// object-sorted triples so distinct objects are adjacent.
    pub fn iter_ids_sorted(&self, col: usize) -> TripleIdIter<'_> {
        TripleIdIter { scan: self.store.scan_sorted(&[None, None, None], col), i: 0 }
    }

    // ---- Structural fork (snapshot generations) --------------------------------------

    /// A STRUCTURAL FORK of this graph: a new, independently mutable `Graph` that
    /// SHARES the base's immutable storage — the six permutation indexes, the planner
    /// stats, the dictionary's frozen base and the numeric/temporal caches are all
    /// `Arc`-shared — and carries only the small per-generation delta by value (the
    /// pending store overlay, the dictionary extension, the cache side maps). Cost:
    /// O(pending delta), NOT O(graph) — except the FIRST fork of a flat (never-forked)
    /// graph, which pays a one-time O(n) dictionary/cache freeze to mint the shared
    /// base (the indexes are born shareable and never need freezing).
    ///
    /// The fork and the base then evolve independently through
    /// [`apply_delta`](Self::apply_delta): neither ever mutates shared storage, so
    /// concurrent readers of the base are unaffected (the snapshot-generation pattern:
    /// fork → apply a batch → publish, with [`compact`](Self::compact) folding the
    /// accumulated delta back into flat storage when it grows past a threshold —
    /// which also re-freezes the dictionary so later forks stay cheap).
    ///
    /// New terms interned in a fork get ids above the shared base's high-water mark
    /// (still below the inline-integer range), so a term in the shared base resolves
    /// to the SAME id in every generation. Named graphs are forked recursively. The
    /// fork carries NO write-ahead log (`apply_delta` on it is overlay-only): the
    /// generation pattern is an in-memory serving construct — durability stays with
    /// whatever owns the base. A fork of a directory-backed graph shares its memory-mapped
    /// files, so it holds that directory's lock while it lives, and cannot be saved over it.
    pub fn fork(&self) -> Graph {
        self.fork_with_named(self.named.iter())
    }

    /// Fork the default graph and only the named graphs listed in `names`.
    ///
    /// Missing names are ignored; duplicates do not duplicate a graph. The selected
    /// graphs retain their dataset order. Other named graphs are absent from the copy,
    /// so callers must ensure their evaluation cannot observe or enumerate them.
    /// Like [`fork`](Self::fork), this is an independently mutable in-memory view
    /// without a write-ahead log, sharing storage and any mapping locks with the base.
    /// Do not replace a complete dataset with this partial view.
    pub fn fork_scoped(&self, names: &[Term]) -> Graph {
        let mut selected: Vec<usize> = names.iter()
            .filter_map(|name| self.named_index.positions(&self.named, name))
            .flat_map(|p| std::iter::once(p.first).chain(p.duplicates.iter().copied()))
            .collect();
        selected.sort_unstable();
        selected.dedup();
        self.fork_with_named(selected.into_iter().map(|i| &self.named[i]))
    }

    fn fork_with_named<'a>(&self, named: impl Iterator<Item = &'a (Term, Graph)>) -> Graph {
        let named: Vec<_> = named.map(|(name, g)| {
            #[cfg(test)]
            scoped_fork_cost::NAMED_FORKS.with(|count| count.set(count.get() + 1));
            (name.clone(), g.fork())
        }).collect();
        Graph {
            dict: self.dict.fork(),
            store: self.store.fork(),
            numerics: self.numerics.fork(),
            temporals: self.temporals.fork(),
            // The fork shares values and the precision memo; exact temporal keys stay lazy.
            exact_temporals: std::sync::OnceLock::new(),
            decimal_needs_exact_comparison: std::sync::atomic::AtomicU64::new(
                self.decimal_needs_exact_comparison.load(std::sync::atomic::Ordering::Relaxed),
            ),
            float_literal: std::sync::atomic::AtomicU8::new(0),
            named_index: named_index::NamedIndex::from_named(&named),
            named,
            // A fork is a fresh logical copy; rebuild the prefix index lazily on first use.
            graph_prefix_index: std::sync::Mutex::new(None),
            #[cfg(feature = "mmap")]
            wal: WriteState::Ephemeral,
            // Forks and snapshots have independent in-memory write state.
            #[cfg(feature = "mmap")]
            txn: None,
            #[cfg(feature = "mmap")]
            tree: TreeState::detached(),
            #[cfg(feature = "mmap")]
            generation: 0,
            #[cfg(feature = "mmap")]
            next_slot: 0,
            // The fork shares the base's memory-mapped files, so it holds the directory's lock
            // (the same `Arc`, shared or exclusive as held) for as long as it lives: the
            // mappings never outlive the lock, and a save over that directory is refused.
            #[cfg(feature = "mmap")]
            lock: self.lock.clone(),
            #[cfg(feature = "mmap")]
            detached: None,
        }
    }

    /// (sq-5lf) A cheap, logically-INDEPENDENT, IMMUTABLE point-in-time copy
    /// of this graph — O(pending delta), never O(triples). This is the public snapshot
    /// surface beads `sq-3p1` ("Core: cheap O(overlay) Graph::snapshot API") and
    /// `sq-5lf` specify, and what the blocked downstream consumers (sparq-rsp's
    /// true-overlay window eval, sparq-py's `Graph.copy()`, the RDF/JS incremental-update
    /// story) want: hand out an O(1)-ish snapshot that reads exactly the triples present
    /// NOW and is unaffected by any later mutation of `self` (or of the snapshot — it is
    /// immutable). Built on the [structural fork](Self::fork): the six permutation
    /// indexes, planner stats, frozen dictionary base and numeric/temporal caches are
    /// `Arc`-shared; only the small per-generation delta is copied by value. (As with
    /// `fork`, the FIRST snapshot of a flat, never-forked graph pays a one-time O(n)
    /// dictionary/cache freeze to mint the shareable base; subsequent snapshots of the
    /// frozen lineage are O(overlay). Call [`compact`](Self::compact) to refreeze.)
    ///
    /// The returned [`GraphSnapshot`] is [`Send`] + [`Sync`] and derefs to `&Graph`, so it
    /// is queryable exactly like a graph (it can be passed anywhere a `&Graph` is — the
    /// engine reads `store`/`dict` through the deref) but exposes NO mutating method, so a
    /// snapshot can never diverge from its point-in-time state. To obtain a snapshot you
    /// can then keep mutating, use [`fork`](Self::fork) instead (which yields a `Graph`).
    pub fn snapshot(&self) -> GraphSnapshot {
        GraphSnapshot { graph: self.fork() }
    }

    /// Total pending-delta size carried by this graph (and its named graphs): store
    /// overlay entries + dictionary extension terms. This is what a [`fork`](Self::fork)
    /// copies by value — the input to a compaction threshold policy.
    pub fn pending_delta_len(&self) -> usize {
        self.store.overlay_len()
            + self.dict.appended_len()
            + self.named.iter().map(|(_, g)| g.pending_delta_len()).sum::<usize>()
    }

    // ---- Incremental updates (T17): delta-overlay + WAL durability ------------------

    /// Applies an incremental update batch — `deletes` first, then `inserts` (SPARQL's
    /// DELETE/INSERT application order) — through the store's DELTA-OVERLAY: O(batch)
    /// work instead of the O(n) full rebuild. New terms are interned APPEND-ONLY (the
    /// dictionary grows; existing ids never change), so readers of existing ids are
    /// unaffected. For a directory-backed graph (opened via `open`) the
    /// batch is appended to the write-ahead log and synced before it is applied. During
    /// materialization of a committed journal frame, its WAL sync is deferred until
    /// checkpoint; the journal already covers recovery. Fold the overlay back into the immutable base
    /// periodically with [`compact`](Self::compact).
    pub fn apply_delta(&mut self, inserts: &[[Term; 3]], deletes: &[[Term; 3]]) -> Result<(), String> {
        if inserts.is_empty() && deletes.is_empty() {
            return Ok(());
        }
        // Hold the reentrant tree permit through validation, logging and materialization.
        self.refuse_if_detached()?;
        #[cfg(feature = "mmap")]
        let tree = std::sync::Arc::clone(&self.tree);
        #[cfg(feature = "mmap")]
        let _permit = tree.write_permit();
        // Validate the shared write state before appending or applying the batch.
        #[cfg(feature = "mmap")]
        self.begin_durable_write()?;
        #[cfg(feature = "mmap")]
        {
            let appended = match &mut self.wal {
                WriteState::Durable(w) => {
                    if tree.materializing() {
                        tree.append_wal(w, inserts, deletes)
                            .map(|()| tree.dirty_wal(w))
                            .map_err(|e| e.to_string())
                    } else {
                        tree.checkpoint().map_err(|e| e.to_string())?;
                        w.append_batch(inserts, deletes).map_err(|e| e.to_string())
                    }
                }
                // No log because this graph never had one: the write is overlay-only by design.
                WriteState::Ephemeral => Ok(()),
                WriteState::Poisoned => {
                    return self.wal.refuse_if_poisoned("a delta");
                }
            };
            self.freeze_on_err(appended, "a WAL append")?;
        }
        self.apply_delta_mem(inserts, deletes);
        Ok(())
    }

    /// (gh-1122) Insert a SINGLE triple from `oxrdf` terms — the ergonomic
    /// convenience over [`apply_delta`](Self::apply_delta) for the one-triple case.
    ///
    /// Each position accepts anything that converts into an `oxrdf::Term` (`NamedNode`,
    /// `Literal`, `BlankNode`, an [RDF 1.2] triple term, or a `Term` itself), so callers avoid both
    /// building a dictionary-encoded `[[Term; 3]]` batch by hand AND assembling/escaping an
    /// `INSERT DATA { … }` SPARQL string for what is conceptually one append. The term is interned
    /// APPEND-ONLY and applied through the same delta-overlay path as `apply_delta`, so it inherits
    /// the identical semantics: set-valued (re-inserting an existing triple is a no-op), O(1) work,
    /// and — for a directory-backed graph (opened via `open`) — WAL-logged before it
    /// is applied, with the same journal/checkpoint sync rules as `apply_delta`.
    /// To add several triples at once, prefer one
    /// [`apply_delta`](Self::apply_delta) batch over a loop of single inserts (one WAL append).
    ///
    /// [RDF 1.2]: https://www.w3.org/TR/rdf12-concepts/
    pub fn insert_triple(
        &mut self,
        subject: impl Into<Term>,
        predicate: impl Into<Term>,
        object: impl Into<Term>,
    ) -> Result<(), String> {
        let triple = [subject.into(), predicate.into(), object.into()];
        self.apply_delta(&[triple], &[])
    }

    /// (gh-1122) Remove a SINGLE triple from `oxrdf` terms — the retraction twin of
    /// [`insert_triple`](Self::insert_triple), delegating to [`apply_delta`](Self::apply_delta).
    ///
    /// Removing a triple the graph does not contain is a NO-OP (set semantics, inherited from
    /// `apply_delta`), never an error. As with `insert_triple`, for a directory-backed graph the
    /// deletion follows `apply_delta`'s logging and sync rules; to retract several triples at once,
    /// prefer one [`apply_delta`](Self::apply_delta) batch.
    pub fn remove_triple(
        &mut self,
        subject: impl Into<Term>,
        predicate: impl Into<Term>,
        object: impl Into<Term>,
    ) -> Result<(), String> {
        let triple = [subject.into(), predicate.into(), object.into()];
        self.apply_delta(&[], &[triple])
    }

    /// Commits a resolved triple delta as one durable journal frame.
    ///
    /// Records are `(is_insert, slot, triple)` tuples. Materialize the committed records
    /// through the durable methods, then call [`finish_txn`](Self::finish_txn) (or
    /// [`clear_txn`](Self::clear_txn) for an immediate checkpoint). Recovery
    /// replays committed frames idempotently. In-memory graphs and empty batches require
    /// no frame, but still respect write refusal. Use [`commit_txn_ops`](Self::commit_txn_ops)
    /// for named-graph creation and removal.
    pub fn commit_txn(
        &mut self,
        records: &[(bool, Option<Term>, [Term; 3])],
    ) -> Result<(), String> {
        self.commit_txn_checked(records).map_err(|(_, e)| e)
    }

    /// [`Graph::commit_txn`], saying on failure whether the journal may hold any of the frame.
    /// `false` means this frame was refused before appending.
    pub fn commit_txn_checked(
        &mut self,
        records: &[(bool, Option<Term>, [Term; 3])],
    ) -> Result<(), (bool, String)> {
        self.refuse_if_detached().map_err(|e| (false, e))?;
        #[cfg(feature = "mmap")]
        {
            let ops: Vec<TxnOp> = records
                .iter()
                .map(|(insert, slot, triple)| {
                    if *insert {
                        TxnOp::Insert {
                            slot: slot.clone(),
                            triple: triple.clone(),
                        }
                    } else {
                        TxnOp::Delete {
                            slot: slot.clone(),
                            triple: triple.clone(),
                        }
                    }
                })
                .collect();
            self.commit_txn_ops_checked(&ops)
        }
        #[cfg(not(feature = "mmap"))]
        {
            let _ = records;
            Ok(())
        }
    }

    /// Commits ordered triple and named-graph operations in one journal frame.
    /// Inside a group, success stages the frame; withhold results until `commit_group`.
    pub fn commit_txn_ops(&mut self, ops: &[TxnOp]) -> Result<(), String> {
        self.commit_txn_ops_checked(ops).map_err(|(_, e)| e)
    }

    /// Commits operations, reporting on failure whether any frame bytes may have been written.
    /// A `false` error flag means the commit was refused before appending.
    pub fn commit_txn_ops_checked(&mut self, ops: &[TxnOp]) -> Result<(), (bool, String)> {
        // Hold the reentrant tree permit through validation, logging and materialization.
        #[cfg(feature = "mmap")]
        let tree = std::sync::Arc::clone(&self.tree);
        #[cfg(feature = "mmap")]
        let _permit = tree.write_permit();
        #[cfg(feature = "mmap")]
        if self.txn.is_some() {
            // Check the common durable-write gate before handling the batch.
            if let Err(e) = self.begin_durable_write() {
                return Err((false, format!("txn journal commit failed: {}", e)));
            }
            // An interrupted materialization leaves its frame open: only a reopen redoes it.
            if tree.materializing() {
                return Err((false, UNFINISHED_FRAME.to_owned()));
            }
            // An empty batch needs no journal frame.
            if ops.is_empty() {
                return Ok(());
            }
            self.check_slot_headroom(ops).map_err(|e| (false, e))?;
            if let Some(j) = &self.txn {
                tree.prepare_journal(j).map_err(|e| (false, e.to_string()))?;
            }
            // Append errors freeze the shared tree until recovery.
            let appended = match &mut self.txn {
                Some(j) => tree.append_journal(j, ops),
                None => Ok(()),
            };
            if let Err(e) = appended {
                self.poison_txn();
                return Err((true, format!("txn journal commit failed: {}", e)));
            }
            if let Some(j) = &self.txn {
                tree.retain_journal(j);
                tree.materializing.store(true, std::sync::atomic::Ordering::Release);
                tree.checkpoint_on_drop.store(true, std::sync::atomic::Ordering::Release);
            }
            return Ok(());
        }
        #[cfg(not(feature = "mmap"))]
        let _ = ops;
        Ok(())
    }

    /// Refuses a frame that creates named graphs when slot ids are nearly exhausted. An
    /// allocation that fails after the commit point would fail again on every replay, and an
    /// interrupted recovery consumes further ids.
    #[cfg(feature = "mmap")]
    fn check_slot_headroom(&self, ops: &[TxnOp]) -> Result<(), String> {
        if self.next_slot < u32::MAX - SLOT_HEADROOM {
            return Ok(());
        }
        let mut dropped = std::collections::HashSet::new();
        for op in ops {
            match op {
                TxnOp::Drop(name) => {
                    dropped.insert(name);
                }
                TxnOp::Create(name) | TxnOp::Insert { slot: Some(name), .. }
                    if dropped.contains(name) || self.named_graph_index(name).is_none() =>
                {
                    return Err(NO_SLOT_LEFT.to_owned());
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Starts a group of journaled updates on this graph. Nested groups are refused.
    /// Materialize and finish each update as usual, but withhold all results (including
    /// reads of those updates) until [`commit_group`](Self::commit_group) succeeds.
    /// Direct writes and checkpoints are refused during a group. In-memory graphs are a no-op.
    pub fn begin_group(&mut self) -> Result<(), String> {
        self.check_writable()?;
        #[cfg(feature = "mmap")]
        if let Some(journal) = &self.txn {
            let tree = std::sync::Arc::clone(&self.tree);
            let _permit = tree.write_permit();
            self.begin_durable_write()?;
            tree.begin_group(journal).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Writes the group's journal frames together and syncs once before writing any
    /// buffered WAL bytes. Only then may callers release their results. A failure freezes
    /// the tree; discard the handle and reopen to recover. There is no rollback of memory.
    /// Refuses unfinished materialization. Checkpoints if the retained journal is due.
    pub fn commit_group(&mut self) -> Result<(), String> {
        self.refuse_if_detached()?;
        #[cfg(feature = "mmap")]
        if self.txn.is_some() {
            let tree = std::sync::Arc::clone(&self.tree);
            let _permit = tree.write_permit();
            tree.commit_group().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Finishes materialization, checkpointing only when the retained journal reaches
    /// the size limit. Inside a group this only ends materialization; the group
    /// barrier must still succeed before the updates can be acknowledged.
    pub fn finish_txn(&mut self) -> Result<(), String> {
        #[cfg(feature = "mmap")]
        {
            let tree = std::sync::Arc::clone(&self.tree);
            let _permit = tree.write_permit();
            if self.txn.is_some() {
                self.begin_durable_write()?;
            }
            self.tree.materializing.store(false, std::sync::atomic::Ordering::Release);
            if !self.tree.grouping() {
                self.tree.checkpoint_if_due().map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// Checkpoints now: syncs materialized WALs and named layout before truncating
    /// the redo journal. A failure freezes the tree and retains recovery records.
    pub fn clear_txn(&mut self) -> Result<(), String> {
        #[cfg(feature = "mmap")]
        {
            let tree = std::sync::Arc::clone(&self.tree);
            let _permit = tree.write_permit();
            if self.txn.is_some() {
                self.begin_durable_write()?;
            }
            self.tree.materializing.store(false, std::sync::atomic::Ordering::Release);
            self.tree.checkpoint().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Closes this handle, checkpointing a clean durable tree and reporting failures.
    /// Refuses unfinished materialization. In-memory graphs have nothing to flush.
    pub fn close(mut self) -> Result<(), String> {
        #[cfg(feature = "mmap")]
        if self.tree.materializing() {
            return Err("finish transaction materialization before close".to_owned());
        }
        self.clear_txn()
    }

    /// Refuses a rewrite or removal while this tree retains a failed commit for recovery.
    fn refuse_while_txn_poisoned(&self) -> Result<(), String> {
        self.refuse_if_detached()?;
        #[cfg(feature = "mmap")]
        if self.txn_poisoned() {
            return Err("the txn journal keeps a failed commit; reopen the graph first".to_owned());
        }
        self.named
            .iter()
            .try_for_each(|(_, g)| g.refuse_while_txn_poisoned())
    }

    /// Whether the shared tree or this journal currently refuses durable writes.
    #[cfg(feature = "mmap")]
    fn txn_poisoned(&self) -> bool {
        self.tree.poisoned() || self.txn.as_ref().is_some_and(TxnJournal::poisoned)
    }

    /// Checks the shared write state and this handle's layout generation.
    #[cfg(feature = "mmap")]
    fn begin_durable_write(&self) -> Result<(), String> {
        self.refuse_if_detached()?;
        if self.txn_poisoned() {
            return Err(
                "durable write refused: the txn journal keeps a failed commit; reopen the graph first"
                    .to_owned(),
            );
        }
        if let Some(dir) = self.wal.dir() {
            if let Some((replaced, at)) = self.tree.replaced_since(&dir, self.generation) {
                return Err(format!(
                    "durable write refused: this handle's directory {} is stale at layout generation {} (the handle was opened at {}) because {} was replaced or removed; this handle no longer refers to the current layout.",
                    dir.display(),
                    at,
                    self.generation,
                    replaced.display()
                ));
            }
        }
        Ok(())
    }

    /// Refuses further tree writes after a durable operation returns an error.
    #[cfg(feature = "mmap")]
    fn freeze_on_err<T>(&self, result: Result<T, String>, what: &str) -> Result<T, String> {
        match result {
            Ok(v) => Ok(v),
            Err(e) => {
                self.tree.poison();
                Err(format!(
                    "{} failed; the store is frozen until it is reopened: {}",
                    what, e
                ))
            }
        }
    }

    /// Shares this tree state with every named graph recursively.
    #[cfg(feature = "mmap")]
    fn share_tree(&mut self) {
        let tree = std::sync::Arc::clone(&self.tree);
        let generation = tree.generation();
        self.generation = generation;
        for (_, sub) in &mut self.named {
            sub.tree = std::sync::Arc::clone(&tree);
            sub.generation = generation;
            sub.share_tree();
        }
    }

    /// Retains a committed frame for recovery and refuses subsequent durable writes
    /// throughout the shared tree. In-memory graphs have no journal.
    pub fn poison_txn(&mut self) {
        #[cfg(feature = "mmap")]
        if let Some(j) = &mut self.txn {
            j.poisoned = true;
            // All children share this write-refusal flag.
            self.tree.poison();
        }
    }

    /// (review 1593) DURABLY empties this graph's default-graph content while
    /// PRESERVING its directory / WAL association — the durable replacement for
    /// `*graph = empty_graph()` on a directory-backed graph (where the latter dropped the WAL
    /// and a reopen restored the old on-disk base). For a directory-backed graph the current
    /// triples are retracted through [`apply_delta`](Self::apply_delta), so the deletions are
    /// covered by `apply_delta`'s durability contract and survive a crash/reopen; for an in-memory
    /// graph it clears the store overlay in place (no WAL to keep). Named graphs are untouched.
    pub fn clear_default_durable(&mut self) -> Result<(), String> {
        self.refuse_if_detached()?;
        #[cfg(feature = "mmap")]
        self.wal.refuse_if_poisoned("a durable clear")?;
        #[cfg(feature = "mmap")]
        if self.wal.is_durable() {
            // Retract every current default-graph triple as a WAL-logged delete batch.
            let triples: Vec<[Term; 3]> = {
                let scan = self.store.scan(&[None, None, None]);
                scan.rows
                    .iter()
                    .map(|r| {
                        let spo = scan.to_spo(r);
                        [self.dict.term(spo[0]), self.dict.term(spo[1]), self.dict.term(spo[2])]
                    })
                    .collect()
            };
            if !triples.is_empty() {
                self.apply_delta(&[], &triples)?;
            }
            return Ok(());
        }
        // In-memory graph: no WAL/dir to preserve — clear the store content in place. The
        // dictionary is intentionally kept (ids stay stable; the empty store references none).
        self.store = TripleStore::from_triples(Vec::new());
        Ok(())
    }

    /// (sq-glw2) DURABLY empties an EXISTING named sub-graph (CLEAR GRAPH `<g>` /
    /// CLEAR NAMED of `name`) while PRESERVING the sub-graph's slot, directory and per-graph
    /// WAL association — the durable replacement for `self.named[i].1 = empty_graph()`, which
    /// (on a directory-backed parent) dropped the sub-graph's WAL/dir so the clear only became
    /// durable at the next compaction. The retraction routes through the sub-graph's own
    /// [`clear_default_durable`](Self::clear_default_durable), so for a directory-backed
    /// sub-graph the deletions follow `apply_delta`'s durability contract and
    /// survive a crash/reopen; the manifest is untouched (the slot stays). Returns `true` if a
    /// matching named graph existed (and was emptied), `false` if it was absent — the caller
    /// keeps the SPARQL CLEAR no-op-on-absent semantics. An in-memory parent's sub-graph just
    /// clears its store in place (no WAL to keep), identical to the old behaviour. Available in
    /// every build — the durability only kicks in for a directory-backed sub-graph (the in-memory
    /// path of [`clear_default_durable`](Self::clear_default_durable) is a plain store clear).
    pub fn clear_named_durable(&mut self, name: &Term) -> Result<bool, String> {
        // Hold the reentrant tree permit through validation, logging and materialization.
        #[cfg(feature = "mmap")]
        let tree = std::sync::Arc::clone(&self.tree);
        #[cfg(feature = "mmap")]
        let _permit = tree.write_permit();
        match self.named_graph_index(name) {
            Some(i) => {
                self.refuse_while_txn_poisoned()?;
                self.named[i].1.clear_default_durable()?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Durably removes the named graph and its manifest entry.
    ///
    /// Survivors keep their slots. Detached entries remain declared until explicitly dropped.
    /// Within a committed journal frame, manifest publication waits until checkpoint;
    /// the synced frame covers recovery in the meantime.
    /// Writable opens clean undeclared residue after validating the complete declared layout.
    /// Returns false when no attached graph matches. A stale handle is detached from memory only.
    pub fn drop_named_durable(&mut self, name: &Term) -> Result<bool, String> {
        let Some(idx) = self.named_graph_index(name) else {
            return Ok(false);
        };
        // Hold the reentrant tree permit through validation, logging and materialization.
        #[cfg(feature = "mmap")]
        let tree = std::sync::Arc::clone(&self.tree);
        #[cfg(feature = "mmap")]
        let _permit = tree.write_permit();
        // Refused while this graph, or any named graph under it, refuses writes (a frozen named
        // graph would be re-saved from its view) or keeps a failed journal commit for the reopen.
        self.refuse_while_txn_poisoned()?;
        // Directory-backed parent: durably remove the sub-dir + manifest entry. For an in-memory
        // parent (or a non-mmap build) fall through to the plain in-memory entry removal below.
        #[cfg(feature = "mmap")]
        self.wal.refuse_if_poisoned("a named-graph drop")?;
        #[cfg(feature = "mmap")]
        if let Some(dir) = self.wal.dir() {
            return self.drop_named_durable_dir(idx, &dir);
        }
        self.remove_named_at(idx);
        Ok(true)
    }

    /// Validates and commits a durable named-graph drop.
    ///
    /// A stale child is removed from memory only; the current layout stays intact.
    #[cfg(feature = "mmap")]
    fn drop_named_durable_dir(
        &mut self,
        idx: usize,
        dir: &std::path::Path,
    ) -> Result<bool, String> {
        self.begin_durable_write()?;
        let named_dir = dir.join(NAMED_SUBDIR);
        let child = &self.named[idx].1;
        if child
            .wal
            .dir()
            .is_some_and(|path| child.tree.replaced_since(&path, child.generation).is_some())
        {
            self.remove_named_at(idx);
            return Ok(true);
        }
        if self.tree.materializing() {
            let child = &self.named[idx].1;
            let named_dir = dir.join(NAMED_SUBDIR);
            let slot = child.named_slot_in(&named_dir).ok_or("named graph has no durable slot")?;
            let live_bytes = self.named_index.manifest_entry_bytes
                - named_append::entry_bytes(&self.named[idx].0);
            self.tree.defer_drop(dir, slot, live_bytes).map_err(|e| e.to_string())?;
            self.remove_named_at(idx);
            return Ok(true);
        }
        self.tree.checkpoint().map_err(|e| e.to_string())?;
        let slot = match self.named[idx].1.wal.dir() {
            None => None,
            Some(_) => Some(self.named[idx].1.named_slot_in(&named_dir).ok_or_else(|| {
                format!(
                    "the named graph {} does not live in a slot of its own under {}, so this store cannot drop it",
                    self.named[idx].0,
                    named_dir.display()
                )
            })?),
        };
        let entries = self.named_slot_entries_skipping(&named_dir, Some(idx))?;
        let (_, removed) = self.remove_named_at(idx);
        drop(removed);
        let persisted = self.commit_named_drop(dir, slot, &entries);
        self.freeze_on_err(persisted, "dropping a named graph")?;
        Ok(true)
    }

    #[cfg(feature = "mmap")]
    fn commit_named_drop(
        &mut self,
        dir: &std::path::Path,
        slot: Option<u32>,
        entries: &[(u32, Term)],
    ) -> Result<(), String> {
        let named_dir = dir.join(NAMED_SUBDIR);
        if let Some(slot) = slot {
            check_named_container(&named_dir).map_err(|e| e.to_string())?;
            // Validate everything the drop will remove before committing the manifest.
            let removed = if entries.is_empty() {
                named_dir.clone()
            } else {
                named_dir.join(slot.to_string())
            };
            check_dir_tree_removable(&removed).map_err(|e| e.to_string())?;
        }
        self.publish_named_set(dir, &[], entries)
            .map_err(|e| e.to_string())?;
        let Some(slot) = slot else {
            return Ok(());
        };
        self.tree
            .record_replacement(&named_dir.join(slot.to_string()));
        remove_named_slot(&named_dir, slot).map_err(|e| e.to_string())?;
        if entries.is_empty() {
            self.tree.record_replacement(&named_dir);
            remove_dir_tree_checked(&named_dir).map_err(|e| e.to_string())?;
            fsync_dir(dir).map_err(|e| e.to_string())?;
        } else {
            fsync_dir(&named_dir).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn drop_all_named_durable(&mut self) -> Result<(), String> {
        if self.named.is_empty() {
            return Ok(());
        }
        #[cfg(feature = "mmap")]
        let tree = std::sync::Arc::clone(&self.tree);
        #[cfg(feature = "mmap")]
        let _permit = tree.write_permit();
        #[cfg(feature = "mmap")]
        {
            self.wal.refuse_if_poisoned("a batch named-graph drop")?;
            self.begin_durable_write()?;
        }
        self.refuse_while_txn_poisoned()?;
        #[cfg(feature = "mmap")]
        if self.tree.materializing() && self.wal.is_durable() {
            let names: Vec<_> = self.named.iter().map(|(n, _)| n.clone()).collect();
            for name in names { self.drop_named_durable(&name)?; }
            return Ok(());
        }
        #[cfg(feature = "mmap")]
        self.tree.checkpoint().map_err(|e| e.to_string())?;
        self.named.clear();
        self.named_changed();
        #[cfg(feature = "mmap")]
        if let Some(dir) = self.wal.dir() {
            let persisted = self.commit_drop_all_named(&dir);
            return self.freeze_on_err(persisted, "dropping every named graph");
        }
        Ok(())
    }

    #[cfg(feature = "mmap")]
    fn commit_drop_all_named(&mut self, dir: &std::path::Path) -> Result<(), String> {
        let named_dir = dir.join(NAMED_SUBDIR);
        let removed = [
            named_dir.clone(),
            staging_sibling(&named_dir, "drop-new"),
            staging_sibling(&named_dir, "drop-old"),
        ];
        for path in &removed {
            check_dir_tree_removable(path).map_err(|e| e.to_string())?;
        }
        publish_named_manifest(dir, &[], &[], self.next_slot).map_err(|e| e.to_string())?;
        self.tree.record_replacement(&named_dir);
        for path in &removed {
            remove_dir_tree_checked(path).map_err(|e| e.to_string())?;
        }
        fsync_dir(dir).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn apply_delta_nquads(&mut self, inserts: &str, deletes: &str) -> Result<(), String> {
        #[cfg(feature = "mmap")]
        let tree = std::sync::Arc::clone(&self.tree);
        #[cfg(feature = "mmap")]
        let _permit = tree.write_permit();
        use oxrdf::GraphName;
        self.refuse_if_detached()?;
        type Slot = Option<Term>;
        type SlotDelta = (Slot, Vec<[Term; 3]>, Vec<[Term; 3]>);
        fn parse(text: &str) -> Result<Vec<(Slot, [Term; 3])>, String> {
            let mut out = Vec::new();
            for q in NQuadsParser::new().for_slice(text.as_bytes()) {
                let q = q.map_err(|e| e.to_string())?;
                let slot = match q.graph_name {
                    GraphName::DefaultGraph => None,
                    GraphName::NamedNode(n) => Some(Term::NamedNode(n)),
                    GraphName::BlankNode(b) => Some(Term::BlankNode(b)),
                };
                out.push((slot, [subject_term(&q.subject), Term::NamedNode(q.predicate), q.object]));
            }
            Ok(out)
        }
        let mut slots: Vec<SlotDelta> = Vec::new();
        for (is_insert, items) in [(false, parse(deletes)?), (true, parse(inserts)?)] {
            for (slot, t) in items {
                let entry = match slots.iter_mut().find(|(s, _, _)| *s == slot) {
                    Some(e) => e,
                    None => {
                        slots.push((slot, Vec::new(), Vec::new()));
                        slots.last_mut().expect("just pushed")
                    }
                };
                if is_insert {
                    entry.1.push(t);
                } else {
                    entry.2.push(t);
                }
            }
        }
        for (slot, ins, del) in slots {
            match slot {
                None => self.apply_delta(&ins, &del)?,
                Some(name) => {
                    if let Some(i) = self.named_graph_index(&name) {
                        self.named[i].1.apply_delta(&ins, &del)?;
                    } else if !ins.is_empty() {
                        let i = self.ensure_named(&name)?;
                        self.named[i].1.apply_delta(&ins, &[])?;
                    } // deletes against an absent graph: no-op
                }
            }
        }
        Ok(())
    }

    #[cfg(feature = "mmap")]
    fn create_durable_named(
        &mut self,
        dir: &std::path::Path,
        mut entries: Vec<(u32, Term)>,
        name: &Term,
    ) -> Result<Graph, String> {
        let named_dir = dir.join(NAMED_SUBDIR);
        std::fs::create_dir_all(&named_dir).map_err(|e| e.to_string())?;
        let slot = self.claim_named_slot(&named_dir)?;
        let sub_dir = named_dir.join(slot.to_string());
        let empty = Graph::from_parts(Dict::new(), Vec::new());
        empty
            .save_unlocked(&sub_dir, Role::Child)
            .map_err(|e| e.to_string())?;
        entries.push((slot, name.clone()));
        self.publish_named_set(dir, &[&sub_dir], &entries)
            .map_err(|e| e.to_string())?;
        Graph::open_dir(&sub_dir, self.lock.clone(), true, Role::Child).map_err(|e| e.to_string())
    }

    #[cfg(feature = "mmap")]
    fn named_slot_entries(&self, named_dir: &std::path::Path) -> Result<Vec<(u32, Term)>, String> {
        self.named_slot_entries_skipping(named_dir, None)
    }

    #[cfg(feature = "mmap")]
    fn named_slot_entries_skipping(
        &self,
        named_dir: &std::path::Path,
        skip: Option<usize>,
    ) -> Result<Vec<(u32, Term)>, String> {
        let dir = named_dir.parent().ok_or("named directory has no parent")?;
        let mut entries = read_named_manifest(dir)
            .map_err(|e| e.to_string())?
            .map(|m| m.entries)
            .unwrap_or_default();
        let declared: std::collections::HashMap<u32, &Term> =
            entries.iter().map(|(slot, name)| (*slot, name)).collect();
        #[cfg(not(test))]
        let mut seen: std::collections::HashMap<u32, &Term> =
            std::collections::HashMap::with_capacity(self.named.len());
        #[cfg(test)]
        let mut seen: std::collections::HashMap<u32, &Term, _> =
            std::collections::HashMap::with_capacity_and_hasher(
                self.named.len(),
                layout_cost::CountHashes,
            );
        let mut removed_slot = None;
        for (i, (name, sub)) in self.named.iter().enumerate() {
            let slot = sub.named_slot_in(named_dir).ok_or_else(|| {
                format!(
                    "the named graph {name} does not live in a slot of its own under {}",
                    named_dir.display()
                )
            })?;
            let path = named_dir.join(slot.to_string());
            if sub.tree.replaced_since(&path, sub.generation).is_some() {
                return Err(format!(
                    "the named graph {name} refers to a replaced directory {}",
                    path.display()
                ));
            }
            if let Some(other) = seen.insert(slot, name) {
                return Err(format!(
                    "two named graphs claim slot {slot} of {}: {other} and {name}",
                    named_dir.display()
                ));
            }
            if declared.get(&slot).copied() != Some(name) {
                return Err(format!(
                    "the named graph {name} is not declared at {}",
                    path.display()
                ));
            }
            if Some(i) == skip {
                removed_slot = Some(slot);
            }
        }
        if let Some(slot) = removed_slot {
            entries.retain(|(id, _)| *id != slot);
        }
        Ok(entries)
    }

    #[cfg(feature = "mmap")]
    fn named_slot_in(&self, named_dir: &std::path::Path) -> Option<u32> {
        let dir = self.wal.dir()?;
        if dir.parent() != Some(named_dir) {
            return None;
        }
        parse_slot_name(dir.file_name()?.to_str()?)
    }

    #[cfg(feature = "mmap")]
    fn publish_named_set(
        &self,
        dir: &std::path::Path,
        trees: &[&std::path::Path],
        entries: &[(u32, Term)],
    ) -> std::io::Result<()> {
        publish_named_manifest(dir, trees, entries, self.next_slot)
    }

    #[cfg(feature = "mmap")]
    fn claim_named_slot(&mut self, named_dir: &std::path::Path) -> Result<u32, String> {
        loop {
            let slot = self.next_slot;
            self.next_slot = slot.checked_add(1).ok_or_else(|| NO_SLOT_LEFT.to_owned())?;
            let path = named_dir.join(slot.to_string());
            match fault_point("reserve-slot", &path).and_then(|()| std::fs::create_dir(&path)) {
                Ok(()) => return Ok(slot),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(format!(
                        "could not reserve named-graph slot {} under {}: {}",
                        slot,
                        named_dir.display(),
                        e
                    ))
                }
            }
        }
    }

    pub fn ensure_named(&mut self, name: &Term) -> Result<usize, String> {
        if let Some(i) = self.named_graph_index(name) {
            return Ok(i);
        }
        self.refuse_if_detached()?;
        #[cfg(feature = "mmap")]
        let tree = std::sync::Arc::clone(&self.tree);
        #[cfg(feature = "mmap")]
        let _permit = tree.write_permit();
        #[cfg(feature = "mmap")]
        self.wal.refuse_if_poisoned("a named-graph create")?;
        #[cfg(feature = "mmap")]
        if let Some(dir) = self.wal.dir() {
            self.begin_durable_write()?;
            if self.tree.materializing() {
                let named_dir = dir.join(NAMED_SUBDIR);
                std::fs::create_dir_all(&named_dir).map_err(|e| e.to_string())?;
                let slot = self.claim_named_slot(&named_dir)?;
                let sub_dir = named_dir.join(slot.to_string());
                let mut g = Graph::new();
                g.wal = WriteState::Durable(Wal::new(&sub_dir, false));
                // The WAL-only marker already makes older readers refuse this slot.
                g.txn = Some(TxnJournal::new(&sub_dir, true));
                g.tree = std::sync::Arc::clone(&self.tree);
                g.generation = self.tree.generation();
                g.lock = self.lock.clone();
                let live_bytes =
                    self.named_index.manifest_entry_bytes + named_append::entry_bytes(name);
                let created = self.tree.defer_create(&dir, slot, name, live_bytes);
                self.freeze_on_err(created.map_err(|e| e.to_string()), "creating a named graph")?;
                self.push_named(name.clone(), g);
                return Ok(self.named.len() - 1);
            }
            self.tree.checkpoint().map_err(|e| e.to_string())?;
            let entries = self.named_slot_entries(&dir.join(NAMED_SUBDIR))?;
            if entries.iter().any(|(_, declared)| declared == name) {
                return Err(format!(
                    "the named graph {name} is already declared but is not attached"
                ));
            }
            let created = self.create_durable_named(&dir, entries, name);
            let mut g = self.freeze_on_err(created, "creating a named graph")?;
            g.tree = std::sync::Arc::clone(&self.tree);
            g.share_tree();
            self.push_named(name.clone(), g);
            return Ok(self.named.len() - 1);
        }
        self.push_named(name.clone(), Graph::from_parts(Dict::new(), Vec::new()));
        Ok(self.named.len() - 1)
    }

    /// The in-memory half of [`apply_delta`](Self::apply_delta) (no WAL append) — also
    /// the target the WAL replays into on [`open`](Self::open).
    fn apply_delta_mem(&mut self, inserts: &[[Term; 3]], deletes: &[[Term; 3]]) {
        let old_len = self.dict.len();
        // A delete only matters if every term resolves — otherwise the triple cannot be
        // present, and deleting must NOT intern the (absent) terms.
        let del_ids: Vec<[Id; 3]> = deletes
            .iter()
            .filter_map(|[s, p, o]| Some([self.id_of(s)?, self.id_of(p)?, self.id_of(o)?]))
            .collect();
        let ins_ids: Vec<[Id; 3]> = inserts
            .iter()
            .map(|[s, p, o]| [self.dict.intern(s), self.dict.intern(p), self.dict.intern(o)])
            .collect();
        // Keep the numeric- and temporal-filter caches covering the grown dictionary.
        self.numerics.extend_for(&self.dict, old_len);
        self.temporals.extend_for(&self.dict, old_len);
        // Dictionary IDs and lexical slices are append-only. Preserve
        // initialized exact cells and validate only new temporal IDs, using the
        // existing exclusive Graph borrow rather than a lookup-path lock.
        if let Some(cells) = self.exact_temporals.get_mut() {
            for i in old_len..self.dict.len() {
                let id = i as Id + 1;
                if self.temporals.lookup(id).is_none() { continue; }
                if let dict::TermParts::Lit { value, datatype, lang: None } = self.dict.term_parts(id) {
                    if let Some(cell) = temporal::ExactCacheCell::of_lit(value, datatype) {
                        cells.insert(id, cell);
                    }
                }
            }
        }
        // Interning and cache extension leave existing IDs unchanged. A safe precision
        // memo therefore needs to inspect only the suffix after its watermark. The
        // exclusive Graph borrow prevents queries from observing a stale safe verdict.
        // Unknown memos stay lazy; unsafe verdicts stay sticky even after deletion.
        if self.dict.len() != old_len {
            if self.decimal_needs_exact_comparison.load(std::sync::atomic::Ordering::Relaxed) & 3 == 1 {
                self.compute_decimal_needing_exact_comparison();
            }
            let _ = self.float_literal.compare_exchange(
                1,
                0,
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        self.store.apply_delta(&ins_ids, &del_ids);
    }

    /// Folds the delta-overlay into a REBUILT immutable base (the periodic compaction
    /// that keeps scans overlay-free). The dictionary is kept as-is — ids are stable;
    /// terms only referenced by deleted triples linger until a full reload (cheap, and
    /// it keeps compaction O(triples) with no re-interning). For a directory-backed
    /// graph the new base is persisted ATOMICALLY (written to a fresh sibling directory,
    /// then swapped in via rename) and the write-ahead log truncated. Small named graphs
    /// can reopen from a packed base with the same dictionary IDs. Explicit compaction
    /// also migrates eligible full child bases in a clean image when the outside
    /// lock is held, preserving the index encoding of bases that remain full.
    /// Staging refusals retain the overlay and log for retry.
    /// Refused while the txn journal is poisoned
    /// ([`Graph::poison_txn`]), as the new base would start a journal without its frame.
    pub fn compact(&mut self) -> Result<(), String> {
        // Hold the reentrant tree permit through validation, logging and materialization.
        #[cfg(feature = "mmap")]
        let tree = std::sync::Arc::clone(&self.tree);
        #[cfg(feature = "mmap")]
        let _permit = tree.write_permit();
        self.refuse_while_txn_poisoned()?;
        #[cfg(feature = "mmap")]
        self.wal.refuse_if_poisoned("a compaction")?;
        #[cfg(feature = "mmap")]
        self.begin_durable_write()?;
        // A directory-backed graph compacts its complete tree in one image swap.
        #[cfg(feature = "mmap")]
        if self.wal.is_durable() {
            let can_migrate_layout = self
                .lock
                .as_deref()
                .is_some_and(dir_lock::DirLock::holds_outside);
            let layout = if self.tree_has_overlay() || self.tree_has_sparse_slots() {
                Some(ImageLayout::Compact)
            } else if can_migrate_layout && self.tree_has_packable_full_child()? {
                Some(ImageLayout::Migrate)
            } else {
                None
            };
            if layout.is_some() {
                self.checkpoint_before_base_rewrite()
                    .map_err(|e| e.to_string())?;
            } else {
                self.tree.checkpoint().map_err(|e| e.to_string())?;
            }
            self.fold_forked_layers();
            return self.compact_tree_in_one_swap(layout);
        }
        #[cfg(feature = "mmap")]
        self.tree.checkpoint().map_err(|e| e.to_string())?;
        // Fold the structural-fork layers first (ids unchanged throughout): named
        // graphs recursively, then this graph's dictionary extension into a fresh
        // frozen base (so the NEXT fork is O(1) again) and the forked caches flat.
        // No-ops on a never-forked graph.
        for i in 0..self.named.len() {
            #[cfg(feature = "mmap")]
            let compacted = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.named[i].1.compact()
            })) {
                Ok(compacted) => compacted,
                Err(panic) => {
                    if self.named[i].1.is_frozen() {
                        self.detach("a named graph's directory swap panicked: drop this graph and re-open the directory");
                    }
                    std::panic::resume_unwind(panic);
                }
            };
            #[cfg(not(feature = "mmap"))]
            let compacted = self.named[i].1.compact();
            // A named graph whose swap froze it has lost its log: the root must not go on
            // writing (a named-graph drop would re-save the frozen graph's view and lose its
            // data), so it is frozen too.
            #[cfg(feature = "mmap")]
            if let Err(e) = &compacted {
                if self.named[i].1.is_frozen() {
                    self.detach(&format!(
                        "the swap of a named graph ({}) failed: {e}; drop this graph and re-open \
                         the directory",
                        self.named[i].0
                    ));
                }
            }
            compacted?;
        }
        if self.dict.is_forked() {
            self.dict = self.dict.compacted();
            let n = self.dict.len();
            let numerics = std::mem::replace(&mut self.numerics, NumData::Sparse(rustc_hash::FxHashMap::default()));
            self.numerics = numerics.fold(n);
            let temporals = std::mem::replace(&mut self.temporals, TempData::Sparse(rustc_hash::FxHashMap::default()));
            self.temporals = temporals.fold(n);
        }
        // Directory staging serializes the overlay directly. Keep it until publication
        // succeeds, so another attempt still has the complete pending state.
        #[cfg(feature = "mmap")]
        if self.store.has_overlay() {
            if let Some(dir) = self.persist_dir() {
                return self.persist_swap(&dir, ImageLayout::Compact);
            }
        }
        if self.store.has_overlay() {
            let triples: Vec<[Id; 3]> = {
                let scan = self.store.scan(&[None, None, None]);
                scan.rows.iter().map(|r| scan.to_spo(r)).collect()
            };
            self.store = TripleStore::from_triples(triples);
        } else {
            // Nothing pending: for a directory-backed graph just discard the (no-op) log.
            #[cfg(feature = "mmap")]
            if let Some(w) = self.wal.log_mut() {
                let result = w.truncate().map_err(|e| e.to_string());
                self.freeze_on_err(result, "a WAL truncate")?;
            }
            return Ok(());
        }
        let triples: Vec<[Id; 3]> = {
            let scan = self.store.scan(&[None, None, None]);
            scan.rows.iter().map(|r| scan.to_spo(r)).collect()
        };
        self.store = TripleStore::from_triples(triples);
        Ok(())
    }

    /// Compacts a directory-backed graph tree with one base-image swap.
    #[cfg(feature = "mmap")]
    fn compact_tree_in_one_swap(&mut self, layout: Option<ImageLayout>) -> Result<(), String> {
        let Some(layout) = layout else {
            if let Some(w) = self.wal.log_mut() {
                let result = w.truncate().map_err(|e| e.to_string());
                self.freeze_on_err(result, "a WAL truncate")?;
            }
            for (_, sub) in &mut self.named {
                if let Some(w) = sub.wal.log_mut() {
                    let result = w.truncate().map_err(|e| e.to_string());
                    if let Err(e) = result {
                        self.tree.poison();
                        return Err(format!("a WAL truncate failed; the store is frozen: {e}"));
                    }
                }
            }
            return Ok(());
        };
        self.persist_swap(&self.persist_dir().expect("durable graph"), layout)
    }

    /// Fold this graph's structural-fork layers — the dictionary extension into a fresh frozen
    /// base (so the NEXT fork is O(1) again) and the forked caches flat, ids unchanged
    /// throughout. A no-op on a never-forked graph.
    #[cfg(feature = "mmap")]
    fn fold_forked_layers(&mut self) {
        if self.dict.is_forked() {
            self.dict = self.dict.compacted();
            let n = self.dict.len();
            let numerics = std::mem::replace(
                &mut self.numerics,
                NumData::Sparse(rustc_hash::FxHashMap::default()),
            );
            self.numerics = numerics.fold(n);
            let temporals = std::mem::replace(
                &mut self.temporals,
                TempData::Sparse(rustc_hash::FxHashMap::default()),
            );
            self.temporals = temporals.fold(n);
        }
    }

    /// (sq-ycle) Whether THIS graph or any named graph beneath it holds a pending delta
    /// overlay — i.e. whether a compaction of the tree has anything to fold.
    #[cfg(feature = "mmap")]
    fn tree_has_overlay(&self) -> bool {
        self.store.has_overlay() || self.named.iter().any(|(_, sub)| sub.tree_has_overlay())
    }

    /// Whether a whole-tree rewrite can reclaim dropped named slots, including trailing ones.
    #[cfg(feature = "mmap")]
    fn tree_has_sparse_slots(&self) -> bool {
        self.next_slot as usize != self.named.len()
            || self.named.iter().any(|(_, sub)| sub.tree_has_sparse_slots())
    }

    #[cfg(feature = "mmap")]
    fn tree_has_packable_full_child(&self) -> Result<bool, String> {
        if self.wal.log().is_some_and(|w| w.full_child)
            && child_base::can_pack(self).map_err(|e| e.to_string())?
        {
            return Ok(true);
        }
        for (_, sub) in &self.named {
            if sub.tree_has_packable_full_child()? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// (sq-x32t) ROLLBACK-SAFE on-disk swap shared by [`compact`](Self::compact) and
    /// [`vacuum`](Self::vacuum): persist `self`'s CURRENT in-memory image as the new durable base
    /// at `dir`, atomically, truncating the old WAL. Factored out of `compact` (review 1593) so
    /// the erasure-grade vacuum reuses the exact same crash-safe machinery.
    ///
    /// The two-rename swap has a window where the canonical `dir` does not exist (between the two
    /// renames); a crash there must NOT lose the dataset. We:
    ///
    ///   1. write the new base to `<dir>.compact-new` and fsync the DIRECTORY (so its existence +
    ///      contents are durable before it can become canonical); the staging directory is made
    ///      under a scratch name and carries a staging record from before it has that name, so
    ///      recovery only ever acts on a staging directory this store's swap made;
    ///   2. rename `dir` -> `<dir>.compact-old`, fsync the parent (the rename is durable);
    ///   3. rename `<dir>.compact-new` -> `dir`, fsync the parent.
    ///
    /// If a crash interrupts the swap, [`recover_compaction`] (run on every [`open`](Self::open))
    /// deterministically completes or rolls it back from the surviving sibling. The graph is then
    /// re-opened from the new base with a fresh, empty WAL.
    #[cfg(feature = "mmap")]
    fn persist_swap(&mut self, dir: &std::path::Path, layout: ImageLayout) -> Result<(), String> {
        // The shared crash-safe swap, writing `self`'s CURRENT image as the new base, then
        // adopting the re-opened directory-backed graph in place. (sq-ft7u)
        debug_assert_eq!(self.persist_dir().as_deref(), Some(dir));
        self.publish_staged_base_or_freeze(|this, new_dir, role| this.save_image(new_dir, role, layout))
            .map_err(|e| e.to_string())
    }

    /// (sq-ft7u) PUBLIC crash-safe RESTORE-INTO-DURABLE seam. Atomically REPLACE the
    /// durable contents of the directory-backed store at `dir` with `fresh`'s image, reusing the
    /// EXACT same rollback-safe two-rename protocol as the internal compaction swap (the helper
    /// `persist_swap` also calls — there is one crash-safe swap implementation, not two). Returns
    /// the directory-backed [`Graph`] re-opened memory-mapped from the new base (a fresh, empty
    /// WAL), so the caller's subsequent updates WAL-append to the restored store.
    ///
    /// This is the durable counterpart to the server's online in-memory restore: the caller imports
    /// (and thus FULLY validates) the backup artifact into `fresh` BEFORE calling this, so the swap
    /// only ever runs over a known-good image.
    ///
    /// CRASH-SAFETY + FAIL-CLOSED. The protocol is: write `fresh`'s image to `<dir>.compact-new`
    /// and fsync that directory (durable before it can become canonical); rename `dir` ->
    /// `<dir>.compact-old` (parent fsync); rename `<dir>.compact-new` -> `dir` (parent fsync);
    /// re-open memory-mapped from the new base; drop `<dir>.compact-old`. There is a window where
    /// the canonical `dir` does not exist (between the two renames); a crash there is HEALED
    /// deterministically on the next `open` (which runs the compaction recovery from the surviving
    /// `.compact-new` / `.compact-old` sibling), so `dir` ends up old-or-new — NEVER corrupt or
    /// partially written. If anything fails BEFORE the first rename (e.g. writing the new base),
    /// `dir` is untouched: the old durable store survives intact.
    ///
    /// PRECONDITION (caller's responsibility): NO other handle may be mutating `dir` (WAL-appending)
    /// concurrently — the caller must quiesce the durable writer that owns `dir` before invoking
    /// this, exactly as the in-process compaction swap runs only on the single writer thread.
    ///
    /// `dir` is locked ([`dir_lock`]) for the swap and the returned graph holds the lock: so no
    /// graph may be open from `dir` meanwhile (`WouldBlock`). To restore the directory of a
    /// graph that is open, use [`restore_in_place`](Self::restore_in_place).
    #[cfg(feature = "mmap")]
    pub fn restore_into_durable(dir: &std::path::Path, fresh: Graph) -> std::io::Result<Graph> {
        fresh
            .refuse_while_txn_poisoned()
            .map_err(std::io::Error::other)?;
        fresh.tree.checkpoint()?;
        let owned = claim_store(dir, Claim::Write, |_, _| Ok(()))?;
        swap_dir_to_new_base(&owned.dir, Some(owned.lock), |new_dir, role| {
            fresh.save_unlocked(new_dir, role)
        })
        .map_err(std::io::Error::from)
    }

    /// [`restore_into_durable`](Self::restore_into_durable) for the directory this graph was
    /// opened from, under the lock it holds: this graph becomes the restored one.
    ///
    /// A failure part-way through the swap is recovered at once, under the lock this graph
    /// holds: when that completes the swap the restore succeeded (`Ok`, this graph is the
    /// restored one); when it rolls the swap back the error is returned and this graph keeps
    /// writing to the old store (re-opened from it, when the swap had got as far as releasing
    /// its files). The directory is never lost. Only when neither works is this graph frozen
    /// ([`is_frozen`](Self::is_frozen)): every later write refused (an error, never a silently
    /// dropped update); drop it and re-open the directory.
    #[cfg(feature = "mmap")]
    pub fn restore_in_place(&mut self, fresh: Graph) -> std::io::Result<()> {
        self.refuse_while_txn_poisoned()
            .map_err(std::io::Error::other)?;
        fresh
            .refuse_while_txn_poisoned()
            .map_err(std::io::Error::other)?;
        fresh.tree.checkpoint()?;
        self.publish_staged_base_or_freeze(|_, new_dir, role| fresh.save_unlocked(new_dir, role))
    }

    #[cfg(feature = "mmap")]
    fn checkpoint_before_base_rewrite(&self) -> std::io::Result<()> {
        let validated: std::io::Result<()> = (|| {
            if let Some(dir) = self.persist_dir() {
                if read_store_marker(&dir)?.unwrap_or(Role::Root) == Role::Root {
                    refuse_swap_without_outside_lock(&dir, self.lock.as_deref())?;
                }
                refuse_foreign_descendants(&dir)?;
                let id = read_marker(&dir)?.and_then(|marker| marker.id);
                let _staging_locks = (
                    lock_staging(&staging_path(&dir, "compact-new"))?,
                    lock_staging(&staging_path(&dir, "compact-old"))?,
                );
                for kind in ["compact-new", "compact-old"] {
                    check_staging_owner(&staging_path(&dir, kind), kind, id.as_deref(), &dir)?;
                }
            }
            Ok(())
        })();
        if validated.is_err() {
            self.tree.checkpoint_on_drop.store(false, std::sync::atomic::Ordering::Release);
        }
        validated?;
        self.tree.checkpoint()
    }

    /// Publish a staged base, or freeze: replace this directory-backed graph's base with the
    /// image `write_new_base` writes into the staging directory it is handed (given this graph,
    /// to write its own image, and the store's role for its marker), through the crash-safe
    /// swap, keeping this graph's lock. Once the new base is staged, the graph releases every
    /// file it has in the directory (its maps, its logs, its named graphs), since Windows refuses
    /// to rename a directory with a file in it open or mapped; any other holder of those files
    /// (a fork, a snapshot, a named graph taken out of `named`) makes the rename fail there.
    /// Until the swap ends the graph is an empty placeholder that holds the lock and refuses
    /// writes (so a panic in between leaves nothing writable behind).
    ///
    /// On failure, the interrupted swap is recovered at once, under the lock this graph holds
    /// ([`recover_compaction`]), and the graph re-opened writable from what that leaves: the
    /// old store (rolled back; the error is returned) or the new one (the swap completed; `Ok`).
    /// Only when that fails too is the graph frozen: every later write refused, never applied
    /// in memory only ([`is_frozen`](Self::is_frozen)), and re-opened read-only from what the
    /// directory holds, its logs replayed in memory so it reads as a re-open would, or empty if
    /// nothing opens.
    #[cfg(feature = "mmap")]
    fn publish_staged_base_or_freeze<F>(&mut self, write_new_base: F) -> std::io::Result<()>
    where
        F: FnOnce(&Graph, &std::path::Path, Role) -> std::io::Result<()>,
    {
        self.checkpoint_before_base_rewrite()?;
        let dir = self.persist_dir().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "the graph is not directory-backed")
        })?;
        let lock = self.lock.clone();
        let staged = {
            let this: &Graph = self;
            stage_new_base(&dir, lock.as_deref(), |new_dir, role| write_new_base(this, new_dir, role))
        };
        let staged = match staged {
            Ok(staged) => staged,
            // Nothing in the directory changed, and this graph still holds all of it.
            Err(failure) => return Err(failure.error),
        };
        let role = staged.role;
        let tree = std::sync::Arc::clone(&self.tree);
        tree.record_tree_replacement(&dir);
        // Release every file this graph has in the directory; the placeholder keeps the lock.
        *self = Graph::frozen_placeholder(
            lock.clone(),
            format!(
                "a swap of {} did not finish: drop this graph and re-open the directory",
                dir.display()
            ),
        );
        self.tree = std::sync::Arc::clone(&tree);
        let published = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            staged.publish(lock.clone())
        }));
        let published = match published {
            Ok(result) => result,
            Err(panic) => {
                tree.poison();
                std::panic::resume_unwind(panic);
            }
        };
        let failure = match published {
            Ok(mut reopened) => {
                reopened.tree = std::sync::Arc::clone(&tree);
                reopened.share_tree();
                *self = reopened;
                return Ok(());
            }
            Err(failure) => failure,
        };
        match Graph::reopen_after_failed_swap(&dir, &lock, role) {
            Ok((mut reopened, recovered)) => {
                reopened.tree = std::sync::Arc::clone(&tree);
                reopened.share_tree();
                *self = reopened;
                if recovered == Recovered::Completed {
                    Ok(())
                } else {
                    Err(failure.error)
                }
            }
            Err(reopen) => {
                let mut frozen = Graph::open_dir(&dir, lock.clone(), false, role)
                    .and_then(|mut g| g.replay_logs_in_memory(&dir).map(|()| g))
                    .unwrap_or_else(|_| Graph::frozen_placeholder(lock.clone(), String::new()));
                frozen.detach(&format!(
                    "a swap of {} failed ({}), and re-opening it after recovering the swap failed \
                     too ({reopen}): drop this graph and re-open the directory",
                    dir.display(),
                    failure.error
                ));
                frozen.tree = tree;
                frozen.tree.poison();
                *self = frozen;
                Err(failure.error)
            }
        }
    }

    /// After a failed swap of `dir`: recover it under `lock` ([`recover_compaction`], which
    /// completes the swap or rolls it back), make sure the lock holds the inside lock of what is
    /// now at `dir` (a root store's), and open it writable. Returns what recovery did.
    #[cfg(feature = "mmap")]
    fn reopen_after_failed_swap(
        dir: &std::path::Path,
        lock: &Option<std::sync::Arc<dir_lock::DirLock>>,
        role: Role,
    ) -> std::io::Result<(Graph, Recovered)> {
        let recovered = recover_compaction(dir)?;
        if role == Role::Root {
            if let Some(lock) = lock {
                lock.ensure_inside()?;
            }
        }
        let reopened = Graph::open_dir(dir, lock.clone(), true, role)?;
        Ok((reopened, recovered))
    }

    /// An empty graph that holds `lock` and refuses every write, saying `why`: what a graph is
    /// while a swap of its directory runs, and what is left when nothing can be re-opened.
    #[cfg(feature = "mmap")]
    fn frozen_placeholder(lock: Option<std::sync::Arc<dir_lock::DirLock>>, why: String) -> Graph {
        let mut g = Graph::new();
        g.lock = lock;
        g.wal = WriteState::Poisoned;
        g.detached = Some(Detached { why, frozen: true });
        g
    }

    /// Applies what the logs of the store in `dir` (opened read-only into this graph, and its
    /// named graphs, each from `named/<i>`) hold, in memory only, without changing a byte on
    /// disk. Used by shared readers and frozen views.
    #[cfg(feature = "mmap")]
    fn replay_logs_in_memory(&mut self, dir: &std::path::Path) -> std::io::Result<()> {
        self.replay_wal_in_memory(dir)?;
        if let Some(manifest) = read_named_manifest(dir)? {
            for ((_, sub), (slot, _)) in self.named.iter_mut().zip(manifest.entries) {
                sub.replay_logs_in_memory(&dir.join(NAMED_SUBDIR).join(slot.to_string()))?;
            }
        }
        for op in TxnJournal::read(dir, LogReplay::ReadOnly)?.0 {
            let (insert, slot, triple) = match op {
                TxnOp::Insert { slot, triple } => (true, slot, Some(triple)),
                TxnOp::Delete { slot, triple } => (false, slot, Some(triple)),
                TxnOp::Create(name) => (true, Some(name), None),
                TxnOp::Drop(name) => {
                    self.named.retain(|(n, _)| *n != name);
                    self.named_changed();
                    continue;
                }
            };
            let target = match slot {
                None => &mut *self,
                Some(name) => match self.named_graph_index(&name) {
                    Some(i) => &mut self.named[i].1,
                    None if insert => {
                        let mut sub = Graph::new();
                        sub.detached = self.detached.clone();
                        self.push_named(name, sub);
                        &mut self.named.last_mut().expect("just pushed").1
                    }
                    None => continue,
                },
            };
            if let Some(t) = triple {
                if insert {
                    target.apply_delta_mem(&[t], &[]);
                } else {
                    target.apply_delta_mem(&[], &[t]);
                }
            }
        }
        Ok(())
    }

    /// The per-graph half of [`replay_logs_in_memory`](Self::replay_logs_in_memory).
    #[cfg(feature = "mmap")]
    fn replay_wal_in_memory(&mut self, dir: &std::path::Path) -> std::io::Result<()> {
        for (insert, t) in Wal::read(dir, LogReplay::ReadOnly)? {
            if insert {
                self.apply_delta_mem(&[t], &[]);
            } else {
                self.apply_delta_mem(&[], &[t]);
            }
        }
        Ok(())
    }

    /// Refuse every later write to this graph and its named graphs, saying `why`: it is frozen
    /// ([`is_frozen`](Self::is_frozen)).
    #[cfg(feature = "mmap")]
    fn detach(&mut self, why: &str) {
        self.detached = Some(Detached {
            why: why.to_owned(),
            frozen: true,
        });
        for (_, sub) in &mut self.named {
            sub.detach(why);
        }
    }

    /// Whether a failed or panicking directory swap froze this graph (a compaction, vacuum or restore whose
    /// swap failed and could not be recovered at once; see
    /// [`restore_in_place`](Self::restore_in_place)): it refuses every write, and what it reads
    /// is what the directory held when it froze (its logs applied in memory), or an empty
    /// placeholder when that could not be opened or a panic interrupted the swap. A caller serving it should report it as failed rather than go
    /// on serving it: drop it and re-open the directory. `false` for a graph opened read-only
    /// (which refuses writes too, [`check_writable`](Self::check_writable)), and always `false`
    /// without the `mmap` feature.
    pub fn is_frozen(&self) -> bool {
        #[cfg(feature = "mmap")]
        {
            if self.tree.poisoned() || matches!(self.wal, WriteState::Poisoned) {
                return true;
            }
            if let Some(d) = &self.detached {
                return d.frozen;
            }
        }
        false
    }

    /// TEST hook: freeze this graph as a failed directory swap that could not be recovered
    /// does ([`is_frozen`](Self::is_frozen)), saying `why`, so a crate serving graphs can test
    /// how it reports one (a real freeze needs a filesystem failure part-way through a swap).
    #[cfg(feature = "mmap")]
    #[doc(hidden)]
    pub fn freeze_for_test(&mut self, why: &str) {
        self.detach(why);
    }

    /// `Err` when this graph refuses writes: it was opened read-only (`Graph::open_read_only`),
    /// a failed directory swap froze it ([`is_frozen`](Self::is_frozen)), or its tree has a
    /// committed journal frame that is not materialized yet. A caller that
    /// replaces a graph with a rebuilt copy (an update or reasoning pass that returns a new
    /// graph) checks this first, so a read-only graph is never silently swapped for a writable
    /// in-memory one.
    pub fn check_writable(&self) -> Result<(), String> {
        self.refuse_if_detached()?;
        #[cfg(feature = "mmap")]
        if self.tree.materializing() {
            return Err(UNFINISHED_FRAME.to_owned());
        }
        Ok(())
    }

    fn refuse_if_detached(&self) -> Result<(), String> {
        #[cfg(feature = "mmap")]
        {
            if let Some(d) = &self.detached {
                return Err(format!("the graph refuses writes: {}", d.why));
            }
            if self.tree.poisoned() {
                return Err("durable write refused: the txn journal keeps a failed commit or the durable tree is frozen; reopen the graph first".to_owned());
            }
        }
        Ok(())
    }

    /// Whether this graph, or any named graph under it, is backed by a directory (opened with
    /// `Graph::open`), so updates to it are written through to disk. Always `false`
    /// without the `mmap` feature.
    pub fn is_directory_backed(&self) -> bool {
        #[cfg(feature = "mmap")]
        if self.wal.is_durable() || self.txn.is_some() {
            return true;
        }
        self.named.iter().any(|(_, sub)| sub.is_directory_backed())
    }

    /// (sq-ft7u) The directory this graph is durably backed by (its `--persist` dir),
    /// or `None` for an in-memory graph. To restore that directory while this graph is open
    /// from it, use [`restore_in_place`](Self::restore_in_place), which swaps it under the lock
    /// this graph holds and releases the graph's files itself. Always `None` without the
    /// `mmap` feature.
    pub fn persist_dir(&self) -> Option<std::path::PathBuf> {
        #[cfg(feature = "mmap")]
        return self.wal.dir();
        #[cfg(not(feature = "mmap"))]
        None
    }

    /// Adopts legacy staging for an absent store directory and recovers its recorded swap.
    ///
    /// Call only after confirming that the legacy staging belongs to this store. The staging
    /// marker is updated and its directory renamed before recovery runs.
    ///
    /// # Errors
    /// Returns an error if the destination exists, legacy staging is absent or unreadable,
    /// or recording, renaming or recovering the staging fails.
    #[cfg(feature = "mmap")]
    pub fn adopt_legacy_staging(dir: &std::path::Path) -> std::io::Result<()> {
        if dir.exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!(
                    "{} exists, so there is no interrupted swap to adopt a legacy staging sibling into",
                    dir.display()
                ),
            ));
        }
        let Some(legacy) = legacy_staging_sibling(dir) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("no legacy staging sibling of {} is present", dir.display()),
            ));
        };
        // Which kind it is decides which recovery branch it feeds, so keep the suffix.
        let suffix = STAGING_SUFFIXES
            .into_iter()
            .find(|s| dir.with_extension(s) == legacy)
            .ok_or_else(|| {
                std::io::Error::other(format!("{} is not a staging sibling", legacy.display()))
            })?;
        let marker = read_marker(&legacy)?
            .ok_or_else(|| std::io::Error::other("legacy staging has no store marker"))?;
        let id = marker.id.unwrap_or_else(random_id);
        write_marker(&legacy, marker.role, &id)?;
        mark_staging(&legacy, suffix, &id)?;
        std::fs::rename(&legacy, staging_sibling(dir, suffix))?;
        fsync_dir(dir.parent().unwrap_or_else(|| std::path::Path::new(".")))?;
        recover_compaction(dir).map(|_| ())
    }

    /// (sq-x32t, epic sq-toze.33) ERASURE-GRADE VACUUM. Like [`compact`](Self::compact)
    /// it physically rewrites a directory-backed store to contain only the current LIVE triples —
    /// but it additionally PURGES THE DICTIONARY: it re-interns every live term into a FRESH
    /// dictionary, so a term string (an IRI or a literal VALUE — e.g. personal data) that is no
    /// longer referenced by any live triple after a `DELETE` / `DROP GRAPH` is physically gone
    /// from the on-disk dictionary blob too, not just from the triple indexes.
    ///
    /// Why this exists separately from `compact`: `compact` keeps the dictionary as-is (ids stay
    /// stable, which makes the serving-path fold O(triples) with no re-interning); orphaned term
    /// strings linger in the dict until a full reload. That is the right trade for the periodic
    /// serving compaction, but NOT for erasure — a deleted literal's bytes would survive. `vacuum`
    /// pays the O(terms) re-intern so erasure is complete down to the value bytes.
    ///
    /// The live dataset (default graph + every named graph, recursively) is dumped to `[Term; 3]`
    /// and re-interned into a brand-new [`Graph`] with an empty [`Dict`]; that fresh image is then
    /// swapped in via the SAME rollback-safe `persist_swap` the compaction
    /// uses (atomic, crash-safe, WAL-truncated). The live triple set is preserved EXACTLY
    /// (round-trip). For an in-memory graph it just replaces the dictionary/store in place.
    ///
    /// PHYSICAL-ERASURE SCOPE (honest): this scrubs the engine's own on-disk segments + dictionary;
    /// it cannot reach bytes already copied off-box (filesystem snapshots, block-level COW history,
    /// external backups), which the storage/backup tier must handle per the retention-erasure
    /// runbook. Refused while the txn journal is poisoned, as [`Graph::compact`] is.
    pub fn vacuum(&mut self) -> Result<(), String> {
        // Hold the reentrant tree permit through validation, logging and materialization.
        #[cfg(feature = "mmap")]
        let tree = std::sync::Arc::clone(&self.tree);
        #[cfg(feature = "mmap")]
        let _permit = tree.write_permit();
        self.refuse_while_txn_poisoned()?;
        #[cfg(feature = "mmap")]
        self.wal.refuse_if_poisoned("a vacuum")?;
        #[cfg(feature = "mmap")]
        self.begin_durable_write()?;
        #[cfg(feature = "mmap")]
        self.checkpoint_before_base_rewrite().map_err(|e| e.to_string())?;
        // Re-intern the whole live dataset into a fresh graph with an EMPTY dictionary, so any
        // term orphaned by a prior delete/drop is dropped (it is never re-interned).
        let mut fresh = self.reintern_live()?;
        // Durable: the SAME publish-or-freeze half the compaction uses, writing `fresh`'s image
        // as the new base. The staging step runs while this graph still holds its log.
        #[cfg(feature = "mmap")]
        if self.wal.is_durable() {
            // `fresh`'s image becomes the new base through the crash-safe swap: `self` releases
            // its files in the directory before the renames, keeps its lock (the same `Arc`)
            // throughout, and adopts the graph re-opened from the new base with a fresh WAL, so
            // subsequent updates WAL-append to it (`publish_staged_base_or_freeze`).
            return self
                .publish_staged_base_or_freeze(|_, new_dir, role| {
                    fresh.save_unlocked(new_dir, role)
                })
                .map_err(|e| e.to_string());
        }
        // Adopt the freshly re-interned image in place.
        std::mem::swap(self, &mut fresh);
        Ok(())
    }

    /// (sq-x32t) Builds a fresh in-memory [`Graph`] holding exactly this graph's LIVE
    /// triples (default + named, recursively), re-interned into a brand-new [`Dict`] — so terms
    /// orphaned by a delete/drop are absent from the result. Carries NO directory/WAL association
    /// (the caller's swap gives the swapped-in graph its own).
    fn reintern_live(&self) -> Result<Graph, String> {
        // Dump the live default-graph triples as Terms (overlay already merged by `scan`).
        let live: Vec<[Term; 3]> = {
            let scan = self.store.scan(&[None, None, None]);
            scan.rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    [self.dict.term(spo[0]), self.dict.term(spo[1]), self.dict.term(spo[2])]
                })
                .collect()
        };
        let mut fresh = Graph::from_parts(Dict::new(), Vec::new());
        if !live.is_empty() {
            fresh.apply_delta(&live, &[])?;
        }
        // Named graphs: re-intern each recursively and attach it as an IN-MEMORY sub-graph (no
        // directory/WAL — the parent's `save` writes the whole `named/` sub-tree afresh).
        for (name, sub) in &self.named {
            let sub_fresh = sub.reintern_live()?;
            fresh.push_named(name.clone(), sub_fresh);
        }
        Ok(fresh)
    }
}

/// (gh-1118) An empty, in-memory [`Graph`] — the trivial INFALLIBLE default. Delegates
/// to [`Graph::new`], so `Graph::default()` and `Graph::new()` are interchangeable.
impl Default for Graph {
    #[inline]
    fn default() -> Self {
        Graph::new()
    }
}

/// A file a save or build writes into a store: the bytes go to a fresh sibling (`<name>.tmp`,
/// any old one unlinked first, so nothing is ever written through an existing file or link;
/// on Unix it gets the permissions of the regular file it replaces, if any),
/// and [`commit`](Self::commit) makes them durable and publishes them at `path` (see
/// [`publish_rename`] for what that means on each platform). Until then `path` keeps its old
/// file whole, and a graph that maps the old file keeps reading it; dropped without a commit,
/// the sibling is removed and `path` is untouched.
///
/// Each file is published on its own: a save or build of a whole store is not atomic across
/// its files (a crash part-way leaves some files new and some old, which the next save or build
/// replaces; the swaps of [`swap_dir_to_new_base`] are what replace a store as a whole).
#[cfg(feature = "mmap")]
#[must_use = "a fresh file replaces its target only when committed"]
pub(crate) struct FreshFile {
    file: Option<std::fs::File>,
    tmp: std::path::PathBuf,
    path: std::path::PathBuf,
}

#[cfg(feature = "mmap")]
impl FreshFile {
    pub(crate) fn create(path: &std::path::Path) -> std::io::Result<FreshFile> {
        let mut name = path
            .file_name()
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{} names no file", path.display()),
                )
            })?
            .to_os_string();
        name.push(".tmp");
        let tmp = path.with_file_name(name);
        match std::fs::remove_file(&tmp) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        Ok(FreshFile {
            file: Some(file),
            tmp,
            path: path.to_path_buf(),
        })
    }

    /// Makes the written bytes durable and puts them at the target path: sync the file
    /// (`fsync`, or `FlushFileBuffers` on Windows), [`publish_rename`] it over the target, then
    /// [`fsync_dir`] the directory. Every publication error is returned; removing the temporary
    /// file after a failure is best effort.
    pub(crate) fn commit(self) -> std::io::Result<()> {
        self.commit_with(publish_rename)
    }

    fn commit_with(
        mut self,
        publish: impl FnOnce(&std::path::Path, &std::path::Path) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let file = self.file.take().expect("a fresh file is committed once");
        // The file it replaces keeps its permissions (on Unix: a store whose files an operator
        // made group-readable stays so); a new file gets the default under the umask.
        #[cfg(unix)]
        let file = match std::fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.is_file() => match file.set_permissions(meta.permissions()) {
                Ok(()) => file,
                Err(e) => {
                    drop(file);
                    std::fs::remove_file(&self.tmp).ok();
                    return Err(e);
                }
            },
            _ => file,
        };
        if let Err(e) = file.sync_all() {
            drop(file);
            std::fs::remove_file(&self.tmp).ok();
            return Err(e);
        }
        #[cfg(test)]
        crash::synced(&self.tmp);
        fault_point("file-synced", &self.path)?;
        drop(file);
        if let Err(e) = publish(&self.tmp, &self.path) {
            std::fs::remove_file(&self.tmp).ok();
            return Err(e);
        }
        fsync_dir(
            self.path
                .parent()
                .unwrap_or_else(|| std::path::Path::new(".")),
        )
    }
}

#[cfg(feature = "mmap")]
impl std::io::Write for FreshFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.file
            .as_mut()
            .expect("written before commit")
            .write(buf)
    }
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        self.file
            .as_mut()
            .expect("written before commit")
            .write_all(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.as_mut().expect("written before commit").flush()
    }
}

#[cfg(feature = "mmap")]
impl Drop for FreshFile {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            std::fs::remove_file(&self.tmp).ok();
        }
    }
}

/// A new scratch file at `path` (a build's side file, read back and removed by the build): any
/// file or link already there is unlinked first, never written through.
#[cfg(feature = "mmap")]
pub(crate) fn create_scratch(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
}

/// Writes `bytes` to `path` as a [`FreshFile`] and commits it.
#[cfg(feature = "mmap")]
pub(crate) fn write_fresh(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = FreshFile::create(path)?;
    std::io::Write::write_all(&mut f, bytes)?;
    f.commit()
}

/// Flushes a buffered [`FreshFile`] and commits it.
#[cfg(feature = "mmap")]
pub(crate) fn commit_fresh(w: std::io::BufWriter<FreshFile>) -> std::io::Result<()> {
    w.into_inner()
        .map_err(std::io::IntoInnerError::into_error)?
        .commit()
}

/// Syncs an existing regular file without creating or truncating it.
#[cfg(feature = "mmap")]
fn fsync_file(path: &std::path::Path) -> std::io::Result<()> {
    // FlushFileBuffers requires write access. Keep the standard sharing flags so files
    // already open as logs or read-only memory maps can still be synced.
    #[cfg(windows)]
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    #[cfg(not(windows))]
    let file = std::fs::File::open(path)?;
    file.sync_all()?;
    #[cfg(test)]
    crash::synced(path);
    fault_point("file-synced", path)
}

/// (review 1593) fsync a DIRECTORY so a rename of (or into) it is durable. An absent
/// directory is accepted; all other open errors and every sync error are returned,
/// including `InvalidInput` from a filesystem that cannot sync a directory.
///
/// On Windows there is nothing to do: a directory cannot be synced through a plain handle
/// (opening one needs `FILE_FLAG_BACKUP_SEMANTICS`), and the renames that need it are made
/// durable by [`publish_rename`]'s `MOVEFILE_WRITE_THROUGH` instead.
#[cfg(all(feature = "mmap", windows))]
fn fsync_dir(_dir: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

/// See the Windows variant above.
#[cfg(all(feature = "mmap", not(windows)))]
fn fsync_dir(dir: &std::path::Path) -> std::io::Result<()> {
    match std::fs::File::open(dir) {
        Ok(f) => {
            f.sync_all()?;
            #[cfg(test)]
            crash::synced(dir);
            fault_point("dir-synced", dir)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Removes a directory tree and propagates cleanup errors.
#[cfg(feature = "mmap")]
fn remove_tree(dir: &std::path::Path) -> std::io::Result<()> {
    fault_point("remove-tree", dir)?;
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// A storage step about to run (`step` on `path`): in a test build, where a fault-injection
/// plan ([`fault`]) can make it fail; nothing at all otherwise.
#[cfg(feature = "mmap")]
#[inline]
fn fault_point(step: &str, path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(test)]
    return fault::point(step, path);
    #[cfg(not(test))]
    {
        let _ = (step, path);
        Ok(())
    }
}

/// Renames `from` over `to` (a file, replacing any file there; or a directory, onto a path that
/// does not exist): the publishing step of every durable write and swap in a store.
///
/// The durability contract per platform:
/// - Unix: `rename(2)`, atomic; the caller syncs the file before and [`fsync_dir`]s the parent
///   after, which makes the rename itself durable.
/// - Windows: `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`, which
///   returns only once the move is flushed to disk; the caller has flushed the file
///   (`FlushFileBuffers`, through `File::sync_all`) before. There is no directory sync.
///
/// A failed rename is always returned, never treated as done.
#[cfg(all(feature = "mmap", not(windows)))]
fn publish_rename(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    fault_point("rename", from)?;
    std::fs::rename(from, to)
}

/// See the other variant.
#[cfg(all(feature = "mmap", windows))]
#[allow(unsafe_code)]
fn publish_rename(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    fault_point("rename", from)?;
    let wide = |p: &std::path::Path| -> std::io::Result<Vec<u16>> {
        let mut w: Vec<u16> = p.as_os_str().encode_wide().collect();
        if w.contains(&0) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} contains a NUL character", p.display()),
            ));
        }
        w.push(0);
        Ok(w)
    };
    let (from_w, to_w) = (wide(from)?, wide(to)?);
    // A file just written can be held open for a moment by another process (an antivirus or
    // indexing scan), which fails the move with a sharing violation or access denied: retried
    // a few times over about two and a half seconds, then returned with both paths named.
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let mut delay = std::time::Duration::from_millis(10);
    for attempt in 0.. {
        // SAFETY: both are NUL-terminated UTF-16 strings that outlive the call, which only
        // reads them.
        let moved = unsafe {
            MoveFileExW(
                from_w.as_ptr(),
                to_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if moved != 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        let transient = matches!(
            e.raw_os_error(),
            Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
        );
        if !transient || attempt == 8 {
            return Err(std::io::Error::new(
                e.kind(),
                format!("moving {} over {}: {e}", from.display(), to.display()),
            ));
        }
        std::thread::sleep(delay);
        delay *= 2;
    }
    unreachable!("the loop returns")
}

#[cfg(all(feature = "mmap", windows))]
fn write_fresh_journal(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = FreshFile::create(path)?;
    std::io::Write::write_all(&mut f, bytes)?;
    f.commit_with(|from, to| {
        fault_point("rename", from)?;
        let fresh = std::fs::OpenOptions::new().write(true).open(from)?;
        // Unlike publish_rename, std's Windows rename falls back to FileRenameInfoEx
        // with REPLACE_IF_EXISTS | POSIX_SEMANTICS, replacing the still-open journal
        // (Rust opens it with FILE_SHARE_DELETE). Unsupported systems/filesystems
        // return an error: checkpoint must keep the tree frozen, never skip restoration.
        std::fs::rename(from, to)?;
        // This rename has no MOVEFILE_WRITE_THROUGH. Flush its metadata through the
        // fresh file, never through the failed journal descriptor.
        fresh.sync_all()
    })
}

/// A random 128-bit identifier in 32 lowercase hex digits (a store's identity in its marker, or
/// a scratch directory's name): unique, not secret. From the standard library's per-process
/// random hash keys, the time, the process id and a counter. Not a CSPRNG: nothing relies on it
/// being unguessable, and a collision could only make a check refuse (two stores taken for one
/// another's staging owner, a scratch name already taken), never let one store's files be
/// taken for another's without a refusal.
#[cfg(feature = "mmap")]
fn random_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut out = String::with_capacity(32);
    for half in 0..2u8 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u8(half);
        h.write_u128(t);
        h.write_u32(std::process::id());
        h.write_u64(n);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// A private scratch directory for a build's side files (sort runs, dictionary spills, the
/// per-graph spill of a quads build), directly under the store directory being built: made
/// afresh under a random name with `create_dir` (never `create_dir_all`), so anything already at
/// that name, a symbolic link included, is an error rather than a place to write. Removed when
/// dropped, whether the build succeeded or not.
#[cfg(feature = "mmap")]
pub(crate) struct ScratchDir {
    path: std::path::PathBuf,
}

#[cfg(feature = "mmap")]
impl ScratchDir {
    pub(crate) fn create(root: &std::path::Path, tag: &str) -> std::io::Result<ScratchDir> {
        let path = root.join(format!(".sparq-{tag}-{}", random_id()));
        std::fs::create_dir(&path)?;
        Ok(ScratchDir { path })
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }
}

#[cfg(feature = "mmap")]
impl Drop for ScratchDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.path).ok();
    }
}

/// Complete all six slots before reopening the indexes for predicate statistics.
#[cfg(feature = "mmap")]
fn finish_external_build(dir: &std::path::Path, scratch: ScratchDir) -> std::io::Result<()> {
    for (i, perm) in store::Perm::ALL.iter().enumerate() {
        if !store::BUILT.contains(perm) {
            write_fresh(&dir.join(format!("perm{i}.bin")), &[])?;
        }
    }
    TripleStore::open(dir, None)?.save_pred_stats(dir)?;
    drop(scratch);
    remove_replaced_wal(dir)?;
    fsync_files_in(dir)
}

/// Removes the write-ahead log of the store a save or build has just overwritten: its
/// records describe the old base, and the next open would replay them over the new one.
#[cfg(feature = "mmap")]
fn remove_replaced_wal(dir: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(Wal::path(dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The lock on `dir` to hold while a build writes it ([`dir_lock`]), and its resolved path.
#[cfg(feature = "mmap")]
fn lock_to_build(dir: &std::path::Path) -> Result<Owned, String> {
    claim_store(dir, Claim::Write, |_, _| Ok(())).map_err(|e| format!("{}: {e}", dir.display()))
}

/// A graph store directory this process owns: its resolved path and the lock that says so.
/// Made only by [`claim_store`].
#[cfg(feature = "mmap")]
struct Owned {
    dir: std::path::PathBuf,
    lock: std::sync::Arc<dir_lock::DirLock>,
}

/// What a [`claim_store`] is for.
#[cfg(feature = "mmap")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// A writable open (recovers, replays, appends) of a store that exists (or that an
    /// interrupted swap left as staging): the lock exclusively.
    Open,
    /// A writable open that creates the store when there is none ([`Graph::open_or_create`]).
    OpenOrCreate,
    /// A read-only open of a store that exists: the lock shared.
    ReadOnly,
    /// A save, build or restore that writes the whole store: the lock exclusively, nothing of
    /// anyone else's inside the directory, and the root marker written first.
    Write,
}

/// Whether a store directory is a root (opened, saved, built and locked on its own) or a named
/// graph of one (`<root>/named/<i>`, under its root's lock). Recorded in the store marker.
#[cfg(feature = "mmap")]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Root,
    Child,
}

#[cfg(feature = "mmap")]
#[derive(Clone, Copy)]
enum ImageLayout {
    Full,
    Compressed,
    Compact,
    /// Pack eligible children in a clean tree and copy the remaining full indexes as-is.
    Migrate,
}

/// The file that marks a directory as a graph store, and says its [`Role`] and its identity (a
/// [`random_id`], kept for the life of the store: `root <id>` or `child <id>`). Written first,
/// before anything else, when a store is saved, built or created; a legacy store without one
/// gets it on its next writable open. A marker from before identities (`root` or `child`
/// alone) is read as a store with no identity, which gets one the next time it is written.
#[cfg(feature = "mmap")]
const STORE_MARKER: &str = "sparq-store";

/// What a store marker records.
#[cfg(feature = "mmap")]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ChildBase {
    Full,
    Wal,
    Packed,
}

#[cfg(feature = "mmap")]
#[derive(Clone, PartialEq, Eq, Debug)]
struct Marker {
    role: Role,
    id: Option<String>,
    base: ChildBase,
}

#[cfg(feature = "mmap")]
fn is_store_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(feature = "mmap")]
fn write_marker(dir: &std::path::Path, role: Role, id: &str) -> std::io::Result<()> {
    let role = match role {
        Role::Root => "root",
        Role::Child => "child",
    };
    write_fresh(&dir.join(STORE_MARKER), format!("{role} {id}\n").as_bytes())
}

/// Writes the marker of a store of `role` into `dir`, keeping the identity its marker already
/// records (or giving it a new one), and returns that identity. A marker that already records
/// `role` and an identity is left as it is (nothing is written).
#[cfg(feature = "mmap")]
fn write_store_marker(dir: &std::path::Path, role: Role) -> std::io::Result<String> {
    let id = match read_marker(dir)? {
        Some(Marker {
            role: r,
            id: Some(id),
            base: ChildBase::Full,
        }) if r == role => return Ok(id),
        Some(Marker { id: Some(id), .. }) => id,
        _ => random_id(),
    };
    write_marker(dir, role, &id)?;
    Ok(id)
}

/// The identity of the store in `dir`, recorded in its marker now if it has none yet (a store
/// without a marker is marked as `role_if_unmarked`).
#[cfg(feature = "mmap")]
fn store_id(dir: &std::path::Path, role_if_unmarked: Role) -> std::io::Result<String> {
    match read_marker(dir)? {
        Some(Marker { id: Some(id), .. }) => Ok(id),
        marker => {
            let id = random_id();
            write_marker(dir, marker.map_or(role_if_unmarked, |m| m.role), &id)?;
            Ok(id)
        }
    }
}

/// What the marker in `dir` records: `None` when there is no marker, an error (never a guess)
/// when the marker cannot be read or is not one.
#[cfg(feature = "mmap")]
fn read_marker(dir: &std::path::Path) -> std::io::Result<Option<Marker>> {
    let path = dir.join(STORE_MARKER);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(std::io::Error::new(
                e.kind(),
                format!(
                    "the graph store marker {} cannot be read: {e}",
                    path.display()
                ),
            ));
        }
    };
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{} is not a graph store marker", path.display()),
        )
    };
    let text = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|t| t.strip_suffix('\n'))
        .ok_or_else(invalid)?;
    let (role, id) = match text.split_once(' ') {
        Some((role, id)) if is_store_id(id) => (role, Some(id.to_string())),
        Some(_) => return Err(invalid()),
        None => (text, None),
    };
    let (role, base) = match role {
        "root" => (Role::Root, ChildBase::Full),
        "child" => (Role::Child, ChildBase::Full),
        "child-wal" if id.is_some() => (Role::Child, ChildBase::Wal),
        "child-packed" if id.is_some() => (Role::Child, ChildBase::Packed),
        _ => return Err(invalid()),
    };
    Ok(Some(Marker { role, id, base }))
}

/// The [`Role`] the marker in `dir` records ([`read_marker`]).
#[cfg(feature = "mmap")]
fn read_store_marker(dir: &std::path::Path) -> std::io::Result<Option<Role>> {
    Ok(read_marker(dir)?.map(|m| m.role))
}

/// The file that records a staging directory's provenance: which store it belongs to and what
/// it is for (`<kind> <store id>`, the kind one of `compact-new`, `compact-old`, `drop-new`,
/// `drop-old`). A swap writes it into each staging directory, and a live store never carries
/// one: the new base's record is removed just before it is renamed into place, and the old
/// base gets its record just after it is renamed aside. Recovery and later swaps remove or
/// promote a staging directory only on this record naming the store being recovered, and
/// refuse anything else; no claim (open, save, build) takes a directory that carries one.
#[cfg(feature = "mmap")]
const STAGING_MARKER: &str = "sparq-staging";

/// The `kind` staging sibling of `dir`: `kind` appended to the whole name (`g.a` gives
/// `g.a.compact-new`), so two stores never share a staging path and none is the store itself.
#[cfg(feature = "mmap")]
fn staging_path(dir: &std::path::Path, kind: &str) -> std::path::PathBuf {
    let mut name = dir
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(".");
    name.push(kind);
    dir.with_file_name(name)
}

/// The lock beside a staging path (`<staging>.lock`, named for its resolved parent and its own
/// name, so a symbolic link planted at the staging path is never followed), taken before the
/// staging directory is made or recovered: no one else claims it meanwhile.
#[cfg(feature = "mmap")]
fn lock_staging(staging: &std::path::Path) -> std::io::Result<dir_lock::DirLock> {
    dir_lock::DirLock::acquire(dir_lock::LockLocation::beside_entry(staging)?)
}

/// The suffix of the scratch name a staging directory is made under (`<staging>.sparq-part`):
/// made there, given its staging record, then renamed to its staging name, so a staging
/// directory never exists without its record.
#[cfg(feature = "mmap")]
pub(crate) const STAGING_SCRATCH_SUFFIX: &str = ".sparq-part";

/// The scratch name `staging` is made under ([`STAGING_SCRATCH_SUFFIX`]).
#[cfg(feature = "mmap")]
fn staging_scratch(staging: &std::path::Path) -> std::path::PathBuf {
    let mut name = staging.as_os_str().to_os_string();
    name.push(STAGING_SCRATCH_SUFFIX);
    std::path::PathBuf::from(name)
}

/// Makes the `kind` staging directory `staging` of the store `id`, carrying its record from the
/// moment it has its name: made under its scratch name, given its record, synced, then renamed.
/// A scratch directory a crash left there holds nothing but (part of) a record, and is removed
/// first; anything else there is refused.
#[cfg(feature = "mmap")]
fn create_staging(staging: &std::path::Path, kind: &str, id: &str) -> std::io::Result<()> {
    let scratch = staging_scratch(staging);
    remove_staging_scratch(staging, kind)?;
    fault_point("create", staging)?;
    std::fs::create_dir(&scratch)?;
    mark_staging(&scratch, kind, id)?;
    publish_rename(&scratch, staging)?;
    fsync_dir(staging.parent().unwrap_or_else(|| std::path::Path::new(".")))
}

/// Removes the scratch directory a crash left while `staging` was being made
/// ([`create_staging`]): it holds nothing but (part of) a staging record, so no data. Anything
/// else at the scratch name is refused.
#[cfg(feature = "mmap")]
fn remove_staging_scratch(staging: &std::path::Path, kind: &str) -> std::io::Result<()> {
    let scratch = staging_scratch(staging);
    if !something_at(&scratch)? {
        return Ok(());
    }
    let partial = format!("{STAGING_MARKER}.tmp");
    let only_a_record = std::fs::symlink_metadata(&scratch)?.is_dir()
        && std::fs::read_dir(&scratch)?.all(|e| {
            e.is_ok_and(|e| {
                let name = e.file_name();
                let name = dir_lock::comparable_name(&name.to_string_lossy());
                e.file_type().is_ok_and(|t| t.is_file())
                    && (name == STAGING_MARKER || name == partial)
            })
        });
    if !only_a_record {
        return Err(not_own_staging(&scratch, kind, "holds more than a staging record", None));
    }
    std::fs::remove_dir_all(&scratch)
}

/// Records in `dir` that it is staging of the store whose identity is `id`, for `kind`.
#[cfg(feature = "mmap")]
fn mark_staging(dir: &std::path::Path, kind: &str, id: &str) -> std::io::Result<()> {
    fault_point("mark", dir)?;
    write_fresh(
        &dir.join(STAGING_MARKER),
        format!("{kind} {id}\n").as_bytes(),
    )
}

/// Removes the staging record from `dir`, a real directory (never through a link) that the
/// caller has just checked or made, and syncs that. Its absence is fine.
#[cfg(feature = "mmap")]
fn clear_staging_mark(dir: &std::path::Path) -> std::io::Result<()> {
    if !std::fs::symlink_metadata(dir)?.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a directory", dir.display()),
        ));
    }
    fault_point("clear", dir)?;
    match std::fs::remove_file(dir.join(STAGING_MARKER)) {
        Ok(()) => fsync_dir(dir),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Validates the directory and role of one declared named slot.
#[cfg(feature = "mmap")]
fn check_named_slot(path: &std::path::Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    if !meta.is_dir() || read_store_marker(path)? == Some(Role::Root) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a named graph directory", path.display()),
        ));
    }
    Ok(())
}

/// Checks the named container without following symbolic links.
#[cfg(feature = "mmap")]
fn check_named_container(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_dir() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a real named-graph directory", path.display()),
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Checks the effective declared layout without recovering or removing any directory.
#[cfg(feature = "mmap")]
fn validate_declared_named_layout(dir: &std::path::Path) -> std::io::Result<()> {
    check_store_internals(dir)?;
    if let Some(plan) = plan_named_drop(dir)? {
        return validate_declared_named_slots(&plan.agreeing, &plan.entries);
    }
    let entries = read_named_manifest(dir)?
        .map(|m| m.entries)
        .unwrap_or_default();
    validate_declared_named_slots(&dir.join(NAMED_SUBDIR), &entries)
}

#[cfg(feature = "mmap")]
fn validate_declared_named_slots(
    named: &std::path::Path,
    entries: &[(u32, Term)],
) -> std::io::Result<()> {
    check_named_container(named)?;
    for (slot, _) in entries {
        let path = named.join(slot.to_string());
        let source = named_slot_source(&path)?;
        validate_declared_named_layout(&source)?;
    }
    Ok(())
}

/// The live child, or the recorded image that a missing child's swap would recover.
#[cfg(feature = "mmap")]
fn named_slot_source(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    let missing = match check_named_slot(path) {
        Ok(()) => return Ok(path.to_path_buf()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => e,
        Err(e) => return Err(e),
    };
    let mut source = None;
    let mut owner = None;
    let mut identities = Vec::new();
    for kind in ["compact-new", "compact-old"] {
        let staged = staging_path(path, kind);
        if !something_at(&staged)? {
            continue;
        }
        check_named_slot(&staged)?;
        let marker = read_marker(&staged)?.and_then(|m| m.id);
        if let Some(recorded) = staging_mark(&staged, kind, path)? {
            if owner.as_ref().is_some_and(|id| *id != recorded) {
                return Err(not_own_staging(
                    &staged,
                    kind,
                    "names another store",
                    Some(path),
                ));
            }
            owner = Some(recorded);
        }
        identities.push(marker);
        if source.is_none() {
            source = Some(staged);
        }
    }
    let Some(owner) = owner else {
        return Err(missing);
    };
    if identities.iter().any(|id| id.as_ref() != Some(&owner)) {
        return Err(not_own_staging(
            path,
            "compact",
            "has inconsistent store identities",
            Some(path),
        ));
    }
    source.ok_or(missing)
}

/// Cleans undeclared slots after the complete declared layout has been validated.
#[cfg(feature = "mmap")]
fn sweep_named_slots(named: &std::path::Path, entries: &[(u32, Term)]) -> std::io::Result<()> {
    let declared: std::collections::HashSet<u32> = entries.iter().map(|(s, _)| *s).collect();
    let listing = match std::fs::read_dir(named) {
        Ok(listing) => listing,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in listing {
        let entry = entry?;
        let Some(slot) = entry.file_name().to_str().and_then(parse_slot_name) else {
            continue;
        };
        if !declared.contains(&slot) {
            let path = entry.path();
            if let Err(e) = remove_dir_tree_checked(&path) {
                eprintln!(
                    "warning: could not clean undeclared named-graph slot {}: {e}",
                    path.display()
                );
            }
        }
    }
    Ok(())
}

#[cfg(all(test, feature = "mmap"))]
mod layout_cost {
    use std::cell::Cell;
    thread_local! {
        static DUPLICATES: Cell<usize> = const { Cell::new(0) };
        static REPLACEMENTS: Cell<usize> = const { Cell::new(0) };
        static PRUNED: Cell<usize> = const { Cell::new(0) };
    }
    #[derive(Default)]
    pub(super) struct CountHashes;
    impl std::hash::BuildHasher for CountHashes {
        type Hasher = CountHash;
        fn build_hasher(&self) -> Self::Hasher {
            CountHash::default()
        }
    }
    #[derive(Default)]
    pub(super) struct CountHash(rustc_hash::FxHasher);
    impl std::hash::Hasher for CountHash {
        fn finish(&self) -> u64 {
            std::hash::Hasher::finish(&self.0)
        }
        fn write(&mut self, bytes: &[u8]) {
            duplicate_probe();
            std::hash::Hasher::write(&mut self.0, bytes);
        }
    }
    pub(super) fn duplicate_probe() {
        DUPLICATES.with(|c| c.set(c.get() + 1));
    }
    pub(super) fn replacement() {
        REPLACEMENTS.with(|c| c.set(c.get() + 1));
    }
    pub(super) fn prune_visit() {
        PRUNED.with(|c| c.set(c.get() + 1));
    }
    pub(super) fn reset() {
        DUPLICATES.with(|c| c.set(0));
        REPLACEMENTS.with(|c| c.set(0));
        PRUNED.with(|c| c.set(0));
    }
    pub(super) fn counts() -> (usize, usize, usize) {
        (
            DUPLICATES.with(Cell::get),
            REPLACEMENTS.with(Cell::get),
            PRUNED.with(Cell::get),
        )
    }
}

/// Removes one canonical slot beneath a checked named container.
#[cfg(feature = "mmap")]
fn remove_named_slot(named_dir: &std::path::Path, slot: u32) -> std::io::Result<()> {
    remove_dir_tree_checked(&named_dir.join(slot.to_string()))
}

/// Removes a real directory, treating an absent directory as success.
///
/// The final component must be a directory, never a symlink or file. Separate stores,
/// unmarked store images and held descendant locks are refused. Callers validate the named
/// container before operating on slots; filesystem changes by outside actors while the
/// exclusive store lock is held are unsupported.
#[cfg(feature = "mmap")]
fn remove_dir_tree_checked(target: &std::path::Path) -> std::io::Result<()> {
    if check_dir_tree_removable(target)? {
        remove_tree(target)?;
    }
    Ok(())
}

/// Checks removal safety without changing disk; returns false when the tree is absent.
#[cfg(feature = "mmap")]
fn check_dir_tree_removable(target: &std::path::Path) -> std::io::Result<bool> {
    let meta = match std::fs::symlink_metadata(target) {
        Ok(meta) => meta,
        // Removal is idempotent when the directory is already absent.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if !meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "{} is not a directory ({:?}), so this store will not remove it",
                target.display(),
                meta.file_type()
            ),
        ));
    }
    let role = read_store_marker(target)?;
    if role == Some(Role::Root) || (role.is_none() && holds_store_files(target)) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "{} is a root or unmarked store, so it will not be removed",
                target.display()
            ),
        ));
    }
    refuse_foreign_below(target, false)?;
    Ok(true)
}

/// Syncs the changed trees and root files before publishing the named manifest.
#[cfg(feature = "mmap")]
fn publish_named_manifest(
    dir: &std::path::Path,
    trees: &[&std::path::Path],
    entries: &[(u32, Term)],
    next_slot: u32,
) -> std::io::Result<()> {
    durability_barrier(dir, trees)?;
    write_named_manifest(dir, entries, next_slot)
}

/// Syncs child trees, the named container, and regular root files in order.
#[cfg(feature = "mmap")]
fn durability_barrier(root: &std::path::Path, trees: &[&std::path::Path]) -> std::io::Result<()> {
    for tree in trees {
        fsync_tree(tree)?;
    }
    let named = root.join(NAMED_SUBDIR);
    if path_exists(&named)? {
        fsync_dir(&named)?;
    }
    // Complete the barrier with regular files directly inside the root.
    fsync_files_in(root)
}

/// Syncs every regular file directly inside the directory, then the directory.
#[cfg(feature = "mmap")]
fn fsync_files_in(dir: &std::path::Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        // Test-only, path-scoped file-sync failure.
        #[cfg(test)]
        if io_fault::sync_fails(&path) {
            return Err(std::io::Error::other(format!(
                "injected fsync fault for {}",
                path.display()
            )));
        }
        fsync_file(&path)?;
    }
    fsync_dir(dir)
}

/// Removes the staging directory `staging` (checked by the caller) so that it keeps its record
/// to the end: every other entry first (directories whole, links as links), then the record,
/// then the directory. Final record removal happens under the scratch name, where recovery
/// can discard an empty directory. A crash part-way always leaves a recoverable name.
#[cfg(feature = "mmap")]
fn remove_staging_dir(staging: &std::path::Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(staging)? {
        let entry = entry?;
        if dir_lock::comparable_name(&entry.file_name().to_string_lossy()) == STAGING_MARKER {
            continue;
        }
        let path = entry.path();
        fault_point("remove-entry", &path)?;
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    // Only the record remains. Move it to the scratch namespace before removing it:
    // recovery accepts an empty or record-only scratch, but never an unrecorded staging
    // directory. Thus a stop between the final two removals is recoverable too.
    let scratch = staging_scratch(staging);
    remove_staging_scratch(staging, "cleanup")?;
    fsync_dir(staging)?;
    publish_rename(staging, &scratch)?;
    let parent = staging.parent().unwrap_or_else(|| std::path::Path::new("."));
    fsync_dir(parent)?;
    fault_point("remove-record", staging)?;
    match std::fs::remove_file(scratch.join(STAGING_MARKER)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fault_point("remove-dir", staging)?;
    std::fs::remove_dir(&scratch)?;
    fsync_dir(parent)
}

/// Whether anything (a directory, a file, a symbolic link, dangling or not) is at `path`.
#[cfg(feature = "mmap")]
fn something_at(path: &std::path::Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// `Err` (`InvalidInput`) naming `staging`, left alone: it is not this store's `kind` staging.
/// With `live` (the store directory it is a sibling of) missing, the message says so: `staging`
/// may then hold the only copy of that store, to be renamed back, never removed.
#[cfg(feature = "mmap")]
fn not_own_staging(
    staging: &std::path::Path,
    kind: &str,
    why: &str,
    live: Option<&std::path::Path>,
) -> std::io::Error {
    let advice = match live {
        Some(live) if !live.exists() => format!(
            "{} is missing, so {} may hold the only copy of its data: do not remove it; check it, \
             and if it is that store, rename it back to {} (or recover it with the version that \
             made it), then retry",
            live.display(),
            staging.display(),
            live.display()
        ),
        _ => "check it and move it out of the way by hand (it may be another store's data), \
              then retry"
            .to_owned(),
    };
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        format!(
            "{} {why}, so it is not this store's {kind} staging and is left alone: {advice}",
            staging.display()
        ),
    )
}

/// The staging record of the `kind` staging at `staging`: the owner's identity, or `None` when
/// it is a real directory without one. An error when it is not a real directory (a link
/// included), its record is for another kind or unreadable, or it holds another store or a
/// lock in use ([`refuse_foreign_descendants`]). `live` is the store it is beside (for the
/// messages, [`not_own_staging`]).
#[cfg(feature = "mmap")]
fn staging_mark(
    staging: &std::path::Path,
    kind: &str,
    live: &std::path::Path,
) -> std::io::Result<Option<String>> {
    if !std::fs::symlink_metadata(staging)?.is_dir() {
        return Err(not_own_staging(staging, kind, "is not a directory", Some(live)));
    }
    let owner = read_staging_record(staging)?
        .map(|(k, id)| {
            if k == kind {
                Ok(id)
            } else {
                Err(not_own_staging(
                    staging,
                    kind,
                    "records some other provenance",
                    Some(live),
                ))
            }
        })
        .transpose()?;
    refuse_foreign_descendants(staging)?;
    Ok(owner)
}

/// The staging record in `dir`: `(kind, store id)`, or `None` without one; an error when it
/// cannot be read or is not a record.
#[cfg(feature = "mmap")]
fn read_staging_record(dir: &std::path::Path) -> std::io::Result<Option<(String, String)>> {
    let path = dir.join(STAGING_MARKER);
    match std::fs::read(&path) {
        Ok(text) => std::str::from_utf8(&text)
            .ok()
            .and_then(|t| t.strip_suffix('\n'))
            .and_then(|t| t.split_once(' '))
            .filter(|(_, id)| is_store_id(id))
            .map(|(k, id)| Some((k.to_owned(), id.to_owned())))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{} is not a staging record", path.display()),
                )
            }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether `dir`, a store directory, carries a staging record left over from putting it back:
/// a swap's or recovery's rollback renames the old half back first and removes its record
/// after, so a crash in between leaves the store with a `compact-old` (or, for a `named/`
/// sub-tree, `drop-old`) record naming its own identity. Such a record is removed by the next
/// writable open. A directory named as that kind of staging (`*.compact-old`, `*.drop-old`) is
/// never taken for one: it is staging.
#[cfg(feature = "mmap")]
fn leftover_record(dir: &std::path::Path, kind: &str, id: Option<&str>) -> std::io::Result<bool> {
    let Some((k, owner)) = read_staging_record(dir)? else {
        return Ok(false);
    };
    let named_as_staging = dir
        .file_name()
        .is_some_and(|n| dir_lock::comparable_name(&n.to_string_lossy()).ends_with(&format!(".{kind}")));
    Ok(k == kind && id == Some(owner.as_str()) && !named_as_staging)
}

/// Removes the `kind` staging at `staging` when its record names the store `id`; nothing there
/// is fine; anything else (no record, another store's) is refused and left in place. `live` is
/// the store it is beside.
#[cfg(feature = "mmap")]
fn remove_staging(
    staging: &std::path::Path,
    kind: &str,
    id: Option<&str>,
    live: &std::path::Path,
) -> std::io::Result<()> {
    if check_staging_owner(staging, kind, id, live)? {
        remove_staging_dir(staging)?;
    }
    Ok(())
}

#[cfg(feature = "mmap")]
fn check_staging_owner(
    staging: &std::path::Path,
    kind: &str,
    id: Option<&str>,
    live: &std::path::Path,
) -> std::io::Result<bool> {
    if !something_at(staging)? {
        return Ok(false);
    }
    match staging_mark(staging, kind, live)? {
        Some(owner) if id == Some(owner.as_str()) => Ok(true),
        Some(_) => Err(not_own_staging(
            staging,
            kind,
            "is staging recorded by another store",
            Some(live),
        )),
        None => Err(not_own_staging(
            staging,
            kind,
            "records no staging provenance",
            Some(live),
        )),
    }
}

/// `Err` when staging an earlier release left mid-swap may be `dir`'s, about to be created or
/// seeded empty: that release named a store's staging with `with_extension` (`g.a` staged at
/// `g.compact-new` / `g.compact-old`, a name `g.b` shares) and wrote no record, so a directory
/// there that holds a store and carries no record may be the only copy of `dir`'s data.
#[cfg(feature = "mmap")]
fn refuse_legacy_staging(dir: &std::path::Path) -> std::io::Result<()> {
    for kind in ["compact-new", "compact-old"] {
        let legacy = dir.with_extension(kind);
        if legacy == dir || legacy == staging_path(dir, kind) {
            continue;
        }
        if std::fs::symlink_metadata(&legacy).is_ok_and(|m| m.is_dir())
            && is_store(&legacy)
            && !something_at(&legacy.join(STAGING_MARKER))?
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "{} holds a graph store and no staging record: it may be staging an earlier \
                     release left when a swap of {} (or of another store named like it) was \
                     interrupted, and the only copy of that data. Recover it with the release \
                     that made it, or, if it is this store, rename it back to {}; otherwise move \
                     it out of the way. Then retry",
                    legacy.display(),
                    dir.display(),
                    dir.display()
                ),
            ));
        }
    }
    Ok(())
}

/// Whether `dir` holds a store's files without a marker: a legacy store (saved before markers),
/// taken for a store all the same.
#[cfg(feature = "mmap")]
fn holds_store_files(dir: &std::path::Path) -> bool {
    ["dict-meta.bin", "dict.bin", NAMED_MANIFEST]
        .iter()
        .any(|f| dir.join(f).exists())
}

/// Whether `dir` is a graph store: it has a marker, or a legacy store's files.
#[cfg(feature = "mmap")]
pub(crate) fn is_store(dir: &std::path::Path) -> bool {
    dir.join(STORE_MARKER).exists() || holds_store_files(dir)
}

/// THE way into a graph store directory: every open, create, save, build and restore goes
/// through here, and the [`Owned`] it returns is the only thing that names a store as this
/// process's. In order:
///
/// 1. `dir` is resolved once ([`dir_lock`]: symbolic links, `.`/`..`; a dangling symbolic link
///    is an error), through its nearest existing ancestor, creating nothing.
/// 2. It is refused (`InvalidInput`) when any ancestor, up to the filesystem root, is a store
///    ([`is_store`]): a named graph's directory, or anything else inside a store, belongs to
///    that store. This is marker-based, not name-based. It is refused too when it carries a
///    staging record ([`STAGING_MARKER`]): half of an interrupted swap, recovered through the
///    store it belongs to (a record left over from putting the store back, [`leftover_record`],
///    is not refused: the claim's recovery removes it).
/// 3. `refuse` (the caller's own check, e.g. "not my own directory") runs on the resolved path
///    and its lock location, before anything is created or locked.
/// 4. A claim that does not create a store ([`Claim::Open`], [`Claim::ReadOnly`]) of a path that
///    holds none, and no staging of an interrupted swap either, fails (`NotFound`) here,
///    having created nothing. A claim that creates one makes the missing parent directories.
/// 5. The lock is taken ([`dir_lock::DirLock`]): the outside lock beside the directory when it
///    exists or can be created, then the inside lock in it; exclusively, or shared for
///    [`Claim::ReadOnly`]. A missing directory is recovered from staging, or created, under the
///    outside lock only, before the inside lock is taken: without the outside lock (its parent
///    is not writable) a missing directory is refused. Then the ancestor check is repeated, and
///    staging an earlier release may have left is refused for a directory that holds no store
///    yet ([`refuse_legacy_staging`]).
/// 6. For [`Claim::Write`]: its internals are checked ([`check_store_internals`]) and it may hold
///    nothing of anyone else's ([`refuse_foreign_descendants`]); only then is an interrupted
///    swap of it recovered (so it is never mistaken for an empty one), from staging that records
///    this store as its owner and nothing else ([`recover_compaction`]), the checks repeated on
///    what that put back; scratch a killed build left is removed; and the root marker is
///    written before anything else.
///
/// Ownership is per root and decided here, at claim time, by what is on disk: the ancestor and
/// descendant checks are a best effort against mistakes, not a reservation. Two processes
/// creating nested stores at the same moment (one inside the other's directory) are not
/// excluded; that layout is unsupported.
#[cfg(feature = "mmap")]
fn claim_store(
    dir: &std::path::Path,
    claim: Claim,
    refuse: impl FnOnce(&std::path::Path, &dir_lock::LockLocation) -> std::io::Result<()>,
) -> std::io::Result<Owned> {
    let resolved = dir_lock::resolve_store_dir(dir)?;
    refuse_inside_store(&resolved)?;
    refuse_staging(&resolved)?;
    let location = dir_lock::LockLocation::beside(&resolved)?;
    refuse(&resolved, &location)?;
    let creates = matches!(claim, Claim::Write | Claim::OpenOrCreate);
    let shared = claim == Claim::ReadOnly;
    let staged = ["compact-new", "compact-old"]
        .iter()
        .try_fold(false, |any, kind| {
            Ok::<_, std::io::Error>(any || something_at(&staging_path(&resolved, kind))?)
        })?;
    if !creates && !staged && !is_store(&resolved) {
        refuse_legacy_staging(&resolved)?;
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{} holds no graph store", resolved.display()),
        ));
    }
    if creates {
        if let Some(parent) = resolved.parent() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let lock = dir_lock::DirLock::acquire_outside(location, &resolved, shared, true)?;
    refuse_inside_store(&resolved)?;
    if !something_at(&resolved)? {
        if !lock.holds_outside() {
            return Err(needs_outside_lock(&resolved, &lock, "recovered or created"));
        }
        if shared {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "{} cannot be opened read-only: it is missing, and an interrupted swap left \
                     its staging beside it; open it writable once (which recovers the swap), \
                     then open it read-only",
                    resolved.display()
                ),
            ));
        }
        refuse_legacy_staging(&resolved)?;
        recover_compaction(&resolved)?;
        if !something_at(&resolved)? {
            if !creates {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("{} holds no graph store", resolved.display()),
                ));
            }
            std::fs::create_dir_all(&resolved)?;
        }
    } else if !is_store(&resolved) {
        refuse_legacy_staging(&resolved)?;
    }
    lock.lock_inside()?;
    if claim == Claim::Write {
        check_store_internals(&resolved)?;
        refuse_foreign_descendants(&resolved)?;
        let recovered = recover_compaction(&resolved)? != Recovered::Nothing;
        let recovered = recover_named_drop(&resolved)? || recovered;
        if recovered {
            check_store_internals(&resolved)?;
            refuse_foreign_descendants(&resolved)?;
        }
        if let Some(held) = retained_journal_under(&resolved)? {
            return Err(std::io::Error::other(format!(
                "{} keeps an unreplayed journal",
                held.display()
            )));
        }
        remove_stale_scratch(&resolved)?;
        write_store_marker(&resolved, Role::Root)?;
    }
    Ok(Owned {
        dir: resolved,
        lock: std::sync::Arc::new(lock),
    })
}

/// The error for a step that needs the outside lock of the store `dir` (renaming it in a swap,
/// or recovering or creating it when it is missing) when `lock` holds only its inside lock: the
/// lock file beside it could be neither opened nor created, because its parent directory is not
/// writable by this process.
#[cfg(feature = "mmap")]
fn needs_outside_lock(dir: &std::path::Path, lock: &dir_lock::DirLock, what: &str) -> std::io::Error {
    if dir_lock::is_filesystem_root(dir) {
        return std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "{} cannot be {what}: the filesystem root {} has no parent directory for an \
                 outside lock. Its inside lock {} permits ordinary opens and updates; keep \
                 the store in a subdirectory of {} for operations that rename it",
                dir.display(), dir.display(), lock.location().path().display(), dir.display()
            ),
        );
    }
    let parent = dir.parent().unwrap_or_else(|| std::path::Path::new("."));
    std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!(
            "{} cannot be {what} here: that needs the lock file {} beside it, which cannot be \
             opened or created because the parent directory {} is not writable by this process \
             (the store itself opens, writes and reads without it). Move the store into a \
             subdirectory of a writable directory (for a volume mounted at {}, keep the store \
             in a directory under it, such as {}), or make {} writable",
            dir.display(),
            lock.location().path().display(),
            parent.display(),
            dir.display(),
            dir.join("store").display(),
            parent.display()
        ),
    )
}

/// `Err` unless the directory-backed graph's `lock` may rename its root directory `dir` (a
/// compaction, vacuum or restore swap): it must hold the outside lock ([`needs_outside_lock`]).
#[cfg(feature = "mmap")]
fn refuse_swap_without_outside_lock(
    dir: &std::path::Path,
    lock: Option<&dir_lock::DirLock>,
) -> std::io::Result<()> {
    match lock {
        Some(lock) if !lock.holds_outside() => Err(needs_outside_lock(
            dir,
            lock,
            "swapped (compacted, vacuumed or restored, which renames the directory)",
        )),
        _ => Ok(()),
    }
}

/// Removes the scratch directories a killed build left directly in the store `dir`
/// (`.sparq-build-*`, `.sparq-quads-spill-*`: [`ScratchDir`]), under its exclusive lock, so no
/// build of it is running. A build removes its own scratch when it ends, unless the process is
/// killed (or aborts on a panic) first.
#[cfg(feature = "mmap")]
fn remove_stale_scratch(dir: &std::path::Path) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = dir_lock::comparable_name(&name.to_string_lossy());
        if (name.starts_with(".sparq-build-") || name.starts_with(".sparq-quads-spill-"))
            && entry.file_type()?.is_dir()
        {
            std::fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// `Err` when the resolved `dir` carries a staging record ([`STAGING_MARKER`]): it is half of an
/// interrupted swap of some store, recovered through that store, never claimed on its own. A
/// record left over from putting the store back ([`leftover_record`]) is not refused.
#[cfg(feature = "mmap")]
fn refuse_staging(dir: &std::path::Path) -> std::io::Result<()> {
    if something_at(&dir.join(STAGING_MARKER))? {
        let id = read_marker(dir).ok().flatten().and_then(|m| m.id);
        if leftover_record(dir, "compact-old", id.as_deref()).unwrap_or(false) {
            return Ok(());
        }
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "{} is staging of an interrupted swap (it carries {STAGING_MARKER}): open the \
                 store it belongs to, which recovers it",
                dir.display()
            ),
        ));
    }
    Ok(())
}

/// `Err` when an ancestor of the resolved `dir` is a graph store.
#[cfg(feature = "mmap")]
fn refuse_inside_store(dir: &std::path::Path) -> std::io::Result<()> {
    match dir.ancestors().skip(1).find(|a| is_store(a)) {
        Some(store) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "{} is inside the graph store at {} (a named graph's directory belongs to its \
                 root): open or write that store instead",
                dir.display(),
                store.display()
            ),
        )),
        None => Ok(()),
    }
}

/// `Err` when the resolved `dir`, about to be written as a whole store, holds something of
/// someone else's, or something it cannot tell is its own: another root store anywhere inside
/// it, a store without a marker (a legacy store, which may be another root), a marker that
/// cannot be read or parsed, or a lock file inside it that is held (a store under it is in use;
/// `dir`'s own inside lock excepted). Its own named graphs (child markers) are its to replace.
/// Symbolic links inside are not followed.
#[cfg(feature = "mmap")]
fn refuse_foreign_descendants(dir: &std::path::Path) -> std::io::Result<()> {
    refuse_foreign_below(dir, true)
}

#[cfg(feature = "mmap")]
fn refuse_foreign_below(dir: &std::path::Path, top: bool) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let refused = |what: String| Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, what));
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            match read_store_marker(&path) {
                Ok(Some(Role::Root)) => {
                    return refused(format!(
                        "{} holds another graph store, {}",
                        dir.display(),
                        path.display()
                    ));
                }
                Ok(Some(Role::Child)) => {}
                Ok(None) if holds_store_files(&path) => {
                    return refused(format!(
                        "{} holds a graph store without a marker (saved by an older version), \
                         {}: open it writable once (which marks it), or move it out",
                        dir.display(),
                        path.display()
                    ));
                }
                Ok(None) => {}
                Err(e) => {
                    return refused(format!("{} holds {}: {e}", dir.display(), path.display()));
                }
            }
            refuse_foreign_below(&path, false)?;
        } else if kind.is_file()
            && dir_lock::comparable_name(&entry.file_name().to_string_lossy()).ends_with(".lock")
            && !(top && dir_lock::same_file(&path, &dir.join(dir_lock::INSIDE_LOCK)))
            && dir_lock::DirLock::is_held(&path)?
        {
            return refused(format!(
                "{} holds a store in use (its lock {} is held)",
                dir.display(),
                path.display()
            ));
        }
    }
    Ok(())
}

/// The files of a store that are written in place (appended to, and emptied), not replaced by
/// a rename: its logs.
#[cfg(feature = "mmap")]
const IN_PLACE_FILES: [&str; 2] = ["wal.log", "txn.log"];

/// `Err` when the internals of the store in `dir` (its files, its `named/` directory and the
/// entries in it) include a symbolic link, or a file written in place ([`IN_PLACE_FILES`]) with
/// another hard link: either would let this store's lock guard files that another store, under
/// another lock, also uses. Files a save replaces by a rename may have other hard links (a
/// `cp -al` or `rsync --link-dest` snapshot): a save never writes through them.
#[cfg(feature = "mmap")]
fn check_store_internals(dir: &std::path::Path) -> std::io::Result<()> {
    let refused = |path: &std::path::Path, why: &str| {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} {why} inside a graph store: refused", path.display()),
        ))
    };
    let check = |dir: &std::path::Path| -> std::io::Result<()> {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return refused(&path, "is a symbolic link");
            }
            if kind.is_file()
                && IN_PLACE_FILES.contains(&dir_lock::comparable_name(&entry.file_name().to_string_lossy()).as_str())
                && hard_links(&path, &entry.metadata()?)? > 1
            {
                return refused(&path, "is written in place and has another hard link");
            }
        }
        Ok(())
    };
    check(dir)?;
    check(&dir.join(NAMED_SUBDIR))
}

/// How many directory entries (hard links) name the file at `path`, whose metadata is `meta`.
#[cfg(all(feature = "mmap", unix))]
fn hard_links(_path: &std::path::Path, meta: &std::fs::Metadata) -> std::io::Result<u64> {
    Ok(std::os::unix::fs::MetadataExt::nlink(meta))
}

/// How many directory entries (hard links) name the file at `path` (`nNumberOfLinks` from
/// `GetFileInformationByHandle`).
#[cfg(all(feature = "mmap", windows))]
fn hard_links(path: &std::path::Path, _meta: &std::fs::Metadata) -> std::io::Result<u64> {
    let file = std::fs::File::open(path)?;
    Ok(winapi_util::file::information(&file)?.number_of_links())
}

/// Elsewhere the link count is not known: taken as one.
#[cfg(all(feature = "mmap", not(any(unix, windows))))]
fn hard_links(_path: &std::path::Path, _meta: &std::fs::Metadata) -> std::io::Result<u64> {
    Ok(1)
}

/// What in the resolved graph directory `dir` (or a named graph in it) only a writable open
/// may touch, if anything: the residue of an interrupted directory swap or drop.
#[cfg(feature = "mmap")]
fn needs_writable_open(dir: &std::path::Path) -> std::io::Result<Option<String>> {
    // Links first: past this, nothing in `dir` or its `named/` is a symbolic link, so the walk
    // below never follows one (and cannot loop).
    check_store_internals(dir)?;
    if something_at(&dir.join(STAGING_MARKER))? {
        return Ok(Some(format!(
            "an interrupted swap left its staging record {} in it",
            dir.join(STAGING_MARKER).display()
        )));
    }
    for staging in ["compact-new", "compact-old"] {
        let sibling = staging_path(dir, staging);
        if something_at(&sibling)? {
            return Ok(Some(format!(
                "an interrupted swap left {}",
                sibling.display()
            )));
        }
    }
    let named = dir.join(NAMED_SUBDIR);
    for staging in ["drop-new", "drop-old"] {
        let sibling = staging_path(&named, staging);
        if something_at(&sibling)? || something_at(&staging_scratch(&sibling))? {
            return Ok(Some(format!(
                "an interrupted drop left {}",
                sibling.display()
            )));
        }
    }
    if named.is_dir() {
        let mut children = Vec::new();
        for entry in std::fs::read_dir(&named)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = dir_lock::comparable_name(&name.to_string_lossy());
            if [".compact-new", ".compact-old", STAGING_SCRATCH_SUFFIX]
                .iter()
                .any(|suffix| name.ends_with(suffix))
            {
                // A named graph's directory is missing, or has leftover staging beside it: an
                // interrupted swap of that named graph.
                return Ok(Some(format!(
                    "an interrupted swap of a named graph left {}",
                    entry.path().display()
                )));
            }
            if entry.file_type()?.is_dir() {
                children.push(entry.path());
            }
        }
        // Classify staging before descending into live children, so a sibling found
        // through case-insensitive lookup gets the same named-swap diagnostic.
        for child in children {
            if let Some(why) = needs_writable_open(&child)? {
                return Ok(Some(why));
            }
        }
    }
    Ok(None)
}

/// (sq-ft7u) The ONE crash-safe directory-base swap, factored out of
/// [`persist_swap`](Graph::persist_swap) so the public [`restore_into_durable`](Graph::restore_into_durable)
/// reuses the IDENTICAL rollback-safe protocol rather than copy-pasting it. `write_new_base` is
/// handed the (cleared) `<dir>.compact-new` sibling and must write the desired new durable image
/// there (e.g. `graph.save(new_dir)`). On success the new base is canonical at `dir` and a graph
/// re-opened memory-mapped from it (fresh, empty WAL) is returned.
///
/// The protocol (matching the design recorded on `persist_swap`):
///   1. clear this store's stale staging, then make `<dir>.compact-new` (with its staging record
///      from the start), write the new base there and fsync that DIRECTORY (so it is durable
///      before it can become canonical);
///   2. rename `dir` -> `<dir>.compact-old`, fsync the parent (the rename is durable), and give
///      the old half its record;
///   3. remove the new half's record and rename `<dir>.compact-new` -> `dir`, fsync the parent;
///   4. re-open from the new base, THEN remove `<dir>.compact-old`, its record last (open mmaps
///      keep unlinked files alive on unix, so the re-open must precede the cleanup).
///
/// At every step one half carries a staging record naming the store, which is what recovery
/// goes by. A root store's swap needs the outside lock ([`dir_lock::DirLock`]): it renames the
/// directory. It takes the new base's inside lock before putting it in place, and keeps the old
/// base's until that is gone (on Windows it holds neither across the renames, and takes the new
/// one after them).
///
/// FAIL-CLOSED: if `write_new_base` (or its fsync) fails — i.e. anything BEFORE the first rename —
/// `dir` is never touched, so the old durable store survives intact. A crash DURING the two
/// renames is healed by [`recover_compaction`] on the next [`open`](Graph::open), which promotes
/// `compact-new` or rolls back to `compact-old` — `dir` is never lost.
#[cfg(feature = "mmap")]
fn swap_dir_to_new_base<F>(
    dir: &std::path::Path,
    lock: Option<std::sync::Arc<dir_lock::DirLock>>,
    write_new_base: F,
) -> Result<Graph, SwapFailure>
where
    F: FnOnce(&std::path::Path, Role) -> std::io::Result<()>,
{
    stage_new_base(dir, lock.as_deref(), write_new_base)?.publish(lock)
}

/// A new base written and synced beside the directory it is to replace (the first half of
/// [`swap_dir_to_new_base`]), holding its staging paths' locks (and, for a root store on Unix,
/// the new base's inside lock). Nothing in the directory has changed yet. Whoever holds files
/// inside the directory releases them before [`publish`](Self::publish): Windows refuses to
/// rename a directory with a file in it open or mapped.
#[cfg(feature = "mmap")]
struct StagedBase {
    dir: std::path::PathBuf,
    new_dir: std::path::PathBuf,
    old_dir: std::path::PathBuf,
    id: String,
    role: Role,
    new_inside: Option<dir_lock::InsideLock>,
    _locks: (dir_lock::DirLock, dir_lock::DirLock),
}

/// Writes the new base for `dir` into its `compact-new` staging ([`StagedBase`]). `lock` is the
/// lock held on `dir` (a root store's must hold the outside lock to rename it).
#[cfg(feature = "mmap")]
fn stage_new_base<F>(
    dir: &std::path::Path,
    lock: Option<&dir_lock::DirLock>,
    write_new_base: F,
) -> Result<StagedBase, SwapFailure>
where
    F: FnOnce(&std::path::Path, Role) -> std::io::Result<()>,
{
    let unchanged = |error| SwapFailure { error };
    // A named graph's directory is swapped as a named graph's: its marker says so. Its identity
    // goes on the new base and on both staging directories (their recorded provenance).
    let role = read_store_marker(dir)
        .map_err(unchanged)?
        .unwrap_or(Role::Root);
    if role == Role::Root {
        refuse_swap_without_outside_lock(dir, lock).map_err(unchanged)?;
    }
    // The old base is removed once the new one is in place: nothing in it may be anyone
    // else's (another store, a store in use), as for a save.
    refuse_foreign_descendants(dir).map_err(unchanged)?;
    let id = store_id(dir, role).map_err(unchanged)?;
    let new_dir = staging_path(dir, "compact-new");
    let old_dir = staging_path(dir, "compact-old");
    // The staging paths' own locks first, so no one claims them while the swap uses them.
    let staging_locks = (
        lock_staging(&new_dir).map_err(unchanged)?,
        lock_staging(&old_dir).map_err(unchanged)?,
    );
    // Only this store's own leftover staging is cleared; anything else there refuses the swap.
    remove_staging(&new_dir, "compact-new", Some(&id), dir).map_err(unchanged)?;
    remove_staging(&old_dir, "compact-old", Some(&id), dir).map_err(unchanged)?;
    // Build + sync the new base FIRST. A failure here leaves `dir` untouched (fail-closed) —
    // the two renames below have not started, so the old durable store is intact.
    create_staging(&new_dir, "compact-new", &id).map_err(unchanged)?;
    write_marker(&new_dir, role, &id).map_err(unchanged)?;
    write_new_base(&new_dir, role).map_err(unchanged)?;
    // A root store's new base gets its inside lock file now; on Unix it is locked now too, so
    // whoever opens the directory once the new base is in place finds it held.
    let new_inside = if role == Role::Root && lock.is_some() {
        new_inside_lock(&new_dir).map_err(unchanged)?
    } else {
        None
    };
    fsync_dir(&new_dir).map_err(unchanged)?;
    Ok(StagedBase {
        dir: dir.to_path_buf(),
        new_dir,
        old_dir,
        id,
        role,
        new_inside,
        _locks: staging_locks,
    })
}

/// The inside lock of the new base in `new_dir`: created there, and on Unix locked (held by the
/// swap until the new base is in place, then by the graph); on Windows only created (a file held
/// open inside the directory would block its rename), and locked after the renames.
#[cfg(feature = "mmap")]
fn new_inside_lock(new_dir: &std::path::Path) -> std::io::Result<Option<dir_lock::InsideLock>> {
    #[cfg(not(windows))]
    {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(new_dir.join(dir_lock::INSIDE_LOCK))?;
        fs4::FileExt::try_lock(&file).map_err(|e| match e {
            fs4::TryLockError::WouldBlock => std::io::Error::from(std::io::ErrorKind::WouldBlock),
            fs4::TryLockError::Error(e) => e,
        })?;
        Ok(Some(dir_lock::InsideLock::new(file)))
    }
    #[cfg(windows)]
    {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(new_dir.join(dir_lock::INSIDE_LOCK))?;
        Ok(None)
    }
}

#[cfg(feature = "mmap")]
impl StagedBase {
    /// The second half of [`swap_dir_to_new_base`]: the two renames, then the re-open from the
    /// new base under `lock`.
    fn publish(
        self,
        lock: Option<std::sync::Arc<dir_lock::DirLock>>,
    ) -> Result<Graph, SwapFailure> {
        let StagedBase {
            dir,
            new_dir,
            old_dir,
            id,
            role,
            new_inside,
            _locks: locks,
        } = self;
        let dir = dir.as_path();
        let changed = |error| SwapFailure { error };
        let unchanged = changed;
        let root_lock = lock.as_deref().filter(|_| role == Role::Root);
        let parent = dir.parent().unwrap_or_else(|| std::path::Path::new("."));
        // On Windows a file held open inside the directory blocks its rename: let go of the
        // inside lock for the renames (the outside lock still excludes every holder that can
        // take it; one that cannot is blocked from renaming by the open files it holds, and a
        // holder that takes the inside lock in between makes this swap refuse writes after).
        #[cfg(windows)]
        if let Some(lock) = root_lock {
            lock.release_inside();
        }
        // The live directory never carries a staging record: the old base is marked once it is
        // aside, and the new one loses its record just before it is renamed into place
        // (recovery takes an unmarked half whose own marker carries the store's identity, and
        // the other half carries a record throughout).
        if let Err(e) = publish_rename(dir, &old_dir) {
            #[cfg(windows)]
            if let Some(lock) = root_lock {
                if let Err(relock) = lock.lock_inside() {
                    return Err(changed(relock));
                }
            }
            return Err(unchanged(e));
        }
        fsync_dir(parent).map_err(changed)?;
        mark_staging(&old_dir, "compact-old", &id).map_err(changed)?;
        clear_staging_mark(&new_dir).map_err(changed)?;
        if let Err(e) = publish_rename(&new_dir, dir) {
            // Put the old base back: when that works the directory is as it was. The new half
            // gets its record back first, and the old one loses its record only once it is
            // back in place, so a half always says whose it is (a crash in between leaves a
            // record in the store, which the next open removes: `leftover_record`).
            let rolled_back = mark_staging(&new_dir, "compact-new", &id).is_ok()
                && publish_rename(&old_dir, dir).is_ok()
                && fsync_dir(parent).is_ok()
                && clear_staging_mark(dir).is_ok();
            #[cfg(windows)]
            let rolled_back = rolled_back && root_lock.is_none_or(|lock| lock.lock_inside().is_ok());
            if rolled_back {
                drop(new_inside);
                remove_staging_dir(&new_dir).ok();
            }
            return Err(SwapFailure { error: e });
        }
        fsync_dir(parent).map_err(changed)?;
        // The new base is in place: its inside lock becomes this store's (on Windows it is
        // taken now); the old base's is kept until the old base is gone.
        #[cfg(not(windows))]
        let old_inside = root_lock.map(|lock| lock.replace_inside(new_inside));
        #[cfg(windows)]
        let old_inside: Option<Option<dir_lock::InsideLock>> = {
            let _ = new_inside;
            if let Some(lock) = root_lock {
                lock.lock_inside().map_err(changed)?;
            }
            None
        };
        drop(locks);
        // Re-open memory-mapped from the new base (fresh, empty WAL); only then drop the old files.
        // The lock the caller holds goes with the re-opened graph (and its named graphs).
        let reopened = Graph::open_dir(dir, lock, true, role).map_err(changed)?;
        remove_staging_dir(&old_dir).ok();
        drop(old_inside);
        Ok(reopened)
    }
}

/// A failed [`swap_dir_to_new_base`]: the error. The directory is the old store (the swap failed
/// before its renames, or was rolled back), the new one, or missing with its staging beside it,
/// which [`recover_compaction`] heals into old-or-new.
#[cfg(feature = "mmap")]
struct SwapFailure {
    error: std::io::Error,
}

#[cfg(feature = "mmap")]
impl From<SwapFailure> for std::io::Error {
    fn from(failure: SwapFailure) -> Self {
        failure.error
    }
}

/// What [`recover_compaction`] did.
#[cfg(feature = "mmap")]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Recovered {
    /// `dir` was there (leftover staging, or a leftover record in it, removed).
    Nothing,
    /// `dir` was missing; the new base was put in place (the swap completed).
    Completed,
    /// `dir` was missing; the old base was put back (the swap rolled back).
    RolledBack,
}

/// Finds a recorded legacy stem-based staging sibling when the whole-name sibling
/// is absent. Names without a distinct stem form need no legacy lookup.
#[cfg(feature = "mmap")]
fn legacy_staging_sibling(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    STAGING_SUFFIXES.into_iter().find_map(|suffix| {
        let legacy = dir.with_extension(suffix);
        (legacy != staging_sibling(dir, suffix) && legacy.exists()).then_some(legacy)
    })
}

/// Supported suffixes for store and recorded legacy named-container staging.
#[cfg(feature = "mmap")]
const STAGING_SUFFIXES: [&str; 4] = ["compact-new", "compact-old", "drop-new", "drop-old"];

/// (sq-ycle) `dir` plus `.<suffix>` appended to its full file name: the staging sibling
/// of `data.a` is `data.a.compact-new`, not `data.compact-new`. See [`STAGING_SUFFIXES`].
#[cfg(feature = "mmap")]
fn staging_sibling(dir: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    let name = dir.file_name().map(|n| n.to_owned()).unwrap_or_default();
    let mut name = name;
    name.push(".");
    name.push(suffix);
    dir.with_file_name(name)
}

/// Slot ids kept back from journaled frames ([`Graph::check_slot_headroom`]).
#[cfg(feature = "mmap")]
const SLOT_HEADROOM: u32 = 1 << 24;

#[cfg(feature = "mmap")]
const NO_SLOT_LEFT: &str =
    "no named-graph slot id is left in this store; re-save it with save() to renumber";

#[cfg(feature = "mmap")]
const UNFINISHED_FRAME: &str = "a committed journal frame is not materialized yet; \
     finish it, or reopen the store to recover it";

/// Finds an unreplayed transaction journal in this graph tree.
#[cfg(feature = "mmap")]
fn retained_journal_under(dir: &std::path::Path) -> std::io::Result<Option<std::path::PathBuf>> {
    let journal = TxnJournal::path(dir);
    match std::fs::metadata(&journal) {
        Ok(m) if m.len() > 0 => return Ok(Some(journal)),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let named_dir = dir.join(NAMED_SUBDIR);
    let entries = match std::fs::read_dir(&named_dir) {
        Ok(it) => it,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            if let Some(found) = retained_journal_under(&entry.path())? {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}

/// Syncs regular files and directories from leaves to root.
#[cfg(feature = "mmap")]
fn fsync_tree(dir: &std::path::Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            fsync_tree(&path)?;
        } else if entry.file_type()?.is_file() {
            fsync_file(&path)?;
        }
    }
    fsync_dir(dir)
}

/// (review 1593) Recover an INTERRUPTED [`compact`](Graph::compact) directory swap
/// so the canonical `dir` always ends up present after any crash. Deterministic from the
/// surviving siblings ([`staging_path`]: `<dir>.compact-old` / `<dir>.compact-new`):
///
/// - `dir` present: the swap completed (or never started) — just remove any stale siblings, and
///   a staging record left over in `dir` from putting it back ([`leftover_record`]).
/// - `dir` MISSING, `compact-new` present: a crash between the two renames — the new base was
///   already fully written + dir-fsynced, so COMPLETE the swap by promoting `compact-new`.
/// - `dir` MISSING, only `compact-old` present: a crash before the new base was ready — ROLL
///   BACK by restoring `compact-old` (renamed first, its record removed after).
///
/// What is removed or promoted is decided by staging records ([`STAGING_MARKER`]), never by the
/// path's shape. With `dir` present, a sibling goes only when its record names the identity in
/// `dir`'s marker. With `dir` missing, at least one sibling must carry a record, every record
/// must name one store, and a sibling without one (the swap was between renaming it and
/// marking it) must carry that store's identity in its own marker; the siblings' locks are
/// taken first. Anything else is refused with an error and left alone (with `dir` missing, the
/// message says a sibling may be the only copy). A missing `dir` is recovered only under its
/// outside lock (`claim_store`).
#[cfg(feature = "mmap")]
fn recover_compaction(dir: &std::path::Path) -> std::io::Result<Recovered> {
    let new_dir = staging_path(dir, "compact-new");
    let old_dir = staging_path(dir, "compact-old");
    remove_staging_scratch(&new_dir, "compact-new")?;
    remove_staging_scratch(&old_dir, "compact-old")?;
    let parent = dir.parent().unwrap_or_else(|| std::path::Path::new("."));
    if dir.exists() {
        // Canonical dir is intact: drop this store's leftover staging from a crash after (or
        // before) the swap, and a record left in it by an interrupted rollback.
        let id = read_marker(dir)?.and_then(|m| m.id);
        if leftover_record(dir, "compact-old", id.as_deref())? {
            clear_staging_mark(dir)?;
        }
        for kind in ["compact-new", "compact-old"] {
            remove_staging(&staging_path(dir, kind), kind, id.as_deref(), dir)?;
        }
        return Ok(Recovered::Nothing);
    }
    let (has_new, has_old) = (something_at(&new_dir)?, something_at(&old_dir)?);
    if !has_new && !has_old {
        return Ok(Recovered::Nothing);
    }
    let _locks = (lock_staging(&new_dir)?, lock_staging(&old_dir)?);
    let new_mark = if has_new {
        staging_mark(&new_dir, "compact-new", dir)?
    } else {
        None
    };
    let old_mark = if has_old {
        staging_mark(&old_dir, "compact-old", dir)?
    } else {
        None
    };
    let owner = match (&new_mark, &old_mark) {
        (Some(a), Some(b)) if a != b => {
            return Err(not_own_staging(
                &old_dir,
                "compact-old",
                "is staging of another store",
                Some(dir),
            ));
        }
        (Some(owner), _) | (None, Some(owner)) => owner.clone(),
        (None, None) => {
            let staging = if has_new { &new_dir } else { &old_dir };
            return Err(not_own_staging(
                staging,
                "compact",
                "records no staging provenance",
                Some(dir),
            ));
        }
    };
    for (staging, kind, present, mark) in [
        (&new_dir, "compact-new", has_new, &new_mark),
        (&old_dir, "compact-old", has_old, &old_mark),
    ] {
        let own = || read_marker(staging).map(|m| m.and_then(|m| m.id));
        if present && mark.is_none() && own()?.as_deref() != Some(owner.as_str()) {
            return Err(not_own_staging(
                staging,
                kind,
                "is not this swap's other half",
                Some(dir),
            ));
        }
    }
    if has_new {
        // Complete the swap: the new base was fully written + synced before the swap began.
        // The old base keeps (or gets) its record and the new one loses its record before the
        // rename, so the store put in place never carries one.
        if has_old && old_mark.is_none() {
            mark_staging(&old_dir, "compact-old", &owner)?;
        }
        clear_staging_mark(&new_dir)?;
        publish_rename(&new_dir, dir)?;
        fsync_dir(parent)?;
        if has_old {
            remove_staging_dir(&old_dir)?;
        }
        Ok(Recovered::Completed)
    } else {
        // Roll back: restore the previous base (the new one never reached durability). It is
        // renamed back first and loses its record after, so it says whose it is throughout.
        publish_rename(&old_dir, dir)?;
        fsync_dir(parent)?;
        clear_staging_mark(dir)?;
        Ok(Recovered::RolledBack)
    }
}

/// The candidate selected for a recorded named-container recovery, without changing disk.
#[cfg(feature = "mmap")]
struct NamedDropPlan {
    agreeing: std::path::PathBuf,
    entries: Vec<(u32, Term)>,
    owner: String,
    has_pending: bool,
}

#[cfg(feature = "mmap")]
fn plan_named_drop(dir: &std::path::Path) -> std::io::Result<Option<NamedDropPlan>> {
    let named_dir = dir.join(NAMED_SUBDIR);
    check_named_container(&named_dir)?;
    let new_dir = staging_path(&named_dir, "drop-new");
    let old_dir = staging_path(&named_dir, "drop-old");
    let has_new = something_at(&new_dir)?;
    let has_old = something_at(&old_dir)?;
    if !has_new && !has_old {
        return Ok(None);
    }
    let id = read_marker(dir)?.and_then(|m| m.id);
    let new_mark = if has_new {
        staging_mark(&new_dir, "drop-new", &named_dir)?
    } else {
        None
    };
    let old_mark = if has_old {
        staging_mark(&old_dir, "drop-old", &named_dir)?
    } else {
        None
    };
    for (path, kind, mark) in [
        (&new_dir, "drop-new", &new_mark),
        (&old_dir, "drop-old", &old_mark),
    ] {
        if mark.is_some() && mark.as_deref() != id.as_deref() {
            return Err(not_own_staging(
                path,
                kind,
                "is staging of another store",
                Some(&named_dir),
            ));
        }
        if something_at(&named_dir)? && something_at(path)? && mark.is_none() {
            return Err(not_own_staging(
                path,
                kind,
                "records no staging provenance",
                Some(&named_dir),
            ));
        }
    }
    if new_mark.is_none() && old_mark.is_none() {
        return Err(not_own_staging(
            if has_new { &new_dir } else { &old_dir },
            "drop",
            "records no staging provenance",
            Some(&named_dir),
        ));
    }
    let owner = id.ok_or_else(|| std::io::Error::other("named staging has no store identity"))?;
    let manifest = read_named_manifest(dir)?;
    let declared: std::collections::BTreeSet<u32> = manifest
        .as_ref()
        .map(|m| m.entries.iter().map(|(slot, _)| *slot).collect())
        .unwrap_or_default();
    let mut agreeing = None;
    let mut has_pending = false;
    for candidate in [&named_dir, &new_dir] {
        if !something_at(candidate)? {
            continue;
        }
        if let Some(pending) = read_named_manifest_path(&candidate.join(PENDING_NAMED_MANIFEST))? {
            let slots = pending.entries.iter().map(|(slot, _)| *slot).collect();
            if present_named_slots(candidate)? == slots {
                agreeing = Some(candidate);
                has_pending = true;
                break;
            }
        }
    }
    if agreeing.is_none() {
        for candidate in [&named_dir, &new_dir, &old_dir] {
            if present_named_slots(candidate)? == declared
                && (something_at(candidate)? || candidate == &named_dir)
            {
                agreeing = Some(candidate);
                break;
            }
        }
    }
    let agreeing = agreeing.ok_or_else(|| std::io::Error::other(format!(
        "{} cannot be reconciled automatically with {} and its recorded staging; all directories are left in place",
        dir.join(NAMED_MANIFEST).display(), named_dir.display())))?;
    let entries = if has_pending {
        read_named_manifest_path(&agreeing.join(PENDING_NAMED_MANIFEST))?
            .expect("pending manifest was read")
            .entries
    } else {
        manifest.map(|m| m.entries).unwrap_or_default()
    };
    Ok(Some(NamedDropPlan {
        agreeing: agreeing.clone(),
        entries,
        owner,
        has_pending,
    }))
}

/// Recovers recorded named-container staging after validating its declared descendants.
#[cfg(feature = "mmap")]
fn recover_named_drop(dir: &std::path::Path) -> std::io::Result<bool> {
    let plan = plan_named_drop(dir)?;
    let named_dir = dir.join(NAMED_SUBDIR);
    let new_dir = staging_path(&named_dir, "drop-new");
    let old_dir = staging_path(&named_dir, "drop-old");
    if let Some(plan) = &plan {
        validate_declared_named_slots(&plan.agreeing, &plan.entries)?;
    }
    let id = read_marker(dir)?.and_then(|m| m.id);
    if something_at(&named_dir)? && leftover_record(&named_dir, "drop-old", id.as_deref())? {
        clear_staging_mark(&named_dir)?;
    }
    let Some(NamedDropPlan {
        agreeing,
        entries: _,
        owner,
        has_pending,
    }) = plan
    else {
        remove_staging_scratch(&new_dir, "drop-new")?;
        remove_staging_scratch(&old_dir, "drop-old")?;
        return Ok(false);
    };
    let replaced = agreeing != named_dir;
    if replaced {
        remove_dir_tree_checked(&named_dir)?;
        if agreeing == new_dir {
            clear_staging_mark(&agreeing)?;
        }
        publish_rename(&agreeing, &named_dir)?;
        fsync_dir(dir)?;
        if agreeing == old_dir {
            clear_staging_mark(&named_dir)?;
        }
    }
    if has_pending {
        complete_named_manifest(dir)?;
    }
    for (path, kind) in [(&new_dir, "drop-new"), (&old_dir, "drop-old")] {
        if something_at(path)? {
            if read_staging_record(path)?.is_none() {
                mark_staging(path, kind, &owner)?;
            }
            remove_staging(path, kind, Some(&owner), &named_dir)?;
        }
    }
    remove_staging_scratch(&new_dir, "drop-new")?;
    remove_staging_scratch(&old_dir, "drop-old")?;
    fsync_dir(dir)?;
    Ok(replaced)
}

/// Parses a slot id only in its canonical decimal spelling.
#[cfg(feature = "mmap")]
fn parse_slot_name(name: &str) -> Option<u32> {
    let slot = name.parse::<u32>().ok()?;
    (slot.to_string() == name).then_some(slot)
}

/// Checks whether a filesystem name is present without following links.
/// Propagates inspection errors other than absence.
#[cfg(feature = "mmap")]
fn path_exists(path: &std::path::Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Collects canonical slot ids in a directory. Absence yields an empty set; other
/// inspection errors are propagated. Unrelated entry names are ignored.
#[cfg(feature = "mmap")]
fn present_named_slots(
    named_dir: &std::path::Path,
) -> std::io::Result<std::collections::BTreeSet<u32>> {
    let entries = match std::fs::read_dir(named_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(std::collections::BTreeSet::new())
        }
        Err(e) => return Err(e),
    };
    let mut slots = std::collections::BTreeSet::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if let Some(slot) = entry.file_name().to_str().and_then(parse_slot_name) {
            slots.insert(slot);
        }
    }
    Ok(slots)
}

/// (sq-3ui0, gh-45) The subdirectory holding the persisted named graphs (one
/// numbered sub-directory per named graph), and the manifest file naming them in order.
#[cfg(feature = "mmap")]
const NAMED_SUBDIR: &str = "named";
#[cfg(feature = "mmap")]
const NAMED_MANIFEST: &str = "named.bin";
/// Manifest saved beside the staged survivor directories until root publication completes.
#[cfg(feature = "mmap")]
const PENDING_NAMED_MANIFEST: &str = ".sparq-named-manifest";
/// Manifest magic ("NMG1" little-endian) — identifies a named-graph manifest and lets a
/// stray/legacy file be rejected rather than misread.
#[cfg(feature = "mmap")]
const NAMED_MANIFEST_MAGIC: u32 = 0x31_47_4D_4E;
/// Current named-graph manifest version. Version 2 stores explicit slot ids and the
/// next allocation id. Version 1 remains readable using positional slot ids.
#[cfg(feature = "mmap")]
const NAMED_FORMAT_VERSION: u32 = 2;
/// The version-1 manifest layout, still READ: a 12-byte header and entries with no slot id.
#[cfg(feature = "mmap")]
const NAMED_FORMAT_VERSION_V1: u32 = 1;
/// (Copilot review #69, finding 3) Smallest possible on-disk size of one manifest
/// entry: `[kind u8][len u32]` (1 + 4) with a zero-length value. The post-header byte count
/// divided by this is a hard upper bound on the entry count, so `open_named` clamps its
/// pre-allocation to it — a hostile `count` field can never drive an unbounded reservation.
#[cfg(feature = "mmap")]
const MIN_MANIFEST_ENTRY_BYTES: usize = 5;
/// Smallest possible on-disk size of one VERSION-2 entry: the `[slot u32]` id ahead of the
/// version-1 `[kind u8][len u32]`.
#[cfg(feature = "mmap")]
const MIN_MANIFEST_ENTRY_BYTES_V2: usize = MIN_MANIFEST_ENTRY_BYTES + 4;

/// Publishes the manifest saved with a renamed survivor tree before discarding the old tree.
/// Its absence means it was already published, or this tree predates staged manifests.
#[cfg(feature = "mmap")]
fn complete_named_manifest(dir: &std::path::Path) -> std::io::Result<()> {
    let named = dir.join(NAMED_SUBDIR);
    let pending = named.join(PENDING_NAMED_MANIFEST);
    let bytes = match std::fs::read(&pending) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    write_fresh(&dir.join(NAMED_MANIFEST), &bytes)?;
    std::fs::remove_file(pending)?;
    fsync_dir(&named)
}

/// (sq-3ui0) Writes the named-graph manifest `dir/named.bin`: the magic +
/// format version + count, then each graph name in order (see [`encode_graph_name`]). The
/// sub-graph directories `dir/named/<i>/` must already be durable before this is called —
/// the manifest's presence is the commit point for the named-graph set.
///
/// (Copilot review #69, findings 1+2) The write is ATOMIC and DURABLE: a plain
/// `std::fs::write` truncates `named.bin` IN PLACE, so a crash mid-write leaves a partial
/// (corrupt) manifest that `open_named` then rejects as `InvalidData` — bricking the dataset.
/// Instead we write the full image to a sibling `named.bin.tmp`, fsync IT (its bytes are
/// durable), `rename` it over `named.bin` (the rename is atomic — a reader sees either the old
/// complete manifest or the new complete manifest, never a torn one), then fsync the PARENT
/// `dir` (which is what actually contains `named.bin`) so the rename — i.e. the commit point of
/// the whole named-graph set — survives a crash. This is the same temp-file + fsync + rename +
/// dir-fsync discipline the compaction directory-swap uses (`Graph::compact`).
#[cfg(feature = "mmap")]
fn write_named_manifest(
    dir: &std::path::Path,
    entries: &[(u32, Term)],
    next_slot: u32,
) -> std::io::Result<()> {
    write_named_manifest_version(dir, entries, next_slot, NAMED_FORMAT_VERSION)
}

#[cfg(feature = "mmap")]
fn write_named_manifest_version(
    dir: &std::path::Path,
    entries: &[(u32, Term)],
    next_slot: u32,
    version: u32,
) -> std::io::Result<()> {
    use std::io::Write;
    // Require unique slots in the manifest.
    let mut seen = std::collections::HashSet::new();
    for (slot, _) in entries {
        if !seen.insert(*slot) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "two named graphs claim slot {} in the manifest for {}",
                    slot,
                    dir.display()
                ),
            ));
        }
    }
    let count = u32::try_from(entries.len())
        .map_err(|_| std::io::Error::other("more named graphs than a slot id can hold"))?;
    let mut buf = Vec::with_capacity(16 + entries.len() * 36);
    buf.extend_from_slice(&NAMED_MANIFEST_MAGIC.to_le_bytes());
    buf.extend_from_slice(&version.to_le_bytes());
    buf.extend_from_slice(&count.to_le_bytes());
    // Persist the allocation cursor even when the declared set is empty.
    buf.extend_from_slice(&next_slot.to_le_bytes());
    for (slot, name) in entries {
        buf.extend_from_slice(&slot.to_le_bytes());
        encode_graph_name(&mut buf, name)?;
    }
    // Write the full image to the sibling `named.bin.tmp` (afresh, never through an existing
    // file or link) and fsync its CONTENTS before the rename, so the bytes the rename publishes
    // are already durable (a crash can't surface a zero-length/partial file under the canonical
    // name); then fsync `dir`, so the rename (the commit) is itself durable.
    let mut f = FreshFile::create(&dir.join(NAMED_MANIFEST))?;
    f.write_all(&buf)?;
    f.commit()
}

/// Manifest entries in declared order and the next allocation id.
#[cfg(feature = "mmap")]
struct NamedManifest {
    entries: Vec<(u32, Term)>,
    next_slot: u32,
}

/// Reads `dir/named.bin`, returning `None` when no manifest is present.
#[cfg(feature = "mmap")]
fn read_named_manifest(dir: &std::path::Path) -> std::io::Result<Option<NamedManifest>> {
    read_named_manifest_inner(&dir.join(NAMED_MANIFEST), false)
}

#[cfg(feature = "mmap")]
fn read_named_manifest_path(path: &std::path::Path) -> std::io::Result<Option<NamedManifest>> {
    read_named_manifest_inner(path, false)
}

#[cfg(feature = "mmap")]
fn read_named_manifest_inner(
    path: &std::path::Path,
    repair_tail: bool,
) -> std::io::Result<Option<NamedManifest>> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let bad = |msg: &str| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{}: {}", path.display(), msg),
        )
    };
    if bytes.len() < 12 {
        return Err(bad("manifest too short for header"));
    }
    if u32::from_le_bytes(bytes[0..4].try_into().expect("4 bytes")) != NAMED_MANIFEST_MAGIC {
        return Err(bad("bad magic (not a named-graph manifest)"));
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().expect("4 bytes"));
    let stable = if version == named_append::VERSION
        && path.file_name().is_some_and(|n| n == NAMED_MANIFEST)
    {
        named_append::stable_boundary(path, bytes.len(), repair_tail)?
    } else {
        None
    };
    let prefix = &bytes[..stable.unwrap_or(bytes.len())];
    let count = u32::from_le_bytes(bytes[8..12].try_into().expect("4 bytes")) as usize;
    let (header_len, entry_bytes, versioned) = match version {
        NAMED_FORMAT_VERSION | named_append::VERSION => (16usize, MIN_MANIFEST_ENTRY_BYTES_V2, true),
        NAMED_FORMAT_VERSION_V1 => (12usize, MIN_MANIFEST_ENTRY_BYTES, false),
        other => {
            return Err(bad(&format!(
                "unsupported named-graph manifest format version {other}"
            )))
        }
    };
    if bytes.len() < header_len {
        return Err(bad("manifest too short for header"));
    }
    let remaining = prefix.len() - header_len;
    let mut entries: Vec<(u32, Term)> = Vec::new();
    entries
        .try_reserve(count.min(remaining / entry_bytes))
        .map_err(|e| bad(&e.to_string()))?;
    let mut seen_slots = std::collections::HashSet::new();
    let mut pos = header_len;
    for i in 0..count {
        let slot = if versioned {
            if pos + 4 > prefix.len() {
                return Err(bad("an entry's slot id runs past the manifest"));
            }
            let slot = u32::from_le_bytes(bytes[pos..pos + 4].try_into().expect("4 bytes"));
            pos += 4;
            slot
        } else {
            // Version 1: the slot IS the position, which its contiguous layout guarantees.
            u32::try_from(i).map_err(|_| bad("more entries than a slot id can hold"))?
        };
        let (name, next) = decode_graph_name(prefix, pos).map_err(|m| bad(&m))?;
        pos = next;
        // Require unique slots in the decoded manifest.
        if !seen_slots.insert(slot) {
            return Err(bad(&format!("two entries claim slot {}", slot)));
        }
        entries.push((slot, name));
    }
    // The manifest must end at the last declared entry.
    if version != named_append::VERSION && pos != bytes.len() {
        return Err(bad(&format!(
            "{} bytes follow the last of the {} declared entries",
            bytes.len() - pos,
            count
        )));
    }
    let next_slot = if versioned {
        u32::from_le_bytes(bytes[12..16].try_into().expect("4 bytes"))
    } else {
        // Version 1 handed out positions, so the count is the first id it had not used.
        u32::try_from(count).map_err(|_| bad("more entries than a slot id can hold"))?
    };
    // The allocation cursor must follow every declared slot.
    let highest_used = entries.iter().map(|(s, _)| *s).max();
    let next_slot = match highest_used {
        Some(highest) if next_slot <= highest => highest.saturating_add(1),
        _ => next_slot,
    };
    if version == named_append::VERSION {
        let manifest = named_append::read_tail(path, &prefix[pos..], entries, next_slot)?;
        if repair_tail && stable.is_some() {
            named_append::repair(path, prefix)?;
        }
        return Ok(Some(manifest));
    }
    Ok(Some(NamedManifest { entries, next_slot }))
}

/// (sq-3ui0) Serialise a graph-name term into the manifest buffer as
/// `[kind u8][len u32][raw value bytes]`, where kind is 0 for a NamedNode (value = the
/// raw IRI) and 1 for a BlankNode (value = the raw label). Storing the RAW string with a
/// length prefix avoids any N-Triples escaping ambiguity on the round-trip. Graph names
/// are only ever NamedNode or BlankNode (never a literal/triple — see
/// [`load_dataset`](Graph::load_dataset) / [`apply_delta_nquads`](Graph::apply_delta_nquads)).
#[cfg(feature = "mmap")]
fn encode_graph_name(buf: &mut Vec<u8>, name: &Term) -> std::io::Result<()> {
    let (kind, val): (u8, &str) = match name {
        Term::NamedNode(n) => (0, n.as_str()),
        Term::BlankNode(b) => (1, b.as_str()),
        other => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "graph name refused: {} is neither an IRI nor a blank node, so it cannot name a graph",
                    other
                ),
            ))
        }
    };
    let bytes = val.as_bytes();
    let len = u32::try_from(bytes.len()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "graph name refused: its {} bytes do not fit the on-disk u32 length field",
                bytes.len()
            ),
        )
    })?;
    buf.push(kind);
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(bytes);
    Ok(())
}

/// (sq-3ui0) Inverse of [`encode_graph_name`]: decode the term starting at
/// `pos`, returning it plus the offset just past it. Bounds-checked — a truncated or
/// non-UTF-8 record is a clean `Err`, never a panic / OOB read (the manifest is a trusted
/// asset, but the loader stays memory-safe under corruption like the rest of `open`).
#[cfg(feature = "mmap")]
fn decode_graph_name(bytes: &[u8], pos: usize) -> Result<(Term, usize), String> {
    let kind = *bytes.get(pos).ok_or("truncated manifest (missing kind byte)")?;
    let lo = pos + 1;
    let len_end = lo + 4;
    let len_bytes = bytes.get(lo..len_end).ok_or("truncated manifest (missing length)")?;
    let len = u32::from_le_bytes(len_bytes.try_into().expect("4 bytes")) as usize;
    let val_end = len_end.checked_add(len).ok_or("graph name length overflows")?;
    let val_bytes = bytes.get(len_end..val_end).ok_or("truncated manifest (length exceeds buffer)")?;
    let val = std::str::from_utf8(val_bytes).map_err(|_| "non-UTF-8 graph name in manifest".to_string())?;
    let term = match kind {
        0 => Term::NamedNode(oxrdf::NamedNode::new(val).map_err(|e| format!("invalid IRI graph name: {e}"))?),
        1 => Term::BlankNode(oxrdf::BlankNode::new(val).map_err(|e| format!("invalid blank-node graph name: {e}"))?),
        k => return Err(format!("unknown graph-name kind byte {k}")),
    };
    Ok((term, val_end))
}

/// Opens the log file at `path` (a WAL or the transaction journal), creating it if missing, for
/// appending and emptying: writable but not in append mode, since an append-mode handle on
/// Windows lacks the right to truncate (`set_len` fails with access denied), with the cursor
/// at the end. Only the directory's lock holder writes it, so a write at the cursor appends.
#[cfg(feature = "mmap")]
fn open_log(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::io::Seek;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.seek(std::io::SeekFrom::End(0))?;
    Ok(file)
}

/// Makes the entry durable after the first frame's data sync, before acknowledging the append.
/// The tree's writer permit serializes barriers; descriptor closure preserves this shared state.
#[cfg(feature = "mmap")]
fn sync_log_entry(
    file: &std::fs::File,
    path: &std::path::Path,
    needs_entry_sync: &std::sync::atomic::AtomicBool,
) -> std::io::Result<()> {
    if needs_entry_sync.load(std::sync::atomic::Ordering::Acquire) {
        file.sync_all()?;
        #[cfg(test)]
        crash::synced(path);
        fault_point("log-file-synced", path)?;
        fsync_dir(path.parent().unwrap_or_else(|| std::path::Path::new(".")))?;
        fault_point("log-opened", path)?;
        needs_entry_sync.store(false, std::sync::atomic::Ordering::Release);
    }
    Ok(())
}

#[cfg(feature = "mmap")]
fn sync_log_data(file: &std::fs::File, path: &std::path::Path) -> std::io::Result<()> {
    fault_point("sync-data", path)?;
    #[cfg(test)]
    if io_fault::sync_fails(path) {
        return Err(std::io::Error::other(format!("injected fsync fault for {}", path.display())));
    }
    file.sync_data()?;
    #[cfg(test)]
    crash::synced(path);
    Ok(())
}

/// Empties a log opened by [`open_log`] and puts the cursor back at its start, then syncs.
#[cfg(feature = "mmap")]
fn truncate_log(file: &mut std::fs::File) -> std::io::Result<()> {
    use std::io::Seek;
    file.set_len(0)?;
    file.seek(std::io::SeekFrom::Start(0))?;
    file.sync_data()
}

/// The append-only write-ahead log of update operations for a directory-backed graph.
///
/// (review 1593) Entries are framed as ATOMIC BATCHES, not independent per-triple
/// records, so a crash mid-append can never leave a PARTIALLY-applied batch on replay. Each
/// batch is laid out as:
///
/// ```text
/// [BATCH_MAGIC u32][n_records u32][body_len u32]   <- header
/// <body_len bytes of records>                       <- each: [op u8][len u32][N-Triples bytes]
/// [checksum u64][COMMIT_MARKER u32]                 <- commit trailer (written last)
/// ```
///
/// The checksum (FNV-1a over the header + body) plus the trailing commit marker form the
/// COMMIT POINT: `replay` only applies a batch whose trailer is present AND whose checksum
/// matches, and TRUNCATES the log at the start of the first batch that fails either check
/// (the torn tail of an interrupted append). So replay applies exactly the batches that were
/// fully durable — never a prefix of one. Direct appends sync each batch; journal-covered
/// appends defer that sync until checkpoint.
#[cfg(feature = "mmap")]
struct Wal {
    dir: std::path::PathBuf,
    needs_entry_sync: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// This is a named graph with a full base, which compaction may be able to pack.
    full_child: bool,
}

#[cfg(feature = "mmap")]
type WalRecord = (bool, [Term; 3]);

/// Test-only thread-local append faults and path-scoped file-sync faults.
#[cfg(all(test, feature = "mmap"))]
mod io_fault {
    use std::cell::Cell;
    use std::thread::LocalKey;

    /// Nothing is injected.
    pub(crate) const DISARMED: usize = usize::MAX;

    thread_local! {
        pub(crate) static WAL_DROP_TAIL: Cell<usize> = const { Cell::new(DISARMED) };
        pub(crate) static JOURNAL_DROP_TAIL: Cell<usize> = const { Cell::new(DISARMED) };
    }

    /// The EXACT store file whose `fsync` the durability barrier should report as FAILING.
    /// A whole path, not a file name, so an arming is confined to the arming test's own store
    /// and cannot reach a test running beside it.
    pub(crate) static SYNC_FAILS_FOR: std::sync::Mutex<Option<std::path::PathBuf>> =
        std::sync::Mutex::new(None);

    /// Arm the file-sync failure for the duration of the returned guard, so a test that panics
    /// while it is armed cannot leave it armed for the next one.
    pub(crate) fn fail_sync_for(path: &std::path::Path) -> SyncFault {
        *SYNC_FAILS_FOR.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.to_path_buf());
        SyncFault
    }

    /// Disarms the file-sync failure when dropped.
    pub(crate) struct SyncFault;

    impl Drop for SyncFault {
        fn drop(&mut self) {
            *SYNC_FAILS_FOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    /// Whether `path`'s `fsync` is currently armed to fail.
    pub(crate) fn sync_fails(path: &std::path::Path) -> bool {
        SYNC_FAILS_FOR
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            == Some(path)
    }

    /// Serialises the tests that arm an injection point against each other.
    pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Arm one injection point for exactly ONE append.
    pub(crate) fn arm(point: &'static LocalKey<Cell<usize>>, drop_tail: usize) {
        point.with(|p| p.set(drop_tail));
    }

    /// Disarm and report, so one arming injects one failure and the next append is normal.
    pub(crate) fn take(point: &'static LocalKey<Cell<usize>>) -> Option<usize> {
        match point.with(|p| p.replace(DISARMED)) {
            DISARMED => None,
            drop_tail => Some(drop_tail.max(1)),
        }
    }
}

#[cfg(feature = "mmap")]
impl Wal {
    const INSERT: u8 = 0;
    const DELETE: u8 = 1;
    /// Batch frame magic ("WBA1" little-endian) — starts every batch header.
    const BATCH_MAGIC: u32 = 0x31_41_42_57;
    /// Commit marker ("DONE" little-endian) — written last, after the checksum.
    const COMMIT_MARKER: u32 = 0x45_4E_4F_44;

    fn path(dir: &std::path::Path) -> std::path::PathBuf {
        dir.join("wal.log")
    }

    #[cfg(test)]
    fn open(dir: &std::path::Path) -> std::io::Result<Wal> {
        open_log(&Self::path(dir))?;
        Ok(Self::new(dir, false))
    }

    fn new(dir: &std::path::Path, full_child: bool) -> Wal {
        // Even an existing entry may come from an interrupted open, so the first append syncs it.
        Wal {
            dir: dir.to_path_buf(),
            needs_entry_sync: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            full_child,
        }
    }

    /// FNV-1a 64-bit checksum (no extra deps; deterministic across runs/platforms).
    fn checksum(bytes: &[u8]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
        h
    }

    /// Appends one ATOMIC batch — delete records first, then inserts (the order
    /// `apply_delta` applies them) — framed with a header + checksum + commit marker, and
    /// fsyncs, so the WHOLE batch is durable as a unit BEFORE it is applied in memory. A
    /// crash mid-append leaves an uncommitted tail that `replay` discards entirely.
    fn append_batch(
        &mut self,
        inserts: &[[Term; 3]],
        deletes: &[[Term; 3]],
    ) -> std::io::Result<()> {
        let path = Self::path(&self.dir);
        let mut file = open_log(&path)?;
        Self::write_frame(&mut file, &path, &Self::frame(inserts, deletes)?)?;
        sync_log_data(&file, &path)?;
        sync_log_entry(&file, &path, &self.needs_entry_sync)
    }

    fn append_batch_deferred(
        &mut self,
        inserts: &[[Term; 3]],
        deletes: &[[Term; 3]],
    ) -> std::io::Result<()> {
        let buf = Self::frame(inserts, deletes)?;
        let path = Self::path(&self.dir);
        Self::write_frame(&mut open_log(&path)?, &path, &buf)
    }

    fn record_count(inserts: usize, deletes: usize) -> std::io::Result<u32> {
        // Keep the exact total for the diagnostic even when it exceeds usize.
        let count = inserts as u128 + deletes as u128;
        u32::try_from(count).map_err(|_| Self::too_big("the record count", count))
    }

    fn frame(inserts: &[[Term; 3]], deletes: &[[Term; 3]]) -> std::io::Result<Vec<u8>> {
        let n_records = Self::record_count(inserts.len(), deletes.len())?;
        let mut body = Vec::new();
        for t in deletes {
            Self::push_record(&mut body, Self::DELETE, t)?;
        }
        for t in inserts {
            Self::push_record(&mut body, Self::INSERT, t)?;
        }
        let body_len =
            u32::try_from(body.len()).map_err(|_| Self::too_big("the batch body", body.len()))?;
        let mut buf = Vec::with_capacity(body.len() + 24);
        buf.extend_from_slice(&Self::BATCH_MAGIC.to_le_bytes());
        buf.extend_from_slice(&n_records.to_le_bytes());
        buf.extend_from_slice(&body_len.to_le_bytes());
        buf.extend_from_slice(&body);
        // Checksum covers everything written so far (header + body); the commit marker is
        // appended AFTER the checksum so a torn write can't produce a valid-looking trailer.
        let crc = Self::checksum(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&Self::COMMIT_MARKER.to_le_bytes());
        Ok(buf)
    }

    fn write_frame(file: &mut std::fs::File, path: &std::path::Path, buf: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        // Test-only partial-frame append failure.
        #[cfg(test)]
        if let Some(drop_tail) = io_fault::take(&io_fault::WAL_DROP_TAIL) {
            let keep = buf.len().saturating_sub(drop_tail);
            file.write_all(&buf[..keep])?;
            file.sync_data()?;
            return Err(std::io::Error::other(
                "injected WAL append fault: a partial frame is on disk",
            ));
        } // Another handle on this log (in this process) may have appended since this one did:
          // write at the end, never over it.
        std::io::Seek::seek(file, std::io::SeekFrom::End(0))?;
        file.write_all(buf)?;
        fault_point("wal-appended", path)
    }

    fn push_record(buf: &mut Vec<u8>, op: u8, t: &[Term; 3]) -> std::io::Result<()> {
        validate_triple_positions(t)?;
        // oxrdf's Display is the canonical N-Triples serialisation of each term.
        let line = format!("{} {} {} .\n", t[0], t[1], t[2]);
        let len =
            u32::try_from(line.len()).map_err(|_| Self::too_big("a triple record", line.len()))?;
        buf.push(op);
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(line.as_bytes());
        Ok(())
    }

    /// The error a frame field too large for its `u32` on-disk slot is refused with, UNWRITTEN.
    fn too_big(what: &str, n: impl std::fmt::Display) -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "WAL batch refused: {} is {}, which does not fit the on-disk u32 field",
                what, n
            ),
        )
    }

    /// Empties the log (after a compaction persisted the folded base).
    fn truncate(&mut self) -> std::io::Result<()> {
        fault_point("wal-truncate", &self.dir)?;
        let path = Self::path(&self.dir);
        match std::fs::OpenOptions::new().write(true).open(&path) {
            Ok(mut file) => truncate_log(&mut file),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Reads `dir`'s log into `(is_insert, triple)` ops in append order, batch by batch.
    /// Only fully-committed batches (intact header + body + matching checksum + commit
    /// marker) are applied. Writable replay truncates incomplete batches so subsequent
    /// appends start at a clean batch boundary.
    #[cfg(test)]
    fn replay(dir: &std::path::Path) -> std::io::Result<Vec<WalRecord>> {
        Self::read(dir, LogReplay::WritableLazy(&std::cell::Cell::new(false)))
    }

    fn read(dir: &std::path::Path, replay: LogReplay<'_>) -> std::io::Result<Vec<WalRecord>> {
        Ok(read_log(&Self::path(dir), replay, Self::scan)?.0)
    }

    fn scan(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<(Vec<WalRecord>, usize)> {
        // One record: `[op u8][len u32][N-Triples line]` — at least five bytes, which is what
        // bounds the untrusted header count in the shared scanner.
        scan_committed_frames(
            path,
            bytes,
            5,
            |magic| Ok(magic == Self::BATCH_MAGIC),
            |_, body, pos| {
                if *pos + 5 > body.len() {
                    return Err(committed_body_error(
                        path,
                        "a record header runs past the body",
                    ));
                }
                let op = body[*pos];
                let len = u32::from_le_bytes(body[*pos + 1..*pos + 5].try_into().expect("4 bytes"))
                    as usize;
                let start = *pos + 5;
                let Some(end) = start.checked_add(len).filter(|&e| e <= body.len()) else {
                    return Err(committed_body_error(path, "a record runs past the body"));
                };
                // Accept only the defined WAL opcodes.
                let insert = match op {
                    Self::INSERT => true,
                    Self::DELETE => false,
                    other => {
                        return Err(committed_body_error(
                            path,
                            &format!("record opcode {} is not insert or delete", other),
                        ));
                    }
                };
                let Some(t) = parse_nt_record(&body[start..end]) else {
                    return Err(committed_body_error(
                        path,
                        "a record is not one readable N-Triples statement",
                    ));
                };
                *pos = end;
                Ok((insert, t))
            },
        )
    }
}

/// Decodes committed frames shared by both durable log formats.
#[cfg(feature = "mmap")]
fn scan_committed_frames<T>(
    path: &std::path::Path,
    bytes: &[u8],
    min_record_bytes: usize,
    accept_magic: impl Fn(u32) -> std::io::Result<bool>,
    mut decode_record: impl FnMut(u32, &[u8], &mut usize) -> std::io::Result<T>,
) -> std::io::Result<(Vec<T>, usize)> {
    let mut out: Vec<T> = Vec::new();
    let mut good = 0usize; // end of the last fully-committed frame
    while good < bytes.len() {
        let bstart = good;
        if bstart + 12 > bytes.len() {
            break; // torn header
        }
        let rd =
            |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        let magic = rd(bstart);
        if !accept_magic(magic)? {
            break; // not a frame of this reader's format (corruption / torn tail)
        }
        let n_records = rd(bstart + 4) as usize;
        let body_len = rd(bstart + 8) as usize;
        let body_start = bstart + 12;
        let Some(body_end) = body_start
            .checked_add(body_len)
            .filter(|&e| e <= bytes.len())
        else {
            break; // torn body
        };
        // Commit trailer: checksum (8) + marker (4).
        let Some(trailer_end) = body_end.checked_add(12).filter(|&e| e <= bytes.len()) else {
            break; // trailer not yet written — uncommitted frame
        };
        let stored_crc =
            u64::from_le_bytes(bytes[body_end..body_end + 8].try_into().expect("8 bytes"));
        if rd(body_end + 8) != Wal::COMMIT_MARKER
            || Wal::checksum(&bytes[bstart..body_end]) != stored_crc
        {
            break; // uncommitted / corrupt frame — discard the tail
        }
        let body = &bytes[body_start..body_end];
        let max_records = body.len() / min_record_bytes;
        if n_records > max_records {
            return Err(committed_body_error(
                path,
                &format!(
                    "it declares {} records, more than its {}-byte body can hold",
                    n_records,
                    body.len()
                ),
            ));
        }
        let mut frame: Vec<T> = Vec::new();
        frame
            .try_reserve(n_records)
            .map_err(|e| std::io::Error::other(format!("{}: {}", path.display(), e)))?;
        let mut pos = 0usize;
        for _ in 0..n_records {
            frame.push(decode_record(magic, body, &mut pos)?);
        }
        if pos != body.len() {
            return Err(committed_body_error(
                path,
                &format!("{} byte(s) follow the last record", body.len() - pos),
            ));
        }
        // Reserve the aggregate output before extending it with this frame.
        reserve_replay_output(&mut out, frame.len(), path)?;
        out.extend(frame);
        good = trailer_end;
    }
    Ok((out, good))
}

#[cfg(feature = "mmap")]
fn reserve_replay_output<T>(
    out: &mut Vec<T>,
    additional: usize,
    path: &std::path::Path,
) -> std::io::Result<()> {
    fault_point("reserve-output", path)?;
    out.try_reserve(additional)
        .map_err(|e| std::io::Error::other(format!("{}: {e}", path.display())))
}

/// Reports a committed frame that cannot be decoded.
#[cfg(feature = "mmap")]
fn committed_body_error(path: &std::path::Path, why: &str) -> std::io::Error {
    std::io::Error::other(format!(
        "{}: a committed frame cannot be read back ({}); it was written by a different build and is not replayed",
        path.display(),
        why
    ))
}

/// How log replay handles an absent file and whether it may truncate a torn tail.
#[cfg(feature = "mmap")]
#[derive(Clone, Copy)]
enum LogReplay<'a> {
    ReadOnly,
    Writable,
    /// The cell records a successful create probe for the containing directory.
    WritableLazy(&'a std::cell::Cell<bool>),
}

/// Reads committed records and reports whether any committed bytes remain. Writable replay
/// checks write access before reading and truncates a torn tail using the same descriptor.
#[cfg(feature = "mmap")]
fn read_log<T>(
    path: &std::path::Path,
    replay: LogReplay<'_>,
    scan: impl FnOnce(&std::path::Path, &[u8]) -> std::io::Result<(Vec<T>, usize)>,
) -> std::io::Result<(Vec<T>, bool)> {
    use std::io::Read;

    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    let writable = !matches!(replay, LogReplay::ReadOnly);
    let create = matches!(replay, LogReplay::Writable);
    if writable {
        fault_point("replay-log-open-write", path)?;
        options.write(true).create(create).truncate(false);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => {
            if let LogReplay::WritableLazy(checked) = replay {
                if !checked.get() {
                    fault_point("replay-log-create-probe", path)?;
                    // An interruption can leave only an empty, valid log.
                    let probe = options.create_new(true).open(path)?;
                    drop(probe);
                    std::fs::remove_file(path)?;
                    checked.set(true);
                }
            }
            return Ok((Vec::new(), false));
        }
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let (ops, good) = scan(path, &bytes)?;
    if writable && good < bytes.len() {
        file.set_len(good as u64)?;
        file.sync_data()?;
    }
    Ok((ops, good != 0))
}

/// Durable, refused, or ephemeral write state of a graph.
#[cfg(feature = "mmap")]
enum WriteState {
    /// Directory-backed and writable: every batch is appended and fsynced to this log before it
    /// is applied in memory.
    Durable(Wal),
    /// Previously durable write state, now refused until recovery.
    Poisoned,
    /// Independent in-memory state with overlay-only writes.
    Ephemeral,
}

#[cfg(feature = "mmap")]
impl WriteState {
    /// This graph's log, when it is durable and writable.
    fn log(&self) -> Option<&Wal> {
        match self {
            WriteState::Durable(w) => Some(w),
            WriteState::Poisoned | WriteState::Ephemeral => None,
        }
    }

    /// This graph's log for appending, when it is durable and writable.
    fn log_mut(&mut self) -> Option<&mut Wal> {
        match self {
            WriteState::Durable(w) => Some(w),
            WriteState::Poisoned | WriteState::Ephemeral => None,
        }
    }

    /// The directory this graph is durably backed by, when it is durable and writable.
    fn dir(&self) -> Option<std::path::PathBuf> {
        self.log().map(|w| w.dir.clone())
    }

    /// Whether this graph is durable and writable (it holds a log).
    fn is_durable(&self) -> bool {
        matches!(self, WriteState::Durable(_))
    }

    /// The error a write gets in the `Poisoned` state, or `Ok(())` in the other two.
    fn refuse_if_poisoned(&self, what: &str) -> Result<(), String> {
        match self {
            WriteState::Poisoned => Err(format!(
                "{} refused: this graph lost its write-ahead log to a failed durable write; the store is frozen until it is reopened",
                what
            )),
            WriteState::Durable(_) | WriteState::Ephemeral => Ok(()),
        }
    }
}

/// Shared durable-write and layout state for this graph tree.
#[cfg(feature = "mmap")]
struct TreeState {
    /// Set by [`Graph::poison_txn`] and durable I/O failures; cleared only by reopening.
    /// Atomic so a `&Graph` shared across threads can read it.
    poisoned: std::sync::atomic::AtomicBool,
    /// Replacement generations indexed by directory path.
    layout: std::sync::Mutex<LayoutLog>,
    /// Reentrant exclusion for durable operations throughout a graph tree.
    writer: WriterPermit,
    checkpoint: std::sync::Mutex<checkpoint::Pending>,
    group: std::sync::Mutex<Option<group::Group>>,
    // Keep ordinary journal/WAL appends off the group mutex.
    group_active: std::sync::atomic::AtomicBool,
    materializing: std::sync::atomic::AtomicBool,
    /// A base rewrite refused during validation preserves its recovery files through drop.
    checkpoint_on_drop: std::sync::atomic::AtomicBool,
}

/// Tracks replacement generations by directory.
///
/// Recording one directory inserts one hash-map entry. Staleness checks inspect only
/// a handle path and its ancestors. Whole-subtree swaps prune subsumed entries; ordinary
/// slot removals do not scan the accumulated log.
#[cfg(feature = "mmap")]
#[derive(Default)]
struct LayoutLog {
    generation: u64,
    replaced: std::collections::HashMap<std::path::PathBuf, u64>,
}

#[cfg(feature = "mmap")]
impl LayoutLog {
    fn prune_descendants(&mut self, dir: &std::path::Path) {
        self.replaced.retain(|path, _| {
            #[cfg(test)]
            layout_cost::prune_visit();
            path == dir || !path.starts_with(dir)
        });
    }
}

#[cfg(feature = "mmap")]
impl TreeState {
    /// Fresh tree state, poisoned by nothing. Used for an in-memory graph, for a
    /// [`fork`](Graph::fork)/[`snapshot`](Graph::snapshot), and for the root of a newly-opened
    /// durable tree (whose named graphs are then given the same `Arc` by
    /// `Graph::share_tree`).
    fn detached() -> std::sync::Arc<TreeState> {
        std::sync::Arc::new(TreeState {
            poisoned: std::sync::atomic::AtomicBool::new(false),
            layout: std::sync::Mutex::new(LayoutLog::default()),
            writer: WriterPermit::new(),
            checkpoint: std::sync::Mutex::new(checkpoint::Pending::default()),
            group: std::sync::Mutex::new(None),
            group_active: std::sync::atomic::AtomicBool::new(false),
            materializing: std::sync::atomic::AtomicBool::new(false),
            checkpoint_on_drop: std::sync::atomic::AtomicBool::new(true),
        })
    }

    /// The tree's current layout generation — the stamp a handle opened now carries.
    fn generation(&self) -> u64 {
        self.layout
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation
    }

    fn record_replacement(&self, dir: &std::path::Path) -> u64 {
        let mut log = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        log.generation += 1;
        let generation = log.generation;
        #[cfg(test)]
        layout_cost::replacement();
        log.replaced.insert(dir.to_path_buf(), generation);
        generation
    }

    fn record_tree_replacement(&self, dir: &std::path::Path) -> u64 {
        let generation = self.record_replacement(dir);
        let mut log = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        log.prune_descendants(dir);
        generation
    }

    /// Returns the replaced directory at or above `dir` recorded after `since`.
    /// Ancestor lookups depend on path depth rather than the accumulated log size.
    fn replaced_since(
        &self,
        dir: &std::path::Path,
        since: u64,
    ) -> Option<(std::path::PathBuf, u64)> {
        let log = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        if log.replaced.is_empty() {
            return None;
        }
        dir.ancestors().find_map(|ancestor| {
            log.replaced
                .get(ancestor)
                .filter(|at| **at > since)
                .map(|at| (ancestor.to_path_buf(), *at))
        })
    }

    /// Take the tree's writer permit, blocking while another THREAD holds it and admitting a
    /// nested take by the thread that already holds it.
    fn write_permit(&self) -> WriterGuard<'_> {
        self.writer.take()
    }

    fn poisoned(&self) -> bool {
        self.poisoned.load(std::sync::atomic::Ordering::Acquire)
    }

    fn poison(&self) {
        self.poisoned
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

/// Allows one writer thread per graph tree, with reentrant access for that thread.
#[cfg(feature = "mmap")]
struct WriterPermit {
    /// The thread holding the permit and how many times it has taken it, or `None` when free.
    held: std::sync::Mutex<Option<(std::thread::ThreadId, u32)>>,
    /// Signalled when the permit is released, so a waiting thread can take it.
    freed: std::sync::Condvar,
}

#[cfg(feature = "mmap")]
impl WriterPermit {
    fn new() -> WriterPermit {
        WriterPermit {
            held: std::sync::Mutex::new(None),
            freed: std::sync::Condvar::new(),
        }
    }

    fn take(&self) -> WriterGuard<'_> {
        let me = std::thread::current().id();
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match *held {
                None => {
                    *held = Some((me, 1));
                    return WriterGuard { permit: self };
                }
                Some((owner, depth)) if owner == me => {
                    *held = Some((owner, depth + 1));
                    return WriterGuard { permit: self };
                }
                Some(_) => {
                    held = self.freed.wait(held).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }

    fn release(&self) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        match *held {
            Some((owner, depth)) if depth > 1 => *held = Some((owner, depth - 1)),
            _ => {
                *held = None;
                self.freed.notify_one();
            }
        }
    }
}

/// Holds the tree's writer permit until it is dropped.
#[cfg(feature = "mmap")]
struct WriterGuard<'a> {
    permit: &'a WriterPermit,
}

#[cfg(feature = "mmap")]
impl Drop for WriterGuard<'_> {
    fn drop(&mut self) {
        self.permit.release();
    }
}

/// (sq-ycle) One record of a redo-journal frame — the unit the parent-level redo
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxnOp {
    /// Add `triple` to the graph `slot` names.
    Insert {
        /// `None` = the default graph; `Some(name)` = that named graph.
        slot: Option<Term>,
        /// The triple to add.
        triple: [Term; 3],
    },
    /// Remove `triple` from the graph `slot` names (a no-op if absent — set semantics).
    Delete {
        /// `None` = the default graph; `Some(name)` = that named graph.
        slot: Option<Term>,
        /// The triple to remove.
        triple: [Term; 3],
    },
    /// The named graph exists after this frame (find-or-create on replay).
    Create(Term),
    /// The named graph does not exist after this frame (no-op-on-absent on replay).
    Drop(Term),
}

/// (sq-ycle) Serialise a journal SLOT — the graph a record targets — into `buf`.
/// A named slot reuses the manifest's [`encode_graph_name`] (kind 0 NamedNode / 1 BlankNode);
/// the DEFAULT graph (`None`) gets a distinct marker byte (kind 2, no payload) so [`decode_slot`]
/// can tell "default graph" apart from "named graph" unambiguously on replay.
#[cfg(feature = "mmap")]
fn encode_slot(buf: &mut Vec<u8>, slot: &Option<Term>) -> std::io::Result<()> {
    match slot {
        Some(name) => encode_graph_name(buf, name),
        // Default-graph marker: kind 2, no length/value (kinds 0/1 are NamedNode/BlankNode).
        None => {
            buf.push(2);
            Ok(())
        }
    }
}

/// (sq-ycle) Inverse of [`encode_slot`]: decode a slot at `pos`, returning it plus the
/// offset just past it. Kind 2 (no payload) is the default graph; 0/1 defer to [`decode_graph_name`]
/// for a NamedNode/BlankNode. Bounds-checked — a truncated record is a clean `Err`, never a panic.
#[cfg(feature = "mmap")]
fn decode_slot(bytes: &[u8], pos: usize) -> Result<(Option<Term>, usize), String> {
    match bytes.get(pos) {
        Some(2) => Ok((None, pos + 1)),
        Some(0) | Some(1) => {
            let (term, end) = decode_graph_name(bytes, pos)?;
            Ok((Some(term), end))
        }
        Some(k) => Err(format!("unknown txn slot kind byte {k}")),
        None => Err("truncated txn record (missing slot kind byte)".to_string()),
    }
}

/// The parent-level redo journal (`txn.log`) is the commit point for an atomic
/// multi-operation update. A group concatenates complete frames into one write and
/// data sync; singleton updates use the same writer. Individual frames remain the
/// recovery units: a failed group sync may leave a prefix of unacknowledged frames.
/// Materialization is visible in memory inside a group, but all WAL bytes are buffered
/// until that sync succeeds.
/// The first append also completes [`sync_log_entry`]. During
/// materialization, WAL frames are appended without syncing and named-layout changes
/// are retained in the shared tree until checkpoint. Direct writes checkpoint first
/// and retain their own WAL sync, preserving order with earlier journal frames.
///
/// [`Graph::finish_txn`] retains frames between updates. A checkpoint syncs dirty WALs,
/// persists new empty slot bases plus their WALs, and durably publishes named manifests
/// before truncating and syncing the journal. Checkpoints run at
/// [`checkpoint::JOURNAL_CHECKPOINT_BYTES`], before base rewrites or saves, on explicit
/// [`Graph::clear_txn`] / [`Graph::close`], on clean drop, and after recovery. Failed
/// syncs freeze the shared tree; the failed descriptor is never synced again.
/// Staging validation refusals preserve logs through drop; a successful write or explicit checkpoint
/// restores normal close behavior. A failed journal-truncation sync preserves whole frames
/// by atomic fresh-file publication, without reusing the failed descriptor.
///
/// Recovery replays all retained frames in order over independent WAL prefixes. For
/// each triple, the last insert/delete in the retained sequence determines membership,
/// regardless of which earlier writes survived. CREATE preserves an existing graph;
/// DROP removes its entire incarnation. After a DROP, every triple in a later incarnation
/// comes from a subsequent journal insert. Thus a replayed DROP may discard a WAL ahead
/// of that frame without losing state: later frames reconstruct the final incarnation.
/// Monotonic slot allocation never reuses the removed directory. The same argument
/// applies when recovery itself is interrupted; the journal remains until checkpoint.
///
/// Frame layout (the same framing discipline as [`Wal::append_batch`]):
///
/// ```text
/// [TXN_MAGIC u32][n_records u32][body_len u32]   <- header
/// <body_len bytes of records>                     <- data:      [op u8][slot ...][nt_len u32][N-Triples]
///                                                 <- existence: [op u8][slot ...]
/// [checksum u64][COMMIT_MARKER u32]               <- commit trailer (written last)
/// ```
///
/// (sq-ycle) A record is a DATA change (`INSERT`/`DELETE`, carrying a triple) or a
/// GRAPH-EXISTENCE change (`CREATE`/`DROP`, carrying only its named slot) — see [`TxnOp`]. The
/// existence records are why the frame magic is `WTX2`; a `WTX1` frame written by an older build
/// is still replayed, with data records only.
///
/// where a record's SLOT is [`encode_slot`]'s `[kind u8]( [len u32][value] )?` and the triple is
/// the N-Triples line + `u32` length, exactly as [`Wal::push_record`] frames it (so the same
/// [`parse_nt_record`] decodes it). The FNV-1a [`Wal::checksum`] over header+body plus the trailing
/// [`Wal::COMMIT_MARKER`] form the commit point: [`read`](TxnJournal::read) applies only frames
/// whose trailer is present AND whose checksum matches. Writable replay truncates at the first
/// torn frame, so a partial frame is never applied.
#[cfg(feature = "mmap")]
struct TxnJournal {
    needs_entry_sync: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The store directory this journal belongs to — needed to announce the journal's format to
    /// older binaries (see [`TxnJournal::mark_store_format`]).
    dir: std::path::PathBuf,
    /// Set when an append, or the materialisation after one, failed: the journal may then
    /// hold a frame reported as failed, so it takes no further frame, and keeps what it holds,
    /// until reopened.
    poisoned: bool,
    /// Whether this handle has already confirmed the store's format marker covers `WTX2`
    /// frames, so the check costs one read per handle rather than one per commit.
    format_marked: bool,
}

#[cfg(feature = "mmap")]
impl TxnJournal {
    const INSERT: u8 = 0;
    const DELETE: u8 = 1;
    /// Named-graph existence opcodes carry a named slot and no triple payload.
    const CREATE: u8 = 2;
    const DROP: u8 = 3;
    /// Current transaction-frame magic (`WTX2`), distinct from per-graph WAL frames.
    const TXN_MAGIC: u32 = 0x32_58_54_57;
    /// Previous transaction-frame magic (`WTX1`), retained for reading existing journals.
    const TXN_MAGIC_V1: u32 = 0x31_58_54_57;
    /// Shared transaction-frame magic prefix (`WTX`) used to recognize format versions.
    const TXN_MAGIC_FAMILY: u32 = 0x00_58_54_57;

    fn path(dir: &std::path::Path) -> std::path::PathBuf {
        dir.join("txn.log")
    }

    #[cfg(test)]
    fn open(dir: &std::path::Path) -> std::io::Result<TxnJournal> {
        open_log(&Self::path(dir))?;
        Ok(Self::new(dir, false))
    }

    fn new(dir: &std::path::Path, format_marked: bool) -> TxnJournal {
        TxnJournal {
            needs_entry_sync: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            dir: dir.to_path_buf(),
            poisoned: false,
            format_marked,
        }
    }

    /// Updates store metadata before this handle writes its first current-format frame.
    fn mark_store_format(&mut self) -> std::io::Result<()> {
        if self.format_marked {
            return Ok(());
        }
        let meta = self.dir.join("dict-meta.bin");
        let mut bytes = match std::fs::read(&meta) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(std::io::Error::other(format!(
                    "atomic UPDATE refused: {} is on the legacy single-file dict.bin layout, which carries no format version an older build would refuse, so a journal frame written here could be truncated by one; re-save the store with this build to migrate it",
                    self.dir.display()
                )));
            }
            // Propagate metadata inspection errors.
            Err(e) => return Err(e),
        };
        if bytes.len() < 8
            || u32::from_le_bytes(bytes[0..4].try_into().expect("4 bytes")) != dict::DICT_META_MAGIC
        {
            return Err(std::io::Error::other(format!(
                "atomic UPDATE refused: {} is not a readable dictionary header, so the store's format version cannot be marked",
                meta.display()
            )));
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().expect("4 bytes"));
        if version == dict::DICT_META_VERSION {
            self.format_marked = true;
            return Ok(());
        }
        bytes[4..8].copy_from_slice(&dict::DICT_META_VERSION.to_le_bytes());
        write_fresh(&meta, &bytes)?;
        self.format_marked = true;
        Ok(())
    }

    /// Frames `records` (each `(is_insert, slot, triple)`) into ONE checksummed frame and fsyncs —
    /// the commit point for one `apply_effects` body, including entry sync on the first append.
    /// A crash mid-append leaves an uncommitted tail that [`read`](Self::read) discards
    /// entirely. An empty record set is a no-op (an UPDATE that resolves to no data change
    /// carries no atomicity obligation).
    fn append(&mut self, records: &[TxnOp]) -> std::io::Result<()> {
        let buf = self.frame(records)?;
        let written = Self::write_frames(&Self::path(&self.dir), &self.needs_entry_sync, &buf);
        if written.is_err() {
            self.poisoned = true;
        }
        written
    }

    fn frame(&mut self, records: &[TxnOp]) -> std::io::Result<Vec<u8>> {
        if self.poisoned {
            return Err(std::io::Error::other("txn journal refused: reopen the graph"));
        }
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let too_big = |what: &str, n: usize| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "txn journal frame refused: {} is {}, which does not fit the on-disk u32 field",
                    what, n
                ),
            )
        };
        let n_records =
            u32::try_from(records.len()).map_err(|_| too_big("the record count", records.len()))?;
        // The store's format marker must say `WTX2` before the first such frame is on disk.
        self.mark_store_format()?;
        let mut body = Vec::new();
        for record in records {
            // A graph-existence record is `[op][slot]` and stops there; a data record adds the
            // triple as N-Triples + u32 length — byte-identical to `Wal::push_record`'s line form
            // (minus the op byte, written before the slot), so the same `parse_nt_record` decodes
            // it on replay.
            let (op, slot, triple) = match record {
                TxnOp::Insert { slot, triple } => (Self::INSERT, slot.clone(), Some(triple)),
                TxnOp::Delete { slot, triple } => (Self::DELETE, slot.clone(), Some(triple)),
                TxnOp::Create(name) => (Self::CREATE, Some(name.clone()), None),
                TxnOp::Drop(name) => (Self::DROP, Some(name.clone()), None),
            };
            body.push(op);
            encode_slot(&mut body, &slot)?;
            if let Some(t) = triple {
                // Validate triple positions before writing the frame.
                validate_triple_positions(t)?;
                let line = format!("{} {} {} .\n", t[0], t[1], t[2]);
                let len = u32::try_from(line.len())
                    .map_err(|_| too_big("a triple record", line.len()))?;
                body.extend_from_slice(&len.to_le_bytes());
                body.extend_from_slice(line.as_bytes());
            }
        }
        let body_len =
            u32::try_from(body.len()).map_err(|_| too_big("the frame body", body.len()))?;
        let mut buf = Vec::with_capacity(body.len() + 24);
        buf.extend_from_slice(&Self::TXN_MAGIC.to_le_bytes());
        buf.extend_from_slice(&n_records.to_le_bytes());
        buf.extend_from_slice(&body_len.to_le_bytes());
        buf.extend_from_slice(&body);
        // Checksum covers header + body; the commit marker is appended AFTER it so a torn write
        // can't produce a valid-looking trailer (identical discipline to `Wal::append_batch`).
        let crc = Wal::checksum(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&Wal::COMMIT_MARKER.to_le_bytes());
        Ok(buf)
    }

    fn write_frames(
        path: &std::path::Path,
        needs_entry_sync: &std::sync::atomic::AtomicBool,
        buf: &[u8],
    ) -> std::io::Result<()> {
        use std::io::Write;
        if buf.is_empty() {
            return Ok(());
        }
        let mut file = open_log(path)?;
        // Test-only partial-frame append failure.
        #[cfg(test)]
        if let Some(drop_tail) = io_fault::take(&io_fault::JOURNAL_DROP_TAIL) {
            let keep = buf.len().saturating_sub(drop_tail);
            let partial = file
                .write_all(&buf[..keep])
                .and_then(|()| file.sync_data());
            partial?;
            return Err(std::io::Error::other(
                "injected txn journal append fault: a partial frame is on disk",
            ));
        }
        file.write_all(buf)?;
        sync_log_data(&file, path)?;
        sync_log_entry(&file, path, needs_entry_sync)
    }

    /// Whether an append failed, so the journal takes no further frame.
    fn poisoned(&self) -> bool {
        self.poisoned
    }

    /// Empties the journal (after its frame has been materialised into the per-graph state).
    /// Refused once an append or a materialisation failed: its frame is kept for the reopen.
    #[cfg(test)]
    fn truncate(&mut self) -> std::io::Result<()> {
        if self.poisoned {
            return Err(std::io::Error::other(
                "txn journal kept: an earlier commit failed; reopen the graph",
            ));
        }
        truncate_log(&mut open_log(&Self::path(&self.dir))?)?;
        fault_point("journal-truncated", &self.dir)
    }

    #[cfg(test)]
    fn replay(dir: &std::path::Path) -> std::io::Result<Vec<TxnOp>> {
        Ok(Self::read(dir, LogReplay::WritableLazy(&std::cell::Cell::new(false)))?.0)
    }

    /// Reads committed journal operations in append order. Writable replay truncates the
    /// torn tail of an interrupted append.
    fn read(dir: &std::path::Path, replay: LogReplay<'_>) -> std::io::Result<(Vec<TxnOp>, bool)> {
        read_log(&Self::path(dir), replay, Self::scan)
    }

    fn scan(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<(Vec<TxnOp>, usize)> {
        scan_committed_frames(
            path,
            bytes,
            2,
            |magic| {
                if magic == Self::TXN_MAGIC || magic == Self::TXN_MAGIC_V1 {
                    return Ok(true);
                }
                if magic & 0x00FF_FFFF == Self::TXN_MAGIC_FAMILY {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "{}: redo-journal frame format {:?} was written by a newer build and cannot be replayed; nothing was changed",
                            path.display(),
                            String::from_utf8_lossy(&magic.to_le_bytes())
                        ),
                    ));
                }
                Ok(false)
            },
            |magic, body, pos| {
                let existence_ops_allowed = magic == Self::TXN_MAGIC;
                if *pos >= body.len() {
                    return Err(committed_body_error(
                        path,
                        "a record header runs past the body",
                    ));
                }
                let op = body[*pos];
                let (slot, after_slot) =
                    decode_slot(body, *pos + 1).map_err(|m| committed_body_error(path, &m))?;
                *pos = after_slot;
                // Existence records require a named slot and the current frame format.
                if op == Self::CREATE || op == Self::DROP {
                    let Some(name) = slot.filter(|_| existence_ops_allowed) else {
                        return Err(committed_body_error(
                            path,
                            "a graph-existence record has no named graph, or appears in a frame format without existence records",
                        ));
                    };
                    return Ok(if op == Self::CREATE {
                        TxnOp::Create(name)
                    } else {
                        TxnOp::Drop(name)
                    });
                }
                let insert = match op {
                    Self::INSERT => true,
                    Self::DELETE => false,
                    other => {
                        return Err(committed_body_error(
                            path,
                            &format!(
                                "record opcode {} is not insert, delete, create or drop",
                                other
                            ),
                        ));
                    }
                };
                if *pos + 4 > body.len() {
                    return Err(committed_body_error(
                        path,
                        "a record length runs past the body",
                    ));
                }
                let len =
                    u32::from_le_bytes(body[*pos..*pos + 4].try_into().expect("4 bytes")) as usize;
                let start = *pos + 4;
                let Some(end) = start.checked_add(len).filter(|&e| e <= body.len()) else {
                    return Err(committed_body_error(path, "a record runs past the body"));
                };
                let Some(triple) = parse_nt_record(&body[start..end]) else {
                    return Err(committed_body_error(
                        path,
                        "a record is not one readable N-Triples statement",
                    ));
                };
                *pos = end;
                Ok(if insert {
                    TxnOp::Insert { slot, triple }
                } else {
                    TxnOp::Delete { slot, triple }
                })
            },
        )
    }
}

/// Validates RDF triple positions before writing a durable record.
#[cfg(feature = "mmap")]
fn validate_triple_positions(t: &[Term; 3]) -> std::io::Result<()> {
    let refuse = |position: &str, term: &Term, allowed: &str| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "durable write refused: {} is not a valid RDF {} ({} are allowed), so the record could not be read back from the log",
                term, position, allowed
            ),
        )
    };
    match &t[0] {
        Term::NamedNode(_) | Term::BlankNode(_) => {}
        other => return Err(refuse("subject", other, "IRIs and blank nodes")),
    }
    match &t[1] {
        Term::NamedNode(_) => {}
        other => return Err(refuse("predicate", other, "IRIs")),
    }
    Ok(())
}

/// Parses one WAL record body (a single N-Triples statement) into its term triple.
#[cfg(feature = "mmap")]
fn parse_nt_record(bytes: &[u8]) -> Option<[Term; 3]> {
    let mut it = NTriplesParser::new().for_slice(bytes);
    let t = it.next()?.ok()?;
    // A triple record must contain exactly one complete statement.
    if it.next().is_some() {
        return None;
    }
    Some([
        subject_term(&t.subject),
        Term::NamedNode(t.predicate),
        t.object,
    ])
}

/// The numeric-value cache for a dictionary. Each cell holds the cached image
/// or NaN for a miss. Parallel when the `parallel` feature is on.
///
/// (sq-7d3dj.6) Rebuilt from borrowed `TermParts` — no per-id owned `Term`
/// allocation. Uses the `is_numeric_datatype_str` borrowed-component path already proven
/// by the spill build (`dictspill.rs`), removing O(distinct-terms) allocations from
/// `Graph::build`.
fn numerics_of(dict: &Dict) -> Vec<f64> {
    let n = dict.len();
    let numeric_of_parts = |i: usize| -> f64 {
        match dict.term_parts(i as Id + 1) {
            // Cache only raw lexical/facet-valid values within the numeric
            // representation lane; invalid raw whitespace remains a cache miss.
            dict::TermParts::Lit { value, datatype, lang: None } if is_numeric_datatype_str(datatype) => {
                cached_numeric_f64(value, datatype)
            }
            _ => f64::NAN,
        }
    };
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        (0..n).into_par_iter().map(numeric_of_parts).collect()
    }
    #[cfg(not(feature = "parallel"))]
    {
        (0..n).map(numeric_of_parts).collect()
    }
}

/// The 8-byte header of `numerics-v3.bin`, naming the cache's VALUE semantics. Bump it whenever
/// the f64 a lexical caches to changes, so [`Graph::open`] recomputes an older cache instead
/// of mapping stale values. `SPQNUM03` excludes lossy decimals (#7322).
/// `SPQNUM02` introduced `f32` rounding for `xsd:float` (#3825), while
/// the unversioned layout before it (raw f64, no header) cached the nearest `f64`. An 8-byte
/// header keeps the f64 body 8-byte aligned in the page-aligned mapping.
#[cfg_attr(not(feature = "mmap"), allow(dead_code))]
pub(crate) const NUMERICS_MAGIC: [u8; 8] = *b"SPQNUM03";

/// Writes the numeric-value cache to disk (the [`NUMERICS_MAGIC`] header, then raw f64) so it
/// can be memory-mapped on open instead of recomputed.
#[cfg(feature = "mmap")]
fn write_numerics(path: &std::path::Path, nums: &[f64]) -> std::io::Result<()> {
    use std::io::Write;
    // SAFETY: reinterpret the contiguous f64 cache as bytes for writing.
    let bytes = unsafe { std::slice::from_raw_parts(nums.as_ptr().cast::<u8>(), std::mem::size_of_val(nums)) };
    let mut w = std::io::BufWriter::new(FreshFile::create(path)?);
    w.write_all(&NUMERICS_MAGIC)?;
    w.write_all(bytes)?;
    commit_fresh(w)
}

/// (sq-7ph8) STREAM-writes the dense `numerics-v3.bin` (the header, `n` f64, the
/// same layout [`write_numerics`] emits and [`Graph::open`] mmaps) DIRECTLY from the cache,
/// in fixed-size blocks, without first materialising a whole-dictionary dense `Vec<f64>`.
///
/// The in-RAM save path used to call `numerics_of`/`dense_numerics`, which for a SPARSE or
/// FORKED cache rebuilds an O(distinct-terms) dense `Vec` (8 B/term) purely to write it — an
/// RSS spike on top of the resident dict. Probing the cache per id (`lookup`, O(1)) and
/// flushing a small reusable block buffer keeps peak resident memory at the block size, the
/// same bounded-write discipline the dict-spill path (`dictspill.rs`) already uses. The bytes
/// written are identical: NaN for non-numeric ids, the cached f64 otherwise.
#[cfg(feature = "mmap")]
fn stream_write_numerics(path: &std::path::Path, n: usize, num: &NumData) -> std::io::Result<()> {
    use std::io::Write;
    let mut w = std::io::BufWriter::new(FreshFile::create(path)?);
    w.write_all(&NUMERICS_MAGIC)?;
    const BLOCK: usize = 1 << 16; // ids per flush (512 KiB of f64)
    let mut buf: Vec<f64> = Vec::with_capacity(BLOCK.min(n));
    let flush = |w: &mut std::io::BufWriter<FreshFile>,
                 buf: &mut Vec<f64>|
     -> std::io::Result<()> {
        // SAFETY: reinterpret the contiguous f64 block as bytes for writing. (sq-7ph8)
        // - `buf` is a live `Vec<f64>` of `buf.len()` initialised elements; `size_of_val(&buf[..])`
        //   = `len * 8` covers exactly that contiguous, fully-initialised region (no over-read).
        // - target `u8` has alignment 1; the f64 source is over-aligned, so the cast never
        //   produces a misaligned access.
        // - the bytes are only READ (passed to `write_all`), never written through the alias.
        // - the `&[u8]` is consumed within this closure before `buf.clear()`; it never escapes
        //   the source borrow, so no dangling/provenance issue.
        // - native-endian reinterpret, identical to `write_numerics` above and symmetric with the
        //   native-endian read in `NumData::as_slice`: this cache is rebuilt locally, never shipped
        //   cross-arch, so write-native + read-native round-trips. Byte-identical to the old dense
        //   write (asserted by `streamed_caches_byte_identical_to_dense`).
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), std::mem::size_of_val(&buf[..])) };
        w.write_all(bytes)?;
        buf.clear();
        Ok(())
    };
    for id in 1..=n as Id {
        buf.push(num.lookup(id).unwrap_or(f64::NAN));
        if buf.len() == BLOCK {
            flush(&mut w, &mut buf)?;
        }
    }
    if !buf.is_empty() {
        flush(&mut w, &mut buf)?;
    }
    commit_fresh(w)
}

/// (sq-7ph8) STREAM-writes the dense `temporals-v4.bin` (`n` little-endian f64
/// instants then `n` flag bytes — the layout [`write_temporals`] emits and
/// [`TempData::lookup`]/[`Graph::open`] read) DIRECTLY from the cache, without first
/// materialising the two whole-dictionary dense columns `dense_temporals` builds.
///
/// `dense_temporals` always allocated a fresh `(Vec<u8>, Vec<f64>)` (9 B/term) even when the
/// in-RAM cache is SPARSE (the usual non-temporal case: a tiny map), a transient
/// O(distinct-terms) RSS spike purely to feed the writer. Here the instants are streamed in
/// one id pass (probing `lookup`, O(1)) through a small reusable f64 block; the flags follow
/// in a second pass through a small `u8` block. Peak resident memory is the block size, not
/// the dictionary — matching the streamed dict-spill write. Output bytes are identical.
#[cfg(feature = "mmap")]
fn stream_write_temporals(path: &std::path::Path, n: usize, temp: &TempData) -> std::io::Result<()> {
    use std::io::Write;
    let mut w = std::io::BufWriter::new(FreshFile::create(path)?);
    const BLOCK: usize = 1 << 16;
    // Pass 1: the f64 instant column (NaN for non-temporal ids — temp_flag 0 carries the
    // "not temporal" decode, so the instant value of a flag-0 cell is irrelevant on read).
    let mut fbuf: Vec<f64> = Vec::with_capacity(BLOCK.min(n));
    let flush_f = |w: &mut std::io::BufWriter<FreshFile>,
                   buf: &mut Vec<f64>|
     -> std::io::Result<()> {
        // SAFETY: reinterpret the contiguous f64 instant block as bytes for writing. (sq-7ph8)
        // Same invariants as `stream_write_numerics::flush`: `size_of_val(&buf[..]) = len*8` views
        // exactly the live, initialised `Vec<f64>` region; `u8` has align 1 so no misalignment;
        // the bytes are read-only (fed to `write_all`); the `&[u8]` never escapes this closure
        // (consumed before `buf.clear()`); native-endian, symmetric with the native-endian temporal
        // read path and byte-identical to `write_temporals`. The trailing flag column below is a
        // plain `Vec<u8>` write (no unsafe).
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), std::mem::size_of_val(&buf[..])) };
        w.write_all(bytes)?;
        buf.clear();
        Ok(())
    };
    for id in 1..=n as Id {
        fbuf.push(temp.lookup(id).map(|t| t.instant).unwrap_or(f64::NAN));
        if fbuf.len() == BLOCK {
            flush_f(&mut w, &mut fbuf)?;
        }
    }
    if !fbuf.is_empty() {
        flush_f(&mut w, &mut fbuf)?;
    }
    // Pass 2: the flag byte column.
    let mut gbuf: Vec<u8> = Vec::with_capacity(BLOCK.min(n));
    for id in 1..=n as Id {
        gbuf.push(temp.lookup(id).map(temp_flag).unwrap_or(0));
        if gbuf.len() == BLOCK {
            w.write_all(&gbuf)?;
            gbuf.clear();
        }
    }
    if !gbuf.is_empty() {
        w.write_all(&gbuf)?;
    }
    commit_fresh(w)
}

fn subject_term(s: &oxrdf::NamedOrBlankNode) -> Term {
    match s {
        oxrdf::NamedOrBlankNode::NamedNode(n) => Term::NamedNode(n.clone()),
        oxrdf::NamedOrBlankNode::BlankNode(b) => Term::BlankNode(b.clone()),
    }
}

/// sq-dvyi: the `format` strings the loaders accept for JSON-LD — the short
/// key the JS surface passes (`"jsonld"`), the hyphenated spelling, and the IANA media
/// type (`application/ld+json`, what an `Accept`-negotiated URL load reports). Kept in
/// one place so every loader arm (`parse_to_triples` / `…_with_base` / `load_reader` /
/// `load_dataset`) recognises the same set. OPT-IN behind the `jsonld` feature; every
/// call site is gated on the same feature, so the helper is only compiled when JSON-LD is.
#[cfg(feature = "jsonld")]
fn is_jsonld_format(format: &str) -> bool {
    matches!(format, "jsonld" | "json-ld" | "application/ld+json")
}

/// Refuses, with [`sparq_jsonld::untrusted`], JSON-LD that would make `oxjsonld` overflow the stack
/// or panic (aborting a native process, breaking a wasm instance), or hold memory or do work out of
/// proportion to its size, resolving relative IRIs against a base IRI of `base_length` bytes. Every
/// JSON-LD loader calls it before it parses.
#[cfg(feature = "jsonld")]
fn check_untrusted_jsonld(bytes: &[u8], base_length: usize) -> Result<(), String> {
    use sparq_jsonld::untrusted::{check_untrusted_jsonld_with_base, is_limit};
    check_untrusted_jsonld_with_base(bytes, base_length).map(|_| ()).map_err(|e| {
        if is_limit(&e.message) {
            e.message
        } else {
            format!("invalid JSON-LD: {e}")
        }
    })
}

/// Parses JSON-LD that passes [`check_untrusted_jsonld`], and counts the text of what the parser
/// yields.
#[cfg(feature = "jsonld")]
fn jsonld_quads<'a>(
    bytes: &'a [u8],
    base: Option<&str>,
) -> Result<impl Iterator<Item = Result<oxrdf::Quad, String>> + use<'a>, String> {
    check_untrusted_jsonld(bytes, base.map_or(0, str::len))?;
    let mut parser = JsonLdParser::new();
    if let Some(base) = base {
        parser = parser
            .with_base_iri(base)
            .map_err(|e| format!("invalid base IRI {base:?}: {e}"))?;
    }
    Ok(sparq_jsonld::untrusted::limited(bytes.len(), parser.for_slice(bytes)))
}

/// sq-f47w1 (survey §B1) Whether `format` names the RDF/XML serialization: the
/// short key, the hyphenated spelling, and the IANA media type (`application/rdf+xml`, what
/// an `Accept`-negotiated URL load reports). Kept in one place so every RDF/XML loader arm
/// (`parse_to_triples` / `…_with_base`) recognises the same set. OPT-IN behind the `rdfxml`
/// feature; every call site is gated on the same feature, so the helper is only compiled
/// when RDF/XML is. When the feature is OFF these strings fall through to `unknown_format_err`
/// (NOT mis-parsed as Turtle), exactly as a `"jsonld"` string does in a non-`jsonld` build.
#[cfg(feature = "rdfxml")]
fn is_rdfxml_format(format: &str) -> bool {
    matches!(format, "rdfxml" | "rdf-xml" | "application/rdf+xml")
}

/// (sq-m2pc) Whether `format` names the Turtle serialization. The single
/// authority for the Turtle alias set, kept in lock-step with the CLI's `is_known_format`.
/// `parse_to_triples`/`parse_to_triples_with_base` previously fell back to Turtle for ANY
/// unrecognised string (so a typo'd or unsupported format silently parsed as Turtle and
/// returned `Ok`); they now gate on this set and reject the unknown rest.
fn is_turtle_format(format: &str) -> bool {
    matches!(
        format,
        "turtle" | "ttl" | "text/turtle" | "application/turtle"
    )
}

/// (sq-01yr) Whether `format` names the TriG serialization. The single authority
/// for the TriG alias set, mirroring [`is_turtle_format`]. `load_dataset_serial` previously
/// fell back to TriG for ANY string that was not N-Quads/JSON-LD (so a typo'd or unsupported
/// dataset format silently parsed as TriG and returned `Ok`); it now gates on this set and
/// rejects the unknown rest via [`unknown_format_err`].
fn is_trig_format(format: &str) -> bool {
    matches!(format, "trig" | "application/trig")
}

/// (sq-01yr) Whether `format` names a quad-bearing dataset serialization (N-Quads
/// or TriG, plus their aliases) that `load_dataset` routes through the per-graph dataset path
/// to PRESERVE named graphs. Any other format defers to `load_str` (which folds named graphs
/// into the default graph, and rejects genuinely-unknown strings under sq-m2pc). JSON-LD is
/// handled by its own `is_jsonld_format` gate ahead of this check, so it is not listed here.
fn is_nquads_format(format: &str) -> bool {
    matches!(format, "nquads" | "n-quads" | "nq" | "application/n-quads")
}

/// (sq-01yr) The set of dataset formats `load_dataset` takes through the per-graph
/// path — the union of [`is_nquads_format`] and [`is_trig_format`].
fn is_dataset_format(format: &str) -> bool {
    is_nquads_format(format) || is_trig_format(format)
}

/// (sq-m2pc) The error returned by `parse_to_triples`/`…_with_base` for a
/// format string they do not recognise — the replacement for the old silent
/// "unknown ⇒ Turtle" catch-all. The `jsonld` entry only appears when that opt-in
/// feature is compiled in (the only build in which a "jsonld"/"json-ld" string parses).
fn unknown_format_err(format: &str) -> String {
    // sq-f47w1: the `jsonld` / `rdfxml` entries only appear when their opt-in
    // feature is compiled in (the only build in which those strings parse rather than error).
    let known = match (cfg!(feature = "jsonld"), cfg!(feature = "rdfxml")) {
        (true, true) => "turtle | ntriples | nquads | trig | jsonld | rdfxml",
        (true, false) => "turtle | ntriples | nquads | trig | jsonld",
        (false, true) => "turtle | ntriples | nquads | trig | rdfxml",
        (false, false) => "turtle | ntriples | nquads | trig",
    };
    format!("unknown RDF format {format:?} (known: {known})")
}

/// Splits a byte buffer into ~`target` ranges, each ending on a newline so no
/// (single-line) N-Triples statement is split across a boundary.
#[cfg(feature = "parallel")]
fn newline_chunk_bounds(bytes: &[u8], target: usize) -> Vec<(usize, usize)> {
    let mut bounds = Vec::with_capacity(target);
    let chunk = (bytes.len() / target.max(1)).max(1);
    let mut start = 0;
    while start < bytes.len() {
        let mut end = (start + chunk).min(bytes.len());
        if end < bytes.len() {
            match bytes[end..].iter().position(|&b| b == b'\n') {
                Some(p) => end += p + 1,
                None => end = bytes.len(),
            }
        }
        bounds.push((start, end));
        start = end;
    }
    bounds
}

/// Per-ISA software prefetch-for-read hint (x86 `prefetcht0`, aarch64 `prfm pldl1keep`, a no-op
/// elsewhere). Correctness-neutral — a prefetch never faults and never changes architectural
/// state; it only asks the CPU to pull a cache line in early.
#[cfg(feature = "parallel")]
#[inline(always)]
fn prefetch_read<T>(p: *const T) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: _mm_prefetch is defined for any address (the hint is dropped on a bad one).
    unsafe {
        core::arch::x86_64::_mm_prefetch(p as *const i8, core::arch::x86_64::_MM_HINT_T0);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: prfm is a hint — it cannot fault or write memory/registers.
    unsafe {
        core::arch::asm!("prfm pldl1keep, [{0}]", in(reg) p, options(nostack, preserves_flags));
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let _ = p;
}

/// Compile-time default for the dict-remap software prefetch, chosen per hardware from measured
/// A/B results (the `bench-remap` micro-benchmark, prefetch on vs off; the hint helps or *hurts*
/// depending on the core's hardware prefetcher):
///   x86_64 (Intel/AMD; incl. AWS c7i Sapphire Rapids):   +7.5%  -> ON
///   aarch64 + macOS (Apple M-series):                    +22%   -> ON
///   aarch64 + Linux (AWS Graviton3 / Neoverse-V1, etc.): -10%   -> OFF — the HW prefetcher
///       already saturates the gather, so explicit `prfm` hints only add instruction overhead.
/// Overridable at runtime for re-tuning on new silicon: `SPARQ_PREFETCH=1` forces on,
/// `SPARQ_NO_PREFETCH=1` forces off.
#[cfg(feature = "parallel")]
const PREFETCH_DEFAULT: bool = cfg!(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_os = "macos"),
));

/// Append `triples`, remapped from a partial dict's ids to the merged global ids
/// (`remap[id-1]`; inline-integer ids pass through). The `remap` gather is latency-bound on a
/// large global dictionary (the build-path bottleneck — triple-remap measured at ~3s/50M), so
/// each iteration software-prefetches the gather targets of a triple `DIST` ahead. Hardware-
/// specific (per-ISA prefetch) but correctness-neutral; the prefetch is just a hint.
#[cfg(feature = "parallel")]
fn remap_extend(out: &mut Vec<[Id; 3]>, triples: Vec<[Id; 3]>, remap: &[Id]) {
    const DIST: usize = 32;
    let n = triples.len();
    let base = remap.as_ptr();
    // Per-hardware default (PREFETCH_DEFAULT, measured), with a runtime override. The getenv runs
    // once per merged-dict load — which then processes millions of triples — so it is free.
    let do_prefetch = match (
        std::env::var("SPARQ_PREFETCH").as_deref(),
        std::env::var("SPARQ_NO_PREFETCH").as_deref(),
    ) {
        (Ok("1"), _) => true,
        (_, Ok("1")) => false,
        _ => PREFETCH_DEFAULT,
    };
    let lut = |id: Id| -> Id {
        if id >= dict::INLINE_BASE {
            id
        } else {
            remap[(id - 1) as usize]
        }
    };
    out.reserve(n);
    for i in 0..n {
        if do_prefetch && i + DIST < n {
            for &id in &triples[i + DIST] {
                if id < dict::INLINE_BASE {
                    // SAFETY: id-1 < remap.len() for every dictionary id; prefetch is hint-only.
                    prefetch_read(unsafe { base.add((id - 1) as usize) });
                }
            }
        }
        let [s, p, o] = triples[i];
        out.push([lut(s), lut(p), lut(o)]);
    }
}

/// Borrowing iterator over a graph's default-graph triples as canonical
/// `[subject, predicate, object]` ids — see [`Graph::iter_ids`] /
/// [`Graph::iter_ids_sorted`]. Holds the underlying index scan (a zero-copy
/// borrow on an overlay-free store), so it borrows the graph for its lifetime.
pub struct TripleIdIter<'g> {
    scan: store::Scan<'g>,
    i: usize,
}

impl Iterator for TripleIdIter<'_> {
    type Item = [Id; 3];

    #[inline]
    fn next(&mut self) -> Option<[Id; 3]> {
        let row = self.scan.rows.get(self.i)?;
        self.i += 1;
        Some(self.scan.to_spo(row))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.scan.rows.len() - self.i;
        (n, Some(n))
    }
}

impl ExactSizeIterator for TripleIdIter<'_> {}

/// Isolated micro-benchmark of the latency-bound `remap_extend` gather (the build-path
/// bottleneck the per-ISA prefetch targets). Builds `n` synthetic triples whose ids scatter
/// randomly across a `dict_size`-entry remap table (so the gather misses cache like a real large
/// global dictionary), then times `remap_extend` over `iters` runs and returns the best (ms).
/// Honours `SPARQ_NO_PREFETCH=1`. Used to measure the prefetch's effect per hardware in isolation,
/// undiluted by parsing. Not part of the query/build path.
#[cfg(feature = "parallel")]
pub fn bench_remap(n: usize, dict_size: usize, iters: usize) -> f64 {
    // Cheap deterministic LCG scatter (no rand dep, no Date/Random harness restrictions).
    let mut x: u64 = 0x9E3779B97F4A7C15;
    let mut next = || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x };
    let ds = dict_size.max(1) as u64;
    let mut triples: Vec<[Id; 3]> = Vec::with_capacity(n);
    for _ in 0..n {
        // ids in [1, dict_size], scattered, so the gather misses cache.
        let s = (1 + (next() % ds)) as Id;
        let p = (1 + (next() % ds)) as Id;
        let o = (1 + (next() % ds)) as Id;
        triples.push([s, p, o]);
    }
    // Identity remap of the right size (values irrelevant to the gather's latency).
    let remap: Vec<Id> = (1..=dict_size as Id).collect();
    let mut best = f64::INFINITY;
    for _ in 0..iters.max(1) {
        let mut out: Vec<[Id; 3]> = Vec::new();
        let t = std::time::Instant::now();
        remap_extend(&mut out, triples.clone(), &remap);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        std::hint::black_box(&out);
        if ms < best { best = ms; }
    }
    best
}

/// Parses + interns N-Triples in parallel: each chunk builds a partial dictionary +
/// local-id triples, then the partials are merged into one global dictionary with the
/// local ids remapped. Interning is per-thread (no shared lock); the merge is linear.
#[cfg(feature = "parallel")]
fn parse_ntriples_parallel(input: impl AsRef<[u8]>) -> Result<(Dict, Vec<[Id; 3]>), String> {
    let partials = parse_block(input.as_ref())?;
    drop(input);
    Ok(merge_partials(partials))
}

/// (sq-25r3) Consolidates a set of per-chunk partial dicts + local-id triples into one
/// global `Dict` + remapped triples — the merge stage shared by the in-memory N-Triples loader
/// ([`parse_ntriples_parallel`]) and the per-graph N-Quads loader ([`Graph::load_nquads_parallel`],
/// which calls this once per graph). Sharded on ≥2 threads (the parallel dict consolidation that
/// breaks the measured serial-`merge_remap` ceiling); serial `merge_remap` on one thread.
#[cfg(feature = "parallel")]
fn merge_partials(partials: ChunkPartials) -> (Dict, Vec<[Id; 3]>) {
    let total: usize = partials.iter().map(|(_, t)| t.len()).sum();
    // (sq-87bq) RDF 1.2 triple terms are now consolidated by the SHARDED merge
    // too: `ShardedDict::intern_partials` interns them structurally into a dedicated triple
    // shard (a serial second pass keyed on their components' already-routed temp ids — see
    // `intern_triple_terms`), preserving the cross-shard term↔id bijection. This is the SAME
    // machinery the sharded external builder (sq-t3rt, #91) and the pipelined in-RAM loader
    // (`load_ntriples_pipelined`) already use successfully with triple terms; the earlier
    // `has_triple_terms ⇒ serial` guard here (added by sq-hxgb before that path was wired in)
    // is therefore stale and removed, so triple-term bulk loads keep full parse parallelism.
    // One rayon thread: the sharded merge would only add routing/consolidation overhead —
    // keep the proven serial merge (also the byte-reference the differential tests pin).
    if rayon::current_num_threads() <= 1 {
        let cap = partials.iter().map(|(d, _)| d.len()).max().unwrap_or(0);
        let mut global = Dict::with_capacity(cap);
        let mut all = Vec::with_capacity(total);
        for (pd, ptriples) in partials {
            let remap = global.merge_remap(&pd);
            // Dictionary ids are 1-based and below INLINE_BASE; inline-integer ids carry
            // their value and pass through unchanged. Prefetches the gather (remap_extend).
            remap_extend(&mut all, ptriples, &remap);
        }
        return (global, all);
    }
    // ≥2 threads: SHARDED parallel dict consolidation (the measured serial `merge_remap`
    // ceiling — load plateaued at ~1.8× on 4 identical cores — was exactly this stage).
    let mut sd = dict::ShardedDict::new(default_shards());
    let mut all: Vec<[Id; 3]> = Vec::with_capacity(total);
    // (sq-87bq) `sharded_extend` (well-formed input, incl. RDF 1.2 triple terms)
    // only `Err`s on a MALFORMED triple term — a component id out of the partial's range or
    // referencing an unpopulated slot. `parse_block` produces well-formed partials (children
    // precede their parent triple in arena order), so an error here is an internal invariant
    // breach, not recoverable input. Surface it loudly.
    sharded_extend(&mut sd, partials, &mut all)
        .expect("sharded merge: well-formed partials must not error");
    finish_sharded(sd, all)
}

/// The shard count for the parallel in-memory/streaming dict consolidation (2 shards per
/// rayon thread for load balance; same policy as the external sharded build).
#[cfg(feature = "parallel")]
fn default_shards() -> usize {
    (rayon::current_num_threads() * 2).clamp(4, 64)
}

#[cfg(feature = "mmap")]
thread_local! {
    /// sq-vkz7 — per-thread override of the [`build_compressed_perms`] gate, so
    /// tests/benchmarks can request the compressed build WITHOUT mutating the process-global
    /// environment (a `set_var`/`getenv` data race under parallel `cargo test`, exactly the
    /// hazard the dict-spill `from_lookup` note documents). `None` ⇒ fall back to the env var.
    /// Read once on the build's orchestrating thread before any rayon fan-out, so a value set
    /// on the calling thread is observed by the whole build.
    static BUILD_COMPRESSED_OVERRIDE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// sq-vkz7 — TEST/BENCH hook: run `f` with the [`build_compressed_perms`] gate
/// forced to `on`, on THIS thread only, restoring the previous override afterwards. Used by
/// the differential build tests so they never touch the global environment.
#[cfg(feature = "mmap")]
#[doc(hidden)]
pub fn with_build_compressed<R>(on: bool, f: impl FnOnce() -> R) -> R {
    let prev = BUILD_COMPRESSED_OVERRIDE.with(|c| c.replace(Some(on)));
    let r = f();
    BUILD_COMPRESSED_OVERRIDE.with(|c| c.set(prev));
    r
}

/// sq-vkz7 — gate for the external build to emit BLOCK-COMPRESSED (`SPQCPRM1`)
/// permutation files DIRECTLY from the sort/merge tail, skipping the separate
/// `open` + `decode_all` + re-encode recompress pass. Off by default (RAW stays the build
/// default per `research/compressed-perms-verdict.md`); set
/// `SPARQ_BUILD_COMPRESSED=1|on|true` (or [`with_build_compressed`] in tests) to opt in. The
/// output is byte-identical to running the raw build then `recompress`.
#[cfg(feature = "mmap")]
fn build_compressed_perms() -> bool {
    if let Some(forced) = BUILD_COMPRESSED_OVERRIDE.with(|c| c.get()) {
        return forced;
    }
    matches!(
        std::env::var("SPARQ_BUILD_COMPRESSED").as_deref(),
        Ok("1") | Ok("on") | Ok("true")
    )
}

/// sq-vkz7 — converts a RAW `[u32;3]` permutation file at `path` to the
/// BLOCK-COMPRESSED `SPQCPRM1` format IN PLACE, by streaming its rows through
/// [`compress::CompressedPermWriter`] into a temp file and renaming it over `path`. One
/// sequential pass over the raw rows (already sorted+deduped on disk) — no `Graph::open`,
/// no `decode_all`. Used only for the SPO perm, which the build had to keep raw while the
/// sibling sorts re-read it. An empty raw file (unbuilt perm) is left untouched.
#[cfg(feature = "mmap")]
fn compress_perm_file_in_place(path: &std::path::Path) -> Result<(), String> {
    let (map, n) = extsort::map_perm(path).map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(()); // empty perm stays raw-empty, exactly like the non-compressed build
    }
    // SAFETY: the perm file is a whole number of [u32;3] rows written by this build.
    let rows: &[[Id; 3]] = unsafe { std::slice::from_raw_parts(map.as_ptr().cast::<[Id; 3]>(), n) };
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".cmp");
    let tmp = std::path::PathBuf::from(tmp);
    let mut w = compress::CompressedPermWriter::create(&tmp).map_err(|e| e.to_string())?;
    for &row in rows {
        w.push(row).map_err(|e| e.to_string())?;
    }
    w.finish(&tmp).map_err(|e| e.to_string())?;
    // Release the raw mapping before replacing the file underneath it (memmap2's
    // non-unix stub has no Drop impl, hence the allow).
    #[allow(clippy::drop_non_drop)]
    drop(map);
    publish_rename(&tmp, path).map_err(|e| e.to_string())?;
    fsync_dir(path.parent().unwrap_or_else(|| std::path::Path::new("."))).map_err(|e| e.to_string())
}

/// Interns a parsed block's partial dicts into the sharded dict and appends the block's
/// triples (remapped to TEMPORARY sharded ids, inline ids passing through) to `all` — the
/// parallel-merge step shared by the in-memory N-Triples loaders.
// Returns `Err` (propagated, not panicking) when a partial carries a malformed
// triple term — see `ShardedDict::intern_partials`.
#[cfg(feature = "parallel")]
fn sharded_extend(
    sd: &mut dict::ShardedDict,
    partials: ChunkPartials,
    all: &mut Vec<[Id; 3]>,
) -> Result<(), String> {
    let remaps = sd.intern_partials(&partials)?;
    for rows in remap_chunks(partials, remaps) {
        all.extend_from_slice(&rows);
    }
    Ok(())
}

/// Release the dictionaries on the remap workers and keep both the chunk list
/// and its row buffers in place. Consuming that list in order preserves the
/// in-memory append order and the external builder's spill boundaries.
#[cfg(feature = "parallel")]
fn remap_chunks(
    mut partials: ChunkPartials,
    remaps: Vec<Vec<Id>>,
) -> impl Iterator<Item = Vec<[Id; 3]>> {
    use rayon::prelude::*;
    partials
        .par_iter_mut()
        .zip_eq(&remaps)
        .for_each(|((dict, rows), remap)| {
            *dict = Dict::new();
            for row in rows {
                for id in row {
                    if *id < dict::INLINE_BASE {
                        *id = remap[*id as usize];
                    }
                }
            }
        });
    partials.into_iter().map(|(_, rows)| rows)
}

/// Consolidates the sharded dict into one `Dict` (parallel arena move + parallel-hash
/// lookup-table rebuild, so the result serves `lookup`/`intern` like a serially-built
/// dict) and remaps `all` from temporary sharded ids to the final dense ids in parallel.
#[cfg(feature = "parallel")]
fn finish_sharded(sd: dict::ShardedDict, mut all: Vec<[Id; 3]>) -> (Dict, Vec<[Id; 3]>) {
    use rayon::prelude::*;
    let (mut dict, base, stride) = sd.into_merged();
    dict.build_table();
    all.par_iter_mut().for_each(|t| {
        for c in t.iter_mut() {
            *c = dict::remap_sharded(*c, &base, stride);
        }
    });
    (dict, all)
}

/// (T1) Intern an oxttl-parsed subject (`NamedNode`/`BlankNode`) from its BORROWED
/// `&str`, without materializing an owned `oxrdf::Term`. `subject_term` + `dict.intern(&Term)`
/// built a heap `Term` per S — bumping the `NamedNode`/`BlankNode` ref-count (an `Arc`/`Rc` clone
/// in oxrdf's interned-IRI representation) and constructing the `Term` enum — only for `intern`
/// to immediately re-borrow `.as_str()` and dispatch right back to `intern_iri`/`intern_blank`.
/// Here we dispatch on the borrowed component directly: the only allocation left is the one
/// `intern_*` makes on a genuinely new term (copy into `Box<str>`), which is unavoidable.
#[cfg(feature = "parallel")]
#[inline]
fn intern_subject_ref(dict: &mut Dict, s: &oxrdf::NamedOrBlankNode) -> Id {
    match s {
        oxrdf::NamedOrBlankNode::NamedNode(n) => dict.intern_iri(n.as_str()),
        oxrdf::NamedOrBlankNode::BlankNode(b) => dict.intern_blank(b.as_str()),
    }
}

/// (T1) Intern an oxttl-parsed object `Term` from its BORROWED components — the object
/// slot is the one that can be a literal or (RDF 1.2) a triple term. IRIs/blank nodes/literals
/// dispatch straight to the component interners with `&str` views; a nested triple term recurses
/// (its s/p/o are interned first, then the triple is stored by component ids, matching
/// `Dict::intern(&Term::Triple(_))`). No owned `Term` is built for the common non-triple-term case.
#[cfg(feature = "parallel")]
#[inline]
fn intern_object_ref(dict: &mut Dict, o: &Term) -> Id {
    match o {
        Term::NamedNode(n) => dict.intern_iri(n.as_str()),
        Term::BlankNode(b) => dict.intern_blank(b.as_str()),
        Term::Literal(l) => {
            dict.intern_lit(l.value(), l.datatype().as_str(), crate::dict::lang_with_dir(l).as_deref())
        }
        // RDF 1.2 triple term: rare; fall back to the owned-Term path (handles nesting +
        // content-addressed triple ids identically to the serial parser).
        Term::Triple(_) => dict.intern(o),
    }
}

/// Serial Turtle parse of `bytes` into `dict` — the fallback and the per-chunk worker.
///
/// (T1) Interns each S/P/O directly from oxttl's already-parsed BORROWED term views
/// (`intern_subject_ref` / `intern_iri` / `intern_object_ref`) instead of first materializing an
/// owned `oxrdf::Term` per component and re-borrowing it in `dict.intern`. oxttl still does all
/// tokenization, grammar and prefixed-name expansion — this only removes the per-triple `Term`
/// heap churn between oxttl's output and the dict.
#[cfg(feature = "parallel")]
fn parse_turtle_chunk(bytes: &[u8], dict: &mut Dict) -> Result<Vec<[Id; 3]>, String> {
    // (sq-jocpn) When the opt-in `native-ttl` feature is on, parse this chunk with the
    // native byte-level Turtle parser instead of oxttl. It is a byte-identical drop-in (same
    // resolved terms — IRI resolution is delegated to the same `oxiri` automaton oxttl uses — same
    // triple set, same accept/reject), pinned by the `native_ttl_matches_oxttl` differential and
    // the W3C TurtleTests ratchet. Anonymous blank-node LABELS differ (as they already do between
    // two oxttl runs), which the blank-node-isomorphic differential/merge accommodates. No base:
    // the parallel loader only routes here for base-less documents (the with-base entry point is
    // its own serial path below), and each chunk carries its own directive snapshot.
    #[cfg(feature = "native-ttl")]
    {
        ttl::parse(bytes, None, dict)
    }
    // (sq-wrn61) Pre-size the output triple Vec to a capacity HINT derived
    // from the input size, so the append loop does not repeatedly `grow_amortized`
    // (each growth is a realloc + memcpy of the whole Vec). Profiling the single-thread
    // incumbent path with `perf` (60 MB / 2.56 M-triple corpus, work box, NON-CANONICAL)
    // attributes ~53% to oxttl (tokenizer + prefixed-name expansion), ~30% to the dict
    // intern (`find_iri` hashbrown lookup + key memcmp), and the rest to allocation churn,
    // of which the un-pre-sized triple Vec's realloc/memcpy is a measurable slice. This is
    // a PURE capacity hint: it never bounds the parsed count — the Vec still grows if the
    // estimate is low — so the parse result is byte-for-byte identical.
    #[cfg(not(feature = "native-ttl"))]
    {
        let mut triples = Vec::with_capacity(estimate_turtle_triples(bytes.len()));
        for t in TurtleParser::new().for_slice(bytes) {
            let t = t.map_err(|e| e.to_string())?;
            let s = intern_subject_ref(dict, &t.subject);
            let p = dict.intern_iri(t.predicate.as_str());
            let o = intern_object_ref(dict, &t.object);
            triples.push([s, p, o]);
        }
        Ok(triples)
    }
}

/// (sq-wrn61) Estimate the triple count of a Turtle document from its byte
/// length, for pre-sizing the output `Vec<[Id; 3]>` (and, at the top of the load, the
/// `Dict`). This is a HINT ONLY — a low estimate just means the Vec grows a little, a high
/// estimate over-reserves harmlessly; it NEVER changes the parsed result.
///
/// The divisor is a deliberately CONSERVATIVE bytes-per-triple: predicate-grouped,
/// prefixed Turtle (the realistic human-authored shape) is compact (~20-25 bytes/triple on
/// the bench corpus), but real-world Turtle with long absolute IRIs is far more verbose. A
/// conservative (large) divisor UNDER-estimates on compact input — still removing most of
/// the early doublings — while never grossly over-allocating on verbose input. The `+ 1`
/// keeps the hint non-zero for a pathologically small chunk.
#[cfg(feature = "parallel")]
#[inline]
fn estimate_turtle_triples(byte_len: usize) -> usize {
    // Conservative: assume ~40 bytes per triple. On the compact bench corpus (~23 B/triple)
    // this reserves ~57% of the final count up front — enough to skip the costly early
    // grow_amortized doublings — without over-reserving on verbose real-world Turtle.
    const AVG_TTL_BYTES_PER_TRIPLE: usize = 40;
    byte_len / AVG_TTL_BYTES_PER_TRIPLE + 1
}

/// Skip whitespace and `#`-comments from `i`, returning the next significant byte offset.
#[cfg(feature = "parallel")]
fn skip_ws_comments(bytes: &[u8], mut i: usize) -> usize {
    let n = bytes.len();
    loop {
        while i < n && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
        }
        if i < n && bytes[i] == b'#' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
        } else {
            return i;
        }
    }
}

/// Is the token at `k` a SPARQL-style `PREFIX`/`BASE` directive (keyword + whitespace)?
#[cfg(feature = "parallel")]
fn is_sparql_directive_start(bytes: &[u8], k: usize) -> bool {
    let m = |kw: &[u8]| {
        bytes.len() > k + kw.len()
            && bytes[k..k + kw.len()].eq_ignore_ascii_case(kw)
            && matches!(bytes.get(k + kw.len()), Some(b' ' | b'\t' | b'\n' | b'\r'))
    };
    m(b"prefix") || m(b"base")
}

/// (T3) Delimit a SPARQL-style `PREFIX`/`BASE` directive starting at `start` (which
/// [`is_sparql_directive_start`] has already confirmed). Unlike a statement or an `@`-directive,
/// the SPARQL form has **no `.` terminator** — it ends right after the closing `>` of its single
/// `IRIREF` (the last token of both `BASE <iri>` and `PREFIX pname: <iri>`). Returns the offset
/// just past that `>`, or `None` (→ caller falls back to serial) if the directive is malformed or
/// truncated, in which case the serial oxttl parser produces the rejection.
///
/// Correctness of treating this as a snapshot span: the byte run `[start, end)` is exactly the
/// directive text oxttl would consume, so replaying it verbatim into a later chunk's preamble
/// reproduces the prefix/base binding identically (confirmed: oxttl accepts mixed `@`/SPARQL
/// forms, SPARQL redefinitions, and relative SPARQL `BASE`). A trailing `.` after the `>` (which
/// is INVALID Turtle for the SPARQL form) is deliberately NOT consumed: it remains in the stream
/// as the start of the next unit, where the per-chunk oxttl parse rejects it — preserving the
/// rejection the W3C `turtle-syntax-bad-base-03` case requires.
///
/// The scan skips inter-token whitespace and `#`-comments but otherwise only has to locate the
/// IRIREF: anything between the keyword and the `<` that is NOT whitespace/comment/`PNAME_NS`
/// makes the directive malformed, so we bail to serial rather than guess.
#[cfg(feature = "parallel")]
fn next_sparql_directive_end(bytes: &[u8], start: usize) -> Option<usize> {
    let n = bytes.len();
    // Past the keyword: `PREFIX` is 6 bytes, `BASE` is 4. `is_sparql_directive_start` guarantees
    // one of them matches at `start` followed by whitespace.
    let kw_len = if bytes[start..].len() >= 6 && bytes[start..start + 6].eq_ignore_ascii_case(b"prefix") {
        6
    } else {
        4 // base
    };
    // Skip whitespace/comments up to the IRIREF (for PREFIX the PNAME_NS sits in between; we
    // don't need to validate it — the only `<` before the directive's own IRIREF is that IRIREF,
    // and oxttl validates the PNAME_NS when it re-parses the snapshot).
    let mut i = skip_ws_comments(bytes, start + kw_len);
    // Find the IRIREF's opening `<`, allowing only a PNAME_NS token (PREFIX form) before it. If
    // we hit a statement-relevant byte (`.`, a quote, EOF) before `<`, the directive is malformed.
    while i < n && bytes[i] != b'<' {
        match bytes[i] {
            b'.' | b'"' | b'\'' | b';' | b',' | b'[' | b']' | b'(' | b')' | b'@' => return None,
            b'#' => i = skip_ws_comments(bytes, i),
            _ => i += 1,
        }
    }
    if i >= n {
        return None; // no IRIREF before EOF
    }
    // Consume the IRIREF `<...>`; `>` cannot appear unescaped inside (it is `>`), so the
    // first `>` closes it. A newline inside an IRIREF is also illegal, but oxttl re-validates the
    // snapshot, so we only need a cheap span here.
    i += 1;
    memchr::memchr(b'>', &bytes[i..]).map(|off| i + off + 1)
}

/// Scan from `start` (in the top-level/normal Turtle state) to the next statement-terminating
/// `.` (one followed by whitespace/EOF/comment, i.e. not a decimal point or PN_LOCAL dot),
/// skipping over IRIs `<...>`, string literals (all four quote forms, with `\` escapes), and
/// `#` comments. Returns the offset just past the `.`, or `None` if EOF is reached first
/// (malformed/incomplete → caller falls back to the serial parser).
///
/// Blank-node syntax (`[...]` property lists, `(...)` collections, `_:` labels) needs no
/// special handling here: in VALID Turtle a `.` followed by whitespace/EOF/`#` cannot occur
/// inside them outside of the strings/IRIs/comments already skipped — DECIMAL/DOUBLE require
/// a digit or exponent immediately after the dot, and PN_LOCAL / BLANK_NODE_LABEL dots must
/// be followed by a continuation character — so every offset returned is a true top-level
/// end-of-statement. (On INVALID input a mis-split makes some chunk fail to parse, and
/// [`parse_turtle_chunked`] redoes the document serially.) See [`turtle_chunks`] for why
/// chunk-independent parsing of the blank nodes themselves is sound.
#[cfg(feature = "parallel")]
fn next_terminator(bytes: &[u8], start: usize) -> Option<usize> {
    let n = bytes.len();
    let mut i = start;
    while i < n {
        // (T2) SIMD-skip the uninteresting run to the next byte that can change the
        // scan state. At top level only `. < # " ' \` matter — every other byte is copied
        // through. The body-of-the-whole-document terminator pre-scan walks each byte exactly
        // once, so this inner advance is pure critical-path latency; `memchr` runs it at
        // ~tens-of-GB/s instead of one byte/iteration. The structured handlers below
        // (string / IRI / comment skipping, the `.`-terminator and `\`-escape tests) are
        // UNCHANGED, so behaviour — including the review-1398 PN_LOCAL_ESC `\#` fix — is
        // identical; this only fast-forwards over the runs the old `_ => i += 1` arm crawled.
        //
        // (sq-98w7z.1 hang fix) The scan-byte set has SIX members but `memchr` tops
        // out at three needles, so this needs two passes. The earlier form ran BOTH `memchr3`
        // calls over the SAME full tail `bytes[i..]` and took `x.min(y)` — which is O(tail) work
        // per state-change even when one class of byte is entirely absent. On a document with no
        // string literals or PN_LOCAL escapes (e.g. an all-IRI N-Triples-shaped body), the
        // quote/backslash `memchr3` found NOTHING and re-walked the whole remaining buffer once
        // per `<`/`.`, making `next_terminator` O(statement · tail) ⇒ the whole parse O(n²) and a
        // 55k-triple load hang for minutes. Fix: find the FIRST `. < #` (the class that ends a
        // scan region), then look for a quote/backslash ONLY in the window BEFORE it. Each byte
        // is now examined by the bounded second pass at most once, restoring O(n).
        let a = memchr::memchr3(b'.', b'<', b'#', &bytes[i..]);
        // Second pass is bounded: if `a` found a byte at offset `x`, a quote/backslash can only
        // matter if it occurs strictly before `x` (otherwise `a`'s byte wins the `min`); if `a`
        // found nothing, the region to the end is the whole tail (unchanged behaviour, but now it
        // is the ONLY full-tail scan and it terminates the statement search via `None`).
        let bound = a.map_or(bytes.len() - i, |x| x);
        let b = memchr::memchr3(b'"', b'\'', b'\\', &bytes[i..i + bound]);
        i += match (a, b) {
            (None, None) => return None, // no interesting byte before EOF → incomplete statement
            (Some(x), None) => x,
            (None, Some(y)) => y,
            (Some(x), Some(y)) => x.min(y),
        };
        match bytes[i] {
            b'#' => {
                match memchr::memchr(b'\n', &bytes[i..]) {
                    Some(off) => i += off + 1,
                    None => i = n,
                }
            }
            b'<' => {
                i += 1;
                // clippy::question_mark (rust-clippy 1.97): an unterminated `<` (no closing
                // `>`) means the input is malformed → bail out with None via `?`.
                let off = memchr::memchr(b'>', &bytes[i..])?;
                i += off + 1;
            }
            q @ (b'"' | b'\'') => {
                let triple = i + 2 < n && bytes[i + 1] == q && bytes[i + 2] == q;
                if triple {
                    i += 3;
                    loop {
                        if i >= n {
                            return None;
                        }
                        if bytes[i] == b'\\' {
                            i += 2;
                        } else if bytes[i] == q && i + 2 < n && bytes[i + 1] == q && bytes[i + 2] == q {
                            i += 3;
                            break;
                        } else {
                            i += 1;
                        }
                    }
                } else {
                    i += 1;
                    while i < n && bytes[i] != q {
                        i += if bytes[i] == b'\\' { 2 } else { 1 };
                    }
                    if i >= n {
                        return None;
                    }
                    i += 1;
                }
            }
            b'.' => {
                match bytes.get(i + 1) {
                    None | Some(b' ' | b'\t' | b'\n' | b'\r' | b'#') => return Some(i + 1),
                    _ => i += 1,
                }
            }
            // PN_LOCAL_ESC (review 1398): a prefixed-name local can contain an
            // escaped reserved char, e.g. `ex:foo\#bar` or `ex:a\.b`. Skip the backslash AND
            // the escaped byte so an escaped `#` is NOT read as a comment start (which would
            // swallow a real `.` terminator and could scan past an interspersed
            // `@base`/`@prefix`, leaving a later chunk to parse under a stale preamble). Bail
            // to serial if the `\` is the last byte (malformed).
            b'\\' => {
                if i + 1 >= n {
                    return None;
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    None
}

#[cfg(feature = "parallel")]
enum TurtleUnit {
    Directive(std::ops::Range<usize>),
    Statement(std::ops::Range<usize>),
}

#[cfg(feature = "parallel")]
struct TurtleBlock {
    units: Vec<TurtleUnit>,
    statements: usize,
}

/// Delimit a unit and distinguish directives from statements.
#[cfg(feature = "parallel")]
fn turtle_unit_end(bytes: &[u8], start: usize) -> Option<(usize, bool)> {
    if is_sparql_directive_start(bytes, start) {
        Some((next_sparql_directive_end(bytes, start)?, true))
    } else {
        Some((next_terminator(bytes, start)?, bytes[start] == b'@'))
    }
}

/// Scan from a proposed statement boundary up to the end of `bytes`.
/// Offsets stay relative to the document so a parse chunk can span blocks.
#[cfg(feature = "parallel")]
fn scan_turtle_block(bytes: &[u8], start: usize) -> Option<TurtleBlock> {
    // Use line count only as a capacity hint. Cap it for whitespace-heavy
    // input and allow the vector to grow for multiple statements per line.
    let lines = memchr::memchr_iter(b'\n', &bytes[start..]).count();
    let mut block = TurtleBlock {
        units: Vec::with_capacity(lines.min(estimate_turtle_triples(bytes.len() - start))),
        statements: 0,
    };
    let mut j = skip_ws_comments(bytes, start);
    while j < bytes.len() {
        let (end, directive) = turtle_unit_end(bytes, j)?;
        if directive {
            block.units.push(TurtleUnit::Directive(j..end));
        } else {
            block.units.push(TurtleUnit::Statement(j..end));
            block.statements += 1;
        }
        j = skip_ws_comments(bytes, end);
    }
    Some(block)
}

#[cfg(all(test, feature = "parallel", not(feature = "native-ttl")))]
thread_local! {
    static TURTLE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(feature = "parallel")]
fn turtle_blocks(bytes: &[u8], target: usize) -> Option<Vec<TurtleBlock>> {
    use rayon::prelude::*;
    #[cfg(all(test, not(feature = "native-ttl")))]
    TURTLE_SCANS.set(TURTLE_SCANS.get() + 1);

    // A newline is only a candidate cut. Each non-final block includes
    // its trailing LF, so a successful scan from a known boundary ends in
    // top-level whitespace or a finished comment. By induction the next
    // block then starts in the same state as a whole-document scan.
    let count = target.min(bytes.len() / (256 * 1024));
    if count > 1 {
        let bounds = newline_chunk_bounds(bytes, count);
        if bounds.len() > 1 {
            let blocks: Option<Vec<_>> = bounds
                .into_par_iter()
                .map(|(start, end)| scan_turtle_block(&bytes[..end], start))
                .collect();
            if blocks.is_some() {
                return blocks;
            }
        }
    }
    // A statement, long string or directive may cross the proposed cut.
    // Retry the scanner with full context before giving up parallel parsing.
    Some(vec![scan_turtle_block(bytes, 0)?])
}

#[cfg(all(feature = "parallel", not(feature = "native-ttl")))]
mod turtle_lines;

// All partial dictionaries live through routing. Size them from the body
// alone, excluding replayed directives.
#[cfg(feature = "parallel")]
fn turtle_chunk_capacity(body: &[u8]) -> usize {
    estimate_turtle_triples(body.len()) / 4
}

#[cfg(feature = "parallel")]
struct TurtleChunks<'a> {
    // Each snapshot is a prefix of the same ordered directive history.
    directives: Vec<u8>,
    // End of the snapshot and the original, contiguous statement bytes.
    bodies: Vec<(usize, &'a [u8])>,
}

#[cfg(feature = "parallel")]
impl TurtleChunks<'_> {
    fn len(&self) -> usize {
        self.bodies.len()
    }

    fn parse(&self, index: usize) -> Result<(Dict, Vec<[Id; 3]>), String> {
        let (end, body) = self.bodies[index];
        let directives = &self.directives[..end];
        #[cfg(not(feature = "native-ttl"))]
        if let Some(partial) = turtle_lines::parse(directives, body, None) {
            return Ok(partial);
        }
        parse_turtle_body(directives, body)
    }

    #[cfg(test)]
    fn input(&self, index: usize) -> std::borrow::Cow<'_, [u8]> {
        let (end, body) = self.bodies[index];
        turtle_chunk_input(&self.directives[..end], body)
    }
}

/// Assemble only on the worker about to parse this chunk.
#[cfg(feature = "parallel")]
fn turtle_chunk_input<'a>(directives: &[u8], body: &'a [u8]) -> std::borrow::Cow<'a, [u8]> {
    if directives.is_empty() {
        return std::borrow::Cow::Borrowed(body);
    }
    std::borrow::Cow::Owned([directives, body].concat())
}

#[cfg(feature = "parallel")]
fn parse_turtle_body(directives: &[u8], body: &[u8]) -> Result<(Dict, Vec<[Id; 3]>), String> {
    let mut dict = Dict::with_capacity(turtle_chunk_capacity(body));
    parse_turtle_chunk(&turtle_chunk_input(directives, body), &mut dict).map(|rows| (dict, rows))
}

/// Keep group boundaries independent of the scans used to count statements.
#[cfg(feature = "parallel")]
fn turtle_group_size(statements: usize, target: usize) -> Option<usize> {
    (statements >= 2).then(|| (statements / target.max(1)).max(1))
}

/// The most directive text that the chunks of a document may repeat, all together. A document that
/// alternates directives with statements would repeat it for every statement, so it is read serially.
#[cfg(feature = "parallel")]
fn replay_limit(bytes: &[u8]) -> usize {
    bytes.len().saturating_add(1 << 16)
}

/// Split Turtle `bytes` into independently-parseable chunks for parallel parsing, or `None` to
/// fall back to serial. Each chunk is `directive-snapshot + a run of statements`, so every
/// prefix/base in scope at that chunk's start is re-declared in the chunk.
///
/// # Directives anywhere (T3 — no longer a serial cliff), BOTH the `@`- and the SPARQL-style form
/// Directives are tracked as ordered byte-spans as the body is scanned, and each chunk
/// is prefixed with the **verbatim, in-order concatenation of every directive that precedes the
/// chunk's first statement** (joined by `\n`). This replays the document's directive prelude
/// exactly, so it is correct even for redefinitions and relative `@base <rel>` / `BASE <rel>`
/// (which resolve against the running base): oxttl re-processes the snapshot in the same order the
/// serial parse does, so each chunk sees the identical prefix table and base. A leading run of
/// directives (the common serializer shape) is just the degenerate case where the snapshot is the
/// same for every chunk. Previously ANY directive interspersed among the triples — and ANY
/// SPARQL-style `PREFIX`/`BASE` anywhere — dropped the WHOLE file to serial; that 0× cliff is gone
/// for both forms:
/// - Turtle `@prefix`/`@base`: `.`-terminated, delimited by [`next_terminator`].
/// - SPARQL-style `PREFIX`/`BASE`: NO `.` terminator, delimited at its IRIREF by
///   [`next_sparql_directive_end`]. (An invalid trailing `.` is left in the stream so the per-chunk
///   oxttl parse still rejects it — see that fn.)
///
/// Still bails (→ serial): anything the scanner cannot cleanly delimit (a truncated/malformed
/// directive or statement, which the serial oxttl parser then rejects), and a document whose
/// directives, replayed for every chunk, would come to more text than the document.
///
/// BLANK NODES do not force a serial fallback. (They used to bail this function out — and 42
/// `_:` labels among the 1.5 M statements of the real Wikidata slice silently forfeited the
/// entire ~2.9× chunk-parallel speedup.) Document-scoped blank-node identity survives
/// chunk-independent parsing because the per-chunk partial dicts are merged into the global
/// [`Dict`], which interns blank nodes BY LABEL (`merge_remap` → `intern_blank`):
///
/// - LABELED `_:x`: oxttl preserves the written label verbatim
///   (`BlankNode::new_unchecked(label)`), so occurrences of `_:x` in *different* chunks intern
///   to the SAME global id — exactly the document-scoped unification the serial parser
///   produces, even for labels reused in arbitrarily distant statements. The dict merge IS the
///   shared label-intern map; no per-chunk label namespacing, boundary scanning, or post-pass
///   unification is needed.
/// - ANONYMOUS `[...]` / `(...)`: a nest is confined to one statement, hence to one chunk, so
///   anonymous nodes never need cross-chunk unification — only cross-chunk *distinctness*.
///   oxttl mints them via `BlankNode::default()`, a fresh random 128-bit id (thread-safe), so
///   distinctness holds with the same probabilistic guarantee the serial parser already relies
///   on WITHIN a single document (a fresh random id colliding with another anonymous id, or
///   with a user-written label, is equally improbable either way — parallelism adds no new
///   collision class, only more draws from the same 2^128 space).
///
/// The parallel result therefore equals the serial parse up to anonymous blank-node ids,
/// which differ run-to-run even between two serial parses.
#[cfg(feature = "parallel")]
fn turtle_chunks(bytes: &[u8], target: usize) -> Option<TurtleChunks<'_>> {
    let blocks = turtle_blocks(bytes, target)?;
    let statements: usize = blocks.iter().map(|b| b.statements).sum();
    let per = turtle_group_size(statements, target)?;

    // Replay directives in document order, including redefinitions and relative bases.
    let mut directives = Vec::new();
    let mut bodies = Vec::new();
    let mut replayed = 0;
    let mut units = blocks.into_iter().flat_map(|b| b.units).peekable();
    while let Some(unit) = units.next() {
        match unit {
            TurtleUnit::Directive(span) => {
                directives.extend_from_slice(&bytes[span]);
                directives.push(b'\n');
            }
            TurtleUnit::Statement(mut span) => {
                for _ in 1..per {
                    let Some(TurtleUnit::Statement(next)) = units.peek() else {
                        break;
                    };
                    span.end = next.end;
                    units.next();
                }
                replayed += directives.len();
                if replayed > replay_limit(bytes) {
                    return None;
                }
                bodies.push((directives.len(), &bytes[span]));
            }
        }
    }
    Some(TurtleChunks { directives, bodies })
}

/// Parse Turtle in parallel by statement-boundary chunking (see [`turtle_chunks`]). If the input
/// is not safely splittable, OR any chunk fails to parse (an over-eager split), it falls back to
/// the serial parser — so the result always equals a plain serial Turtle parse, up to anonymous
/// blank-node ids (which differ run-to-run even between two serial parses; labeled blank nodes
/// and all ground terms are byte-identical).
#[cfg(feature = "parallel")]
fn parse_turtle_parallel(input: impl AsRef<[u8]>) -> Result<(Dict, Vec<[Id; 3]>), String> {
    let bytes = input.as_ref();
    let threads = rayon::current_num_threads().max(1);
    if threads == 1 {
        // No parallelism available: chunking is pure overhead (measured ~16% at 1T on the
        // wikidata slice — 1.300 s chunked vs 1.12 s serial) — parse directly.
        // (sq-wrn61) Pre-size the dict table so the intern loop skips the early
        // `reserve_rehash` growths (perf attributed a small but real slice to hashbrown
        // resize on this single-thread path). Distinct terms are a fraction of triples;
        // half the triple estimate is a safe under-reservation (a low guess just rehashes a
        // little, never wrong). Chunked callers merge into a ShardedDict, so this only
        // applies to the serial branch.
        let mut dict = Dict::with_capacity(estimate_turtle_triples(bytes.len()) / 2);
        return parse_turtle_chunk(bytes, &mut dict).map(|t| (dict, t));
    }
    let target = (threads * 4).min(bytes.len() / 8192 + 1).max(1);
    parse_turtle_chunked(input, target)
}

#[cfg(feature = "parallel")]
fn turtle_partials(bytes: &[u8], target: usize) -> Option<ChunkPartials> {
    use rayon::prelude::*;
    #[cfg(not(feature = "native-ttl"))]
    if let Some(partials) = turtle_lines::parse_document(bytes, target) {
        return Some(partials);
    }
    let chunks = turtle_chunks(bytes, target)?;
    if chunks.len() < 2 {
        return None;
    }
    let partials: Result<ChunkPartials, String> = (0..chunks.len())
        .into_par_iter()
        .map(|i| chunks.parse(i))
        .collect();
    partials.ok()
}

/// [`parse_turtle_parallel`] with an explicit chunk-count target — separated so the
/// differential tests can force small documents to fan out.
#[cfg(feature = "parallel")]
fn parse_turtle_chunked(
    input: impl AsRef<[u8]>,
    target: usize,
) -> Result<(Dict, Vec<[Id; 3]>), String> {
    let bytes = input.as_ref();
    let Some(partials) = turtle_partials(bytes, target) else {
        let mut dict = Dict::new();
        return parse_turtle_chunk(bytes, &mut dict).map(|t| (dict, t));
    };
    drop(input);
    // (sq-eq26, T4) Consolidate the per-chunk partial dicts through the SHARED
    // `merge_partials`: serial `merge_remap` on one thread (proven byte-reference the
    // differential oracles pin), but on ≥2 threads the SHARDED `ShardedDict` merge the
    // N-Triples loaders already use — the parallel dict consolidation that breaks the
    // serial-`merge_remap` ceiling. Turtle's per-chunk parser ([`parse_turtle_chunk`])
    // resets prefix/base/blank-node scope at each chunk boundary and emits FULLY-RESOLVED
    // terms + per-chunk-unique blank-node labels into each partial `Dict` (turtle_chunks
    // only splits where directive snapshots are shared and blank labels can't collide), so
    // a partial here is structurally identical to an N-Triples block's partial: the merge
    // sees only ground terms and labelled blank nodes and unifies them by term equality,
    // exactly as the serial `merge_remap` loop did. RDF-1.2 triple terms are consolidated by
    // the sharded merge too (sq-87bq), so triple-term Turtle stays eligible. The output
    // (term + triple set) is identical to the serial merge — pinned by the
    // `parallel_turtle_*_match_serial` differential oracles below.
    Ok(merge_partials(partials))
}

/// (sq-ev37) Delimit a TriG graph LABEL token starting at `start` — the `labelOrSubject`
/// that precedes a `{ … }` block (`label { … }` or `GRAPH label { … }`). A label is one of an
/// `IRIREF` (`<…>`), a `BLANK_NODE_LABEL` (`_:name`), or a `PrefixedName` (`pfx:local` / `:local`).
/// Returns the offset just past the token, or `None` (→ caller falls back to serial) when the token
/// is anything we do not delimit cleanly (an anonymous `[]` graph label, a collection, EOF, …).
///
/// The returned span is REPLAYED VERBATIM as the chunk's graph header, so its exact bytes — and in
/// particular a blank-node label `_:g` — are preserved; the per-graph dataset merge then unifies
/// that label across chunks exactly as the serial parse / the N-Quads fast path do (sq-25r3). We
/// only need a span here: oxttl re-validates the token when it re-parses the chunk.
#[cfg(feature = "parallel")]
fn scan_graph_label(bytes: &[u8], start: usize) -> Option<usize> {
    let n = bytes.len();
    if start >= n {
        return None;
    }
    match bytes[start] {
        // IRIREF: `<` … `>` (no unescaped `>` inside; oxttl re-validates the snapshot).
        b'<' => memchr::memchr(b'>', &bytes[start + 1..]).map(|off| start + 1 + off + 1),
        // BLANK_NODE_LABEL `_:name` or a PrefixedName `pfx:local` / `:local`: a run of name
        // characters terminated by whitespace, a comment, or the opening `{`. PN_CHARS / `.` / `:`
        // are all consumed; the `{` (or ws/comment) that follows ends the token. (oxttl validates
        // the precise PN grammar on re-parse — a malformed label makes that chunk fail → serial.)
        b'_' | b':' | b'A'..=b'Z' | b'a'..=b'z' | 0x80..=0xff => {
            let mut i = start;
            while i < n
                && !matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | b'#' | b'{' | b'}')
            {
                i += 1;
            }
            // A label must be non-empty; the caller checks that a `{` follows (after ws/comments).
            (i > start).then_some(i)
        }
        _ => None,
    }
}

/// (sq-ev37) A scanned TriG top-level unit: one statement's byte span `[start, end)`,
/// the graph it belongs to (`None` = default graph; `Some((s, e))` = the verbatim label byte-span),
/// and how many directive spans precede it (its chunk's preamble = `dirs[..dirs_before]`).
#[cfg(feature = "parallel")]
struct TrigStmt {
    start: usize,
    end: usize,
    graph: Option<(usize, usize)>,
    dirs_before: usize,
}

/// (sq-ev37) Split a TriG dataset into independently-parseable chunks for the
/// chunk-parallel in-memory loader, or `None` to fall back to the serial oxttl path. This is the
/// TriG twin of [`turtle_chunks`]: it reuses the SAME statement-terminator scanning
/// ([`next_terminator`]) and directive-snapshot machinery (Turtle `@prefix`/`@base` and SPARQL
/// `PREFIX`/`BASE` spans, replayed verbatim into each chunk), and adds the TriG-specific structure:
///
/// 1. **Graph routing context per statement.** A top-level unit is a directive, a DEFAULT-graph
///    triple (`subj … .`), or a graph BLOCK — `{ … }` (default graph), `label { … }`, or
///    `GRAPH label { … }`. While inside a block every statement is routed to that block's graph;
///    the closing `}` returns to the top level. Each statement records its graph as the verbatim
///    label byte-span (or `None`).
/// 2. **Block-open/close + headers as units.** The `label {` / `GRAPH label {` header and the
///    closing `}` are consumed as structural tokens (not statements). A chunk that carries a run of
///    statements from graph `G` is re-wrapped as `label { … }` (the verbatim label), so oxttl
///    re-parses it back into `G`. This lets a single large block split across many chunks while
///    each chunk stays a self-contained, re-parseable TriG fragment.
///
/// Then [`parse_trig_chunk`] parses each chunk into per-graph buckets and the loader merges them
/// with the SAME per-graph [`merge_partials`] the N-Quads fast path uses — so blank-node + prefix
/// scope across blocks and chunk boundaries is resolved by the dataset-scoped dict merge (by label,
/// exactly as the serial parse), not by anything fragile in the splitter.
///
/// Correctness is paramount: anything the scanner cannot cleanly delimit (a `triplesOrGraph`
/// subject that is not a simple label, an anonymous-blank-node graph label, a truncated block, a
/// `}`-before-`{` imbalance, …), or directives that would come to more text than the document once
/// replayed for every chunk, returns `None` and the loader runs the proven serial path — and
/// even a clean split is only ACCEPTED if every chunk re-parses (the loader redoes serially on any
/// per-chunk parse error), so an over-eager split can never silently change the result.
///
/// Two-level only: TriG graph blocks do not nest, so the scanner needs no stack — just a current
/// graph context (`None` at the top level, `Some(label)` inside one block).
#[cfg(feature = "parallel")]
fn trig_chunks(bytes: &[u8], target: usize) -> Option<Vec<Vec<u8>>> {
    let n = bytes.len();
    let mut dirs: Vec<(usize, usize)> = Vec::new();
    let mut stmts: Vec<TrigStmt> = Vec::new();
    // `None` at depth 0 (top level); `Some(label_span)` inside a block (label_span `None` ⇒ the
    // anonymous `{ … }` default-graph block).
    let mut cur_graph: Option<Option<(usize, usize)>> = None;
    let mut j = skip_ws_comments(bytes, 0);
    while j < n {
        match cur_graph {
            // ── Inside a block: statements terminated by `.`, or the closing `}`. ──────────────
            Some(label) => {
                if bytes[j] == b'}' {
                    cur_graph = None;
                    j = skip_ws_comments(bytes, j + 1);
                    continue;
                }
                let end = next_terminator(bytes, j)?;
                stmts.push(TrigStmt { start: j, end, graph: label, dirs_before: dirs.len() });
                j = skip_ws_comments(bytes, end);
            }
            // ── Top level: directive, graph block, or a default-graph triple. ─────────────────
            None => {
                if is_sparql_directive_start(bytes, j) {
                    let end = next_sparql_directive_end(bytes, j)?;
                    dirs.push((j, end));
                    j = skip_ws_comments(bytes, end);
                    continue;
                }
                match bytes[j] {
                    // `@prefix` / `@base`: a `.`-terminated directive span.
                    b'@' => {
                        let end = next_terminator(bytes, j)?;
                        dirs.push((j, end));
                        j = skip_ws_comments(bytes, end);
                    }
                    // Anonymous default-graph block `{ … }`.
                    b'{' => {
                        cur_graph = Some(None);
                        j = skip_ws_comments(bytes, j + 1);
                    }
                    // A stray `}` at top level is malformed → serial.
                    b'}' => return None,
                    // `GRAPH label { … }` (case-insensitive keyword + ws). A subject that merely
                    // starts with `g`/`G` (e.g. `graph:x` / `<…graph> …`) does NOT match because
                    // `matches_kw_ws` requires whitespace/comment immediately after `graph`.
                    _ if matches_kw_ws(bytes, j, b"graph") => {
                        let after_kw = skip_ws_comments(bytes, j + 5);
                        let label_end = scan_graph_label(bytes, after_kw)?;
                        let at_brace = skip_ws_comments(bytes, label_end);
                        if bytes.get(at_brace) != Some(&b'{') {
                            return None; // `GRAPH` not followed by `label {` — malformed.
                        }
                        cur_graph = Some(Some((after_kw, label_end)));
                        j = skip_ws_comments(bytes, at_brace + 1);
                    }
                    // `triplesOrGraph`: a leading SIMPLE label token. If the next significant byte
                    // is `{`, it is a `label { … }` block; otherwise it is a default-graph triple
                    // whose subject is that token — delimited by `next_terminator` from `j` (the
                    // label scan is only a lookahead; the statement still starts at `j`).
                    b'<' | b'_' | b':' | b'A'..=b'Z' | b'a'..=b'z' | 0x80..=0xff => {
                        if let Some(label_end) = scan_graph_label(bytes, j) {
                            let at = skip_ws_comments(bytes, label_end);
                            if bytes.get(at) == Some(&b'{') {
                                cur_graph = Some(Some((j, label_end)));
                                j = skip_ws_comments(bytes, at + 1);
                                continue;
                            }
                        }
                        let end = next_terminator(bytes, j)?;
                        stmts.push(TrigStmt { start: j, end, graph: None, dirs_before: dirs.len() });
                        j = skip_ws_comments(bytes, end);
                    }
                    // Any other top-level statement start (a `[` blank-property-list subject, a `(`
                    // collection subject, a literal — i.e. NOT a graph label). It is a default-graph
                    // triple; delimit it. (A `[ … ] { … }` graph block is not valid TriG, so a `{`
                    // can never legally follow such a subject — if one did, the chunk would fail to
                    // re-parse and the loader would fall back to serial.)
                    _ => {
                        let end = next_terminator(bytes, j)?;
                        stmts.push(TrigStmt { start: j, end, graph: None, dirs_before: dirs.len() });
                        j = skip_ws_comments(bytes, end);
                    }
                }
            }
        }
    }
    // An unclosed block (EOF while inside one) is malformed → serial.
    if cur_graph.is_some() {
        return None;
    }
    if stmts.len() < 2 {
        return None;
    }

    // Directive snapshot: the verbatim, in-order bytes of `dirs[..dirs_before]`, joined by `\n` —
    // the exact replay [`turtle_chunks`] uses (correct for redefinitions and relative `@base`).
    let snapshot = |dirs_before: usize| -> Vec<u8> {
        let mut pre = Vec::new();
        for &(s, e) in &dirs[..dirs_before] {
            pre.extend_from_slice(&bytes[s..e]);
            pre.push(b'\n');
        }
        pre
    };

    // Partition statements into ~target contiguous groups. A group must share BOTH the directive
    // snapshot AND the graph context (so the chunk's preamble and `label { … }` wrapper are well
    // defined) — split a group at any change of either.
    let per = (stmts.len() / target.max(1)).max(1);
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    let mut replayed = 0;
    let mut idx = 0;
    while idx < stmts.len() {
        let dirs_before = stmts[idx].dirs_before;
        let graph = stmts[idx].graph;
        let group_start = stmts[idx].start;
        let mut end_i = (idx + per).min(stmts.len());
        for (k, stmt) in stmts.iter().enumerate().take(end_i).skip(idx + 1) {
            if stmt.dirs_before != dirs_before || stmt.graph != graph {
                end_i = k;
                break;
            }
        }
        let body_end = stmts[end_i - 1].end;
        let mut chunk = snapshot(dirs_before);
        replayed += chunk.len();
        if replayed > replay_limit(bytes) {
            return None;
        }
        match graph {
            // Default-graph statements: emit them bare (a valid TriG document body).
            None => chunk.extend_from_slice(&bytes[group_start..body_end]),
            // Block statements: re-wrap in `label { … }` so oxttl re-parses them back into the
            // right graph. The label bytes are replayed VERBATIM (blank-node labels and prefixed
            // names included), so graph identity is preserved across chunks.
            Some((ls, le)) => {
                chunk.extend_from_slice(&bytes[ls..le]);
                chunk.extend_from_slice(b" {\n");
                chunk.extend_from_slice(&bytes[group_start..body_end]);
                chunk.extend_from_slice(b"\n}\n");
            }
        }
        chunks.push(chunk);
        idx = end_i;
    }
    Some(chunks)
}

/// (sq-ev37) Is the case-insensitive keyword `kw` at `k`, followed by whitespace or a
/// comment (so `GRAPH ` matches but a `graph:` prefixed name or a `<…graph>` IRI does not)?
#[cfg(feature = "parallel")]
fn matches_kw_ws(bytes: &[u8], k: usize, kw: &[u8]) -> bool {
    bytes.len() > k + kw.len()
        && bytes[k..k + kw.len()].eq_ignore_ascii_case(kw)
        && matches!(bytes.get(k + kw.len()), Some(b' ' | b'\t' | b'\n' | b'\r' | b'#'))
}

/// (sq-ev37) Parse one self-contained TriG chunk into per-graph buckets — the per-chunk
/// worker for [`Graph::load_trig_chunked`], the oxttl analogue of [`nt::parse_quads_chunk`]. Routes
/// each quad's triple to a bucket keyed by its graph name (`None` = default graph), interning S/P/O
/// into that bucket's OWN partial dict (the graph NAME is the routing key, never interned), in
/// first-occurrence order within the chunk — exactly the input shape the per-graph
/// [`merge_partials`] consumes. Errors (an over-eager split that yields invalid TriG) propagate so
/// the loader can redo the document serially.
#[cfg(feature = "parallel")]
#[allow(clippy::type_complexity)]
fn parse_trig_chunk(bytes: &[u8]) -> Result<Vec<(Option<nt::GraphKey>, Dict, Vec<[Id; 3]>)>, String> {
    use oxrdf::GraphName;
    use std::collections::HashMap;
    let mut buckets: Vec<(Option<nt::GraphKey>, Dict, Vec<[Id; 3]>)> = Vec::new();
    let mut index: HashMap<Option<nt::GraphKey>, usize> = HashMap::new();
    for q in TriGParser::new().for_slice(bytes) {
        let q = q.map_err(|e| e.to_string())?;
        let key = match q.graph_name {
            GraphName::DefaultGraph => None,
            GraphName::NamedNode(nn) => Some(nt::GraphKey::Iri(nn.into_string())),
            GraphName::BlankNode(b) => Some(nt::GraphKey::Blank(b.into_string())),
        };
        let slot = *index.entry(key.clone()).or_insert_with(|| {
            buckets.push((key.clone(), Dict::new(), Vec::new()));
            buckets.len() - 1
        });
        let (_, dict, triples) = &mut buckets[slot];
        let s = intern_subject_ref(dict, &q.subject);
        let p = dict.intern_iri(q.predicate.as_str());
        let o = intern_object_ref(dict, &q.object);
        triples.push([s, p, o]);
    }
    Ok(buckets)
}

/// Streams N-Triples from `reader` in newline-aligned ~64 MiB blocks, parsing+interning
/// each block IN PARALLEL (the custom byte parser, per-block partial dicts merged into
/// the running `dict`), and spilling SPO runs — the parallel-parse path for the external
/// (billion-scale, bounded-memory) build.
///
/// DECOMPRESSION is PIPELINED onto its own thread feeding a bounded channel, so it OVERLAPS
/// parsing+spilling instead of running additively. For a `.bz2` ingest — where the (slow,
/// single-stream) decompress dominates wall-time — this hides the parse cost under the
/// decompress, the largest measured ingest win. At most a few 64 MiB blocks are in flight,
/// so memory stays bounded.
#[cfg(all(feature = "mmap", feature = "parallel"))]
fn build_external_ntriples_parallel<R: std::io::Read + Send>(
    reader: R,
    dict: &mut Dict,
    buf: &mut Vec<[Id; 3]>,
    runs: &mut Vec<std::path::PathBuf>,
    tmp: &std::path::Path,
    chunk: usize,
) -> Result<(), String> {
    use std::sync::mpsc::sync_channel;
    const BLOCK: usize = 64 << 20; // 64 MiB
    // (review 1357) Cache timing-enabled ONCE; the hot per-block merge/remap loop
    // then takes no `Instant::now()` and no atomic update when SPARQ_BUILD_TIMING is unset.
    let timing = build_timing::enabled();
    let (tx, rx) = sync_channel::<Vec<u8>>(3);
    // Parsed partials flow parse-thread -> merge (this thread). A small bound keeps memory
    // bounded (a couple of blocks' partials in flight) while letting the rayon PARSE of the
    // next block overlap the SERIAL dict-merge of the current one. Profiling showed the
    // merge (merge_remap + triple-remap, ~10.5s/50M) dominates the parallel parse (~5.2s),
    // and they previously ran sequentially per block; this 3-stage pipeline hides the parse.
    type Partials = Vec<(Dict, Vec<[Id; 3]>)>;
    let (ptx, prx) = sync_channel::<Partials>(2);

    std::thread::scope(|scope| -> Result<(), String> {
        // Stage 1 — decompress + read on its own thread, emitting newline-aligned blocks.
        let producer =
            scope.spawn(move || read_line_blocks(reader, BLOCK, |block| tx.send(block).is_ok()));

        // Stage 2 — parse+intern each block in parallel (per-chunk local dicts, no shared
        // state), forwarding the partials to the merge stage. Concurrent with stage 3.
        let parser = scope.spawn(move || -> Result<(), String> {
            for block in rx {
                if block.is_empty() {
                    continue;
                }
                let partials = parse_block(&block)?;
                if ptx.send(partials).is_err() {
                    return Ok(()); // the merge stage errored and dropped the receiver
                }
            }
            Ok(())
        });

        // Stage 3 (this thread) — SERIAL dict-merge + triple-remap + spill; owns dict/buf/
        // runs. The id-assignment order is identical to the old sequential path (blocks
        // arrive in order; partials are in chunk order), so the output is byte-identical.
        for partials in prx {
            for (pd, ptriples) in partials {
                let t_merge = build_timing::start(timing);
                let remap = dict.merge_remap(&pd);
                build_timing::record(t_merge, &build_timing::MERGE_NS);
                let t_remap = build_timing::start(timing);
                let map = |id: Id| if id >= dict::INLINE_BASE { id } else { remap[(id - 1) as usize] };
                // Prefetch the remap gather DIST triples ahead — the large-global-dict gather
                // is the build-path bottleneck (per-ISA hint, correctness-neutral).
                let base = remap.as_ptr();
                for i in 0..ptriples.len() {
                    if i + 32 < ptriples.len() {
                        for &id in &ptriples[i + 32] {
                            if id < dict::INLINE_BASE {
                                // SAFETY: id-1 < remap.len(); prefetch is hint-only.
                                prefetch_read(unsafe { base.add((id - 1) as usize) });
                            }
                        }
                    }
                    let [s, p, o] = ptriples[i];
                    buf.push([map(s), map(p), map(o)]);
                    if buf.len() >= chunk {
                        extsort::spill_run(buf, runs, tmp).map_err(|e| e.to_string())?;
                    }
                }
                build_timing::record(t_remap, &build_timing::REMAP_NS);
            }
        }
        // Join parse first (it feeds stage 3 — surface a parse error), then the producer.
        parser.join().map_err(|_| "parse thread panicked".to_string())??;
        producer.join().map_err(|_| "decompression thread panicked".to_string())?
    })
}

/// SHARDED variant of the parallel ingest: same decompress→parse stages, but the merge stage
/// interns into a hash-sharded dictionary (`ShardedDict`) so the dominant dict work runs in
/// parallel across shards instead of through one serial `merge_remap`. Triples are spilled
/// with TEMPORARY sharded ids (`shard*STRIDE+local`); `ShardedDict::into_merged` + an
/// order-preserving `remap_perm_file` pass turn them into final dense ids after the sort.
#[cfg(all(feature = "mmap", feature = "parallel"))]
fn build_external_ntriples_sharded<R: std::io::Read + Send>(
    reader: R,
    sharded: &mut dict::ShardedDict,
    buf: &mut Vec<[Id; 3]>,
    runs: &mut Vec<std::path::PathBuf>,
    tmp: &std::path::Path,
    chunk: usize,
) -> Result<(), String> {
    use std::sync::mpsc::sync_channel;
    const BLOCK: usize = 64 << 20;
    // (review 1357) Cache timing-enabled once; copied into the merge/remap stages.
    let timing = build_timing::enabled();
    let (tx, rx) = sync_channel::<Vec<u8>>(3);
    let (ptx, prx) = sync_channel::<ChunkPartials>(2);

    std::thread::scope(|scope| -> Result<(), String> {
        // Stage 1 — decompress (identical to the non-sharded pipeline).
        let producer =
            scope.spawn(move || read_line_blocks(reader, BLOCK, |block| tx.send(block).is_ok()));
        // Stage 2 — parse (identical).
        let parser = scope.spawn(move || -> Result<(), String> {
            for block in rx {
                if block.is_empty() {
                    continue;
                }
                let partials = parse_block(&block)?;
                if ptx.send(partials).is_err() {
                    return Ok(());
                }
            }
            Ok(())
        });
        // Remap and spill this batch while stage 3 interns the next one.
        let (rtx, rrx) = sync_channel::<(ChunkPartials, Vec<Vec<Id>>)>(1);
        let remapper = scope.spawn(move || -> Result<(), String> {
            for (partials, remaps) in rrx {
                let t_remap = build_timing::start(timing);
                for rows in remap_chunks(partials, remaps) {
                    let mut rest = rows.as_slice();
                    while !rest.is_empty() {
                        let take = (chunk - buf.len()).min(rest.len());
                        buf.extend_from_slice(&rest[..take]);
                        rest = &rest[take..];
                        if buf.len() >= chunk {
                            extsort::spill_run(buf, runs, tmp).map_err(|e| e.to_string())?;
                        }
                    }
                }
                build_timing::record(t_remap, &build_timing::REMAP_NS);
            }
            Ok(())
        });
        // Stage 3 (this thread) — SHARDED merge: route each partial's (non-inline) terms to
        // shards and intern in parallel (component-based, no Term alloc; the routing and the
        // remap-table scatter are parallel too — see `ShardedDict::intern_partials`), then
        // hand the batch to stage 4 for the triple remap. Batches flow IN ORDER, so id
        // assignment is deterministic and identical to the previous serial-stage version.
        let feed = || -> Result<(), String> {
            for partials in prx {
                let t_merge = build_timing::start(timing);
                // Propagate a malformed-triple-term error instead of panicking.
                let remaps = sharded.intern_partials(&partials)?;
                build_timing::record(t_merge, &build_timing::MERGE_NS);
                if rtx.send((partials, remaps)).is_err() {
                    return Ok(()); // the remap stage errored and dropped the receiver
                }
            }
            Ok(())
        };
        let fed = feed();
        drop(rtx); // close the channel so stage 4 drains and exits
        remapper.join().map_err(|_| "remap thread panicked".to_string())??;
        fed?;
        parser.join().map_err(|_| "parse thread panicked".to_string())??;
        producer.join().map_err(|_| "decompression thread panicked".to_string())?
    })
}

/// Rewrite a permutation file in place, remapping every temporary sharded id to its final
/// dense id (`dict::remap_sharded`). Order-preserving (temp ids sort like final ids), so the
/// already-sorted, deduplicated file stays sorted — no re-sort needed.
#[cfg(all(feature = "mmap", feature = "parallel"))]
fn remap_perm_file(path: &std::path::Path, base: &[u64], stride: u32) -> Result<(), String> {
    let f = std::fs::OpenOptions::new().read(true).write(true).open(path).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len() as usize;
    if len == 0 {
        return Ok(());
    }
    // SAFETY: read-write mapping of a freshly-written perm file of whole [u32;3] rows.
    let mut mmap = unsafe { memmap2::MmapMut::map_mut(&f) }.map_err(|e| e.to_string())?;
    // SAFETY: the mmap base is page-aligned (≥ 4-byte u32 align) and the file is a whole
    // number of [u32;3] rows, so `len/4` u32 cells are in-bounds; the `MmapMut` is
    // exclusively owned here and the rayon writes below are disjoint by index. [sq-8wbn]
    let ids: &mut [u32] = unsafe { std::slice::from_raw_parts_mut(mmap.as_mut_ptr().cast::<u32>(), len / 4) };
    use rayon::prelude::*;
    ids.par_iter_mut().for_each(|id| *id = dict::remap_sharded(*id, base, stride));
    mmap.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// SPILLED-dict variant of the parallel N-Triples ingest: the same decompress→parse
/// stages as the sharded pipeline, but stage 3 routes terms through the BOUNDED spill
/// interner (`dictspill::SpillInterner::intern_batch`) instead of in-RAM shard dicts,
/// and triples are STAGED to disk unsorted (their final ids are unknown until the
/// external dedup completes) rather than spilled as sorted runs. Batches flow IN ORDER,
/// so per-shard first-occurrence order — and the final id assignment — is identical to
/// the sharded in-RAM path.
#[cfg(feature = "dict-spill")]
fn build_external_ntriples_dictspill<R: std::io::Read + Send>(
    reader: R,
    interner: &mut dictspill::SpillInterner,
) -> Result<(), String> {
    use std::sync::mpsc::sync_channel;
    // 16 MiB blocks (vs the sharded path's 64 MiB): the in-flight partial dicts (up to
    // ~3 batches across the two channels) dominate the spill path's RSS FLOOR in the
    // unique-literal regime, and the id assignment is CHUNKING-INVARIANT — per-shard
    // first-occurrence order depends only on the (line, position) order of first
    // occurrences, not on where block/partial boundaries fall — so smaller blocks trade
    // nothing but per-batch overhead. (The differential test builds the reference with
    // the sharded path's 64 MiB blocks, so it verifies this invariance empirically.)
    const BLOCK: usize = 16 << 20;
    // (review 1357) Cache timing-enabled once for the merge stage below.
    let timing = build_timing::enabled();
    let (tx, rx) = sync_channel::<Vec<u8>>(3);
    type Partials = Vec<(Dict, Vec<[Id; 3]>)>;
    let (ptx, prx) = sync_channel::<Partials>(2);

    std::thread::scope(|scope| -> Result<(), String> {
        // Stage 1 — decompress (identical to the sharded pipeline).
        let producer =
            scope.spawn(move || read_line_blocks(reader, BLOCK, |block| tx.send(block).is_ok()));
        // Stage 2 — parse (identical).
        let parser = scope.spawn(move || -> Result<(), String> {
            for block in rx {
                if block.is_empty() {
                    continue;
                }
                let partials = parse_block(&block)?;
                // (sq-jvbr) The dict-spill consolidation now interns RDF 1.2 triple
                // terms structurally (`SpillInterner::intern_batch` → `finalize_triple_terms`),
                // so no rejection here — like the sharded path (sq-t3rt).
                if ptx.send(partials).is_err() {
                    return Ok(());
                }
            }
            Ok(())
        });
        // Stage 3 (this thread) — bounded-cache resolve + triple staging.
        for partials in prx {
            let t_merge = build_timing::start(timing);
            interner.intern_batch(&partials)?;
            build_timing::record(t_merge, &build_timing::MERGE_NS);
        }
        parser.join().map_err(|_| "parse thread panicked".to_string())??;
        producer.join().map_err(|_| "decompression thread panicked".to_string())?
    })
}

/// Stage 1 of every pipelined N-Triples ingest: reads `reader` in rounds of up to
/// `block_size` fresh bytes (looping over short `read()`s — a gzip/zstd decoder returns
/// 0.4–1.6 MB per call) and hands `emit` each newline-aligned block, in document order.
///
/// A block is `carry + fresh` cut after its LAST `\n`; the remainder (a line split
/// across the boundary) is carried into the next round. Fresh bytes are read straight
/// into the block being built (no separate read buffer, so no full-block copy); only the
/// sub-line carry is copied, via one reused scratch `Vec` (no per-block carry allocation),
/// into the head of the next block's buffer. Each block buffer is a fresh zeroed allocation
/// (`calloc`: large sizes are lazily-zeroed pages, no memset), so any `Read` works without
/// `read_buf` support. A round with no `\n` (a line longer than a block) grows the same
/// buffer in place and emits an EMPTY block as a liveness probe (consumers skip empty
/// blocks), so a downstream hang-up still stops the read. At EOF a final line without a
/// trailing newline is emitted as-is. `emit` returns `false` when the downstream stage hung up (it errored
/// and dropped its receiver), which stops reading with `Ok(())`; the final EOF emit ignores
/// it. Read errors propagate as `Err`.
#[cfg(feature = "parallel")]
fn read_line_blocks<R: std::io::Read>(
    mut reader: R,
    block_size: usize,
    mut emit: impl FnMut(Vec<u8>) -> bool,
) -> Result<(), String> {
    // Invariant: `buf[..carried]` is the carry (no `\n`) and `buf.len() >= carried + block_size`.
    let mut buf = vec![0u8; block_size];
    let mut carried = 0;
    let mut tail: Vec<u8> = Vec::new();
    loop {
        let mut filled = 0;
        while filled < block_size {
            let n = reader
                .read(&mut buf[carried + filled..carried + block_size])
                .map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            if carried > 0 {
                buf.truncate(carried);
                let _ = emit(buf);
            }
            return Ok(());
        }
        let end = carried + filled;
        // The carry holds no `\n`, so only the fresh bytes need scanning.
        let Some(nl) = buf[carried..end].iter().rposition(|&b| b == b'\n') else {
            // Nothing to send, but probe the consumer with an empty (non-allocating) block so
            // a downstream that errored still stops a long newline-free read.
            if !emit(Vec::new()) {
                return Ok(());
            }
            carried = end;
            if buf.len() < carried + block_size {
                buf.resize(carried + block_size, 0);
            }
            continue;
        };
        let cut = carried + nl + 1;
        // Park the (sub-line) tail in the reused `tail` buffer and allocate the next block
        // only AFTER the send, so a producer blocked on a full channel holds no extra block.
        tail.clear();
        tail.extend_from_slice(&buf[cut..end]);
        buf.truncate(cut);
        if !emit(buf) {
            return Ok(());
        }
        carried = tail.len();
        buf = vec![0u8; carried + block_size];
        buf[..carried].copy_from_slice(&tail);
    }
}

/// Keep the full row estimate for small chunks and small pools, where
/// growing a large partial can delay the entire merge. With more workers,
/// discount repeated terms and long lines in the many live partials.
#[cfg(feature = "parallel")]
fn nt_partial_capacity(bytes: usize) -> usize {
    let rows = bytes / nt::AVG_NT_LINE_BYTES;
    if rayon::current_num_threads() <= 2 {
        return rows;
    }
    rows.min((rows / 2).max(32 * 1024))
}

/// Parses one (complete-line) N-Triples byte block in parallel into per-chunk partial
/// dictionaries + local-id triples (no shared state) — the parallelizable half of ingest.
#[cfg(feature = "parallel")]
fn parse_block(bytes: &[u8]) -> Result<ChunkPartials, String> {
    use rayon::prelude::*;
    let target = (rayon::current_num_threads().max(1) * 4).min(bytes.len() / 4096 + 1);
    let bounds = newline_chunk_bounds(bytes, target);
    // (review 1357) Only timestamp this phase when timing is enabled — one env read
    // per ~16-64 MiB block (not per triple) and no clock/atomic on the common unset path.
    let t_parse = build_timing::start(build_timing::enabled());
    let partials: Vec<(Dict, Vec<[Id; 3]>)> = bounds
        .par_iter()
        .map(|&(s, e)| {
            // (sq-7d3dj.2) Pre-size only the temporary dictionary. The
            // merged dictionary is sized independently from its actual terms.
            let mut d = Dict::with_capacity(nt_partial_capacity(e - s));
            let t = nt::parse_chunk(&bytes[s..e], &mut d)?;
            Ok::<_, String>((d, t))
        })
        .collect::<Result<Vec<_>, _>>()?;
    build_timing::record(t_parse, &build_timing::PARSE_NS);
    Ok(partials)
}

/// Env-gated (`SPARQ_BUILD_TIMING`) phase-time accumulators for the parallel ingest path,
/// to attribute wall-time across parallel-parse vs dict-merge vs triple-remap.
#[cfg(feature = "parallel")]
mod build_timing {
    // clippy/dead_code: this build-phase timing helper is consumed only by the
    // `mmap`/`dict-spill` external-build paths; in the default feature set those callers
    // are cfg'd out, leaving some members unused. They are not dead under those features.
    #![allow(dead_code)]
    use std::sync::atomic::AtomicU64;
    pub static PARSE_NS: AtomicU64 = AtomicU64::new(0);
    pub static MERGE_NS: AtomicU64 = AtomicU64::new(0);
    pub static REMAP_NS: AtomicU64 = AtomicU64::new(0);
    pub fn reset() {
        use std::sync::atomic::Ordering::Relaxed;
        PARSE_NS.store(0, Relaxed);
        MERGE_NS.store(0, Relaxed);
        REMAP_NS.store(0, Relaxed);
    }
    pub fn enabled() -> bool {
        std::env::var("SPARQ_BUILD_TIMING").is_ok()
    }
    /// (review 1357) Take a phase start timestamp only when timing is enabled, so
    /// the hot ingest path performs NO `Instant::now()` clock read when `SPARQ_BUILD_TIMING`
    /// is unset (the common case). Callers cache `enabled()` once per build and pass the flag.
    #[inline]
    pub fn start(timing: bool) -> Option<std::time::Instant> {
        timing.then(std::time::Instant::now)
    }
    /// Accumulate the elapsed nanos for a phase iff its start was taken (timing enabled),
    /// skipping the atomic `fetch_add` entirely otherwise.
    #[inline]
    pub fn record(start: Option<std::time::Instant>, counter: &AtomicU64) {
        if let Some(t) = start {
            counter.fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        }
    }
    /// Which interning topology produced the `MERGE_NS`/`REMAP_NS` buckets — they are NOT
    /// comparable across paths, so the report MUST label them honestly:
    ///
    /// * [`Serial`](PathKind::Serial) — the non-sharded parallel external build
    ///   (`build_external_ntriples_parallel`): "merge" is the one serial `Dict::merge_remap`
    ///   global-id re-intern and "remap" is a serial loop. These two buckets ADD into the
    ///   serial dict-consolidation wall (the measured ~200 s/1 B at engine `ef86e66`).
    /// * [`Pipelined`](PathKind::Pipelined) — the sharded default
    ///   (`build_external_ntriples_sharded`) and the dict-spill path: the "merge" bucket is
    ///   the PARALLEL `intern_partials`/`intern_batch` occupancy and the "remap" bucket runs
    ///   on its OWN pipeline stage CONCURRENTLY with the next batch's intern. They are
    ///   per-stage thread-occupancy (inflated by contention), NOT additive serial wall — so
    ///   labelling them `(serial)` (as this report did before sq-3l43) made a
    ///   rung-5 re-measurement of the dict-consolidation bucket UNINTERPRETABLE: a reader
    ///   would compare pipelined occupancy against the old additive-serial ~200 s/1 B and
    ///   draw the wrong conclusion. The interpretable dict-consolidation bucket on this path
    ///   is the `consolidate` term (`into_merged`/spilled, serial) PLUS whatever intern
    ///   occupancy exceeds the overlapped parse — which is what sq-3l43 confirms at 1 B.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    // [sq-3l43] `build_timing` is a PRIVATE module, so these items are only
    // crate-reachable regardless of the `pub` keyword. Declare that reachability accurately
    // with `pub(crate)`: it both reflects the real (crate-internal) surface and keeps the
    // textual public-API diff gate (G2 / scripts/pub_api_diff.py, a `pub\s+(fn|enum|…)`
    // regex that does NOT resolve enclosing-module visibility) from tripping on a `pub`
    // that exports nothing.
    pub(crate) enum PathKind {
        Serial,
        Pipelined,
    }

    /// Format the per-phase build-timing line for `stage`. Pure (no I/O, no clock) so it is
    /// unit-testable; `report` prints what this returns. `consolidate_secs` is the serial
    /// dict-consolidation step (`into_merged` for sharded, `consolidate` for spilled), folded
    /// in so the FULL dict-consolidation bucket is attributed on one line; pass `None` for the
    /// serial path (whose consolidation is the inline `merge_remap` already in "merge").
    pub(crate) fn format_report(
        stage: &str,
        kind: PathKind,
        consolidate_secs: Option<f64>,
        secs: f64,
    ) -> String {
        use std::sync::atomic::Ordering::Relaxed;
        let (p, m, r) = (
            PARSE_NS.load(Relaxed) as f64 / 1e9,
            MERGE_NS.load(Relaxed) as f64 / 1e9,
            REMAP_NS.load(Relaxed) as f64 / 1e9,
        );
        // Honest bucket labels: serial buckets ADD to the consolidation wall; pipelined
        // buckets are overlapped per-stage occupancy (see `PathKind`).
        let (merge_lbl, remap_lbl) = match kind {
            PathKind::Serial => ("merge_remap(serial)", "triple-remap(serial)"),
            PathKind::Pipelined => {
                ("intern(parallel-occupancy)", "triple-remap(pipelined-occupancy)")
            }
        };
        let cons = match consolidate_secs {
            Some(c) => format!(" | dict-consolidate(serial) {c:.2}s"),
            None => String::new(),
        };
        format!(
            "[build-timing] {stage}: parse(parallel) {p:.2}s | {merge_lbl} {m:.2}s | {remap_lbl} {r:.2}s{cons} | {secs:.2}s wall to here"
        )
    }

    pub(crate) fn report(stage: &str, kind: PathKind, consolidate_secs: Option<f64>, secs: f64) {
        eprintln!("{}", format_report(stage, kind, consolidate_secs, secs));
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::Ordering::Relaxed;

        // The phase counters are process-global statics; serialize the few tests that set
        // them so they don't race each other's `format_report` reads.
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

        // [sq-3l43] The non-sharded parallel build's buckets are the genuine
        // additive-serial `merge_remap` + `triple-remap` (the measured ~200 s/1 B); they
        // MUST keep the `(serial)` label and carry NO separate consolidate term.
        #[test]
        fn serial_path_labels_buckets_serial_and_has_no_consolidate_term() {
            let _g = LOCK.lock().unwrap();
            reset();
            MERGE_NS.store(137_900_000_000, Relaxed); // 137.9 s
            REMAP_NS.store(62_200_000_000, Relaxed); //  62.2 s
            PARSE_NS.store(138_100_000_000, Relaxed); // 138.1 s
            let line = format_report("parse+intern+spill done", PathKind::Serial, None, 221.2);
            assert!(line.contains("merge_remap(serial) 137.90s"), "{line}");
            assert!(line.contains("triple-remap(serial) 62.20s"), "{line}");
            assert!(!line.contains("dict-consolidate"), "serial path folds consolidation into merge_remap: {line}");
            assert!(!line.contains("parallel-occupancy"), "{line}");
        }

        // The sharded DEFAULT (what sq-3l43 re-measures) overlaps a PARALLEL intern with a
        // pipelined remap — those buckets are per-stage occupancy, NOT additive-serial. They
        // MUST NOT be labelled `(serial)` (which would make the bucket re-measurement read as
        // a regression vs the old additive 200 s/1 B), and the serial `into_merged`
        // consolidation MUST appear as its own honestly-labelled term on the same line.
        #[test]
        fn pipelined_path_labels_occupancy_and_surfaces_consolidate_bucket() {
            let _g = LOCK.lock().unwrap();
            reset();
            MERGE_NS.store(40_000_000_000, Relaxed); // 40 s intern occupancy
            REMAP_NS.store(60_000_000_000, Relaxed); // 60 s remap occupancy
            PARSE_NS.store(138_000_000_000, Relaxed);
            let line = format_report("parse+intern+spill done", PathKind::Pipelined, Some(3.5), 150.0);
            // The whole point of the bead: the dict-consolidation bucket is the small serial
            // `into_merged` term, distinct from the (overlapped) intern/remap occupancy.
            assert!(line.contains("dict-consolidate(serial) 3.50s"), "{line}");
            assert!(line.contains("intern(parallel-occupancy) 40.00s"), "{line}");
            assert!(line.contains("triple-remap(pipelined-occupancy) 60.00s"), "{line}");
            // Must NOT mislabel the pipelined buckets as additive-serial.
            assert!(!line.contains("merge_remap(serial)"), "{line}");
            assert!(!line.contains("triple-remap(serial)"), "{line}");
        }

        // Pipelined paths whose consolidation is reported on a SEPARATE later line (dict-spill)
        // pass `None` and so carry no inline consolidate term, but still drop the serial labels.
        #[test]
        fn pipelined_path_without_inline_consolidate_omits_the_term() {
            let _g = LOCK.lock().unwrap();
            reset();
            MERGE_NS.store(10_000_000_000, Relaxed);
            let line = format_report("parse+route+stage done", PathKind::Pipelined, None, 99.0);
            assert!(!line.contains("dict-consolidate"), "{line}");
            assert!(line.contains("intern(parallel-occupancy) 10.00s"), "{line}");
            assert!(!line.contains("(serial)"), "{line}");
        }
    }
}

/// Corpus size for a heavy test: `full` natively, about a tenth under Miri (sq-0s15k).
///
/// Miri interprets every instruction, so the multi-thousand-statement loader differentials
/// overran the nightly lane's per-test cap and returned no verdict at all. The chunked paths
/// take an explicit `target`, so a small corpus still fans out and still puts chunk boundaries
/// between every statement shape; only the number of repetitions shrinks.
#[cfg(all(test, feature = "parallel"))]
pub(crate) const fn miri_n(full: usize) -> usize {
    if cfg!(miri) {
        full / 10 + 2
    } else {
        full
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- sq-1ivw7: predicate-range object term-kind (predicate_has_literal_object) ----
    //
    // Direct unit tests for the two new public fns the engine's predicate-range non-literal
    // inference is built on: `dict::is_literal_id` (pure id classification) and
    // `Graph::predicate_has_literal_object` (live-snapshot object-column scan, overlay-aware).

    fn iri(s: &str) -> Term {
        Term::NamedNode(NamedNode::new(s).unwrap())
    }
    fn lit_int(v: &str) -> Term {
        Term::Literal(oxrdf::Literal::new_typed_literal(v, oxrdf::vocab::xsd::INTEGER))
    }
    fn lit_str(v: &str) -> Term {
        Term::Literal(oxrdf::Literal::new_simple_literal(v))
    }
    fn bnode(l: &str) -> Term {
        Term::BlankNode(oxrdf::BlankNode::new(l).unwrap())
    }

    #[test]
    fn is_literal_id_classifies_each_kind() {
        let mut g = Graph::from_parts(Dict::new(), Vec::new());
        g.apply_delta(
            &[
                [iri("http://ex/s"), iri("http://ex/p"), iri("http://ex/o")],
                [iri("http://ex/s"), iri("http://ex/plain"), lit_str("hi")],
                [iri("http://ex/s"), iri("http://ex/n"), lit_int("7")], // NON-inline? 7 inlines.
                [iri("http://ex/s"), iri("http://ex/big"), lit_int("99999999999")], // dict literal
                [iri("http://ex/s"), iri("http://ex/b"), bnode("b0")],
            ],
            &[],
        )
        .unwrap();
        // IRI object -> not a literal.
        let iri_id = g.id_of(&iri("http://ex/o")).unwrap();
        assert!(!dict::is_literal_id(&g.dict, iri_id), "IRI id is not a literal");
        // bnode -> not a literal.
        let bn_id = g.id_of(&bnode("b0")).unwrap();
        assert!(!dict::is_literal_id(&g.dict, bn_id), "bnode id is not a literal");
        // plain string literal -> literal (dictionary record).
        let s_id = g.id_of(&lit_str("hi")).unwrap();
        assert!(dict::is_literal_id(&g.dict, s_id), "string literal id is a literal");
        // inline integer -> literal (tagged-id path).
        let inline_id = g.id_of(&lit_int("7")).unwrap();
        assert!(dict::is_inline(inline_id), "small integer should inline");
        assert!(dict::is_literal_id(&g.dict, inline_id), "inline integer is a literal");
        // large integer -> dictionary literal.
        let big_id = g.id_of(&lit_int("99999999999")).unwrap();
        assert!(!dict::is_inline(big_id), "out-of-range integer stays in dict");
        assert!(dict::is_literal_id(&g.dict, big_id), "dict integer literal is a literal");
        // NO_ID -> not a literal.
        assert!(!dict::is_literal_id(&g.dict, dict::NO_ID), "NO_ID is not a literal");
    }

    #[test]
    fn predicate_has_literal_object_iri_only_vs_literal_vs_bnode() {
        let mut g = Graph::from_parts(Dict::new(), Vec::new());
        g.apply_delta(
            &[
                // creator: IRI-only objects (the SP2Bench dc:creator shape).
                [iri("http://ex/paper1"), iri("http://ex/creator"), iri("http://ex/alice")],
                [iri("http://ex/paper2"), iri("http://ex/creator"), iri("http://ex/bob")],
                // creator also with a bnode object -> still literal-free.
                [iri("http://ex/paper3"), iri("http://ex/creator"), bnode("anon")],
                // title: literal objects.
                [iri("http://ex/paper1"), iri("http://ex/title"), lit_str("A Paper")],
                // year: inline-integer literal object.
                [iri("http://ex/paper1"), iri("http://ex/year"), lit_int("2020")],
            ],
            &[],
        )
        .unwrap();
        let creator = g.id_of(&iri("http://ex/creator")).unwrap();
        let title = g.id_of(&iri("http://ex/title")).unwrap();
        let year = g.id_of(&iri("http://ex/year")).unwrap();
        assert!(
            !g.predicate_has_literal_object(creator),
            "creator has only IRI/bnode objects -> literal-free"
        );
        assert!(g.predicate_has_literal_object(title), "title has a string literal object");
        assert!(g.predicate_has_literal_object(year), "year has an inline-integer literal object");
        // An absent predicate id is vacuously literal-free.
        assert!(!g.predicate_has_literal_object(dict::NO_ID), "NO_ID predicate is literal-free");
        let absent = g.id_of(&iri("http://ex/creator")).unwrap() + 1_000_000;
        assert!(!g.predicate_has_literal_object(absent), "unknown predicate has no objects");
    }

    #[test]
    fn predicate_has_literal_object_reflects_overlay_update() {
        // The SNAPSHOT-lifecycle invariant: a predicate literal-free at load becomes literal-HAVING
        // the instant an UPDATE inserts a literal object for it (through the overlay), so a fresh
        // check against the mutated snapshot must flip. This is why the engine re-checks the LIVE
        // graph every eval rather than memoising across snapshots.
        let mut g = Graph::from_parts(Dict::new(), Vec::new());
        g.apply_delta(
            &[[iri("http://ex/paper1"), iri("http://ex/creator"), iri("http://ex/alice")]],
            &[],
        )
        .unwrap();
        let creator = g.id_of(&iri("http://ex/creator")).unwrap();
        assert!(!g.predicate_has_literal_object(creator), "literal-free before the update");
        // UPDATE: insert a literal object for the same predicate.
        g.apply_delta(
            &[[iri("http://ex/paper2"), iri("http://ex/creator"), lit_str("Anon Author")]],
            &[],
        )
        .unwrap();
        assert!(
            g.predicate_has_literal_object(creator),
            "the overlay-inserted literal object must be seen by the live-snapshot check"
        );
    }

    // ---- sq-dvyi: engine-side JSON-LD ingest (the lean WASM build's `load`) ----
    //
    // The site REPL's upload/URL path loads through `Graph::load_str` / `load_dataset`
    // in the wasm bundle; JSON-LD is the one widely-served RDF syntax those entries did
    // not accept. These cover the triple-folding path, the base-IRI path (relative IRIs
    // in a fetched document), and the named-graph-preserving dataset path (`@graph`).
    // `dump_terms` returns full lexical term forms (`<iri>`, `"lit"`, `"lit"^^<dt>`), so
    // the assertions match against those, not bare strings.

    /// A JSON-LD object document parses through `load_str` to the expected triples:
    /// a plain string literal, a typed (xsd:integer) literal, and an IRI object; and
    /// every `jsonld` alias is accepted.
    #[cfg(feature = "jsonld")]
    #[test]
    fn jsonld_load_str_object() {
        let doc = r#"{
            "@context": { "ex": "http://ex/", "name": "ex:name", "age": "ex:age", "knows": { "@id": "ex:knows", "@type": "@id" } },
            "@id": "ex:alice",
            "name": "Alice",
            "age": { "@value": "30", "@type": "http://www.w3.org/2001/XMLSchema#integer" },
            "knows": "ex:bob"
        }"#;
        for fmt in ["jsonld", "json-ld", "application/ld+json"] {
            let g = Graph::load_str(doc, fmt).unwrap_or_else(|e| panic!("{fmt}: {e}"));
            assert_eq!(g.len(), 3, "{fmt}: subject has three predicates");
            let terms = dump_terms(&g);
            let has = |s: &str, p: &str, o: &str| {
                terms.iter().any(|(ts, tp, to)| ts == s && tp == p && to == o)
            };
            assert!(
                has("<http://ex/alice>", "<http://ex/name>", "\"Alice\""),
                "{fmt}: name triple missing: {terms:?}"
            );
            assert!(
                has(
                    "<http://ex/alice>",
                    "<http://ex/age>",
                    "\"30\"^^<http://www.w3.org/2001/XMLSchema#integer>"
                ),
                "{fmt}: typed age triple missing: {terms:?}"
            );
            assert!(
                has("<http://ex/alice>", "<http://ex/knows>", "<http://ex/bob>"),
                "{fmt}: knows IRI triple missing: {terms:?}"
            );
        }
    }

    /// A JSON-LD array of node objects (the common "list of records" shape) loads every
    /// node — JSON-LD is whole-document, not line-oriented, so this is one parse.
    #[cfg(feature = "jsonld")]
    #[test]
    fn jsonld_load_str_array() {
        let doc = r#"[
            { "@id": "http://ex/a", "http://ex/p": [ { "@id": "http://ex/b" } ] },
            { "@id": "http://ex/b", "http://ex/p": [ { "@id": "http://ex/c" } ] }
        ]"#;
        let g = Graph::load_str(doc, "jsonld").unwrap();
        assert_eq!(g.len(), 2);
    }

    /// Relative IRIs in a JSON-LD document resolve against the supplied base — the URL
    /// load path (a document fetched from `https://host/dir/data.jsonld`) relies on this.
    #[cfg(feature = "jsonld")]
    #[test]
    fn jsonld_load_str_with_base_resolves_relative() {
        let doc = r#"{ "@id": "alice", "http://ex/knows": { "@id": "bob" } }"#;
        let g = Graph::load_str_with_base(doc, "jsonld", "http://base.example/dir/").unwrap();
        let terms = dump_terms(&g);
        assert!(
            terms.iter().any(|(s, p, o)| s == "<http://base.example/dir/alice>"
                && p == "<http://ex/knows>"
                && o == "<http://base.example/dir/bob>"),
            "relative IRIs must resolve against the base: {terms:?}"
        );
    }

    /// `load_dataset` preserves the named graph a JSON-LD `@graph` with an outer `@id`
    /// expresses (so a `GRAPH ?g { … }` query against an uploaded JSON-LD dataset works),
    /// while `load_str` folds it into the default graph.
    #[cfg(feature = "jsonld")]
    #[test]
    fn jsonld_load_dataset_preserves_named_graph() {
        let doc = r#"{
            "@id": "http://ex/g1",
            "@graph": [ { "@id": "http://ex/s", "http://ex/p": { "@id": "http://ex/o" } } ]
        }"#;
        let ds = Graph::load_dataset(doc, "jsonld").unwrap();
        // The triple lives in the named graph, not the default graph.
        assert_eq!(ds.len(), 0, "default graph empty");
        let name = Term::NamedNode(NamedNode::new("http://ex/g1").unwrap());
        let sub = ds
            .named
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, g)| g.len());
        assert_eq!(sub, Some(1), "named graph ex:g1 holds the triple");

        // Folding (load_str) keeps the same triple but in the default graph.
        let folded = Graph::load_str(doc, "jsonld").unwrap();
        assert_eq!(folded.len(), 1);
        assert!(folded.named.is_empty());
    }

    /// Malformed JSON-LD surfaces a parse error (not a silent empty graph), so the REPL
    /// can report the failure inline.
    #[cfg(feature = "jsonld")]
    #[test]
    fn jsonld_malformed_errors() {
        assert!(Graph::load_str("{ not json", "jsonld").is_err());
    }

    /// JSON-LD nested past `sparq_jsonld::json::MAX_UNTRUSTED_NESTING` is an error from every
    /// loader, never a stack overflow (`oxjsonld` recurses per nesting level: unbounded, about a
    /// thousand levels overflow a 2 MiB thread stack in an optimised build and abort the process).
    #[cfg(feature = "jsonld")]
    #[test]
    fn jsonld_over_deep_nesting_is_an_error_from_every_loader() {
        fn nested(depth: usize) -> String {
            format!("{}1{}", r#"{"http://ex/p":"#.repeat(depth), "}".repeat(depth))
        }
        let refused = |result: Result<Graph, String>, what: &str| {
            let err = result.err().unwrap_or_else(|| panic!("{what}: over-deep JSON-LD loaded"));
            assert!(err.contains("too deeply") || err.contains("chain more than"), "{what}: {err}");
        };
        // A chain of term definitions recurses per link at nesting depth 2.
        let chain = |links: usize| {
            let terms: String = (0..links).map(|i| format!("\"t{i}\":\"t{}:x\",", i + 1)).collect();
            format!("{{\"@context\":{{{terms}\"t{links}\":\"http://ex/\"}},\"t0\":1}}")
        };
        for links in [1_000, 2_000, 10_000] {
            let doc = chain(links);
            refused(Graph::load_str(&doc, "jsonld"), "load_str, term chain");
            refused(Graph::load_str_with_base(&doc, "jsonld", "http://ex/"), "load_str_with_base, term chain");
            refused(Graph::load_dataset(&doc, "jsonld"), "load_dataset, term chain");
            refused(Graph::load_dataset_with_base(&doc, "jsonld", "http://ex/"), "load_dataset_with_base, term chain");
            refused(Graph::load_reader(doc.as_bytes(), "jsonld"), "load_reader, term chain");
        }
        for depth in [900, 1_000, 10_000, 100_000] {
            let doc = nested(depth);
            refused(Graph::load_str(&doc, "jsonld"), "load_str");
            refused(Graph::load_str_with_base(&doc, "jsonld", "http://ex/"), "load_str_with_base");
            refused(Graph::load_dataset(&doc, "jsonld"), "load_dataset");
            refused(Graph::load_dataset_with_base(&doc, "jsonld", "http://ex/"), "load_dataset_with_base");
            refused(Graph::load_reader(doc.as_bytes(), "jsonld"), "load_reader");
            // A reader that hands the parser one byte at a time is checked across chunk edges.
            struct OneByte<'a>(&'a [u8]);
            impl std::io::Read for OneByte<'_> {
                fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                    let Some((&first, rest)) = self.0.split_first() else { return Ok(0) };
                    match buf.first_mut() {
                        Some(slot) => {
                            *slot = first;
                            self.0 = rest;
                            Ok(1)
                        }
                        None => Ok(0),
                    }
                }
            }
            refused(Graph::load_reader(OneByte(doc.as_bytes()), "jsonld"), "load_reader, 1-byte chunks");
        }
        // At the bound every loader still parses (one triple per level). An unoptimised test
        // build spends far more stack per parser level than a release build, so give it room.
        let bound = sparq_jsonld::json::MAX_UNTRUSTED_NESTING;
        std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(move || {
                let doc = nested(bound);
                assert_eq!(Graph::load_str(&doc, "jsonld").unwrap().len(), bound);
                assert_eq!(Graph::load_dataset(&doc, "jsonld").unwrap().len(), bound);
                assert_eq!(Graph::load_reader(doc.as_bytes(), "jsonld").unwrap().len(), bound);
                assert!(Graph::load_str(&nested(bound + 1), "jsonld").is_err());
                // A chain one link short of the bound (the last term is a full IRI) still loads.
                assert_eq!(Graph::load_str(&chain(bound - 1), "jsonld").unwrap().len(), 1);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    // sq-f47w1 (survey §B1) — RDF/XML ingest. These tests exercise the REAL
    // `parse_to_triples` RDF/XML arm (not a mock), and are gated on the OPT-IN `rdfxml`
    // feature so the lean default build (where `oxrdfxml` is not linked) does not see them.

    /// A small RDF/XML document parses through `load_str` for EVERY accepted alias
    /// (`rdfxml` / `rdf-xml` / `application/rdf+xml`) to the same triple set: an IRI object,
    /// a plain literal, and a typed (`xsd:integer`) literal. Directly line-covers the new
    /// dispatch arm + `is_rdfxml_format` matcher for the per-crate coverage ratchet.
    #[cfg(feature = "rdfxml")]
    #[test]
    fn rdfxml_load_str_object() {
        let doc = r#"<?xml version="1.0"?>
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
                     xmlns:ex="http://ex/">
              <rdf:Description rdf:about="http://ex/alice">
                <ex:name>Alice</ex:name>
                <ex:age rdf:datatype="http://www.w3.org/2001/XMLSchema#integer">30</ex:age>
                <ex:knows rdf:resource="http://ex/bob"/>
              </rdf:Description>
            </rdf:RDF>"#;
        for fmt in ["rdfxml", "rdf-xml", "application/rdf+xml"] {
            let g = Graph::load_str(doc, fmt).unwrap_or_else(|e| panic!("{fmt}: {e}"));
            assert_eq!(g.len(), 3, "{fmt}: subject has three predicates");
            let terms = dump_terms(&g);
            let has = |s: &str, p: &str, o: &str| {
                terms.iter().any(|(ts, tp, to)| ts == s && tp == p && to == o)
            };
            assert!(
                has("<http://ex/alice>", "<http://ex/name>", "\"Alice\""),
                "{fmt}: name triple missing: {terms:?}"
            );
            assert!(
                has(
                    "<http://ex/alice>",
                    "<http://ex/age>",
                    "\"30\"^^<http://www.w3.org/2001/XMLSchema#integer>"
                ),
                "{fmt}: typed age triple missing: {terms:?}"
            );
            assert!(
                has("<http://ex/alice>", "<http://ex/knows>", "<http://ex/bob>"),
                "{fmt}: knows IRI triple missing: {terms:?}"
            );
        }
    }

    /// Relative IRIs / `rdf:ID` in an RDF/XML document resolve against the supplied base — the
    /// URL load path (a document fetched from `https://host/dir/data.rdf`) relies on this.
    /// Line-covers the `parse_to_triples_with_base` RDF/XML arm.
    #[cfg(feature = "rdfxml")]
    #[test]
    fn rdfxml_load_str_with_base_resolves_relative() {
        let doc = r#"<?xml version="1.0"?>
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
                     xmlns:ex="http://ex/knows#">
              <rdf:Description rdf:about="alice">
                <ex:knows rdf:resource="bob"/>
              </rdf:Description>
            </rdf:RDF>"#;
        let g = Graph::load_str_with_base(doc, "rdfxml", "http://base.example/dir/").unwrap();
        let terms = dump_terms(&g);
        assert!(
            terms.iter().any(|(s, p, o)| s == "<http://base.example/dir/alice>"
                && p == "<http://ex/knows#knows>"
                && o == "<http://base.example/dir/bob>"),
            "relative IRIs must resolve against the base: {terms:?}"
        );
    }

    /// Both RDF/XML loaders refuse a document whose XML entities expand out of proportion.
    #[cfg(feature = "rdfxml")]
    #[test]
    fn rdfxml_expanding_entities_error() {
        let mut entities = String::from("<!ENTITY e0 \"xxxxxxxxxx\">");
        for i in 1..=9 {
            entities += &format!("<!ENTITY e{i} \"{}\">", format!("&e{};", i - 1).repeat(10));
        }
        let doc = format!(
            "<!DOCTYPE rdf:RDF [{entities}]>\
             <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:ex=\"http://ex/\">\
             <rdf:Description rdf:about=\"http://ex/a\"><ex:p>&e9;</ex:p></rdf:Description></rdf:RDF>"
        );
        for result in [Graph::load_str(&doc, "rdfxml"), Graph::load_str_with_base(&doc, "rdfxml", "http://ex/")] {
            assert_eq!(result.err().as_deref(), Some(untrusted::rdfxml::EXPANSION_LIMIT_EXCEEDED));
        }
    }

    /// Malformed RDF/XML surfaces a parse error (not a silent empty graph), so a loader can
    /// report the failure inline rather than swallowing it.
    #[cfg(feature = "rdfxml")]
    #[test]
    fn rdfxml_malformed_errors() {
        // Not well-formed XML (unclosed element).
        assert!(Graph::load_str("<rdf:RDF><not closed", "rdfxml").is_err());
    }

    /// ROUND-TRIP: a known graph serialised to RDF/XML (via `oxrdfxml::RdfXmlSerializer`, the
    /// same writer the sparq-server GSP/conformance paths use) and parsed back through
    /// `parse_to_triples` recovers the SAME triple set. This is the load-bearing invariant for
    /// the arm — serialise→parse equivalence — so a future regression in the dispatch wiring or
    /// term interning is caught. Covers an IRI object, a plain literal, a language-tagged
    /// literal, and a typed literal (the term shapes RDF/XML must preserve).
    #[cfg(feature = "rdfxml")]
    #[test]
    fn rdfxml_load_str_round_trip() {
        use oxrdf::{Literal, NamedNode, Triple};
        use oxrdfxml::RdfXmlSerializer;

        // `Triple::new` takes `impl Into<Subject>` / `impl Into<Term>`, so a `NamedNode`
        // converts directly — no need to name the deprecated `oxrdf::Subject` alias.
        let s = NamedNode::new("http://ex/alice").unwrap();
        let triples = vec![
            Triple::new(
                s.clone(),
                NamedNode::new("http://ex/knows").unwrap(),
                NamedNode::new("http://ex/bob").unwrap(),
            ),
            Triple::new(
                s.clone(),
                NamedNode::new("http://ex/name").unwrap(),
                Literal::new_simple_literal("Alice"),
            ),
            Triple::new(
                s.clone(),
                NamedNode::new("http://ex/greeting").unwrap(),
                Literal::new_language_tagged_literal("hi", "en").unwrap(),
            ),
            Triple::new(
                s,
                NamedNode::new("http://ex/age").unwrap(),
                Literal::new_typed_literal(
                    "30",
                    NamedNode::new("http://www.w3.org/2001/XMLSchema#integer").unwrap(),
                ),
            ),
        ];

        // Serialise to RDF/XML. An in-memory writer cannot fail, so the `expect`s are inert.
        let mut ser = RdfXmlSerializer::new().for_writer(Vec::new());
        for t in &triples {
            ser.serialize_triple(t.as_ref()).expect("serialise RDF/XML triple");
        }
        let bytes = ser.finish().expect("finish RDF/XML serialisation");
        let xml = String::from_utf8(bytes).expect("RDF/XML serialiser emits UTF-8");

        // Parse it back through the real dispatch and compare the recovered triple SET.
        let g = Graph::load_str(&xml, "rdfxml")
            .unwrap_or_else(|e| panic!("round-trip RDF/XML must re-parse, got {e}\n{xml}"));
        let got: std::collections::BTreeSet<_> = dump_terms(&g).into_iter().collect();

        let want: std::collections::BTreeSet<(String, String, String)> = [
            ("<http://ex/alice>", "<http://ex/knows>", "<http://ex/bob>"),
            ("<http://ex/alice>", "<http://ex/name>", "\"Alice\""),
            ("<http://ex/alice>", "<http://ex/greeting>", "\"hi\"@en"),
            (
                "<http://ex/alice>",
                "<http://ex/age>",
                "\"30\"^^<http://www.w3.org/2001/XMLSchema#integer>",
            ),
        ]
        .into_iter()
        .map(|(s, p, o)| (s.to_string(), p.to_string(), o.to_string()))
        .collect();

        assert_eq!(got, want, "RDF/XML serialise→parse must round-trip the triple set");
    }

    /// (sq-zz8z, gh-51) The graph-IRI prefix RANGE SCAN returns EXACTLY the named graphs
    /// whose `STR(name)` starts with the prefix, and its lazily-built cache stays coherent across
    /// add/remove (which change `named.len()`, the cache key) on the SAME graph object. Adjacent
    /// IRIs where one is a prefix of another exercise the `partition_point` lower bound + the
    /// `starts_with` upper bound.
    #[test]
    fn graph_prefix_range_scan_and_cache_coherence() {
        let nq = "<http://ex/s0> <http://ex/p> <http://ex/o> <http://ex/a/1> .\n\
                  <http://ex/s1> <http://ex/p> <http://ex/o> <http://ex/a/10> .\n\
                  <http://ex/s2> <http://ex/p> <http://ex/o> <http://ex/a/2> .\n\
                  <http://ex/s3> <http://ex/p> <http://ex/o> <http://ex/b/1> .\n";
        let mut g = Graph::load_dataset(nq, "nquads").unwrap();
        let collect = |g: &Graph, prefix: &str| -> Vec<String> {
            let mut v = Vec::new();
            g.for_named_graphs_with_prefix(prefix, |name, _| {
                if let Term::NamedNode(n) = name {
                    v.push(n.as_str().to_string());
                }
            });
            v.sort();
            v
        };
        // a/* = a/1, a/10, a/2 (note a/1 is a prefix of a/10 — both kept).
        assert_eq!(collect(&g, "http://ex/a/"), ["http://ex/a/1", "http://ex/a/10", "http://ex/a/2"]);
        // exact-prefix that is a substring of another IRI: "a/1" matches a/1 AND a/10.
        assert_eq!(collect(&g, "http://ex/a/1"), ["http://ex/a/1", "http://ex/a/10"]);
        // empty prefix matches every graph.
        assert_eq!(collect(&g, "").len(), 4);
        // no match.
        assert!(collect(&g, "http://ex/zzz").is_empty());
        // single match.
        assert_eq!(collect(&g, "http://ex/b/"), ["http://ex/b/1"]);

        // The cache is now populated (built during the queries above). MUTATE the graph set on the
        // SAME object: add a/3 (len changes -> cache must rebuild) and the new graph must appear.
        g.ensure_named(&Term::NamedNode(NamedNode::new("http://ex/a/3").unwrap())).unwrap();
        assert_eq!(
            collect(&g, "http://ex/a/"),
            ["http://ex/a/1", "http://ex/a/10", "http://ex/a/2", "http://ex/a/3"]
        );
    }

    /// (sq-quuu) `named_graph(name)` returns the per-name named-graph `&Graph` so the
    /// read-only GenAI crates can be scoped to one graph of a quad dataset. The returned graph
    /// holds EXACTLY that graph's triples (not the default graph, not a mixture across graphs),
    /// and an unknown name yields `None`.
    #[test]
    fn named_graph_by_name_scopes_to_one_graph() {
        let nq = "<http://ex/a> <http://ex/p> <http://ex/x> <http://ex/g1> .\n\
                  <http://ex/b> <http://ex/p> <http://ex/y> <http://ex/g1> .\n\
                  <http://ex/c> <http://ex/p> <http://ex/z> <http://ex/g2> .\n\
                  <http://ex/d> <http://ex/p> <http://ex/w> .\n"; // default graph
        let g = Graph::load_dataset(nq, "nquads").unwrap();
        // The default graph (`g` itself) holds only the one default-graph triple.
        assert_eq!(g.len(), 1);

        let g1 = Term::NamedNode(NamedNode::new("http://ex/g1").unwrap());
        let g2 = Term::NamedNode(NamedNode::new("http://ex/g2").unwrap());
        let missing = Term::NamedNode(NamedNode::new("http://ex/none").unwrap());

        let sub1 = g.named_graph(&g1).expect("ex:g1 exists");
        assert_eq!(sub1.len(), 2, "ex:g1 holds exactly its two triples");
        let sub2 = g.named_graph(&g2).expect("ex:g2 exists");
        assert_eq!(sub2.len(), 1, "ex:g2 holds exactly its one triple");
        assert!(g.named_graph(&missing).is_none(), "unknown name -> None");

        // The scoped sub-graph really is a usable `&Graph`: its own dictionary resolves the
        // members it contains and NOT a member of a sibling graph.
        let iri = |s: &str| Term::NamedNode(NamedNode::new(s).unwrap());
        assert!(sub1.id_of(&iri("http://ex/a")).is_some()); // ex:a is in ex:g1
        assert!(sub1.id_of(&iri("http://ex/c")).is_none()); // ex:c is NOT in ex:g1
    }

    #[cfg(feature = "parallel")]
    fn assert_turtle_matches_serial(bytes: &[u8], target: usize) {
        let (dict, triples) = parse_turtle_chunked(bytes, target).unwrap();
        let mut serial = Dict::new();
        let reference = parse_turtle_chunk(bytes, &mut serial).unwrap();
        assert_eq!(
            canon_bnodes(&dict, &triples),
            canon_bnodes(&serial, &reference)
        );
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_scan_preserves_groups_and_scope() {
        let header = "BASE <http://first/>\n@prefix ex: <names/> .\n";
        let change = "@base <more/> .\nPREFIX ex: <other/>\n";
        let rows = [
            "_:shared ex:p <before> .",
            r#"ex:a ex:p "literal . # \" hi" ."#,
            "ex:b ex:q 1.5 .",
            "ex:c ex:p _:shared .",
            "ex:d ex:q <after> .",
            "ex:e ex:p ex:escaped\\#name .",
            "ex:f ex:p 'é' .",
            "_:shared ex:q ex:z .",
        ];
        // Place scan boundaries in the gaps between statements. Groups can
        // cross these boundaries but must stop at the prefix redefinition.
        let gap = format!(" # . {}\r\n", "x".repeat(140_000));
        let doc = format!(
            "{header}{}{gap}{change}{}",
            rows[..3].join(&gap),
            rows[3..].join(&gap)
        );
        let bytes = doc.as_bytes();
        for target in [2, 3, 4, 8] {
            assert!(turtle_blocks(bytes, target).unwrap().len() > 1);
            let chunks = turtle_chunks(bytes, target).unwrap();
            assert_eq!(chunks.directives.len(), header.len() + change.len());
            let mut actual = (0..chunks.len()).map(|i| chunks.input(i));
            let per = rows.len() / target;
            for (prefix, group) in [
                (header.to_owned(), &rows[..3]),
                (format!("{header}{change}"), &rows[3..]),
            ] {
                for part in group.chunks(per) {
                    let expected = format!("{prefix}{}", part.join(&gap));
                    assert_eq!(actual.next().unwrap().as_ref(), expected.as_bytes());
                }
            }
            assert!(actual.next().is_none());
            assert_turtle_matches_serial(bytes, target);
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_dict_reservation_counts_only_body_bytes() {
        let directive = b"@prefix ex: <urn:ex:> .\n";
        let row = b"ex:s ex:p ex:o .\n";
        let repeated = row.repeat(512);
        let chunks = TurtleChunks {
            directives: directive.repeat(512),
            bodies: vec![
                (directive.len(), row),
                (directive.len(), &repeated),
                (directive.len() * 512, &repeated),
            ],
        };
        let (small, one) = chunks.parse(0).unwrap();
        let (large, rows) = chunks.parse(1).unwrap();
        let (replayed, again) = chunks.parse(2).unwrap();
        assert_eq!(one, [[1, 2, 3]]);
        assert_eq!(rows, one.repeat(512));
        assert_eq!(again, rows);
        for id in 1..=3 {
            assert_eq!(small.term(id), large.term(id));
            assert_eq!(small.term(id), replayed.term(id));
        }
        assert!(large.heap_bytes() > small.heap_bytes());
        assert_eq!(large.heap_bytes(), replayed.heap_bytes());
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_scan_retries_incomplete_blocks() {
        // The first newline past the midpoint cuts through each construct.
        let padding = " ".repeat(540_000);
        for (before, after) in [
            (
                "<urn:s> <urn:p> \"\"\"not a terminator .",
                "still in the string\"\"\" .",
            ),
            ("<urn:s> <urn:p> 1 ;", "<urn:q> 2 ."),
            ("PREFIX ex:", "<urn:ex:>"),
        ] {
            let doc =
                format!("{padding}{before}\n{after}\n<urn:a> <urn:p> 3 .\n<urn:b> <urn:p> 4 .");
            let bytes = doc.as_bytes();
            let cut = newline_chunk_bounds(bytes, 2)[0].1;
            assert!(scan_turtle_block(&bytes[..cut], 0).is_none());
            assert_eq!(turtle_blocks(bytes, 2).unwrap().len(), 1);
            let chunks = turtle_chunks(bytes, 2).unwrap();
            assert!(chunks.len() > 1);
            if !before.starts_with("PREFIX") {
                assert!(matches!(chunks.input(0), std::borrow::Cow::Borrowed(_)));
            }
            assert_turtle_matches_serial(bytes, 2);
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_scan_preserves_rejection() {
        let gap = format!("# {}\n", "x".repeat(540_000));
        let doc = format!(
            "<urn:s> <urn:p> 1 .\n{gap}bad:s bad:p 2 .\nPREFIX bad: <urn:b:>\nbad:a bad:p 3 ."
        );
        let bytes = doc.as_bytes();
        assert!(turtle_blocks(bytes, 2).unwrap().len() > 1);
        let expected = parse_turtle_chunk(bytes, &mut Dict::new()).unwrap_err();
        assert_eq!(parse_turtle_chunked(bytes, 2).err(), Some(expected));
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_matches_serial() {
        let decoded = |d: &Dict, t: &[[Id; 3]]| -> Vec<String> {
            let mut v: Vec<String> =
                t.iter().map(|&[s, p, o]| format!("{}|{}|{}", d.term(s), d.term(p), d.term(o))).collect();
            v.sort();
            v
        };
        // Blank-node-FREE doc (exercises the parallel statement-split path), >8 KiB so it fans
        // out, with edge cases that stress the terminator scan: decimals, dots inside strings &
        // IRIs, escaped quotes, multi-line ;/, statements, triple-quoted strings with `.`+
        // newlines, and trailing comments.
        let mut ttl = String::from(
            "@prefix : <http://ex/> .\n@prefix ex: <http://example.org/foo.bar#> .\n# header . comment\n",
        );
        for i in 0..miri_n(500) {
            ttl.push_str(&format!(
                ":s{i} :dec {i}.5 ; :s \"a.b.c\" , \"x\\\"y.z\" ; :iri ex:rel{i} .\n\
                 :s{i} ex:m \"\"\"l1 . still\nl2.\"\"\" ; :p <http://x.y/a.b.{i}> . # trailing . c\n",
            ));
        }
        assert!(cfg!(miri) || ttl.len() > 8192);
        assert!(turtle_chunks(ttl.as_bytes(), 32).is_some(), "blank-node-free doc should fan out");
        let (pd, pt) = parse_turtle_parallel(ttl.as_bytes()).unwrap();
        let mut sd = Dict::new();
        let st = parse_turtle_chunk(ttl.as_bytes(), &mut sd).unwrap();
        assert_eq!(decoded(&pd, &pt), decoded(&sd, &st), "parallel split must equal serial");
        assert!(pt.len() >= 3 * miri_n(500));

        // Blank-node docs fan out too (the dict merge unifies labels by term equality — see
        // turtle_chunks). The differential coverage lives in
        // parallel_turtle_bnodes_match_serial; here just pin that the splitter no longer bails.
        let bn = format!(
            "@prefix : <http://ex/> .\n{}",
            ":a :p [ :q :r ] .\n:x :y ( :i1 :i2 ) .\n_:b :z :w .\n".repeat(miri_n(300))
        );
        assert!(turtle_chunks(bn.as_bytes(), 32).is_some(), "blank nodes must no longer bail to serial");
    }

    /// (sq-98w7z.1) Regression: the parallel Turtle terminator scan must be LINEAR in
    /// document size, not quadratic. `next_terminator` used to run a full-tail `memchr3` for
    /// `" ' \` on EVERY state-change byte; on a body with NO string literals or PN_LOCAL escapes
    /// (an all-IRI N-Triples-shaped document — exactly what a wide synthetic graph produces) that
    /// scan found nothing and re-walked the whole remaining buffer once per statement, making the
    /// splitter O(n²): a 55k-triple load hung for ~19 minutes. The fix bounds the second pass to
    /// the window before the next `. < #`.
    ///
    /// NON-VACUOUS: this is a hard wall-clock ceiling, not a ratio. On the pre-fix code a 20k-row
    /// quote-free parse takes ~600 s (measured: 10k rows = 150 s, scaling ~4× per doubling); the
    /// fixed code does it in well under a second. A 20 s ceiling would be blown by >30× on the
    /// broken code yet leaves ~100× slack for the fixed code on the slowest CI runner, so it
    /// cannot flake on a slow-but-linear machine and cannot pass on a quadratic one. Work-box
    /// timings are non-canonical — only the coarse linear/quadratic distinction is asserted.
    #[cfg(feature = "parallel")]
    #[test]
    // A wall-clock ceiling: Miri's interpreter overhead fails it by construction (sq-0s15k).
    #[cfg_attr(miri, ignore = "wall-clock ceiling (sq-0s15k)")]
    fn parallel_turtle_terminator_scan_is_linear_not_quadratic() {
        // A quote/backslash-free body forces the bounded second-pass arm (`b == None`) — the exact
        // shape that triggered the quadratic full-tail re-scan. 20k statements ⇒ ~1 MB, comfortably
        // over the fan-out threshold, and large enough that O(n²) is minutes while O(n) is < 1 s.
        let rows = 20_000usize;
        let ttl: String =
            (0..rows).map(|i| format!("<http://ex/s{}> <http://ex/p> <http://ex/o> .\n", i)).collect();
        assert!(turtle_chunks(ttl.as_bytes(), 32).is_some(), "quote-free body should fan out");
        let t = std::time::Instant::now();
        let (_d, triples) = parse_turtle_parallel(ttl.as_bytes()).unwrap();
        let elapsed = t.elapsed();
        assert_eq!(triples.len(), rows, "every quote-free statement must parse");
        assert!(
            elapsed < std::time::Duration::from_secs(20),
            "quote-free parse took {:?} — the terminator scan has regressed to quadratic",
            elapsed
        );
    }

    // (sq-wrn61) The Turtle triple-Vec / Dict pre-sizing (`estimate_turtle_triples`)
    // is a PURE capacity hint. These pin its two load-bearing invariants: (a) it never returns
    // zero (a zero capacity would defeat the hint but not corrupt output) and never SHRINKS with
    // input size — monotonic; (b) a hint that UNDER-estimates the real count does NOT truncate the
    // parse — the Vec still grows and every triple is emitted, byte-for-byte identical to a hint-
    // free oxttl parse.

    #[cfg(feature = "parallel")]
    #[test]
    fn estimate_turtle_triples_never_zero_and_monotonic() {
        // Never zero, even for an empty or 1-byte document (a zero-capacity Vec is legal but the
        // `+ 1` guarantees the hint is always usable / non-degenerate).
        assert!(estimate_turtle_triples(0) >= 1);
        assert!(estimate_turtle_triples(1) >= 1);
        // Monotonic non-decreasing in byte length: a bigger document never hints a smaller Vec.
        let mut prev = 0usize;
        for &n in &[0usize, 1, 39, 40, 41, 4_000, 60_000_000] {
            let e = estimate_turtle_triples(n);
            assert!(e >= prev, "estimate must be monotonic: {} then {}", prev, e);
            prev = e;
        }
        // The divisor is conservative (>= 1 byte/triple), so the hint never EXCEEDS the byte
        // count — it can only ever UNDER-reserve, never grossly over-allocate.
        assert!(estimate_turtle_triples(1_000_000) <= 1_000_001);
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn presized_turtle_parse_is_hint_only_matches_oxttl_direct() {
        // A document whose bytes-per-triple is FAR below the estimate's conservative divisor:
        // very short IRIs / no prefixes means many triples per byte, so `estimate_turtle_triples`
        // UNDER-estimates the true count by a wide margin. If the estimate ever bounded the parse
        // (it must not), triples past the hinted capacity would be dropped.
        let mut ttl = String::from("@prefix : <http://e/> .\n");
        for i in 0..2000 {
            // Three compact triples per subject; predicate-grouped.
            ttl.push_str(&format!(":s{i} :a :b ; :c :d ; :e {i} .\n"));
        }
        let bytes = ttl.as_bytes();
        // Sanity: the hint really does under-estimate here (exercises the grow path).
        assert!(
            estimate_turtle_triples(bytes.len()) < 6000,
            "test must exercise the under-estimate case"
        );

        // Pre-sized incumbent path.
        let mut dict = Dict::new();
        let presized = parse_turtle_chunk(bytes, &mut dict).unwrap();

        // Independent reference: oxttl directly, no capacity hint, interned the same way.
        let mut ref_dict = Dict::new();
        let mut reference: Vec<[Id; 3]> = Vec::new();
        for t in TurtleParser::new().for_slice(bytes) {
            let t = t.unwrap();
            let s = intern_subject_ref(&mut ref_dict, &t.subject);
            let p = ref_dict.intern_iri(t.predicate.as_str());
            let o = intern_object_ref(&mut ref_dict, &t.object);
            reference.push([s, p, o]);
        }

        // Byte-for-byte identical result: same count and same decoded S/P/O for every triple.
        assert_eq!(presized.len(), reference.len(), "pre-sizing must not change the triple count");
        assert_eq!(presized.len(), 6000, "all 3*2000 triples must be emitted");
        let decode = |d: &Dict, t: &[[Id; 3]]| -> Vec<String> {
            let mut v: Vec<String> =
                t.iter().map(|&[s, p, o]| format!("{}|{}|{}", d.term(s), d.term(p), d.term(o))).collect();
            v.sort();
            v
        };
        assert_eq!(
            decode(&dict, &presized),
            decode(&ref_dict, &reference),
            "pre-sized parse must be identical to the hint-free oxttl parse"
        );
    }

    /// sq-t267: RDF 1.2 triple terms must parse IDENTICALLY through the
    /// chunk-parallel Turtle path and the serial path — including a triple term that lands at a
    /// CHUNK BOUNDARY. The terminator pre-scan ([`next_terminator`]) treats the `<` of `<<( … )>>`
    /// as an IRI start and scans to the first `>`, so it skips the whole triple term as one opaque
    /// span; the load-bearing risk is a DECIMAL or a `.`-bearing IRI *inside* the term being misread
    /// as a top-level statement terminator (which would split a chunk mid-triple-term and corrupt
    /// the parse). This pins chunked == serial for: (a) plain triple-term objects, (b) a decimal
    /// INSIDE the triple term, (c) the `{| … |}` annotation form (asserts base triple + reifies +
    /// annotation), and (d) a single LARGE triple-term statement whose body straddles the split
    /// point — the chunk boundary falls right after its terminator, not inside it.
    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_quoted_triples_match_serial() {
        let differential = |ttl: &str, target: usize, want_fanout: bool| {
            let chunks = turtle_chunks(ttl.as_bytes(), target);
            if want_fanout {
                let c = chunks.expect("quoted-triple doc must fan out, not bail to serial");
                assert!(c.len() > 1, "doc must split into multiple chunks (boundaries between triple-term statements)");
            }
            let (pd, pt) = parse_turtle_chunked(ttl.as_bytes(), target).unwrap();
            let mut sd = Dict::new();
            let st = parse_turtle_chunk(ttl.as_bytes(), &mut sd).unwrap();
            assert_eq!(
                canon_bnodes(&pd, &pt),
                canon_bnodes(&sd, &st),
                "quoted-triple chunked parse must equal serial"
            );
            (pt.len(), st.len())
        };

        // (a) Plain triple-term objects, one statement each, many statements so the splitter
        //     puts chunk boundaries BETWEEN triple-term statements. The `>` inside `>>` and the
        //     `<` of `<<(` must not desync the terminator scan.
        let mut plain = String::from("@prefix : <http://ex/> .\n");
        for i in 0..miri_n(500) {
            plain.push_str(&format!(":s{i} :annotates <<( :a{i} :age {i} )>> .\n"));
        }
        assert!(cfg!(miri) || plain.len() > 8192);
        let (p, s) = differential(&plain, 32, true);
        assert_eq!(p, s);
        assert_eq!(p, miri_n(500), "every quoted-triple statement must parse");

        // (b) A DECIMAL inside the triple term (`3.5`) — the `.` is inside the `<…>`-skipped span,
        //     so it must NOT be read as a statement terminator. Plus a `.`-bearing IRI inside.
        let mut decimals = String::from("@prefix : <http://ex/> .\n@prefix ex: <http://e.x/foo.bar#> .\n");
        for i in 0..miri_n(400) {
            decimals.push_str(&format!(
                ":m{i} :stmt <<( ex:r{i} :weight {i}.5 )>> ; :note <<( :a :seeAlso <http://x.y/p.{i}> )>> .\n"
            ));
        }
        assert!(cfg!(miri) || decimals.len() > 8192);
        differential(&decimals, 32, true);

        // (c) The `{| … |}` annotation form: each statement expands to the asserted base triple,
        //     a fresh `rdf:reifies <<( … )>>`, and the annotation triple — all of which must
        //     survive chunking identically (anonymous reifier ids canonicalised by position).
        let mut annot = String::from("@prefix : <http://ex/> .\n");
        for i in 0..miri_n(400) {
            annot.push_str(&format!(":a{i} :age {i} {{| :certainty {i}.5 ; :by :src{i} |}} .\n"));
        }
        assert!(cfg!(miri) || annot.len() > 8192);
        differential(&annot, 32, true);

        // (d) A SINGLE large triple-term statement (long IRIs, internal newlines/decimals)
        //     padded with ground statements either side, so a chunk boundary falls right AFTER
        //     the big statement's terminator — exercising the boundary-adjacent case without
        //     splitting the term itself. chunked == serial is the witness it stayed intact.
        let mut boundary = String::from("@prefix : <http://ex/> .\n");
        for i in 0..miri_n(400) {
            boundary.push_str(&format!(":prefix{i} :predicate :object{i} .\n"));
        }
        boundary.push_str(
            ":big :annotates\n  <<( <http://very.long/iri.with.dots/subject>\n      :measuredAt\n      3.14159 )>> .\n",
        );
        for i in 0..miri_n(400) {
            boundary.push_str(&format!(":postfix{i} :predicate :object{i} .\n"));
        }
        assert!(cfg!(miri) || boundary.len() > 8192, "len={}", boundary.len());
        let (p, s) = differential(&boundary, 32, true);
        assert_eq!(p, s);
        assert_eq!(p, 2 * miri_n(400) + 1, "400 pre + 1 quoted + 400 post");
    }

    /// (sq-87bq) END-TO-END semantics of the RDF 1.2 Turtle reification surface
    /// (the SPARQL-1.2 annotation sugar) through `Graph::load_str`: the reifying-triple
    /// `<< s p o >>` (subject AND object position) and the annotation block `{| … |}` must
    /// load to the standard desugaring — an `rdf:reifies <<( s p o )>>` reifier statement plus
    /// any asserted base / annotation triples — with the triple TERM `<<( s p o )>>` a
    /// first-class `Term::Triple` object. Pins the supported surface (oxttl-desugared), not
    /// just chunked==serial parse equality.
    #[test]
    fn turtle_rdf12_reification_surface_loads_desugared() {
        const REIFIES: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies";
        // The triple TERM both forms desugar their reifier onto.
        let tt = Term::Triple(Box::new(oxrdf::Triple::new(
            oxrdf::NamedNode::new("http://ex/s").unwrap(),
            oxrdf::NamedNode::new("http://ex/p").unwrap(),
            Term::NamedNode(oxrdf::NamedNode::new("http://ex/o").unwrap()),
        )));
        let dump = |g: &Graph| {
            let scan = g.store.scan(&[None, None, None]);
            let mut v: Vec<(String, String, String)> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (g.dict.term(spo[0]).to_string(), g.dict.term(spo[1]).to_string(), g.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        };

        // (1) NAMED reifier `<< s p o ~ ex:r >>`: deterministic reifier id, no anon bnode.
        let g = Graph::load_str(
            "@prefix ex: <http://ex/> . << ex:s ex:p ex:o ~ ex:r >> ex:certainty 0.9 .",
            "turtle",
        )
        .unwrap();
        // The reifier `ex:r` carries `rdf:reifies <<( ex:s ex:p ex:o )>>` and the annotation.
        let r = g.dict.lookup(&Term::NamedNode(oxrdf::NamedNode::new("http://ex/r").unwrap()));
        let reifies = g.dict.lookup(&Term::NamedNode(oxrdf::NamedNode::new(REIFIES).unwrap()));
        let tt_id = g.dict.lookup(&tt);
        assert!(tt_id != 0, "the triple term `<<( ex:s ex:p ex:o )>>` must be a first-class dict term");
        let reifies_rows = g.store.scan(&[Some(r), Some(reifies), Some(tt_id)]).rows.len();
        assert_eq!(reifies_rows, 1, "named reifier must carry exactly one `rdf:reifies <<( … )>>`");
        // The annotation triple `ex:r ex:certainty 0.9` is present.
        let cert = g.dict.lookup(&Term::NamedNode(oxrdf::NamedNode::new("http://ex/certainty").unwrap()));
        assert_eq!(g.store.scan(&[Some(r), Some(cert), None]).rows.len(), 1, "annotation triple must load");

        // (2) Annotation block `{| … |}` desugars to: the ASSERTED base triple + a reifier
        //     (anon) `rdf:reifies <<( … )>>` + the annotation triple. The base triple is
        //     asserted (unlike the bare `<< … >>` reifier, which does NOT assert it).
        let g2 =
            Graph::load_str("@prefix ex: <http://ex/> . ex:s ex:p ex:o {| ex:certainty 0.9 |} .", "turtle").unwrap();
        let rows2 = dump(&g2);
        assert!(
            rows2.iter().any(|(s, p, o)| s == "<http://ex/s>" && p == "<http://ex/p>" && o == "<http://ex/o>"),
            "annotation block must ASSERT the base triple, got {rows2:?}"
        );
        assert!(
            rows2.iter().any(|(_, p, _)| p == &format!("<{REIFIES}>")),
            "annotation block must emit an `rdf:reifies` reifier, got {rows2:?}"
        );
        assert!(g2.dict.lookup(&tt) != 0, "the annotated base triple must appear as a triple TERM object");

        // (3) reifiedTriple in SUBJECT position `<< s p o >> p2 o2` (a Turtle construct the
        //     legacy custom NT parser cannot express, here handled by the Turtle loader): the
        //     reifier is the SUBJECT of the annotation, the base triple is NOT asserted.
        let g3 = Graph::load_str("@prefix ex: <http://ex/> . << ex:s ex:p ex:o >> ex:src ex:doc1 .", "turtle").unwrap();
        let rows3 = dump(&g3);
        assert!(
            !rows3.iter().any(|(s, p, o)| s == "<http://ex/s>" && p == "<http://ex/p>" && o == "<http://ex/o>"),
            "a bare `<< … >>` reifier must NOT assert the base triple, got {rows3:?}"
        );
        assert!(
            rows3.iter().any(|(_, p, o)| p == &format!("<{REIFIES}>") && o.starts_with("<<(")),
            "subject-position reifier must carry `rdf:reifies <<( … )>>`, got {rows3:?}"
        );
    }

    /// Decodes a parsed triple sequence to strings with blank nodes renumbered by FIRST
    /// OCCURRENCE in document order. This makes serial-vs-parallel comparison EXACT (plain
    /// `assert_eq!`) rather than requiring graph-isomorphism search: the chunked parse
    /// preserves document order (chunks merge in order), labeled blank nodes keep their
    /// written labels 1:1 in both parses, and anonymous blank nodes are minted at the same
    /// document positions — so the two parses are equivalent under a 1:1 blank-node
    /// relabeling IFF these canonical sequences are equal (the first-occurrence renumbering
    /// is itself the witness mapping).
    #[cfg(feature = "parallel")]
    fn canon_bnodes(d: &Dict, t: &[[Id; 3]]) -> Vec<[String; 3]> {
        let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut out = Vec::with_capacity(t.len());
        for &[s, p, o] in t {
            let mut conv = |id: Id| match d.term(id) {
                Term::BlankNode(b) => {
                    let next = seen.len();
                    format!("_:c{}", *seen.entry(b.as_str().to_owned()).or_insert(next))
                }
                other => other.to_string(),
            };
            out.push([conv(s), conv(p), conv(o)]);
        }
        out
    }

    /// Differential tests for the parallel Turtle path on BLANK-NODE documents — the inputs
    /// that previously forced a serial fallback. Each case asserts the doc actually splits
    /// into >1 chunk and that the chunked parse equals the serial parse after canonical
    /// blank-node renumbering (see [`canon_bnodes`]).
    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_bnodes_match_serial() {
        let differential = |ttl: &str, target: usize| {
            let chunks = turtle_chunks(ttl.as_bytes(), target).expect("doc must fan out");
            assert!(chunks.len() > 1, "doc must split into multiple chunks");
            let (pd, pt) = parse_turtle_chunked(ttl.as_bytes(), target).unwrap();
            let mut sd = Dict::new();
            let st = parse_turtle_chunk(ttl.as_bytes(), &mut sd).unwrap();
            assert_eq!(
                canon_bnodes(&pd, &pt),
                canon_bnodes(&sd, &st),
                "chunked parse must equal serial up to anonymous bnode ids"
            );
        };

        // 1. Same LABEL in distant statements (first and last, crossing every chunk
        //    boundary) plus labels shared between adjacent statements: the merge must
        //    unify each label to ONE node, exactly like the serial document-scoped parse.
        let mut ttl = String::from("@prefix : <http://ex/> .\n_:shared :starts :here .\n");
        for i in 0..400 {
            ttl.push_str(&format!(":s{i} :p :o{i} .\n_:b{} :links _:b{} .\n", i / 3, i / 3 + 1));
        }
        ttl.push_str("_:shared :ends :here .\n");
        differential(&ttl, 16);

        // 2. Anonymous nests + collections: fresh ids must stay distinct across chunks, and
        //    each nest's internal structure must survive chunking intact.
        let mut anon = String::from("@prefix : <http://ex/> .\n");
        for i in 0..300 {
            anon.push_str(&format!(
                ":r{i} :has [ :p{i} [ :q \"v{i}.w\" ] ; :list ( 1 2.5 \"three\" ) ] .\n"
            ));
        }
        differential(&anon, 16);

        // 3. Pathological ALL-bnode doc: every subject/object a labeled bnode, chained
        //    across consecutive statements so every chunk boundary cuts a shared label.
        let mut chain = String::from("@prefix : <http://ex/> .\n");
        for i in 0..500 {
            chain.push_str(&format!("_:n{i} :next _:n{} .\n", i + 1));
        }
        differential(&chain, 16);

        // 4. The Wikidata shape that motivated the fix: a handful of labeled bnodes sprinkled
        //    through a large ground-statement body (formerly: any one of them forfeited the
        //    whole parallel parse).
        let mut sparse = String::from("@prefix : <http://ex/> .\n");
        for i in 0..600 {
            if i % 97 == 0 {
                sparse.push_str(&format!(":s{i} :somevalue _:sv{} .\n", i / 97));
            } else {
                sparse.push_str(&format!(":s{i} :p :o{i} .\n"));
            }
        }
        differential(&sparse, 16);

        // 5. Bnode-free control through the same harness (the pre-existing fan-out case).
        let mut ground = String::from("@prefix : <http://ex/> .\n");
        for i in 0..400 {
            ground.push_str(&format!(":s{i} :p \"lit {i}\" ; :q {i}.5 .\n"));
        }
        differential(&ground, 16);
    }

    /// (sq-eq26, T4) The chunked Turtle merge now routes through the SHARDED
    /// `ShardedDict` consolidation on ≥2 threads (the same path the N-Triples loaders use),
    /// replacing the serial `merge_remap`-in-a-loop. This pins that the sharded merge yields
    /// the IDENTICAL term + triple set as the single-thread serial merge on a multi-chunk
    /// fixture that combines all the Turtle-specific state the merge must consolidate:
    /// prefixes/base resolution, labelled + anonymous blank nodes shared across chunk
    /// boundaries, AND RDF-1.2 triple terms (the construct sq-87bq enabled for the sharded
    /// path). We run the parse under an EXPLICIT 4-thread rayon pool so the sharded path is
    /// exercised regardless of the host's ambient thread count, and compare against the
    /// serial parser under canonical blank-node renumbering.
    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_sharded_merge_matches_serial() {
        // A multi-chunk document: prefixes + base, ground statements, labelled blank nodes
        // shared across distant statements, anonymous nests/collections, and RDF-1.2 quoted
        // triples (object position + the `{| … |}` annotation form) interleaved so chunk
        // boundaries fall between every flavour of statement.
        let mut ttl = String::from(
            "@prefix : <http://ex/> .\n@prefix ex: <http://example.org/v#> .\n@base <http://base/> .\n",
        );
        ttl.push_str("_:shared :starts :here .\n");
        for i in 0..miri_n(500) {
            ttl.push_str(&format!(
                ":s{i} :p :o{i} ; :rel ex:r{i} ; :iri <doc/{i}> .\n"
            ));
            ttl.push_str(&format!("_:b{} :links _:b{} .\n", i / 4, i / 4 + 1));
            ttl.push_str(&format!(
                ":r{i} :has [ :q \"v{i}.w\" ; :list ( 1 2.5 \"three\" ) ] .\n"
            ));
            ttl.push_str(&format!(":m{i} :annotates <<( ex:a{i} :age {i} )>> .\n"));
            ttl.push_str(&format!(
                ":a{i} :age {i} {{| :certainty {i}.5 ; :by :src{i} |}} .\n"
            ));
        }
        ttl.push_str("_:shared :ends :here .\n");
        assert!(cfg!(miri) || ttl.len() > 8192);

        let target = 32;
        let chunks = turtle_chunks(ttl.as_bytes(), target).expect("doc must fan out");
        assert!(
            chunks.len() > 1,
            "doc must split into multiple chunks to exercise the merge"
        );

        // Force the SHARDED path: a 4-thread pool makes `merge_partials` route through the
        // `ShardedDict` consolidation (default_shards() >= 4) inside `parse_turtle_chunked`.
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        let (pd, pt) = pool.install(|| {
            assert!(
                rayon::current_num_threads() > 1,
                "pool must expose the sharded path"
            );
            parse_turtle_chunked(ttl.as_bytes(), target).unwrap()
        });

        // Serial reference: the single-chunk parser, no sharding.
        let mut sd = Dict::new();
        let st = parse_turtle_chunk(ttl.as_bytes(), &mut sd).unwrap();

        assert_eq!(
            canon_bnodes(&pd, &pt),
            canon_bnodes(&sd, &st),
            "sharded chunked merge must equal serial up to anonymous bnode ids"
        );
        assert!(pt.len() >= 4 * miri_n(500), "expected the full triple set, got {}", pt.len());
    }

    /// Every chunk repeats the directives before it, so a document that alternates directives with
    /// statements is read serially: its chunks would take quadratic time and memory.
    #[cfg(feature = "parallel")]
    #[test]
    fn alternating_directives_are_not_repeated_for_every_statement() {
        let document = |n: usize| -> String {
            (0..n).map(|i| format!("@prefix p{i}: <u:x> .\n<u:s> p{i}: {i} .\n")).collect()
        };
        assert!(turtle_chunks(document(20).as_bytes(), 4).is_some());
        assert!(trig_chunks(document(20).as_bytes(), 4).is_some());
        let large = document(20_000);
        assert!(turtle_chunks(large.as_bytes(), 4).is_none());
        assert!(trig_chunks(large.as_bytes(), 4).is_none());
        assert_eq!(Graph::load_str(&large, "turtle").unwrap().len(), 20_000);
        assert_eq!(Graph::load_dataset(&large, "trig").unwrap().len(), 20_000);
    }

    /// Regression for review 1398: a PN_LOCAL_ESC `\#` in a prefixed-name local
    /// must not be read as a comment start by `next_terminator`. Before the fix, the escaped
    /// `#` swallowed the rest of its line (including the real `.` terminator), so the scanner
    /// could run through an interspersed `@base`/`@prefix` undetected; a later chunk would then
    /// parse under the stale preamble and resolve relative IRIs wrongly. The fix makes the
    /// scanner skip the escaped byte so an interspersed `@base` is seen at its true position —
    /// pre-T3 that meant a serial fallback; post-T3 (directive-snapshot per chunk) it means the
    /// `@base` is correctly attributed to the statements that follow it.
    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_escaped_hash_in_local() {
        // (a) Escaped `#` in a local does not eat the terminator: the splitter still scans the
        //     statements cleanly and the chunked parse equals the serial parse.
        let mut clean = String::from("@prefix ex: <http://ex/> .\n");
        for i in 0..400 {
            // `ex:foo\#bar{i}` — a valid PN_LOCAL with an escaped `#`. The `\#` must NOT start
            // a comment; the `.` after it is the real top-level terminator.
            clean.push_str(&format!("ex:s{i} ex:p ex:foo\\#bar{i} .\n"));
        }
        assert!(clean.len() > 8192);
        // The escaped-`#` doc must still split (no spurious comment-eating of terminators)…
        assert!(turtle_chunks(clean.as_bytes(), 32).is_some(), "escaped # must not break the split");
        // …and parse identically to the serial parser.
        let (pd, pt) = parse_turtle_chunked(clean.as_bytes(), 32).unwrap();
        let mut sd = Dict::new();
        let st = parse_turtle_chunk(clean.as_bytes(), &mut sd).unwrap();
        assert_eq!(canon_bnodes(&pd, &pt), canon_bnodes(&sd, &st), "escaped-# chunked parse must equal serial");
        assert_eq!(pt.len(), 400);

        // (b) (T3) An interspersed `@base` AFTER an escaped `#` (with enough
        //     statements to force multiple chunks) must be attributed to its FOLLOWING
        //     statements, which use a RELATIVE IRI that resolves against the new base. The
        //     escaped `#` must not let the scanner run through the `@base` (review 1398) — if it
        //     did, the relative IRIs would resolve against the stale `@base <http://first/>`.
        //     The check is the load-bearing one: chunked == serial. The base is also redefined a
        //     second time so the snapshot must carry BOTH `@base`s in order.
        let mut interspersed = String::from("@prefix ex: <http://ex/> .\n@base <http://first/> .\n");
        for i in 0..150 {
            interspersed.push_str(&format!("ex:s{i} ex:p <rel{i}> ; ex:e ex:foo\\#bar{i} .\n"));
        }
        interspersed.push_str("@base <http://second/> .\n");
        for i in 150..300 {
            interspersed.push_str(&format!("<sub{i}> ex:p <rel{i}> .\n"));
        }
        interspersed.push_str("@base <http://third/> .\n");
        for i in 300..450 {
            interspersed.push_str(&format!("<sub{i}> ex:p <rel{i}> .\n"));
        }
        let chunks = turtle_chunks(interspersed.as_bytes(), 32)
            .expect("T3: interspersed @base no longer forces serial");
        assert!(chunks.len() > 1, "must fan out across the interspersed @base");
        let (pd, pt) = parse_turtle_chunked(interspersed.as_bytes(), 32).unwrap();
        let mut sd = Dict::new();
        let st = parse_turtle_chunk(interspersed.as_bytes(), &mut sd).unwrap();
        assert_eq!(
            canon_bnodes(&pd, &pt),
            canon_bnodes(&sd, &st),
            "interspersed-@base chunked parse must equal serial (relative IRIs resolve against the right base)"
        );
    }

    /// (T3) Interspersed `@prefix`/`@base` directives among the body statements must
    /// no longer drop the whole document to serial — instead each chunk carries a verbatim
    /// in-order snapshot of the directives in scope at its start, so the chunked parse equals
    /// serial even for prefix REDEFINITIONS. SPARQL-style `PREFIX`/`BASE` (the no-`.` keyword
    /// form) is handled the same way (delimited at its IRIREF) — see case 4.
    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_interspersed_directives_match_serial() {
        let differential = |ttl: &str, target: usize, expect_fanout: bool| {
            let chunks = turtle_chunks(ttl.as_bytes(), target);
            if expect_fanout {
                let c = chunks.expect("T3: interspersed @-directives must fan out, not bail");
                assert!(c.len() > 1, "must split into multiple chunks");
            }
            let (pd, pt) = parse_turtle_chunked(ttl.as_bytes(), target).unwrap();
            let mut sd = Dict::new();
            let st = parse_turtle_chunk(ttl.as_bytes(), &mut sd).unwrap();
            assert_eq!(
                canon_bnodes(&pd, &pt),
                canon_bnodes(&sd, &st),
                "interspersed-directive chunked parse must equal serial"
            );
        };

        // 1. Prefix REDEFINITION mid-body: the SAME prefix `p:` is rebound several times, so each
        //    block of statements must see the binding in scope at its position. A stale snapshot
        //    would expand `p:x` to the wrong IRI — caught because chunked must equal serial.
        let mut redef = String::from("@prefix p: <http://v0/> .\n");
        for round in 0..6 {
            redef.push_str(&format!("@prefix p: <http://v{round}/> .\n"));
            for i in 0..miri_n(80) {
                redef.push_str(&format!("p:s{round}_{i} p:p p:o{i} .\n"));
            }
        }
        assert!(cfg!(miri) || redef.len() > 8192);
        differential(&redef, 32, true);

        // 2. Relative `@base` redefinition mid-body with relative-IRI subjects/objects that
        //    resolve against the running base; new prefixes appear partway through too.
        let mut mixed = String::from("@base <http://b0/> .\n@prefix a: <http://a/> .\n");
        for i in 0..miri_n(100) {
            mixed.push_str(&format!("<s{i}> a:p <o{i}> .\n"));
        }
        mixed.push_str("@base <http://b1/> .\n@prefix b: <http://bb/> .\n");
        for i in miri_n(100)..2 * miri_n(100) {
            mixed.push_str(&format!("<s{i}> a:p b:o{i} .\n"));
        }
        differential(&mixed, 16, true);

        // 3. A directive immediately adjacent to statements with no blank lines, and a directive
        //    as the very last top-level unit before EOF (no following statement) — the trailing
        //    directive simply contributes to no later chunk.
        let mut adjacent = String::from("@prefix x: <http://x/> .\n");
        for i in 0..miri_n(60) {
            adjacent.push_str(&format!("x:s{i} x:p x:o{i} .\n"));
        }
        adjacent.push_str("@prefix y: <http://y/> .\nx:last y:p x:o .\n@prefix z: <http://z/> .\n");
        differential(&adjacent, 8, false);

        // 4. SPARQL-style `PREFIX`/`BASE` (no-`.` keyword form) interspersed and REDEFINED
        //    mid-body — must now FAN OUT (no longer the serial cliff) and match serial. The
        //    snapshot replays each SPARQL directive verbatim, so the binding in scope at each
        //    chunk's start is the right one. Includes a relative SPARQL `BASE <rel>` redefinition
        //    resolved against the running base, and prefixes introduced partway through.
        let mut sparql = String::from("PREFIX s: <http://s0/>\nBASE <http://base0/>\n");
        for round in 0..8 {
            sparql.push_str(&format!("PREFIX s: <http://s{round}/>\nBASE <http://base{round}/>\n"));
            for i in 0..miri_n(120) {
                sparql.push_str(&format!("s:longkey{round}_{i} s:longpred <relative-iri-{i}> .\n"));
            }
        }
        assert!(cfg!(miri) || sparql.len() > 8192);
        differential(&sparql, 32, true);

        // 5. MIXED `@`-form and SPARQL-style directives in the SAME document, interleaved with
        //    statements — both forms must be tracked in the same ordered snapshot.
        let mut mixedforms = String::from("@prefix a: <http://a/> .\nPREFIX b: <http://b/>\n");
        for i in 0..miri_n(80) {
            mixedforms.push_str(&format!("a:s{i} b:p a:o{i} .\n"));
        }
        mixedforms.push_str("@base <http://base/> .\nPREFIX c: <http://c/>\n");
        for i in miri_n(80)..2 * miri_n(80) {
            mixedforms.push_str(&format!("<s{i}> b:p c:o{i} .\n"));
        }
        differential(&mixedforms, 16, true);

        // 6. A `#`-comment containing `<` and `.` sitting BETWEEN the SPARQL keyword and its
        //    IRIREF — the directive delimiter must skip the whole comment line (so the in-comment
        //    `<`/`.` is never mistaken for the IRIREF / a terminator) and find the real IRIREF.
        let mut commented = String::from("PREFIX p: # a comment with < and . inside\n  <http://c0/>\n");
        for round in 0..6 {
            commented.push_str(&format!(
                "PREFIX p: #redef <bogus> .\n <http://c{round}/>\nBASE # base <x> .\n <http://b{round}/>\n"
            ));
            for i in 0..miri_n(50) {
                commented.push_str(&format!("p:s{round}_{i} p:p <rel{i}> .\n"));
            }
        }
        differential(&commented, 16, true);
    }

    /// (sq-25r3) Canonical, comparable dump of a whole DATASET (default graph +
    /// every named graph) for the chunk-parallel-vs-serial N-Quads differential. Per graph the
    /// triples are decoded to VERBATIM term strings and SORTED. N-Quads has no anonymous-bnode
    /// syntax (`[...]`/`(...)`) — every blank node is a WRITTEN label that both the serial and the
    /// chunked parse preserve byte-for-byte — so a verbatim-label comparison is EXACT (no
    /// first-occurrence renumbering is needed, and using one would be wrong here: it would depend
    /// on the store's id-sorted iteration order, which differs between the two intern orders). The
    /// returned map is `graph-name → sorted triples`, default graph under the empty key, so a
    /// re-ordering of the `named` vec is also caught.
    #[cfg(feature = "parallel")]
    fn canon_dataset(g: &Graph) -> std::collections::BTreeMap<String, Vec<[String; 3]>> {
        fn canon_graph(g: &Graph) -> Vec<[String; 3]> {
            let mut out: Vec<[String; 3]> = g
                .iter_ids()
                .map(|[s, p, o]| [g.dict.term(s).to_string(), g.dict.term(p).to_string(), g.dict.term(o).to_string()])
                .collect();
            out.sort();
            out
        }
        let mut map = std::collections::BTreeMap::new();
        map.insert(String::new(), canon_graph(g));
        for (name, sub) in &g.named {
            map.insert(name.to_string(), canon_graph(sub));
        }
        map
    }

    /// (sq-25r3) DIFFERENTIAL: the chunk-parallel N-Quads loader
    /// ([`Graph::load_nquads_chunked`]) must produce a dataset IDENTICAL (default graph, the set
    /// AND order of named graphs, and every graph's triples + dict) to the serial reference
    /// ([`Graph::load_dataset_serial`]) — the risk areas being per-graph routing of the 4th field
    /// and blank-node label scoping across chunk boundaries. Each case forces a fan-out across many
    /// ranges (small `target`) so chunk boundaries fall between quads of different graphs and split
    /// runs of a shared bnode label.
    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_nquads_matches_serial() {
        let differential = |nq: &str, target: usize| {
            // Force >1 newline-aligned range so the per-graph routing is genuinely cross-chunk.
            let bounds = newline_chunk_bounds(nq.as_bytes(), target);
            assert!(bounds.len() > 1, "doc must split into multiple ranges (len {})", nq.len());
            let par = Graph::load_nquads_chunked(nq.as_bytes(), target).unwrap();
            let ser = Graph::load_dataset_serial(nq, "nquads").unwrap();
            // Same default-graph length + same named-graph names IN ORDER (the deterministic
            // first-occurrence order both paths now use).
            assert_eq!(par.len(), ser.len(), "default-graph triple count differs");
            let par_names: Vec<String> = par.named.iter().map(|(n, _)| n.to_string()).collect();
            let ser_names: Vec<String> = ser.named.iter().map(|(n, _)| n.to_string()).collect();
            assert_eq!(par_names, ser_names, "named-graph set/order differs");
            assert_eq!(canon_dataset(&par), canon_dataset(&ser), "chunked dataset must equal serial");
        };

        // 1. Multiple named graphs interleaved with the default graph, ground terms only — the
        //    core per-graph routing across chunk boundaries. The same predicate/object recur in
        //    different graphs (each graph has its OWN dict, exactly as the serial path builds).
        let mut multi = String::new();
        for i in 0..miri_n(600) {
            let g = i % 4; // 0 -> default, 1..3 -> named graphs g1..g3
            if g == 0 {
                multi.push_str(&format!("<http://ex/s{i}> <http://ex/p> <http://ex/o{i}> .\n"));
            } else {
                multi.push_str(&format!(
                    "<http://ex/s{i}> <http://ex/p> <http://ex/o{i}> <http://ex/g{g}> .\n"
                ));
            }
        }
        differential(&multi, 16);

        // 2. Blank nodes SHARED across chunk boundaries within a graph: the same label `_:b{k}`
        //    appears in the default graph at the very start and the very end, and labels are
        //    chained between adjacent quads, so the per-graph dict merge must unify each label to
        //    one node — the cross-chunk bnode-scope risk.
        let mut bn = String::from("_:shared <http://ex/starts> <http://ex/here> .\n");
        for i in 0..miri_n(500) {
            bn.push_str(&format!(
                "_:n{} <http://ex/next> _:n{} .\n<http://ex/s{i}> <http://ex/p> <http://ex/o{i}> <http://ex/g1> .\n",
                i / 3,
                i / 3 + 1
            ));
        }
        bn.push_str("_:shared <http://ex/ends> <http://ex/here> .\n");
        differential(&bn, 16);

        // 3. A BLANK-NODE-named graph plus bnode subjects/objects routed into it AND into the
        //    default graph: the graph name `_:g` is a routing key (never interned into a graph's
        //    dict), while a SAME-labelled `_:g` used as a subject in the default graph is a normal
        //    bnode there — the two must not be conflated.
        let mut bgraph = String::new();
        for i in 0..miri_n(400) {
            if i % 2 == 0 {
                bgraph.push_str(&format!("_:x{i} <http://ex/p> \"v{i}\" _:g .\n"));
            } else {
                bgraph.push_str(&format!("<http://ex/s{i}> <http://ex/q> _:x{i} .\n"));
            }
        }
        differential(&bgraph, 16);

        // 4. Literals with datatypes, language tags (incl. `--dir`), escapes, and a `.`-bearing
        //    IRI/literal — the byte parser's literal/IRI grammar must agree with oxttl's per graph.
        //    (sq-langcase / #1119) The MIXED-CASE tags (`en-US`, `en-GB--ltr`) pin the
        //    casing-normalisation parity: the byte parser must lowercase the tag to the SAME slot
        //    oxttl produces, or this differential check fails on the language column.
        let mut lits = String::new();
        for i in 0..miri_n(400) {
            let g = if i % 3 == 0 { String::new() } else { format!(" <http://g.x/{}.n>", i % 3) };
            lits.push_str(&format!(
                "<http://ex/s{i}> <http://ex/p> \"val.{i} \\\"q\\\" x\"@en-us{g} .\n\
                 <http://ex/s{i}> <http://ex/m> \"mixed.{i}\"@en-US{g} .\n\
                 <http://ex/s{i}> <http://ex/d> \"dir.{i}\"@en-GB--ltr{g} .\n\
                 <http://ex/s{i}> <http://ex/n> \"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer>{g} .\n"
            ));
        }
        differential(&lits, 16);

        // 5. RDF 1.2 triple-term objects in a named graph (forces the serial `merge_remap` branch
        //    of the per-graph merge, since the sharded merge cannot represent triple terms).
        let mut tt = String::new();
        for i in 0..miri_n(300) {
            tt.push_str(&format!(
                "<http://ex/r{i}> <http://ex/reifies> <<( <http://ex/a{i}> <http://ex/age> \"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer> )>> <http://ex/meta> .\n\
                 <http://ex/s{i}> <http://ex/p> <http://ex/o{i}> .\n"
            ));
        }
        differential(&tt, 16);

        // 6. Empty + whitespace + comment-only lines interleaved (the parser must skip them
        //    identically to oxttl, and a chunk boundary may land on a blank line).
        let mut sparse = String::new();
        for i in 0..miri_n(400) {
            sparse.push_str("# a comment . with a dot\n\n");
            let g = if i % 2 == 0 { " <http://ex/g7>" } else { "" };
            sparse.push_str(&format!("<http://ex/s{i}> <http://ex/p> <http://ex/o{i}>{g} .\n"));
        }
        differential(&sparse, 16);

        // 7. (sq-25r3) Blank-node labels with INTERIOR dots in EVERY position —
        //    subject, object, AND the graph name — which the byte parser must scan exactly as
        //    oxttl (a `.` is part of the label only when not the final char). The SAME dotted
        //    label `_:n.{k}` is shared across chunk boundaries (chained between adjacent quads
        //    and reused as a graph name), so the per-graph merge must unify the dotted labels too;
        //    a dotted graph name `_:g.{k}` must not be conflated with a same-spelled S/O bnode.
        let mut dotted = String::from("_:sh.ared <http://ex/starts> _:o.0 .\n");
        for i in 0..miri_n(500) {
            dotted.push_str(&format!(
                "_:n.{} <http://ex/next> _:n.{} _:g.{} .\n\
                 <http://ex/s{i}> <http://ex/p> _:n.{} .\n",
                i / 3,
                i / 3 + 1,
                i % 2,
                i / 3
            ));
        }
        dotted.push_str("_:sh.ared <http://ex/ends> _:o.0 _:g.0 .\n");
        differential(&dotted, 16);
    }

    /// (sq-ev37) DIFFERENTIAL: the chunk-parallel TriG loader
    /// ([`Graph::load_trig_chunked`]) must produce a dataset IDENTICAL (default graph, the set AND
    /// order of named graphs, and every graph's triples + dict) to the serial oxttl reference
    /// ([`Graph::load_dataset_serial`]) — the TriG twin of [`parallel_nquads_matches_serial`]. Each
    /// case forces a fan-out across many chunks (small `target`) so chunk boundaries fall inside
    /// blocks, between blocks of different graphs, and across runs of a shared blank-node label.
    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_trig_matches_serial() {
        let differential = |trig: &str, target: usize| {
            let chunks = trig_chunks(trig.as_bytes(), target)
                .unwrap_or_else(|| panic!("doc must be splittable (len {})", trig.len()));
            assert!(chunks.len() > 1, "doc must split into multiple chunks (len {})", trig.len());
            let par = Graph::load_trig_chunked(trig.as_bytes(), target).unwrap();
            let ser = Graph::load_dataset_serial(trig, "trig").unwrap();
            assert_eq!(par.len(), ser.len(), "default-graph triple count differs");
            let par_names: Vec<String> = par.named.iter().map(|(n, _)| n.to_string()).collect();
            let ser_names: Vec<String> = ser.named.iter().map(|(n, _)| n.to_string()).collect();
            assert_eq!(par_names, ser_names, "named-graph set/order differs");
            assert_eq!(canon_dataset(&par), canon_dataset(&ser), "chunked TriG must equal serial");
        };

        // 1. Many `GRAPH g { … }` blocks interleaved with top-level default-graph triples and an
        //    anonymous `{ … }` default block — the core per-graph routing across chunk boundaries.
        //    A leading `@prefix` is in scope for every chunk (the directive-snapshot replay).
        let mut multi = String::from("@prefix : <http://ex/> .\n");
        for i in 0..400 {
            match i % 4 {
                0 => multi.push_str(&format!(":s{i} :p :o{i} .\n")), // default (top level)
                1 => multi.push_str(&format!("GRAPH :g1 {{ :s{i} :p :o{i} . :s{i} :q :r{i} . }}\n")),
                2 => multi.push_str(&format!(":g2 {{ :s{i} :p :o{i} . }}\n")), // label { … }
                _ => multi.push_str(&format!("{{ :d{i} :p :o{i} . }}\n")),     // anon default block
            }
        }
        differential(&multi, 24);

        // 2. ONE large `GRAPH g { … }` block whose interior statements split across many chunks —
        //    the case the `label { … }` re-wrap exists for (a whole block bigger than a chunk). The
        //    same blank-node label `_:b{k}` recurs at the block's start and end and is chained
        //    between adjacent statements, so the per-graph dict merge must unify it across chunks.
        let mut big = String::from("@prefix : <http://ex/> .\n:top :p :level .\nGRAPH :big {\n_:shared :starts :here .\n");
        for i in 0..500 {
            big.push_str(&format!(":s{i} :p :o{i} .\n_:n{} :next _:n{} .\n", i / 3, i / 3 + 1));
        }
        big.push_str("_:shared :ends :here .\n}\n");
        differential(&big, 24);

        // 3. A BLANK-NODE-named graph `_:g { … }` (label replayed verbatim across chunks) plus
        //    same-spelled `_:g` used as a normal subject/object in the default graph — the routing
        //    key must NOT be conflated with the in-graph bnode (mirrors the N-Quads case 3).
        let mut bgraph = String::from("@prefix : <http://ex/> .\n_:g :is :a-default-subject .\n_:g {\n");
        for i in 0..400 {
            bgraph.push_str(&format!(":s{i} :p _:x{i} .\n"));
        }
        bgraph.push_str("}\n:after :p :default .\n");
        differential(&bgraph, 24);

        // 4. The SAME named graph re-opened in non-adjacent blocks (first-occurrence ordering must
        //    survive: g_a, then g_b, then g_a again must keep [g_a, g_b]), plus prefixed names,
        //    typed/lang literals (incl. an interior `.`), and SPARQL-style `PREFIX` directives.
        let mut reopen = String::from("PREFIX : <http://ex/>\nPREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n");
        for i in 0..300 {
            reopen.push_str(&format!(
                "GRAPH :g_a {{ :s{i} :p \"v.{i}\"@en . }}\n\
                 :top{i} :p \"{i}\"^^xsd:integer .\n\
                 GRAPH :g_b {{ :s{i} :p :o{i} . }}\n"
            ));
        }
        for i in 0..50 {
            reopen.push_str(&format!("GRAPH :g_a {{ :late{i} :p :o{i} . }}\n"));
        }
        differential(&reopen, 24);

        // 5. Mid-document `@prefix` REDEFINITION: statements before vs after the redefinition must
        //    each parse under the correct snapshot (the chunker splits a group at any directive
        //    change and replays the in-scope directives verbatim).
        let mut redef = String::from("@prefix p: <http://a/> .\n");
        for i in 0..150 {
            redef.push_str(&format!("p:s{i} p:p p:o{i} .\nGRAPH p:g {{ p:s{i} p:p p:o{i} . }}\n"));
        }
        redef.push_str("@prefix p: <http://b/> .\n");
        for i in 0..150 {
            redef.push_str(&format!("p:s{i} p:p p:o{i} .\nGRAPH p:g {{ p:s{i} p:p p:o{i} . }}\n"));
        }
        differential(&redef, 24);

        // 6. Comments + blank lines interleaved (a chunk boundary may land on one); a comment text
        //    contains a `.` and braces to confirm they are skipped, not treated as structure.
        let mut sparse = String::from("@prefix : <http://ex/> .\n");
        for i in 0..300 {
            sparse.push_str("# a comment . with a dot and { fake brace }\n\n");
            if i % 2 == 0 {
                sparse.push_str(&format!("GRAPH :g {{ :s{i} :p :o{i} . }}\n"));
            } else {
                sparse.push_str(&format!(":s{i} :p :o{i} .\n"));
            }
        }
        differential(&sparse, 24);
    }

    /// (sq-m2pc) `parse_to_triples` / `parse_to_triples_with_base` (and the
    /// `load_str` wrappers over them) must REJECT a format string they do not recognise,
    /// instead of the old catch-all that silently parsed everything-unknown as Turtle and
    /// returned `Ok`. The Turtle alias set (`turtle`/`ttl`/`text/turtle`/`application/turtle`)
    /// keeps working, as do the line-based + trig formats; only the genuinely-unknown rest
    /// errors.
    #[test]
    fn parse_to_triples_rejects_unknown_format() {
        // Valid Turtle body — would parse cleanly IF routed to the Turtle arm, so a passing
        // assertion below proves the format string (not the document) is what got rejected.
        let ttl = "<http://ex/s> <http://ex/p> <http://ex/o> .";

        // Every accepted Turtle alias still parses to the one triple.
        for fmt in ["turtle", "ttl", "text/turtle", "application/turtle"] {
            let g = Graph::load_str(ttl, fmt)
                .unwrap_or_else(|e| panic!("alias {fmt:?} must parse as Turtle, got {e}"));
            assert_eq!(g.len(), 1, "alias {fmt:?}");
            // and the with_base entry agrees.
            let gb = Graph::load_str_with_base(ttl, fmt, "http://base/")
                .unwrap_or_else(|e| panic!("alias {fmt:?} (base) must parse, got {e}"));
            assert_eq!(gb.len(), 1, "alias {fmt:?} (base)");
        }

        // The line-based / trig formats (and their `nt`/`nq` extension aliases) are
        // unaffected — they route to their own parser, not the catch-all.
        assert!(Graph::load_str(ttl, "ntriples").is_ok());
        assert!(Graph::load_str(ttl, "nt").is_ok(), "nt is an N-Triples alias");
        assert!(Graph::parse_to_triples(ttl, "application/n-triples").is_ok());

        // Unknown / typo'd / unsupported strings now ERROR instead of silently parsing as
        // Turtle. Empty string is included — it must not be a Turtle alias either.
        // sq-f47w1 (survey §B1): `"rdfxml"` moved OUT of this always-bogus list —
        // it is an accepted format when the OPT-IN `rdfxml` feature is built (asserted below /
        // in `rdfxml_load_str_round_trip`), and only bogus when the feature is OFF (asserted in
        // the `not(feature = "rdfxml")` block), exactly mirroring how `"jsonld"` is gated.
        for bogus in ["bogusfmt", "turtl", "Turtle", "n3", ""] {
            // (`Result::Ok` carries `(Dict, Vec<…>)`, which is not `Debug`, so `expect_err`
            // cannot be used — match on the error directly.)
            let e = match Graph::parse_to_triples(ttl, bogus) {
                Err(e) => e,
                Ok(_) => panic!("unknown format {bogus:?} must error, not fall back to Turtle"),
            };
            assert!(e.contains(bogus), "error should name the bad format: {e}");
            assert!(
                Graph::parse_to_triples_with_base(ttl, bogus, "http://base/").is_err(),
                "with_base path must also reject {bogus:?}"
            );
            // The public `load_str` wrappers propagate the same error.
            assert!(Graph::load_str(ttl, bogus).is_err(), "load_str must reject {bogus:?}");
        }

        // sq-f47w1: with the OPT-IN `rdfxml` feature OFF, the RDF/XML aliases are
        // NOT recognised — they must ERROR (fall through to `unknown_format_err`), NOT be
        // mis-parsed as Turtle, exactly as `"jsonld"` does in a non-`jsonld` build.
        #[cfg(not(feature = "rdfxml"))]
        for off in ["rdfxml", "rdf-xml", "application/rdf+xml"] {
            assert!(
                Graph::parse_to_triples(ttl, off).is_err(),
                "without the `rdfxml` feature {off:?} must error"
            );
            assert!(
                Graph::parse_to_triples_with_base(ttl, off, "http://base/").is_err(),
                "without the `rdfxml` feature {off:?} (base) must error"
            );
        }
    }

    /// (sq-01yr) `load_dataset_serial` (the serial dataset reference, reached by the
    /// `jsonld`/non-`parallel` paths and the TriG-parallel serial fallback) had its OWN
    /// independent `_ => TriGParser` catch-all, so ANY string that was not N-Quads/JSON-LD —
    /// including typos and unsupported formats — silently parsed as TriG and returned `Ok`.
    /// It now gates TriG on its explicit alias set (mirroring the `parse_to_triples` Turtle fix,
    /// sq-m2pc) and rejects the unknown rest. The public `load_dataset` entry — which routes
    /// non-dataset formats to `load_str` first — must agree on the rejection.
    #[test]
    fn load_dataset_rejects_unknown_format() {
        // A one-quad N-Quads body — valid for the dataset path, so a passing assertion proves
        // the FORMAT string (not the document) is what gets rejected below.
        let nq = "<http://ex/s> <http://ex/p> <http://ex/o> <http://ex/g> .";
        // A one-statement TriG body in the default graph.
        let trig = "<http://ex/s> <http://ex/p> <http://ex/o> .";

        // Accepted dataset aliases still load through the serial reference.
        for fmt in ["nquads", "n-quads", "nq", "application/n-quads"] {
            let g = Graph::load_dataset_serial(nq, fmt)
                .unwrap_or_else(|e| panic!("alias {fmt:?} must parse as N-Quads, got {e}"));
            assert_eq!(g.named.len() + g.len(), 1, "alias {fmt:?}");
        }
        for fmt in ["trig", "application/trig"] {
            let g = Graph::load_dataset_serial(trig, fmt)
                .unwrap_or_else(|e| panic!("alias {fmt:?} must parse as TriG, got {e}"));
            assert_eq!(g.len(), 1, "alias {fmt:?}");
        }

        // Unknown / typo'd / unsupported strings now ERROR instead of silently parsing as TriG.
        // `trg` is the load-bearing case: previously it hit the catch-all and parsed as TriG.
        // sq-f47w1 (survey §B1): `"rdfxml"` moved OUT of this list. RDF/XML has no
        // named-graph syntax, so it is NOT a dataset format — `load_dataset_serial` rejects it
        // regardless of the feature (asserted below, unconditionally), but the public
        // `load_dataset` routes a non-dataset format to `load_str`, which ACCEPTS RDF/XML when
        // the OPT-IN `rdfxml` feature is built, so the blanket `load_dataset(...).is_err()`
        // assertion no longer holds for it. Handled in the dedicated block after this loop.
        for bogus in ["bogusfmt", "trg", "TriG", ""] {
            let e = match Graph::load_dataset_serial(trig, bogus) {
                Err(e) => e,
                Ok(_) => panic!("unknown format {bogus:?} must error, not fall back to TriG"),
            };
            assert!(e.contains(bogus), "error should name the bad format: {e}");
            // The public `load_dataset` entry must also reject it: it routes a non-dataset
            // format to `load_str`, which rejects the unknown string under sq-m2pc.
            assert!(
                Graph::load_dataset(trig, bogus).is_err(),
                "public load_dataset must reject {bogus:?}"
            );
        }

        // sq-f47w1: the RDF/XML aliases are NOT dataset formats — `load_dataset_serial`
        // (the per-graph serial reference) rejects them whether or not the `rdfxml` feature is
        // built, because RDF/XML carries no named graphs and never reaches a quad-bearing parser.
        for off in ["rdfxml", "rdf-xml", "application/rdf+xml"] {
            assert!(
                Graph::load_dataset_serial(trig, off).is_err(),
                "RDF/XML {off:?} is not a dataset serial format — must error"
            );
        }
    }

    /// (sq-ev37) The public `Graph::load_dataset("…","trig")` entry point (which under
    /// the `parallel` feature dispatches to `load_trig_parallel`) must agree with the serial
    /// reference on a dataset large enough to genuinely fan out — the end-to-end witness that the
    /// dispatch + per-graph build are wired correctly, not just the internals.
    #[cfg(feature = "parallel")]
    #[test]
    fn load_dataset_trig_public_entry_matches_serial() {
        let mut trig = String::from("@prefix : <http://ex/> .\n_:shared :a :b .\n");
        for i in 0..3000 {
            if i % 3 == 0 {
                trig.push_str(&format!(":s{i} :p _:n{i} .\n"));
            } else {
                trig.push_str(&format!("GRAPH :g1 {{ :s{i} :p _:n{i} . }}\n"));
            }
        }
        trig.push_str("GRAPH :g1 { _:shared :c :d . }\n");
        let pub_g = Graph::load_dataset(&trig, "trig").unwrap();
        let ser = Graph::load_dataset_serial(&trig, "trig").unwrap();
        assert_eq!(pub_g.len(), ser.len());
        assert_eq!(pub_g.named.len(), ser.named.len(), "named graph count");
        assert_eq!(canon_dataset(&pub_g), canon_dataset(&ser), "public load_dataset must equal serial");
    }

    /// (sq-tonhr.2) `load_dataset_with_base` — the DATASET companion to
    /// `load_str_with_base` — must resolve a TriG document's relative IRIs (subjects, objects
    /// AND graph names) against the given base while preserving named graphs, ignore the base
    /// for the no-relative-IRI N-Quads format, reject an invalid base, and keep rejecting
    /// unknown formats (the sq-m2pc no-silent-Turtle-fallback contract).
    #[test]
    fn load_dataset_with_base_resolves_and_preserves_named_graphs() {
        let trig = "<s> <p> <o> .\nGRAPH <g> { <s2> <p2> \"lit\" . }\n";
        let g = Graph::load_dataset_with_base(trig, "trig", "http://base.example/dir/").unwrap();
        assert_eq!(g.len(), 1, "default graph triple count");
        assert!(
            g.id_of(&Term::NamedNode(
                oxrdf::NamedNode::new("http://base.example/dir/s").unwrap()
            ))
            .is_some(),
            "relative subject must resolve against the base"
        );
        let gname = Term::NamedNode(oxrdf::NamedNode::new("http://base.example/dir/g").unwrap());
        let named = g.named_graph(&gname).expect("named graph resolved against the base");
        assert_eq!(named.len(), 1, "named graph triple count");
        // N-Quads: absolute IRIs only — base has no effect, quads still bucket per graph.
        let nq = "<http://ex/s> <http://ex/p> <http://ex/o> <http://ex/g> .\n";
        let g = Graph::load_dataset_with_base(nq, "nquads", "http://base.example/").unwrap();
        assert_eq!(g.len(), 0, "N-Quads named-graph quad must not land in the default graph");
        assert!(g.named_graph(&Term::NamedNode(oxrdf::NamedNode::new("http://ex/g").unwrap())).is_some());
        // An invalid base IRI is a loud error, and a relative-IRI TriG doc with NO usable base
        // (the serial oxttl reference behaviour) stays an error through the with-base entry too.
        assert!(Graph::load_dataset_with_base(trig, "trig", "not a base iri").is_err());
        // Unknown formats keep erroring (never silently parsed as TriG/Turtle).
        assert!(Graph::load_dataset_with_base(trig, "nosuch", "http://base.example/").is_err());
        // Non-dataset formats defer to load_str_with_base (named-graph-free fold path).
        let ttl = "<s> <p> <o> .\n";
        let g = Graph::load_dataset_with_base(ttl, "turtle", "http://base.example/dir/").unwrap();
        assert_eq!(g.len(), 1);
        assert!(g.named.is_empty());
    }

    /// (sq-ev37) Malformed / not-cleanly-splittable TriG must NOT be silently accepted:
    /// either `trig_chunks` bails (`None` → serial) or some chunk fails to re-parse (→ serial), and
    /// either way the public loader returns the SAME `Err` the serial oxttl parser does. This pins
    /// the one failure the chunked-vs-serial oracle cannot catch — an over-eager split that happens
    /// to parse invalid input as valid.
    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_trig_rejects_malformed() {
        let cases = [
            // Unclosed graph block.
            "@prefix : <http://ex/> .\n:a :p :b .\nGRAPH :g { :x :y :z .\n:c :d :e .\n",
            // A `}` with no matching `{`.
            "@prefix : <http://ex/> .\n:a :p :b .\n} :c :d :e .\n:f :g :h .\n",
            // Missing `.` between two default-graph triples (oxttl rejects the fused statement).
            "@prefix : <http://ex/> .\n:a :p :b\n:c :d :e .\n:f :g :h .\n",
            // An undefined prefix used inside a block (`undef:` was never declared).
            "@prefix : <http://ex/> .\n:a :p :b .\nGRAPH :g { :x undef:y :z . }\n:c :d :e .\n",
        ];
        for src in cases {
            let serial_err = Graph::load_dataset_serial(src, "trig").is_err();
            let public_err = Graph::load_dataset(src, "trig").is_err();
            assert_eq!(public_err, serial_err, "rejection parity differs for {src:?}");
            assert!(serial_err, "case was expected to be invalid TriG: {src:?}");
        }
    }

    /// (sq-25r3) The public `Graph::load_dataset("…","nquads")` entry point (which
    /// dispatches to the parallel path under the `parallel` feature) must agree with the serial
    /// reference on a dataset with default + named graphs and a cross-chunk blank node — the
    /// end-to-end witness that the dispatch + build are wired correctly, not just the internals.
    #[cfg(feature = "parallel")]
    #[test]
    fn load_dataset_nquads_public_entry_matches_serial() {
        let mut nq = String::from("_:shared <http://ex/a> <http://ex/b> .\n");
        for i in 0..miri_n(2000) {
            let g = if i % 3 == 0 { "" } else { " <http://ex/g1>" };
            nq.push_str(&format!("<http://ex/s{i}> <http://ex/p> _:n{i}{g} .\n"));
        }
        nq.push_str("_:shared <http://ex/c> <http://ex/d> <http://ex/g1> .\n");
        let pub_g = Graph::load_dataset(&nq, "nquads").unwrap();
        let ser = Graph::load_dataset_serial(&nq, "nquads").unwrap();
        assert_eq!(pub_g.len(), ser.len());
        assert_eq!(pub_g.named.len(), ser.named.len(), "named graph count");
        assert_eq!(canon_dataset(&pub_g), canon_dataset(&ser), "public load_dataset must equal serial");
    }

    /// (sq-25r3 / sq-ev37) Loading a small TriG dataset through the public
    /// `load_dataset` must split the default and named graphs correctly. (Under the `parallel`
    /// feature this now routes through the chunk-parallel `load_trig_parallel`, which falls back to
    /// serial for a document this small; the result is the same either way — the byte-identical
    /// equivalence on larger, genuinely-fanned-out documents is pinned by
    /// `parallel_trig_matches_serial`.)
    #[test]
    fn load_dataset_trig_still_serial_and_correct() {
        let trig = "@prefix : <http://ex/> .\n\
                    :a :p :b .\n\
                    :g1 { :x :q :y . :x :q :z . }\n\
                    :g2 { :m :n :o . }\n";
        let g = Graph::load_dataset(trig, "trig").unwrap();
        assert_eq!(g.len(), 1, "default graph triple");
        let names: Vec<String> = g.named.iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(names, vec!["<http://ex/g1>".to_string(), "<http://ex/g2>".to_string()], "named graphs in document order");
        assert_eq!(g.named[0].1.len(), 2, "g1 has 2 triples");
        assert_eq!(g.named[1].1.len(), 1, "g2 has 1 triple");
    }

    /// (T2/T3 rejection parity) Malformed Turtle must still be REJECTED — the
    /// parallel split is never allowed to silently accept invalid input. Whether the splitter
    /// fans out (then a chunk fails oxttl → serial redo) or bails directly, `parse_turtle_chunked`
    /// must return `Err`, exactly as the serial oxttl parser does. An over-eager split that
    /// accidentally parsed invalid Turtle as valid is the one failure the chunked-vs-serial
    /// oracle cannot catch, so it is pinned here directly.
    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_turtle_rejects_malformed() {
        // Each is invalid Turtle for a distinct reason; size them past the 2-statement minimum so
        // the splitter actually engages where it can.
        let bad: &[&str] = &[
            // Unknown prefix used in the body (the body chunk must fail to parse).
            "@prefix ex: <http://ex/> .\nex:s ex:p ex:o .\nbad:s bad:p bad:o .\n",
            // Missing terminator on a statement.
            "@prefix ex: <http://ex/> .\nex:s ex:p ex:o\nex:s2 ex:p ex:o2 .\n",
            // An interspersed @prefix that is itself malformed (no IRI).
            "@prefix ex: <http://ex/> .\nex:s ex:p ex:o .\n@prefix bad .\nex:s2 ex:p ex:o2 .\n",
            // A statement that uses a prefix declared only LATER (Turtle requires prior decl) —
            // the snapshot must NOT retro-actively make it valid.
            "@prefix a: <http://a/> .\na:s a:p later:o .\n@prefix later: <http://l/> .\na:s2 a:p a:o .\n",
            // Bare unescaped control / illegal token sequence.
            "@prefix ex: <http://ex/> .\nex:s ex:p \"unterminated .\nex:s2 ex:p ex:o2 .\n",
            // (T3 SPARQL-form rejection parity) SPARQL-style `BASE` with an illegal
            // trailing `.` (W3C turtle-syntax-bad-base-03). The SPARQL-directive splitter ends the
            // span at the `>` and leaves the `.` in the stream; the chunk that then begins with `.`
            // must fail oxttl → serial redo → reject. A splitter that swallowed the `.` would
            // silently ACCEPT this invalid document — the over-eager-split corruption class.
            "BASE <http://b/> .\n<s> <http://b/p> <http://b/o> .\n<s2> <http://b/p> <http://b/o2> .\n",
            // SPARQL-style `PREFIX` with an illegal trailing `.`.
            "PREFIX p: <http://b/> .\np:s p:p p:o .\np:s2 p:p p:o2 .\n",
            // SPARQL-style `PREFIX` whose prefixed name is used in the body but the directive's
            // IRIREF is missing (truncated) — must reject, not be silently snapshotted.
            "PREFIX p: badnoiriref\np:s p:p p:o .\np:s2 p:p p:o2 .\n",
        ];
        for (k, src) in bad.iter().enumerate() {
            // Reference: the serial oxttl parser rejects it.
            let mut sd = Dict::new();
            assert!(
                parse_turtle_chunk(src.as_bytes(), &mut sd).is_err(),
                "case {k} should be invalid Turtle (serial oxttl)"
            );
            // The parallel path must reject it too (fan-out + chunk-fail-serial-redo, or a direct
            // bail then serial), at several fan-out targets.
            for target in [1usize, 2, 8, 32] {
                assert!(
                    parse_turtle_chunked(src.as_bytes(), target).is_err(),
                    "case {k} target {target}: parallel path must reject malformed Turtle"
                );
            }
        }
    }

    /// (B4 — sparq-turtle-path REJECTION ORACLE) The public `Graph::parse_to_triples`
    /// `"turtle"` path MUST reject malformed Turtle, and reject EXACTLY what the oxttl serial
    /// parser rejects (oxttl is the differential reference). This is the load-bearing gate for the
    /// T1 borrowed-slice interner spike: T1 changes how `parse_turtle_chunk` interns oxttl's
    /// already-parsed terms, so it cannot itself accept invalid syntax — but the chunked-vs-serial
    /// byte-identity oracle (`parallel_turtle_bnodes_match_serial`) only proves chunked ≡ serial,
    /// NOT that either rejects what the spec/oxttl rejects. An over-eager accept would be a silent
    /// corruption invisible to that oracle. So we pin REJECTION here directly, on the PUBLIC entry
    /// point (`parse_to_triples`, which dispatches to `parse_turtle_parallel` under `parallel`),
    /// for a dozen-plus malformed inputs spanning the categories the brief calls out: bad IRIs,
    /// bad escapes, unterminated strings, bad prefixes, plus structural errors.
    ///
    /// The assertion is DIFFERENTIAL, not just "sparq errors": for each input we first confirm the
    /// oxttl serial reference rejects it (so the corpus stays honest as oxttl evolves), then assert
    /// the public sparq turtle path rejects it too. Positive controls confirm the harness is not
    /// vacuously rejecting everything.
    #[test]
    fn turtle_path_rejection_oracle() {
        // Differential reference: serial oxttl (the same parser the chunk worker drives).
        let oxttl_serial_rejects = |src: &str| -> bool {
            oxttl::TurtleParser::new()
                .for_slice(src.as_bytes())
                .any(|r| r.is_err())
        };

        // Malformed Turtle, one invalid reason each. A leading valid statement is included where
        // it helps the parallel splitter actually engage (so the chunk path, not only the 1T
        // direct parse, is exercised by the same corpus when run under --features parallel).
        let bad: &[(&str, &str)] = &[
            // ---- bad prefixes / prefixed names ----
            ("undeclared prefix in body",
             "@prefix ex: <http://ex/> .\nex:s ex:p ex:o .\nbad:s bad:p bad:o .\n"),
            ("@prefix without an IRI",
             "@prefix ex: <http://ex/> .\nex:s ex:p ex:o .\n@prefix bad .\nex:s2 ex:p ex:o2 .\n"),
            ("prefix used before its declaration",
             "@prefix a: <http://a/> .\na:s a:p later:o .\n@prefix later: <http://l/> .\na:s2 a:p a:o .\n"),
            ("@prefix missing the colon",
             "@prefix ex <http://ex/> .\nex:s ex:p ex:o .\n"),
            // ---- bad IRIs ----
            ("unterminated IRI ref (no closing >)",
             "@prefix ex: <http://ex/> .\nex:s ex:p <http://no-close .\nex:s2 ex:p ex:o2 .\n"),
            ("space inside an IRI ref",
             "<http://ex/ s> <http://ex/p> <http://ex/o> .\n"),
            // ---- bad string escapes ----
            ("invalid string escape \\q",
             "@prefix ex: <http://ex/> .\nex:s ex:p \"bad \\q escape\" .\nex:s2 ex:p ex:o2 .\n"),
            ("truncated \\u escape (too few hex digits)",
             "@prefix ex: <http://ex/> .\nex:s ex:p \"bad \\u12\" .\nex:s2 ex:p ex:o2 .\n"),
            // ---- unterminated strings ----
            ("unterminated single-quoted string",
             "@prefix ex: <http://ex/> .\nex:s ex:p \"unterminated .\nex:s2 ex:p ex:o2 .\n"),
            ("unterminated triple-quoted string",
             "@prefix ex: <http://ex/> .\nex:s ex:p \"\"\"open\nstill open .\n"),
            // ---- structural ----
            ("missing statement terminator",
             "@prefix ex: <http://ex/> .\nex:s ex:p ex:o\nex:s2 ex:p ex:o2 .\n"),
            ("predicate with no object",
             "@prefix ex: <http://ex/> .\nex:s ex:p .\nex:s2 ex:p ex:o2 .\n"),
            ("literal in subject position",
             "@prefix ex: <http://ex/> .\n\"lit\" ex:p ex:o .\n"),
            ("bad numeric literal (double dot)",
             "@prefix ex: <http://ex/> .\nex:s ex:p 1.2.3 .\nex:s2 ex:p ex:o2 .\n"),
            ("unmatched [ property-list",
             "@prefix ex: <http://ex/> .\nex:s ex:p [ ex:q ex:r .\nex:s2 ex:p ex:o2 .\n"),
            ("unmatched ( collection",
             "@prefix ex: <http://ex/> .\nex:s ex:p ( ex:a ex:b .\nex:s2 ex:p ex:o2 .\n"),
        ];

        for (why, src) in bad {
            assert!(
                oxttl_serial_rejects(src),
                "corpus invariant: oxttl reference must reject `{why}` (update the corpus if oxttl changed)"
            );
            assert!(
                Graph::parse_to_triples(src, "turtle").is_err(),
                "sparq turtle path must REJECT malformed Turtle: {why}"
            );
        }

        // Positive controls: well-formed Turtle MUST parse (so the oracle is not vacuous), covering
        // the constructs the T1 interner has to keep handling — prefixed names, full IRIs, blank
        // nodes, collections, language tags, datatyped + plain literals, RDF 1.2 triple terms.
        let good: &[&str] = &[
            "@prefix ex: <http://ex/> .\nex:s ex:p ex:o .\n",
            "<http://ex/s> <http://ex/p> \"plain\" .\n",
            "@prefix ex: <http://ex/> .\nex:s ex:p [ ex:q ( 1 2 3 ) ] ; ex:r _:b .\n",
            "@prefix ex: <http://ex/> .\nex:s ex:p \"hi\"@en , \"42\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "@prefix ex: <http://ex/> .\n<< ex:s ex:p ex:o >> ex:said ex:alice .\n",
        ];
        for src in good {
            assert!(
                !oxttl_serial_rejects(src),
                "corpus invariant: oxttl reference must ACCEPT this well-formed Turtle"
            );
            assert!(
                Graph::parse_to_triples(src, "turtle").is_ok(),
                "sparq turtle path must ACCEPT well-formed Turtle: {src:?}"
            );
        }
    }

    /// (T2) Differential test for the `memchr`-based `next_terminator` against the
    /// pre-T2 scalar reference. The SIMD-skip must return the SAME offset (or the same `None`)
    /// for every interesting Turtle shape — comments, all four string-quote forms with escapes,
    /// IRIs, decimals (`.`-not-a-terminator), PN_LOCAL_ESC `\#`/`\.`, and EOF-truncation — so it
    /// is a behaviour-preserving speedup, not a re-derivation of the splitter's grammar.
    #[cfg(feature = "parallel")]
    #[test]
    fn next_terminator_memchr_matches_scalar() {
        // The exact pre-T2 scalar scanner, kept here as the oracle.
        fn scalar(bytes: &[u8], start: usize) -> Option<usize> {
            let n = bytes.len();
            let mut i = start;
            while i < n {
                match bytes[i] {
                    b'#' => {
                        while i < n && bytes[i] != b'\n' {
                            i += 1;
                        }
                    }
                    b'<' => {
                        i += 1;
                        while i < n && bytes[i] != b'>' {
                            i += 1;
                        }
                        if i >= n {
                            return None;
                        }
                        i += 1;
                    }
                    q @ (b'"' | b'\'') => {
                        let triple = i + 2 < n && bytes[i + 1] == q && bytes[i + 2] == q;
                        if triple {
                            i += 3;
                            loop {
                                if i >= n {
                                    return None;
                                }
                                if bytes[i] == b'\\' {
                                    i += 2;
                                } else if bytes[i] == q
                                    && i + 2 < n
                                    && bytes[i + 1] == q
                                    && bytes[i + 2] == q
                                {
                                    i += 3;
                                    break;
                                } else {
                                    i += 1;
                                }
                            }
                        } else {
                            i += 1;
                            while i < n && bytes[i] != q {
                                i += if bytes[i] == b'\\' { 2 } else { 1 };
                            }
                            if i >= n {
                                return None;
                            }
                            i += 1;
                        }
                    }
                    b'.' => match bytes.get(i + 1) {
                        None | Some(b' ' | b'\t' | b'\n' | b'\r' | b'#') => return Some(i + 1),
                        _ => i += 1,
                    },
                    b'\\' => {
                        if i + 1 >= n {
                            return None;
                        }
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            None
        }

        let cases: &[&str] = &[
            ":s :p :o .\n",
            ":s :p :o .",                                  // EOF terminator
            ":s :p 3.14 ; :q 2.5 .\n",                     // decimals are not terminators
            ":s :p \"a.b.c\" .\n",                          // dot inside a string
            ":s :p \"x\\\"y.z\" .\n",                       // escaped quote, then dot in string
            ":s :p 'single.quoted' .\n",                    // single-quote string
            ":s :p \"\"\"l1 . still\nl2.\"\"\" .\n",        // triple-quoted, dots + newline inside
            ":s :p '''a.b''' .\n",                          // triple single-quote
            ":s :p <http://x.y/a.b.c> .\n",                 // dots inside an IRI
            "ex:s ex:p ex:foo\\#bar .\n",                   // PN_LOCAL_ESC \# (review 1398)
            "ex:s ex:p ex:a\\.b .\n",                       // PN_LOCAL_ESC \. — \. is NOT a term
            ":s :p :o .# trailing comment\n:s2 :p :o2 .\n", // comment right after terminator
            "# leading comment with . inside\n:s :p :o .\n",
            ":s :p :o",                                     // no terminator, no EOF dot → None
            ":s :p \"unterminated",                         // unterminated string → None
            ":s :p <unterminated",                          // unterminated IRI → None
            ":s :p \"\"\"unterminated\n.",                  // unterminated triple-quote → None
            "ex:s ex:p ex:x\\",                             // trailing backslash → None
            "",
            ".",                                            // bare dot at EOF is a terminator
            ".5 .\n",                                       // leading decimal then real terminator
            // (sq-98w7z.1) Quote/backslash-FREE bodies: the bounded second `memchr3`
            // pass (introduced with the O(n²) fix) takes the `b == None` arm here, so the split
            // offset must still match the scalar oracle exactly. An all-IRI N-Triples-shaped run
            // is precisely the shape that used to trigger the quadratic full-tail re-scan.
            "<http://ex/s> <http://ex/p> <http://ex/o> .\n<http://ex/s2> <http://ex/p> <http://ex/o2> .\n",
            ":a :b :c . :d :e :f . :g :h :i .\n",           // several quote-free statements in a row
        ];
        for (k, c) in cases.iter().enumerate() {
            let b = c.as_bytes();
            // From every start offset, not just 0 — turtle_chunks resumes mid-buffer.
            for start in 0..=b.len() {
                assert_eq!(
                    next_terminator(b, start),
                    scalar(b, start),
                    "case {k} {c:?} at start {start}"
                );
            }
        }
    }

    /// (sq-3ui0, gh-45) A dataset with MULTIPLE named graphs must survive a
    /// save→open round-trip LOSSLESSLY: every named graph's IRI + triples reopen exactly,
    /// including a graph the default graph does not name. Sorted-dump equality of the whole
    /// dataset (default + every named graph) on both sides is the data-loss guard — before
    /// this fix `open` dropped `named` entirely (total data loss for PSS's per-resource
    /// named graphs).
    #[cfg(feature = "mmap")]
    #[test]
    fn save_open_named_graphs_roundtrip_lossless() {
        type Triple = (String, String, String);
        type Dataset = Vec<(String, Vec<Triple>)>;
        // Dump a single graph's triples as a sorted N-Triples-ish vector.
        fn dump_one(gg: &Graph) -> Vec<Triple> {
            let scan = gg.store.scan(&[None, None, None]);
            let mut v: Vec<Triple> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (gg.dict.term(spo[0]).to_string(), gg.dict.term(spo[1]).to_string(), gg.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        }
        // Dump the WHOLE dataset: default graph under key "", each named graph under its name.
        fn dump_dataset(gg: &Graph) -> Dataset {
            let mut out: Dataset = vec![(String::new(), dump_one(gg))];
            for (name, sub) in &gg.named {
                out.push((name.to_string(), dump_one(sub)));
            }
            out.sort();
            out
        }

        // A dataset shaped like PSS: a default graph plus several named graphs whose IRI ==
        // the "resource" IRI (one of them with a literal + lang-tag, one a single triple).
        let nq = concat!(
            "<http://ex/default-s> <http://ex/p> <http://ex/default-o> .\n",
            "<http://res/a> <http://ex/p> \"value a\" <http://res/a> .\n",
            "<http://res/a> <http://ex/label> \"caf\\u00e9\"@fr <http://res/a> .\n",
            "<http://res/b> <http://ex/p> <http://ex/o-b> <http://res/b> .\n",
            "<http://res/b/.acl> <http://acl#mode> <http://acl#Read> <http://res/b/.acl> .\n",
        );
        let g = Graph::load_dataset(nq, "nquads").unwrap();
        assert_eq!(g.named.len(), 3, "fixture should have 3 named graphs");
        let before = dump_dataset(&g);

        let dir = std::env::temp_dir().join(format!("sparq_named_rt_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        g.save(&dir).unwrap();
        // The manifest + one sub-directory per named graph must exist.
        assert!(dir.join("named.bin").exists(), "named-graph manifest not persisted");
        for i in 0..3 {
            assert!(dir.join("named").join(i.to_string()).join("perm0.bin").exists(), "named sub-graph {i} not persisted");
        }

        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g2.named.len(), 3, "named graphs dropped on reopen");
        let after = dump_dataset(&g2);
        assert_eq!(before, after, "named-graph dataset not losslessly round-tripped");

        // Every reopened named graph must carry its OWN per-graph WAL (durable updates).
        for (_, sub) in &g2.named {
            assert!(
                sub.wal.is_durable(),
                "reopened named graph lacks its own WAL"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-3ui0) The block-COMPRESSED save path must round-trip named graphs too.
    #[cfg(feature = "mmap")]
    #[test]
    fn save_compressed_named_graphs_roundtrip_lossless() {
        let nq = concat!(
            "<http://ex/d> <http://ex/p> <http://ex/o> .\n",
            "<http://res/x> <http://ex/p> <http://ex/ox> <http://res/x> .\n",
            "<http://res/y> <http://ex/p> <http://ex/oy> <http://res/y> .\n",
        );
        let g = Graph::load_dataset(nq, "nquads").unwrap();
        let dir = std::env::temp_dir().join(format!("sparq_named_zrt_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        g.save_compressed(&dir).unwrap();
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g2.named.len(), 2);
        let named_of = |gg: &Graph, name: &str| {
            gg.named.iter().find(|(n, _)| n.to_string() == format!("<{name}>")).map(|(_, s)| s.len())
        };
        assert_eq!(named_of(&g2, "http://res/x"), Some(1));
        assert_eq!(named_of(&g2, "http://res/y"), Some(1));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-3ui0) A DEFAULT-GRAPH-ONLY save writes NO `named/` subtree and NO
    /// `named.bin`, so its on-disk layout is unchanged from before this feature
    /// (byte-identity preserved for the common single-graph case).
    #[cfg(feature = "mmap")]
    #[test]
    fn default_only_save_has_no_named_artifacts() {
        let g = Graph::load_str("<http://ex/s> <http://ex/p> <http://ex/o> .\n", "ntriples").unwrap();
        assert!(g.named.is_empty());
        let dir = std::env::temp_dir().join(format!("sparq_default_only_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        g.save(&dir).unwrap();
        assert!(!dir.join("named.bin").exists(), "default-only save must not write a named manifest");
        assert!(!dir.join("named").exists(), "default-only save must not write a named subtree");
        let g2 = Graph::open(&dir).unwrap();
        assert!(g2.named.is_empty());
        assert_eq!(g2.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-3ui0) A named-graph manifest with an UNKNOWN format version (or bad
    /// magic) is a hard error on open — never silently misread as the current format.
    #[cfg(feature = "mmap")]
    #[test]
    fn named_manifest_unknown_version_is_rejected() {
        let nq = "<http://res/x> <http://ex/p> <http://ex/o> <http://res/x> .\n";
        let g = Graph::load_dataset(nq, "nquads").unwrap();
        let dir = std::env::temp_dir().join(format!("sparq_named_badver_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        g.save(&dir).unwrap();
        // Corrupt the manifest's version field (bytes 4..8) to a future version.
        let mut bytes = std::fs::read(dir.join("named.bin")).unwrap();
        bytes[4..8].copy_from_slice(&999u32.to_le_bytes());
        std::fs::write(dir.join("named.bin"), &bytes).unwrap();
        match Graph::open(&dir) {
            Ok(_) => panic!("unknown manifest version must NOT open silently"),
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::InvalidData, "unknown version must be a hard InvalidData error"),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (Copilot review #69, finding 3) A hostile/corrupt manifest that declares a
    /// HUGE entry `count` behind a tiny file must fail as a clean `InvalidData` (truncated)
    /// error — NEVER an unbounded `Vec::with_capacity` allocation (OOM/abort). The reservation
    /// is clamped to the file's remaining length, and the decode loop then errors on the
    /// missing entry bytes.
    #[cfg(feature = "mmap")]
    #[test]
    fn named_manifest_hostile_count_is_bounded_not_oom() {
        let nq = "<http://res/x> <http://ex/p> <http://ex/o> <http://res/x> .\n";
        let g = Graph::load_dataset(nq, "nquads").unwrap();
        let dir = std::env::temp_dir().join(format!("sparq_named_hostile_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        g.save(&dir).unwrap();
        // Set the count field (bytes 8..12) to ~4 billion — a real `with_capacity(count)` would
        // try to reserve tens of GB (an uncatchable abort) before any bounds check ran.
        let mut bytes = std::fs::read(dir.join("named.bin")).unwrap();
        bytes[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(dir.join("named.bin"), &bytes).unwrap();
        // Must return cleanly (the clamp + the bounded decode loop), not OOM/panic.
        match Graph::open(&dir) {
            Ok(_) => panic!("a manifest whose count exceeds the file must NOT open"),
            Err(e) => assert_eq!(
                e.kind(),
                std::io::ErrorKind::InvalidData,
                "a hostile count must be a clean InvalidData error (truncated manifest), not an OOM"
            ),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (Copilot review #69, findings 1+2) The manifest write is ATOMIC: it goes
    /// through a temp file + rename, so the canonical `named.bin` is always a COMPLETE image,
    /// never a torn one. This asserts the temp file is cleaned up (renamed away, not left
    /// behind) and that a simulated CRASH that leaves a stale `named.bin.tmp` behind does NOT
    /// affect a subsequent open (the canonical manifest is the only commit point).
    #[cfg(feature = "mmap")]
    #[test]
    fn named_manifest_write_is_atomic_temp_then_rename() {
        let nq = concat!(
            "<http://ex/d> <http://ex/p> <http://ex/o> .\n",
            "<http://res/x> <http://ex/p> <http://ex/ox> <http://res/x> .\n",
            "<http://res/y> <http://ex/p> <http://ex/oy> <http://res/y> .\n",
        );
        let g = Graph::load_dataset(nq, "nquads").unwrap();
        let dir = std::env::temp_dir().join(format!("sparq_named_atomic_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        g.save(&dir).unwrap();
        // The atomic write must leave the canonical manifest and NO leftover temp file.
        assert!(dir.join("named.bin").exists(), "canonical manifest missing after atomic write");
        assert!(!dir.join("named.bin.tmp").exists(), "temp manifest must be renamed away, not left behind");
        // Simulate a crash mid-write of a *previous* attempt: a stale, GARBAGE temp file is on
        // disk. It must be IGNORED on open (only `named.bin` is the commit point) — `open_named`
        // reads `named.bin`, never `named.bin.tmp`, so the torn temp can never be misread.
        std::fs::write(dir.join("named.bin.tmp"), b"torn-garbage-not-a-manifest").unwrap();
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g2.named.len(), 2, "stale temp file must not affect the open");
        // A fresh atomic write (into a clean dir) must leave NO leftover temp file: the rename
        // consumed it. (We save the in-memory copy to a SEPARATE dir — re-saving an mmap'd
        // graph back over its own source files is unsupported on every save path here.)
        let dir2 = std::env::temp_dir().join(format!("sparq_named_atomic2_{}", std::process::id()));
        std::fs::remove_dir_all(&dir2).ok();
        g.save(&dir2).unwrap();
        assert!(!dir2.join("named.bin.tmp").exists(), "atomic write must rename the temp file away");
        let g3 = Graph::open(&dir2).unwrap();
        assert_eq!(g3.named.len(), 2, "named graphs lost after atomic write");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&dir2).ok();
    }

    /// (sq-3ui0, gh-45) PER-GRAPH WAL durability: a NEW named graph created via
    /// `apply_delta_nquads` against a DIRECTORY-BACKED graph is WAL-logged + manifested at
    /// once, so a crash-style reopen (no `save`/`compact` in between) still recovers both
    /// the new graph AND a subsequent named-graph update — the named-graph analogue of the
    /// default-graph WAL recovery.
    #[cfg(feature = "mmap")]
    #[test]
    fn named_graph_updates_are_wal_durable() {
        let dir = std::env::temp_dir().join(format!("sparq_named_wal_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        // Persist an empty (default-only) directory-backed graph, then open it for updates.
        Graph::load_str("", "ntriples").unwrap().save(&dir).unwrap();
        {
            let mut g = Graph::open(&dir).unwrap();
            // Create a brand-new named graph (auto-created) and add a triple to it.
            g.apply_delta_nquads("<http://res/a> <http://ex/p> <http://ex/o1> <http://res/a> .\n", "").unwrap();
            // A second batch into the SAME named graph (exercises the per-graph WAL append).
            g.apply_delta_nquads("<http://res/a> <http://ex/p> <http://ex/o2> <http://res/a> .\n", "").unwrap();
            // A second named graph too.
            g.apply_delta_nquads("<http://res/b> <http://ex/p> <http://ex/o3> <http://res/b> .\n", "").unwrap();
            // Deliberately DROP `g` WITHOUT save()/compact() — only the WALs are on disk.
        }
        // Reopen: the named graphs + every WAL-logged triple must recover.
        let g2 = Graph::open(&dir).unwrap();
        let named_of = |gg: &Graph, name: &str| {
            gg.named.iter().find(|(n, _)| n.to_string() == format!("<{name}>")).map(|(_, s)| s.len())
        };
        assert_eq!(named_of(&g2, "http://res/a"), Some(2), "named graph a lost a WAL-logged triple");
        assert_eq!(named_of(&g2, "http://res/b"), Some(1), "named graph b not recovered from WAL");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// #3825 — a `numerics.bin` written before the [`NUMERICS_MAGIC`] header existed (raw f64,
    /// no header) cached an `xsd:float` lexical at its NEAREST f64. `open` must recompute such a
    /// cache, not map it, so the float keeps its `f32` value across the upgrade; a cache saved
    /// with the current header is still mapped.
    #[cfg(feature = "mmap")]
    #[test]
    fn open_recomputes_an_unversioned_numerics_cache() {
        let ttl = "<http://ex/a> <http://ex/f> \"0.1\"^^<http://www.w3.org/2001/XMLSchema#float> .\n\
                   <http://ex/a> <http://ex/d> \"2.5\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n";
        let lit = |v: &str, dt: &str| {
            Term::Literal(Literal::new_typed_literal(v, NamedNode::new_unchecked(format!("http://www.w3.org/2001/XMLSchema#{dt}"))))
        };
        let g = Graph::load_str(ttl, "turtle").unwrap();
        let (fid, did) = (g.id_of(&lit("0.1", "float")).unwrap(), g.id_of(&lit("2.5", "decimal")).unwrap());
        let dir = std::env::temp_dir().join(format!("sparq_unversioned_numerics_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        g.save(&dir).unwrap();
        assert!(matches!(backing::with_threshold(0, || Graph::open(&dir)).unwrap().numerics, NumData::Mapped(..)), "a current cache is mapped when forced");

        // Rewrite the numerics cache exactly as the pre-header layout stored it: `n` native f64, the
        // float valued at the nearest f64 of its lexical (`0.1`, not `0.1f32`).
        let old: Vec<u8> = (1..=g.dict.len() as Id)
            .map(|id| if id == fid { 0.1f64 } else { g.numeric_value(id).unwrap_or(f64::NAN) })
            .flat_map(f64::to_ne_bytes)
            .collect();
        std::fs::write(dir.join(NUMERIC_CACHE_FILE), old).unwrap();

        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g2.numeric_value(fid), Some(f64::from(0.1f32)), "stale float value mapped from an old cache");
        assert_eq!(g2.numeric_value(did), Some(2.5));
        // Saving the reopened graph writes the current, mappable format.
        let dir2 = dir.with_extension("resaved");
        std::fs::remove_dir_all(&dir2).ok();
        g2.save(&dir2).unwrap();
        let g3 = backing::with_threshold(0, || Graph::open(&dir2)).unwrap();
        assert!(matches!(g3.numerics, NumData::Mapped(..)));
        assert_eq!(g3.numeric_value(fid), Some(f64::from(0.1f32)));
        drop((g2, g3));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&dir2).ok();
    }

    /// (gh-1122) `insert_triple` / `remove_triple` against a DIRECTORY-BACKED graph
    /// flow through the SAME durable `apply_delta` path as a batch: each is WAL-logged + fsync'd,
    /// so a crash-style reopen (no save/compact in between) recovers the insert and honours the
    /// remove. This is the load-bearing durability invariant of the single-triple convenience API.
    #[cfg(feature = "mmap")]
    #[test]
    fn single_triple_mutations_are_wal_durable() {
        let dir = std::env::temp_dir().join(format!("sparq_single_triple_wal_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_str("", "ntriples").unwrap().save(&dir).unwrap();
        let s = NamedNode::new_unchecked("http://ex/s");
        let p = NamedNode::new_unchecked("http://ex/p");
        let keep = Term::NamedNode(NamedNode::new_unchecked("http://ex/keep"));
        let gone = Term::NamedNode(NamedNode::new_unchecked("http://ex/gone"));
        {
            let mut g = Graph::open(&dir).unwrap();
            g.insert_triple(s.clone(), p.clone(), keep.clone()).unwrap();
            g.insert_triple(s.clone(), p.clone(), gone.clone()).unwrap();
            // Retract one of them through the single-triple remove path.
            g.remove_triple(s.clone(), p.clone(), gone.clone()).unwrap();
            // Drop WITHOUT save()/compact(): only the WAL records are on disk.
        }
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g2.len(), 1, "exactly the un-retracted insert must recover from the WAL");
        assert!(g2.id_of(&keep).is_some(), "the kept triple's object must be present");
        assert!(
            g2.pattern(Some(&Term::NamedNode(s)), Some(&p), Some(&gone)).is_none()
                || g2.store.scan(&[None, None, None]).rows.len() == 1,
            "the removed triple must not survive the reopen"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn save_open_mmap_roundtrip() {
        // Build a graph, persist it, re-open with the indexes memory-mapped, and check
        // the store + dictionary are structurally identical (every triple round-trips).
        let mut nt = String::new();
        for i in 0..3000u32 {
            nt.push_str(&format!(
                "<http://ex/n{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
                i % 211,
                i % 13,
                i % 500
            ));
        }
        nt.push_str("<http://ex/n0> <http://ex/name> \"caf\\u00e9\"@fr .\n");
        // Temporal literals so the temporals-v4.bin round-trip below has real cells:
        // zoned + floating dateTimes (sub-second), a date, and an ill-formed dateTime
        // (must stay uncached on both sides).
        nt.push_str("<http://ex/n1> <http://ex/at> \"2024-03-15T13:00:00.25Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n");
        nt.push_str("<http://ex/n2> <http://ex/at> \"2024-03-15T13:00:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n");
        nt.push_str("<http://ex/n3> <http://ex/on> \"2024-03-15\"^^<http://www.w3.org/2001/XMLSchema#date> .\n");
        nt.push_str("<http://ex/n4> <http://ex/at> \"not-a-date\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n");
        let g = Graph::load_str(&nt, "ntriples").unwrap();
        let dir = std::env::temp_dir().join(format!("sparq_mmap_test_{}", std::process::id()));
        g.save(&dir).unwrap();
        let g2 = backing::with_threshold(0, || Graph::open(&dir)).unwrap();
        assert_eq!(g.len(), g2.len());
        assert_eq!(g.dict.len(), g2.dict.len());
        let dump = |gg: &Graph| {
            let scan = gg.store.scan(&[None, None, None]);
            let mut v: Vec<(String, String, String)> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (gg.dict.term(spo[0]).to_string(), gg.dict.term(spo[1]).to_string(), gg.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(dump(&g), dump(&g2), "mmap-reopened store differs");

        // The numeric-value cache must round-trip through its memory-mapped form: every
        // numeric literal resolves to the same f64 (and non-numerics to None) as before.
        assert!(dir.join(NUMERIC_CACHE_FILE).exists(), "numerics cache not persisted");
        assert!(matches!(g2.numerics, NumData::Mapped(..)), "numerics not mmap'd on open");
        for v in [0u32, 1, 42, 250, 499] {
            let lit = Term::Literal(Literal::new_typed_literal(v.to_string(), xsd::INTEGER));
            if let Some(id) = g.id_of(&lit) {
                assert_eq!(g.numeric_value(id), Some(v as f64));
                assert_eq!(g2.numeric_value(id), Some(v as f64), "mmap'd numeric differs for {v}");
            }
        }
        // A non-numeric term (the language-tagged literal) must be None in both.
        if let Some(id) = g.id_of(&Term::Literal(Literal::new_language_tagged_literal("café", "fr").unwrap())) {
            assert_eq!(g2.numeric_value(id), None);
        }

        // The temporal-value cache must round-trip through its memory-mapped form too:
        // every cached cell (instant bits, tz presence, family) identical, and
        // non-temporal terms None in both.
        assert!(dir.join(TEMPORAL_CACHE_FILE).exists(), "temporals cache not persisted");
        assert!(matches!(g2.temporals, TempData::Mapped(..)), "temporals not mmap'd on open");
        for i in 1..=g.dict.len() as Id {
            match (g.temporal_value(i), g2.temporal_value(i)) {
                (None, None) => {}
                (Some(a), Some(b)) => {
                    assert_eq!(a.instant.to_bits(), b.instant.to_bits(), "mmap'd instant differs for id {i}");
                    assert_eq!(a.has_tz, b.has_tz);
                    assert_eq!(a.kind, b.kind);
                }
                (a, b) => panic!("temporal cache presence differs for id {i}: {a:?} vs {b:?}"),
            }
        }
        // The dictionary is memory-mapped (zero resident term storage) and lookup still
        // round-trips: every term resolves to the same id and back to the same term.
        assert!(dir.join("dict-terms.bin").exists(), "mmap dict not persisted");
        for s in 0..50u32 {
            let t = Term::NamedNode(NamedNode::new_unchecked(format!("http://ex/n{}", s % 211)));
            assert_eq!(g.id_of(&t), g2.id_of(&t), "mmap dict lookup differs for {t}");
        }
        // Per-predicate stats are persisted (no POS/PSO re-scan on open) and identical.
        assert!(dir.join("predstats.bin").exists(), "pred stats not persisted");
        for p in 0..13u32 {
            let pred = NamedNode::new_unchecked(format!("http://ex/p{p}"));
            if let Some(pid) = g.id_of(&Term::NamedNode(pred)) {
                assert_eq!(g.store.pred_stat(pid), g2.store.pred_stat(pid), "pred_stat differs for p{p}");
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Regression for review 1325 (sub-finding 2): a graph directory carrying the
    /// LEGACY single-file `dict.bin` dictionary (saved before the mmap dict format) must still
    /// open via `Graph::open` (falling back from the absent `dict-meta.bin`), with every triple
    /// round-tripping identically.
    #[cfg(feature = "mmap")]
    #[test]
    fn open_falls_back_to_legacy_dict_bin() {
        let mut nt = String::new();
        for i in 0..400u32 {
            nt.push_str(&format!("<http://ex/n{}> <http://ex/p{}> <http://ex/o{}> .\n", i % 97, i % 7, i % 53));
        }
        nt.push_str("<http://ex/n0> <http://ex/name> \"caf\\u00e9\"@fr .\n");
        let g = Graph::load_str(&nt, "ntriples").unwrap();
        // The in-memory build produces an arena dict (base == 0), so `Dict::save` applies.
        let dir = std::env::temp_dir().join(format!("sparq_legacy_dict_test_{}", std::process::id()));
        g.save(&dir).unwrap();
        // Simulate a LEGACY directory: drop every mmap-dict file and write the single-file
        // `dict.bin` instead. The permutation/numerics/temporals files are left untouched.
        for f in ["dict-meta.bin", "dict-terms.bin", "dict-offs.bin", "dict-hash.bin", "dict-hid.bin"] {
            std::fs::remove_file(dir.join(f)).ok();
        }
        g.dict.save(&dir.join("dict.bin")).unwrap();
        assert!(!dir.join("dict-meta.bin").exists());
        assert!(dir.join("dict.bin").exists());
        // `Graph::open` must succeed via the legacy fallback and round-trip every triple.
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g.len(), g2.len());
        assert_eq!(g.dict.len(), g2.dict.len());
        let dump = |gg: &Graph| {
            let scan = gg.store.scan(&[None, None, None]);
            let mut v: Vec<(String, String, String)> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (gg.dict.term(spo[0]).to_string(), gg.dict.term(spo[1]).to_string(), gg.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(dump(&g), dump(&g2), "legacy-dict-reopened store differs");
        for s in 0..50u32 {
            let t = Term::NamedNode(NamedNode::new_unchecked(format!("http://ex/n{}", s % 97)));
            assert_eq!(g.id_of(&t), g2.id_of(&t), "legacy dict lookup differs for {t}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Graph-level COMPRESSED persistence: `save_compressed` → `open` must round-trip the
    /// full graph (terms, numerics, pred stats) identically to the raw path, including a
    /// pending delta-overlay being folded into the compressed permutations on save.
    #[cfg(feature = "mmap")]
    #[test]
    fn compressed_graph_roundtrip() {
        let mut nt = String::new();
        for i in 0..4000u32 {
            nt.push_str(&format!(
                "<http://ex/n{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
                i % 311,
                i % 11,
                i % 700
            ));
        }
        let mut g = Graph::load_str(&nt, "ntriples").unwrap();
        // A pending overlay (one delete + one insert) must be folded into the compressed save.
        let del = [g.id_of(&Term::NamedNode(NamedNode::new_unchecked("http://ex/n1"))).unwrap(),
                   g.id_of(&Term::NamedNode(NamedNode::new_unchecked("http://ex/p1"))).unwrap(),
                   g.id_of(&Term::Literal(Literal::new_typed_literal("1", xsd::INTEGER))).unwrap()];
        g.store.apply_delta(&[[del[0], del[1], del[0]]], &[del]);
        assert!(g.store.has_overlay());

        let base = std::env::temp_dir().join(format!("sparq_cgraph_{}", std::process::id()));
        let (raw_dir, cmp_dir) = (base.join("raw"), base.join("cmp"));
        g.save(&raw_dir).unwrap();
        g.save_compressed(&cmp_dir).unwrap();

        let a = Graph::open(&raw_dir).unwrap();
        let mut b = Graph::open(&cmp_dir).unwrap();
        let dump = |gg: &Graph| {
            let scan = gg.store.scan(&[None, None, None]);
            let mut v: Vec<(String, String, String)> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (gg.dict.term(spo[0]).to_string(), gg.dict.term(spo[1]).to_string(), gg.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(g.len(), b.len(), "overlay not folded into the compressed save");
        assert_eq!(dump(&a), dump(&b), "compressed graph differs from raw graph");
        // Numerics still resolve through the compressed-opened graph.
        let lit = Term::Literal(Literal::new_typed_literal("42", xsd::INTEGER));
        if let Some(id) = b.id_of(&lit) {
            assert_eq!(b.numeric_value(id), Some(42.0));
        }
        // Load-time decompression: identical content, perms now on the heap.
        let lazy_heap = b.store.heap_bytes();
        b.decompress_indexes();
        assert!(b.store.heap_bytes() > lazy_heap, "decompress_indexes must move perms to the heap");
        assert_eq!(dump(&a), dump(&b), "decompressed graph differs");
        std::fs::remove_dir_all(&base).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn build_external_matches_in_memory() {
        // External-memory build with a TINY chunk so the triples spill across many runs
        // and exercise the k-way merge + per-permutation re-sort. The on-disk result must
        // be byte-for-byte identical to an in-memory load → save (same dedup, same order).
        let mut nt = String::new();
        for i in 0..5000u32 {
            nt.push_str(&format!(
                "<http://ex/n{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
                i % 173,
                i % 7,
                i % 400
            ));
        }
        // A duplicate line (must be deduped) + a non-integer literal with a language tag.
        nt.push_str("<http://ex/n0> <http://ex/p0> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n");
        nt.push_str("<http://ex/n0> <http://ex/name> \"caf\\u00e9\"@fr .\n");

        let base = std::env::temp_dir().join(format!("sparq_ext_{}", std::process::id()));
        let mem_dir = base.join("mem");
        let ext_dir = base.join("ext");

        // In-memory load → save (reference), vs streaming external build (chunk = 256).
        let g = Graph::load_str(&nt, "ntriples").unwrap();
        g.save(&mem_dir).unwrap();
        Graph::build_external(nt.as_bytes(), "ntriples", &ext_dir, 256).unwrap();

        let mem = Graph::open(&mem_dir).unwrap();
        let ext = Graph::open(&ext_dir).unwrap();
        assert_eq!(mem.len(), ext.len(), "triple count differs");
        assert_eq!(mem.dict.len(), ext.dict.len(), "dict size differs");

        // Every BUILT permutation file must be byte-identical (same sort, same dedup).
        for &perm in store::BUILT {
            let f = format!("perm{}.bin", perm as usize);
            let a = std::fs::read(mem_dir.join(&f)).unwrap();
            let b = std::fs::read(ext_dir.join(&f)).unwrap();
            assert_eq!(a, b, "permutation {f} differs between in-memory and external build");
        }

        // And the data round-trips through terms.
        let dump = |gg: &Graph| {
            let scan = gg.store.scan(&[None, None, None]);
            let mut v: Vec<(String, String, String)> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (gg.dict.term(spo[0]).to_string(), gg.dict.term(spo[1]).to_string(), gg.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(dump(&mem), dump(&ext), "external-built store differs");
        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-5atq) Dumps a whole DATASET (default graph + every named graph) as a
    /// sorted set of `(graph, s, p, o)` string tuples — the lossless per-graph quad set used
    /// to compare two opened stores. The default graph's name is the empty string `""`.
    #[cfg(feature = "mmap")]
    fn dump_quads(g: &Graph) -> Vec<(String, String, String, String)> {
        fn dump_graph(g: &Graph, gname: &str, out: &mut Vec<(String, String, String, String)>) {
            let scan = g.store.scan(&[None, None, None]);
            for r in scan.rows.iter() {
                let spo = scan.to_spo(r);
                out.push((
                    gname.to_string(),
                    g.dict.term(spo[0]).to_string(),
                    g.dict.term(spo[1]).to_string(),
                    g.dict.term(spo[2]).to_string(),
                ));
            }
        }
        let mut v = Vec::new();
        dump_graph(g, "", &mut v);
        for (name, sub) in &g.named {
            dump_graph(sub, &name.to_string(), &mut v);
        }
        v.sort();
        v
    }

    /// (sq-5atq) An N-Quads dataset with several named graphs builds via the
    /// OUT-OF-CORE quad path (`build_external_quads`) and `open`s LOSSLESSLY — the opened
    /// store's per-graph quad set equals the input quad set. A TINY chunk forces the per-graph
    /// external SPO sort to spill across many runs + k-way merge (the genuine bounded-memory
    /// path), so the corpus is large enough that several graphs each overflow the chunk.
    /// Covers the edge cases the brief names: a graph with ONE quad, a DEFAULT graph mixed
    /// with named graphs in the same stream, and DUPLICATE quads across graphs (the same
    /// triple in two graphs is two distinct dataset quads; a duplicate within one graph
    /// dedups to one).
    #[cfg(feature = "mmap")]
    #[test]
    fn build_external_quads_lossless_open() {
        let mut nq = String::new();
        // Three named graphs each large enough to overflow a tiny chunk, plus default-graph
        // quads interleaved in the same stream.
        for i in 0..2000u32 {
            let g = i % 3;
            nq.push_str(&format!(
                "<http://ex/s{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> <http://ex/g{}> .\n",
                i % 137, i % 11, i % 90, g
            ));
            if i % 5 == 0 {
                // Default-graph quad interleaved (no 4th term).
                nq.push_str(&format!(
                    "<http://ex/s{}> <http://ex/d{}> \"{}\" .\n",
                    i % 137, i % 7, i % 90
                ));
            }
        }
        // A graph with exactly ONE quad.
        nq.push_str("<http://ex/only> <http://ex/p> <http://ex/o> <http://ex/single> .\n");
        // A blank-node-subject quad in a named graph (round-trips losslessly per graph).
        nq.push_str("_:b0 <http://ex/p> _:b1 <http://ex/g0> .\n");
        // DUPLICATE quad within one graph (dedups) + the SAME triple in another graph (kept).
        nq.push_str("<http://ex/dup> <http://ex/p> <http://ex/o> <http://ex/g0> .\n");
        nq.push_str("<http://ex/dup> <http://ex/p> <http://ex/o> <http://ex/g0> .\n");
        nq.push_str("<http://ex/dup> <http://ex/p> <http://ex/o> <http://ex/g1> .\n");

        let base = std::env::temp_dir().join(format!("sparq_extq_{}", std::process::id()));
        let ext_dir = base.join("ext");

        // Build out-of-core with a TINY chunk (genuinely exercises the per-graph spill path).
        Graph::build_external_quads(nq.as_bytes(), "nquads", &ext_dir, 64).unwrap();
        let ext = Graph::open(&ext_dir).unwrap();

        // Reference: the in-RAM dataset load (its quad set is the ground truth).
        let mem_g = Graph::load_dataset(&nq, "nquads").unwrap();
        assert_eq!(
            dump_quads(&mem_g),
            dump_quads(&ext),
            "out-of-core quad build is not lossless vs the in-RAM dataset load"
        );
        // The manifest must exist (there ARE named graphs) and the named-graph set must match.
        assert!(ext_dir.join("named.bin").exists(), "named manifest not written by quad build");
        assert_eq!(ext.named.len(), mem_g.named.len(), "named-graph count differs");
        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-5atq) DIFFERENTIAL: the out-of-core `build_external_quads` opened store
    /// equals the in-RAM dataset load + `save` (`save_named`) opened store — same on-disk
    /// layout family, same per-graph quad set, same named-graph ordering. This pins the
    /// out-of-core path to the existing in-RAM persistence as its reference.
    #[cfg(feature = "mmap")]
    #[test]
    fn build_external_quads_differential_vs_save_named() {
        let mut nq = String::new();
        for i in 0..1500u32 {
            nq.push_str(&format!(
                "<http://ex/s{}> <http://ex/p{}> <http://ex/o{}> <http://ex/graph/{}> .\n",
                i % 97, i % 5, i % 60, i % 4
            ));
        }
        nq.push_str("<http://ex/x> <http://ex/y> \"z\"@en .\n"); // default-graph quad
        nq.push_str("<http://ex/lone> <http://ex/p> <http://ex/o> <http://ex/graph/lonely> .\n");

        let base = std::env::temp_dir().join(format!("sparq_extq_diff_{}", std::process::id()));
        let mem_dir = base.join("mem");
        let ext_dir = base.join("ext");

        // In-RAM dataset load → save (the reference on-disk layout), vs out-of-core build.
        let mem_g = Graph::load_dataset(&nq, "nquads").unwrap();
        mem_g.save(&mem_dir).unwrap();
        Graph::build_external_quads(nq.as_bytes(), "nquads", &ext_dir, 128).unwrap();

        let mem = Graph::open(&mem_dir).unwrap();
        let ext = Graph::open(&ext_dir).unwrap();
        assert_eq!(
            dump_quads(&mem),
            dump_quads(&ext),
            "out-of-core quad build differs from in-RAM save_named"
        );
        // Named-graph ordering (manifest order = first-occurrence) must match.
        let mem_names: Vec<String> = mem.named.iter().map(|(n, _)| n.to_string()).collect();
        let ext_names: Vec<String> = ext.named.iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(mem_names, ext_names, "named-graph manifest ordering differs");
        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-5atq) Edge case: a DEFAULT-GRAPH-ONLY N-Quads stream (no named graphs)
    /// must build a clean default-only directory — NO `named/` subtree, NO `named.bin` —
    /// and open losslessly, matching the N-Triples `build_external` default-only layout.
    #[cfg(feature = "mmap")]
    #[test]
    fn build_external_quads_default_only_no_manifest() {
        let nq = "<http://ex/a> <http://ex/b> <http://ex/c> .\n\
                  <http://ex/a> <http://ex/b> \"lit\" .\n";
        let base = std::env::temp_dir().join(format!("sparq_extq_def_{}", std::process::id()));
        let ext_dir = base.join("ext");
        Graph::build_external_quads(nq.as_bytes(), "nquads", &ext_dir, 64).unwrap();
        assert!(!ext_dir.join("named.bin").exists(), "default-only quad build must not write a manifest");
        assert!(!ext_dir.join("named").exists(), "default-only quad build must not write a named subtree");
        let ext = Graph::open(&ext_dir).unwrap();
        let mem = Graph::load_dataset(nq, "nquads").unwrap();
        assert_eq!(dump_quads(&mem), dump_quads(&ext), "default-only quad build not lossless");
        assert!(ext.named.is_empty());
        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-5atq) Edge case: an EMPTY default graph that still has named graphs —
    /// every quad carries a graph name, so the default graph has zero triples. The default
    /// store in `dir` must be a valid empty store and the named graphs must round-trip.
    #[cfg(feature = "mmap")]
    #[test]
    fn build_external_quads_empty_default_graph() {
        let nq = "<http://ex/a> <http://ex/b> <http://ex/c> <http://ex/g1> .\n\
                  <http://ex/d> <http://ex/e> <http://ex/f> <http://ex/g2> .\n";
        let base = std::env::temp_dir().join(format!("sparq_extq_emptydef_{}", std::process::id()));
        let ext_dir = base.join("ext");
        Graph::build_external_quads(nq.as_bytes(), "nquads", &ext_dir, 64).unwrap();
        let ext = Graph::open(&ext_dir).unwrap();
        assert_eq!(ext.len(), 0, "default graph must be empty");
        assert_eq!(ext.named.len(), 2, "two named graphs expected");
        let mem = Graph::load_dataset(nq, "nquads").unwrap();
        assert_eq!(dump_quads(&mem), dump_quads(&ext), "empty-default quad build not lossless");
        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-5atq) The TriG out-of-core path mirrors N-Quads: a small TriG dataset
    /// builds via `build_external_quads` and opens losslessly vs the in-RAM TriG load. (TriG
    /// reuses the exact same partition-by-graph + per-graph external build as N-Quads — only
    /// the parser differs — so this is a smoke test of the format wiring, not a separate path.)
    #[cfg(feature = "mmap")]
    #[test]
    fn build_external_quads_trig_lossless_open() {
        let trig = "@prefix ex: <http://ex/> .\n\
                    ex:s ex:p ex:o .\n\
                    ex:g1 { ex:a ex:b ex:c . ex:a ex:b ex:d . }\n\
                    ex:g2 { ex:x ex:y ex:z . }\n";
        let base = std::env::temp_dir().join(format!("sparq_extq_trig_{}", std::process::id()));
        let ext_dir = base.join("ext");
        Graph::build_external_quads(trig.as_bytes(), "trig", &ext_dir, 64).unwrap();
        let ext = Graph::open(&ext_dir).unwrap();
        let mem = Graph::load_dataset(trig, "trig").unwrap();
        assert_eq!(dump_quads(&mem), dump_quads(&ext), "TriG out-of-core build not lossless");
        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-5atq, PR #187 review) DATA-LOSS regression: `build_external_quads` must
    /// VALIDATE the `format` BEFORE any destructive filesystem mutation. A caller that passes
    /// an unsupported format must get an `Err` and find any EXISTING dataset at `dir` fully
    /// intact — the function must not have deleted the prior store's named subtree/manifest
    /// (or anything else) before rejecting the format.
    #[cfg(feature = "mmap")]
    #[test]
    fn build_external_quads_unsupported_format_preserves_dir() {
        let base = std::env::temp_dir().join(format!("sparq_extq_badfmt_{}", std::process::id()));
        let ext_dir = base.join("ext");

        // First build a real dataset with named graphs (so `named/` + `named.bin` exist).
        let nq = "<http://ex/a> <http://ex/b> <http://ex/c> <http://ex/g1> .\n\
                  <http://ex/d> <http://ex/e> <http://ex/f> <http://ex/g2> .\n\
                  <http://ex/x> <http://ex/y> <http://ex/z> .\n";
        Graph::build_external_quads(nq.as_bytes(), "nquads", &ext_dir, 64).unwrap();
        assert!(ext_dir.join("named.bin").exists(), "precondition: manifest present");
        assert!(ext_dir.join("named").exists(), "precondition: named subtree present");
        let before = dump_quads(&Graph::open(&ext_dir).unwrap());

        // Now call with an UNSUPPORTED format. It must return Err and leave `dir` untouched.
        let err = Graph::build_external_quads(b"whatever".as_slice(), "turtle", &ext_dir, 64)
            .expect_err("unsupported quad format must be rejected");
        assert!(err.contains("unsupported"), "unexpected error: {err}");

        // The prior dataset's on-disk artefacts must STILL be present and still open losslessly.
        assert!(ext_dir.join("named.bin").exists(), "manifest was destroyed before format check");
        assert!(ext_dir.join("named").exists(), "named subtree was destroyed before format check");
        let leaked = std::fs::read_dir(&ext_dir)
            .unwrap()
            .any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".sparq-"));
        assert!(!leaked, "a spill dir leaked from the rejected call");
        let after = dump_quads(&Graph::open(&ext_dir).unwrap());
        assert_eq!(before, after, "existing dataset corrupted by a rejected-format call");
        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-5atq, PR #187 review) RESOURCE-LEAK regression: an error MID-BUILD (here
    /// a parse error after some quads have already spilled) must leave NO `quads-spill/` behind
    /// — the scope guard cleans the spill directory on every error/early-return path, not only
    /// on success.
    #[cfg(feature = "mmap")]
    #[test]
    fn build_external_quads_error_cleans_spill_dir() {
        let base = std::env::temp_dir().join(format!("sparq_extq_leak_{}", std::process::id()));
        let ext_dir = base.join("ext");

        // Valid quads first (forcing spill files to be created across several graphs), then a
        // MALFORMED line that makes the N-Quads parser yield an Err mid-stream.
        let mut nq = String::new();
        for i in 0..10u32 {
            nq.push_str(&format!(
                "<http://ex/s{i}> <http://ex/p> <http://ex/o> <http://ex/g{i}> .\n"
            ));
        }
        nq.push_str("this is not valid n-quads !!!\n");

        let res = Graph::build_external_quads(nq.as_bytes(), "nquads", &ext_dir, 64);
        assert!(res.is_err(), "a malformed quad stream must produce an Err");
        let leaked: Vec<_> = std::fs::read_dir(&ext_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n.to_string_lossy().starts_with(".sparq-quads-spill-"))
            .collect();
        assert!(
            leaked.is_empty(),
            "spill dir leaked after a mid-build parse error: {leaked:?}"
        );
        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-5atq, PR #187 review) FD-EXHAUSTION regression: with MANY more named
    /// graphs than the open-writer budget, the partition pass must NOT hold one FD per graph.
    /// We pin the budget to a tiny cap via `SPARQ_QUADS_SPILL_MAX_OPEN` and feed many graphs
    /// with INTERLEAVED quads (so most routes hit an evicted, reopened writer) — the build
    /// must still succeed and round-trip losslessly, proving the bounded-pool reopen-in-append
    /// path routes every quad to the right per-graph spill while capping open FDs.
    #[cfg(feature = "mmap")]
    #[test]
    fn build_external_quads_bounded_open_writers() {
        const N_GRAPHS: u32 = 200;
        // Interleave: round-robin across all graphs many times so writers are evicted and
        // reopened repeatedly (append path), not written once contiguously.
        let mut nq = String::new();
        for round in 0..6u32 {
            for g in 0..N_GRAPHS {
                nq.push_str(&format!(
                    "<http://ex/s{round}> <http://ex/p{}> <http://ex/o{}> <http://ex/g{g}> .\n",
                    g % 3,
                    round
                ));
            }
        }
        // Plus some default-graph quads interleaved (the default slot shares the same pool).
        for round in 0..6u32 {
            nq.push_str(&format!("<http://ex/d{round}> <http://ex/dp> <http://ex/do> .\n"));
        }

        let base = std::env::temp_dir().join(format!("sparq_extq_fd_{}", std::process::id()));
        let ext_dir = base.join("ext");

        // Force a tiny open-writer budget (4) although there are 200 graphs.
        // SAFETY: single-threaded test; we restore/remove the var before returning.
        unsafe { std::env::set_var("SPARQ_QUADS_SPILL_MAX_OPEN", "4") };
        let build = Graph::build_external_quads(nq.as_bytes(), "nquads", &ext_dir, 64);
        // SAFETY: single-threaded test; removes the var set above before returning so the
        // process env is left clean. Edition-2024 made `remove_var` `unsafe`. [sq-8wbn]
        unsafe { std::env::remove_var("SPARQ_QUADS_SPILL_MAX_OPEN") };
        build.expect("bounded-writer-pool build must succeed with a tiny FD budget");

        let ext = Graph::open(&ext_dir).unwrap();
        let mem = Graph::load_dataset(&nq, "nquads").unwrap();
        assert_eq!(
            dump_quads(&mem),
            dump_quads(&ext),
            "bounded-writer-pool build not lossless (a reopen must append, not truncate)"
        );
        assert_eq!(ext.named.len(), N_GRAPHS as usize, "all named graphs must be present");
        std::fs::remove_dir_all(&base).ok();
    }

    /// The SPILLED external build (`dict-spill`) must produce a store that is
    /// BYTE-IDENTICAL to the in-RAM sharded path's: same dedup, same ids, same on-disk
    /// dictionary + permutation + numeric/temporal cache files. This is `dictspill.rs`'s
    /// core correctness contract (research/external-dictionary.md). Driven with a TINY
    /// memory budget so the per-shard dedup caches overflow and get cleared at batch
    /// boundaries (the EPOCH path) and the external sorts spill across many runs — the
    /// previously-uncovered `intern_batch`/`consolidate`/`remap_staged`/`ShardWindow`
    /// pipeline. The dataset deliberately mixes inline integers (passthrough), repeated
    /// IRIs (prefix factoring + dedup), language-tagged + datatyped literals, a numeric
    /// literal (numerics-v3.bin), an xsd:dateTime (temporals-v4.bin), and blank nodes.
    #[cfg(feature = "dict-spill")]
    #[test]
    fn dict_spill_build_byte_identical_to_sharded() {
        use store::BUILT;
        let mut nt = String::new();
        for i in 0..6000u32 {
            nt.push_str(&format!(
                "<http://ex/subj/{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
                i % 211,
                i % 13,
                i % 500
            ));
        }
        // Non-inline objects exercising every dictionary record shape.
        nt.push_str("<http://ex/subj/0> <http://ex/name> \"caf\\u00e9\"@fr .\n");
        nt.push_str("<http://ex/subj/0> <http://ex/name> \"plain string\" .\n");
        nt.push_str("<http://ex/subj/1> <http://ex/score> \"3.14\"^^<http://www.w3.org/2001/XMLSchema#double> .\n");
        nt.push_str("<http://ex/subj/2> <http://ex/when> \"2021-03-04T05:06:07Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n");
        nt.push_str("_:b0 <http://ex/p0> _:b1 .\n");
        // A duplicate (must dedup to one triple) and a repeated term across batches.
        nt.push_str("<http://ex/subj/0> <http://ex/name> \"plain string\" .\n");

        let base = std::env::temp_dir().join(format!("sparq_spill_{}", std::process::id()));
        let sharded_dir = base.join("sharded");
        let spill_dir = base.join("spill");

        // Reference: the default sharded in-RAM external build.
        Graph::build_external_opts(nt.as_bytes(), "ntriples", &sharded_dir, 256, true).unwrap();

        // SPILLED build with a tiny budget (forces cache eviction/epochs + many sort runs)
        // — drive build_external_spill DIRECTLY with an explicit SpillConfig (no env-var
        // race with parallel tests). disk_floor 0 so it never aborts in CI sandboxes.
        let cfg = dictspill::SpillConfig { mem_budget: 64 << 10, disk_floor: 0 };
        Graph::build_external_spill(nt.as_bytes(), "ntriples", &spill_dir, 256, &cfg).unwrap();

        let shg = Graph::open(&sharded_dir).unwrap();
        let spg = Graph::open(&spill_dir).unwrap();
        assert_eq!(shg.len(), spg.len(), "triple count differs (spill vs sharded)");
        assert_eq!(shg.dict.len(), spg.dict.len(), "dict size differs (spill vs sharded)");

        // Every on-disk file the spill path streams must be byte-identical to the sharded
        // path's — the design's central claim.
        let files = [
            "dict-meta.bin", "dict-terms.bin", "dict-offs.bin",
            "dict-hash.bin", "dict-hid.bin", NUMERIC_CACHE_FILE, TEMPORAL_CACHE_FILE,
        ];
        for f in files {
            let a = std::fs::read(sharded_dir.join(f))
                .unwrap_or_else(|e| panic!("sharded {f}: {e}"));
            let b = std::fs::read(spill_dir.join(f))
                .unwrap_or_else(|e| panic!("spill {f}: {e}"));
            assert_eq!(a, b, "dictionary file {f} differs between spill and sharded build");
        }
        for &perm in BUILT {
            let f = format!("perm{}.bin", perm as usize);
            let a = std::fs::read(sharded_dir.join(&f)).unwrap();
            let b = std::fs::read(spill_dir.join(&f)).unwrap();
            assert_eq!(a, b, "permutation {f} differs between spill and sharded build");
        }

        // And the materialized triples round-trip identically through terms.
        let dump = |gg: &Graph| {
            let scan = gg.store.scan(&[None, None, None]);
            let mut v: Vec<(String, String, String)> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (gg.dict.term(spo[0]).to_string(), gg.dict.term(spo[1]).to_string(), gg.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(dump(&shg), dump(&spg), "spill-built store differs from sharded");
        std::fs::remove_dir_all(&base).ok();
    }

    /// The spilled external build still supports its mmap'd read-back path, and
    /// it rejects non-N-Triples formats with a clear error (the documented restriction).
    /// (sq-jvbr) It now ACCEPTS RDF 1.2 triple terms (previously rejected): the
    /// `SpillInterner` interns them structurally into an in-RAM triple-term arena finalised
    /// after the leaf consolidation (`finalize_triple_terms`), so a triple-term document
    /// builds and opens. Full differential coverage vs the sharded/serial/in-memory paths is
    /// in `dict_spill_triple_terms_match_in_memory` below; this just checks the smoke path.
    #[cfg(feature = "dict-spill")]
    #[test]
    fn dict_spill_rejects_non_ntriples_and_opens_mmap() {
        let dir = std::env::temp_dir().join(format!("sparq_spill_fmt_{}", std::process::id()));
        let cfg = dictspill::SpillConfig { mem_budget: 1 << 20, disk_floor: 0 };
        let err = Graph::build_external_spill(b"@prefix : <x> .".as_slice(), "turtle", &dir, 256, &cfg)
            .expect_err("spill build must reject non-ntriples");
        assert!(err.contains("N-Triples"), "error must name the restriction: {err}");

        // RDF 1.2 triple terms now build through the dict-spill path (sq-jvbr) and open.
        let tt = "<http://ex/r1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> \
                  <<( <http://ex/a> <http://ex/b> <http://ex/c> )>> .\n";
        // Beside the refused build's directory (a store directory owns what is under it).
        let tt_dir = dir.with_extension("tt");
        Graph::build_external_spill(tt.as_bytes(), "ntriples", &tt_dir, 64, &cfg)
            .expect("dict-spill build must now accept triple terms (sq-jvbr)");
        let tg = Graph::open(&tt_dir).unwrap();
        assert_eq!(tg.len(), 1, "the single reifier statement is materialised");
        let ttobj = Term::Triple(Box::new(oxrdf::Triple::new(
            oxrdf::NamedNode::new("http://ex/a").unwrap(),
            oxrdf::NamedNode::new("http://ex/b").unwrap(),
            Term::NamedNode(oxrdf::NamedNode::new("http://ex/c").unwrap()),
        )));
        assert!(tg.id_of(&ttobj).is_some(), "the triple term `<<( a b c )>>` must be a first-class dict term");

        let nt = "<http://ex/a> <http://ex/p> <http://ex/b> .\n\
                  <http://ex/a> <http://ex/p> \"42\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";
        let ok_dir = dir.with_extension("ok");
        Graph::build_external_spill(nt.as_bytes(), "ntriples", &ok_dir, 64, &cfg).unwrap();
        // `Graph::open` mmaps the `dict-meta.bin` dictionary the spill build streams.
        let g = Graph::open(&ok_dir).unwrap();
        assert_eq!(g.len(), 2);
        drop((tg, g));
        for d in [&tt_dir, &ok_dir, &dir] {
            std::fs::remove_dir_all(d).ok();
        }
    }

    /// (sq-jvbr) The DICT-SPILL external builder now interns RDF 1.2 triple terms
    /// `<<( … )>>` structurally: leaf components spill/dedup as usual, while triple-term
    /// OCCURRENCES go to an in-RAM arena (rare reification metadata, like the sharded path's
    /// serial second pass) and are finalised — content-addressed by their components' FINAL
    /// ids, deduped, assigned ids AFTER every leaf — in `finalize_triple_terms`. The built
    /// store must round-trip identically (term-level, order-independent) to the in-memory
    /// loader and the serial/sharded external builds. A tiny memory budget forces cache
    /// eviction/epochs + many sort runs, exercising the staged-id remap windows under spill.
    ///
    /// Coverage (mirrors the sharded differential test):
    /// - a triple term shared by TWO statements (must dedup to ONE id);
    /// - components in distinct namespaces (route to different leaf shards);
    /// - a leaf SHARED between a plain triple and a triple-term component;
    /// - a NESTED triple term (a triple term in another's object slot);
    /// - a blank-node component;
    /// - bulk rows so the document spans multiple parse blocks AND triggers epoch resets.
    #[cfg(feature = "dict-spill")]
    #[test]
    fn dict_spill_triple_terms_match_in_memory() {
        use store::BUILT;
        let mut nt = String::new();
        for i in 0..3000u32 {
            nt.push_str(&format!(
                "<http://ex/n{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
                i % 211,
                i % 11,
                i % 500
            ));
            if i % 500 == 0 {
                // Shared triple term across two statements; cross-namespace components.
                nt.push_str("<http://ex/r1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <http://alpha.example/alice> <http://beta.example/age> \"30\"^^<http://www.w3.org/2001/XMLSchema#integer> )>> .\n");
                nt.push_str("<http://ex/r1b> <http://ex/sameAs> <<( <http://alpha.example/alice> <http://beta.example/age> \"30\"^^<http://www.w3.org/2001/XMLSchema#integer> )>> .\n");
            }
        }
        // A leaf shared between a plain triple and a triple-term component.
        nt.push_str("<http://ex/knows> <http://ex/about> <http://alpha.example/alice> .\n");
        // Blank-node component.
        nt.push_str("<http://ex/r2> <http://ex/about> <<( _:b0 <http://ex/p> \"v\" )>> .\n");
        // Nested triple term.
        nt.push_str("<http://ex/r3> <http://ex/nested> <<( <http://gamma.example/x> <http://delta.example/q> <<( <http://eps.example/a> <http://zeta.example/b> <http://eta.example/c> )>> )>> .\n");

        let mem = Graph::load_str(&nt, "ntriples").expect("in-memory loader must accept triple terms");

        let base = std::env::temp_dir().join(format!("sparq_spill_tt_{}", std::process::id()));
        let spill_dir = base.join("spill");
        // Tiny budget -> epoch resets + many sort runs (exercises the remap windows).
        let cfg = dictspill::SpillConfig { mem_budget: 64 << 10, disk_floor: 0 };
        Graph::build_external_spill(nt.as_bytes(), "ntriples", &spill_dir, 256, &cfg)
            .expect("dict-spill build must accept triple terms (sq-jvbr)");
        let sp = Graph::open(&spill_dir).unwrap();
        assert_eq!(sp.len(), mem.len(), "spill triple count differs from in-memory");
        assert_eq!(sp.dict.len(), mem.dict.len(), "spill dict size differs from in-memory");

        let dump = |g: &Graph| {
            let scan = g.store.scan(&[None, None, None]);
            let mut v: Vec<(String, String, String)> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (g.dict.term(spo[0]).to_string(), g.dict.term(spo[1]).to_string(), g.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(dump(&sp), dump(&mem), "spill-built store differs from in-memory (triple terms)");

        // The shared triple term must be ONE dict entry referenced by both reifiers.
        let tt = Term::Triple(Box::new(oxrdf::Triple::new(
            oxrdf::NamedNode::new("http://alpha.example/alice").unwrap(),
            oxrdf::NamedNode::new("http://beta.example/age").unwrap(),
            Term::Literal(Literal::new_typed_literal("30", xsd::INTEGER)),
        )));
        let tt_id = sp.id_of(&tt).expect("the shared triple term must be in the spill dict");
        let r1 = sp.id_of(&Term::NamedNode(oxrdf::NamedNode::new("http://ex/r1").unwrap())).unwrap();
        let r1b = sp.id_of(&Term::NamedNode(oxrdf::NamedNode::new("http://ex/r1b").unwrap())).unwrap();
        let obj_of = |s: Id| {
            let scan = sp.store.scan(&[Some(s), None, None]);
            assert_eq!(scan.rows.len(), 1, "reifier must have exactly one statement");
            scan.to_spo(&scan.rows[0])[2]
        };
        assert_eq!(obj_of(r1), tt_id, "<r1>'s object is the shared triple term");
        assert_eq!(obj_of(r1b), tt_id, "<r1b>'s object is the SAME shared triple-term id");

        // Sanity: the triple-term-free permutation/dict bytes are still produced (no perm
        // file is empty), proving the staged-triple remap fed every triple through.
        for &perm in BUILT {
            let f = spill_dir.join(format!("perm{}.bin", perm as usize));
            assert!(std::fs::metadata(&f).map(|m| m.len() > 0).unwrap_or(false), "perm {f:?} must be non-empty");
        }
        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-t3rt) The SHARDED external builder now handles RDF 1.2 triple terms
    /// `<<( … )>>`: it interns them structurally into a dedicated triple shard
    /// (`ShardedDict::intern_partials`), preserving the triple-term↔id bijection ACROSS
    /// shards (a triple term's components are hash-routed to leaf shards, while the triple
    /// itself is content-addressed by its components' resolved ids and appended after every
    /// leaf). The result must round-trip identically to the SERIAL external path and the
    /// in-memory loader — both of which already intern triple terms structurally via
    /// `merge_remap`. The differential test below mirrors the N-Quads loader's style:
    /// compare every path's round-tripped triples (term-level, order-independent).
    ///
    /// Coverage of the cross-shard sharing the bead calls out:
    /// - a triple term whose three components hash-route to DIFFERENT leaf shards;
    /// - the SAME triple term referenced by two statements (must dedup to ONE triple id);
    /// - a leaf SHARED between a plain triple and a triple-term component;
    /// - NESTED triple terms (a triple term inside a triple term's object);
    /// - a blank-node component;
    /// - enough bulk rows that the input spans multiple parse blocks/chunks (cross-chunk
    ///   partial merge), with the reification metadata interleaved among them.
    ///
    /// (The dict-spill path now also supports triple terms — sq-jvbr; see
    /// `dict_spill_triple_terms_match_in_memory`.)
    #[cfg(all(feature = "mmap", feature = "parallel"))]
    #[test]
    fn external_build_triple_terms_sharded_matches_serial_and_memory() {
        // Bulk rows so the document spans multiple parse blocks/chunks; the reification
        // metadata (triple terms) is interleaved so triple terms occur in several partials.
        let mut nt = String::new();
        for i in 0..3000u32 {
            nt.push_str(&format!(
                "<http://ex/n{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
                i % 211,
                i % 11,
                i % 500
            ));
            // Sprinkle reification metadata through the stream.
            if i % 500 == 0 {
                // A triple term shared by TWO statements (must dedup to one triple id), with
                // components in distinct namespaces (so they hash to different leaf shards).
                nt.push_str("<http://ex/r1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <http://alpha.example/alice> <http://beta.example/age> \"30\"^^<http://www.w3.org/2001/XMLSchema#integer> )>> .\n");
                nt.push_str("<http://ex/r1b> <http://ex/sameAs> <<( <http://alpha.example/alice> <http://beta.example/age> \"30\"^^<http://www.w3.org/2001/XMLSchema#integer> )>> .\n");
            }
        }
        // A leaf SHARED between a plain triple and a triple-term component (the object
        // `<http://alpha.example/alice>` is both a plain object below and a TT subject above).
        nt.push_str("<http://ex/knows> <http://ex/about> <http://alpha.example/alice> .\n");
        // A blank-node component inside a triple term.
        nt.push_str("<http://ex/r2> <http://ex/about> <<( _:b0 <http://ex/p> \"v\" )>> .\n");
        // NESTED triple terms (a TT in the object slot of a TT), distinct shards per leaf.
        nt.push_str("<http://ex/r3> <http://ex/nested> <<( <http://gamma.example/x> <http://delta.example/q> <<( <http://eps.example/a> <http://zeta.example/b> <http://eta.example/c> )>> )>> .\n");

        // Reference paths: in-memory load (serial `merge_remap` fallback for triple terms)
        // and the SERIAL external build (sharded = false) — both intern triple terms
        // structurally and are byte-compatible with each other.
        let mem = Graph::load_str(&nt, "ntriples").expect("in-memory loader must accept triple terms");

        let base = std::env::temp_dir().join(format!("sparq_ext_tt_{}", std::process::id()));
        let ser_dir = base.join("serial");
        let sh_dir = base.join("sharded");
        Graph::build_external_opts(nt.as_bytes(), "ntriples", &ser_dir, 256, false)
            .expect("serial external build must accept triple terms");
        // The PATH UNDER TEST: the sharded external builder must now ACCEPT triple terms.
        Graph::build_external_opts(nt.as_bytes(), "ntriples", &sh_dir, 256, true)
            .expect("sharded external build must now accept triple terms (sq-t3rt)");

        let ser = Graph::open(&ser_dir).unwrap();
        let sh = Graph::open(&sh_dir).unwrap();
        assert_eq!(sh.len(), mem.len(), "sharded external triple count differs from in-memory");
        assert_eq!(sh.len(), ser.len(), "sharded external triple count differs from serial");
        assert_eq!(sh.dict.len(), mem.dict.len(), "sharded external dict size differs from in-memory");
        assert_eq!(sh.dict.len(), ser.dict.len(), "sharded external dict size differs from serial");

        // Round-trip every stored triple back to its terms (recursively expanding triple
        // terms via `Dict::term`), sort, and compare — id-assignment-order independent. This
        // proves the cross-shard triple-term bijection: the same triple term shared by two
        // statements resolves to ONE term, and nested/blank/cross-namespace components all
        // reconstruct correctly.
        let dump = |g: &Graph| {
            let scan = g.store.scan(&[None, None, None]);
            let mut v: Vec<(String, String, String)> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (g.dict.term(spo[0]).to_string(), g.dict.term(spo[1]).to_string(), g.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        };
        let d_mem = dump(&mem);
        let d_ser = dump(&ser);
        let d_sh = dump(&sh);
        assert_eq!(d_sh, d_mem, "sharded external build differs from in-memory load (triple terms)");
        assert_eq!(d_sh, d_ser, "sharded external build differs from serial external (triple terms)");

        // Cross-shard dedup is OBSERVABLE: the triple term shared by <r1>/<r1b> must be ONE
        // dictionary entry referenced by both statements, i.e. their objects share an id.
        let tt = Term::Triple(Box::new(oxrdf::Triple::new(
            oxrdf::NamedNode::new("http://alpha.example/alice").unwrap(),
            oxrdf::NamedNode::new("http://beta.example/age").unwrap(),
            Term::Literal(Literal::new_typed_literal("30", xsd::INTEGER)),
        )));
        let tt_id = sh.id_of(&tt).expect("the shared triple term must be in the sharded dict");
        let r1 = sh.id_of(&Term::NamedNode(oxrdf::NamedNode::new("http://ex/r1").unwrap())).unwrap();
        let r1b = sh.id_of(&Term::NamedNode(oxrdf::NamedNode::new("http://ex/r1b").unwrap())).unwrap();
        let n_r1 = sh.store.scan(&[Some(r1), None, None]).rows.len();
        let n_r1b = sh.store.scan(&[Some(r1b), None, None]).rows.len();
        assert_eq!(n_r1, 1, "<r1> must have exactly one statement");
        assert_eq!(n_r1b, 1, "<r1b> must have exactly one statement");
        // Both reifier statements point at the SAME triple-term id (the bijection held).
        let obj_of = |s: Id| {
            let scan = sh.store.scan(&[Some(s), None, None]);
            scan.to_spo(&scan.rows[0])[2]
        };
        assert_eq!(obj_of(r1), tt_id, "<r1>'s object is the shared triple term");
        assert_eq!(obj_of(r1b), tt_id, "<r1b>'s object is the SAME shared triple term id");

        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-t3rt) The PIPELINED sharded IN-RAM loader (`load_reader_parallel` →
    /// `load_ntriples_pipelined` → `sharded_extend` → `ShardedDict::intern_partials`) shares
    /// the same consolidation as the sharded external builder, so the same fix lets it
    /// handle triple terms too (it would previously have PANICKED in a shard worker via
    /// `intern_parts`). Verify it round-trips identically to the serial `load_reader`.
    #[cfg(feature = "parallel")]
    #[test]
    fn load_reader_parallel_handles_triple_terms() {
        let mut nt = String::new();
        for i in 0..miri_n(1500) as u32 {
            nt.push_str(&format!(
                "<http://ex/n{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
                i % 97,
                i % 7,
                i % 300
            ));
            if i % 300 == 0 {
                nt.push_str("<http://ex/r1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <http://alpha.example/s> <http://beta.example/p> <<( <http://gamma.example/a> <http://delta.example/b> \"x\" )>> )>> .\n");
            }
        }
        let par = Graph::load_reader_parallel(nt.as_bytes(), "ntriples").unwrap();
        let seq = Graph::load_reader(nt.as_bytes(), "ntriples").unwrap();
        assert_eq!(par.len(), seq.len());
        assert_eq!(par.dict.len(), seq.dict.len());
        let dump = |g: &Graph| {
            let scan = g.store.scan(&[None, None, None]);
            let mut v: Vec<(String, String, String)> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (g.dict.term(spo[0]).to_string(), g.dict.term(spo[1]).to_string(), g.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(dump(&par), dump(&seq));
    }

    #[test]
    fn ntriples_parallel_matches_sequential() {
        // >4KB so the input spans multiple parallel chunks; subjects/predicates repeat
        // across chunks (exercising the partial-dict merge) and the objects are inline
        // integers (exercising the inline-id passthrough in the remap).
        let mut nt = String::new();
        for i in 0..2000u32 {
            nt.push_str(&format!(
                "<http://ex/n{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
                i % 137,
                i % 11,
                i % 500
            ));
        }
        // The byte-level parser's risky paths, cross-checked against oxttl: escapes
        // (quote / backslash / newline / \\u), language tags, typed + simple literals,
        // a comment, and a different IRI namespace.
        nt.push_str("# a comment line\n");
        nt.push_str("<http://ex/s> <http://other.org/p> \"a \\\"q\\\" b\\nc \\\\ d \\u00e9\" .\n");
        nt.push_str("<http://ex/s> <http://ex/name> \"caf\\u00e9\"@fr .\n");
        nt.push_str("<http://ex/s> <http://ex/v> \"1.5\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n");
        nt.push_str("<http://ex/s> <http://ex/plain> \"just a string\" .\n");
        nt.push_str("<http://ex/s> <http://ex/big> \"\\U0001F600 grin\" .\n");
        // (sq-hxgb) RDF 1.2 triple-term objects `<<( s p o )>>` (object-only),
        // including a NESTED one and a blank-node component — cross-checked against oxttl's
        // `NTriplesParser` (the sequential `load_reader` path, which already accepts them via
        // the `rdf-12` feature). This is the byte-parser-vs-oxttl oracle for triple terms.
        nt.push_str("<http://ex/r1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <http://ex/alice> <http://ex/age> \"30\"^^<http://www.w3.org/2001/XMLSchema#integer> )>> .\n");
        nt.push_str("<http://ex/r2> <http://ex/about> <<( _:b0 <http://ex/p> \"v\" )>> .\n");
        nt.push_str("<http://ex/r3> <http://ex/nested> <<( <http://ex/x> <http://ex/q> <<( <http://ex/a> <http://ex/b> <http://ex/c> )>> )>> .\n");
        let par = Graph::load_str(&nt, "ntriples").unwrap(); // parallel (when feature on)
        let seq = Graph::load_reader(nt.as_bytes(), "ntriples").unwrap(); // sequential
        assert_eq!(par.len(), seq.len());
        assert_eq!(par.dict.len(), seq.dict.len());
        // Full structural equality independent of id-assignment order: map every stored
        // triple back to its terms, sort, compare.
        let dump = |g: &Graph| {
            let scan = g.store.scan(&[None, None, None]);
            let mut v: Vec<(String, String, String)> = scan
                .rows
                .iter()
                .map(|r| {
                    let spo = scan.to_spo(r);
                    (g.dict.term(spo[0]).to_string(), g.dict.term(spo[1]).to_string(), g.dict.term(spo[2]).to_string())
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(dump(&par), dump(&seq));
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn remap_chunks_reuses_buffers_and_preserves_order() {
        let inline = dict::INLINE_BASE;
        let batches = vec![
            (Dict::new(), vec![[1, 2, inline], [2, 1, 1], [1, 2, inline]]),
            (Dict::new(), vec![]),
            (Dict::new(), vec![[1, 2, Id::MAX]]),
        ];
        let first = batches[0].1.as_ptr();
        let last = batches[2].1.as_ptr();
        let rows: Vec<_> =
            remap_chunks(batches, vec![vec![0, 8, 6], vec![0], vec![0, 4, 3]]).collect();
        assert_eq!(rows[0], [[8, 6, inline], [6, 8, 8], [8, 6, inline]]);
        assert!(rows[1].is_empty());
        assert_eq!(rows[2], [[4, 3, Id::MAX]]);
        assert_eq!(rows[0].as_ptr(), first);
        assert_eq!(rows[2].as_ptr(), last);
    }

    /// (sq-87bq) The NON-streaming in-memory merge (`merge_partials`, behind
    /// `parse_ntriples_parallel` / the per-graph N-Quads merge) must consolidate RDF 1.2
    /// triple terms through the SHARDED path — its earlier `has_triple_terms ⇒ serial`
    /// guard was stale (the sharded interner gained structural triple-term support in
    /// sq-t3rt). This test FORCES the sharded branch (≥2 threads in a scoped rayon pool) on
    /// triple-term partials and pins the result to the serial `merge_remap` reference, so the
    /// fix is covered deterministically regardless of the ambient thread count.
    #[cfg(feature = "parallel")]
    #[test]
    fn merge_partials_sharded_consolidates_triple_terms() {
        // Several blocks' worth of triples with interleaved reification metadata, components
        // in distinct namespaces (different leaf shards), a shared triple term (cross-shard
        // dedup), a blank-node component, and a nested triple term.
        let mut nt = String::new();
        for i in 0..4000u32 {
            nt.push_str(&format!(
                "<http://ex/n{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
                i % 211,
                i % 13,
                i % 700
            ));
            if i % 700 == 0 {
                // Same triple term referenced by two statements -> must dedup to one id.
                nt.push_str("<http://ex/r1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <http://alpha.example/alice> <http://beta.example/age> \"30\"^^<http://www.w3.org/2001/XMLSchema#integer> )>> .\n");
                nt.push_str("<http://ex/r1b> <http://ex/sameAs> <<( <http://alpha.example/alice> <http://beta.example/age> \"30\"^^<http://www.w3.org/2001/XMLSchema#integer> )>> .\n");
            }
        }
        nt.push_str("<http://ex/r2> <http://ex/about> <<( _:b0 <http://ex/p> \"v\" )>> .\n");
        nt.push_str("<http://ex/r3> <http://ex/nested> <<( <http://gamma.example/x> <http://delta.example/q> <<( <http://eps.example/a> <http://zeta.example/b> <http://eta.example/c> )>> )>> .\n");
        let bytes = nt.as_bytes();

        // Round-trip a (dict, triples) pair to its sorted term-set (recursively expanding
        // triple terms via `Dict::term`), so the comparison is id-assignment-order
        // independent.
        let dump = |dict: &Dict, triples: &[[Id; 3]]| {
            let mut v: Vec<(String, String, String)> = triples
                .iter()
                .map(|&[s, p, o]| (dict.term(s).to_string(), dict.term(p).to_string(), dict.term(o).to_string()))
                .collect();
            v.sort();
            v
        };

        // Reference: serial `merge_remap` consolidation (single thread -> serial branch).
        let serial = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(|| merge_partials(parse_block(bytes).unwrap()));
        // Under test: the SHARDED branch (>=2 threads).
        let sharded = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap()
            .install(|| merge_partials(parse_block(bytes).unwrap()));

        assert_eq!(sharded.1.len(), serial.1.len(), "sharded triple count differs from serial");
        assert_eq!(sharded.0.len(), serial.0.len(), "sharded dict size differs from serial");
        assert_eq!(
            dump(&sharded.0, &sharded.1),
            dump(&serial.0, &serial.1),
            "sharded merge_partials differs from serial reference on triple-term input"
        );

        // Cross-shard dedup is OBSERVABLE: the triple term shared by <r1>/<r1b> is ONE dict
        // entry, so both statements' objects carry the same id.
        let tt = Term::Triple(Box::new(oxrdf::Triple::new(
            oxrdf::NamedNode::new("http://alpha.example/alice").unwrap(),
            oxrdf::NamedNode::new("http://beta.example/age").unwrap(),
            Term::Literal(Literal::new_typed_literal("30", xsd::INTEGER)),
        )));
        let tt_id = sharded.0.lookup(&tt);
        assert!(tt_id != 0, "the shared triple term must be in the sharded dict");
        let r1 = sharded.0.lookup(&Term::NamedNode(oxrdf::NamedNode::new("http://ex/r1").unwrap()));
        let r1b = sharded.0.lookup(&Term::NamedNode(oxrdf::NamedNode::new("http://ex/r1b").unwrap()));
        let obj_of = |subj: Id| sharded.1.iter().find(|t| t[0] == subj).map(|t| t[2]);
        assert_eq!(obj_of(r1), Some(tt_id), "<r1>'s object is the shared triple term");
        assert_eq!(obj_of(r1b), Some(tt_id), "<r1b>'s object is the SAME shared triple-term id");
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn partial_dictionary_limits_large_nt_reservations() {
        // A single long line stays in one chunk. Its byte length is a poor
        // predictor of the number of distinct terms it will produce.
        for (workers, estimate, reduced) in [
            (1, 128 * 1024, false),
            (2, 128 * 1024, false),
            (3, 128 * 1024, true),
            (4, 1024, false),
        ] {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .unwrap();
            let input = format!(
                "<urn:s> <urn:p> <urn:o> . #{}\n",
                "x".repeat(estimate * nt::AVG_NT_LINE_BYTES)
            );
            let partials = pool.install(|| parse_block(input.as_bytes()).unwrap());
            let (dict, rows) = partials.iter().find(|(_, rows)| !rows.is_empty()).unwrap();
            assert_eq!(rows, &[[1, 2, 3]]);
            let mut full = Dict::with_capacity(estimate);
            assert_eq!(nt::parse_chunk(input.as_bytes(), &mut full).unwrap(), *rows);
            assert_eq!(dict.term(3), full.term(3));
            if reduced {
                assert!(dict.heap_bytes() < full.heap_bytes());
            } else {
                assert_eq!(dict.heap_bytes(), full.heap_bytes());
            }
        }
    }

    /// (sq-7d3dj.2) End-to-end proof that pre-sizing the per-chunk partial `Dict` on
    /// the parallel ingest path is a PURE capacity hint. Consolidating partials whose dicts were
    /// reserved using `nt_partial_capacity` and partials built from `Dict::new()`
    /// must yield byte-identical id-triples INCLUDING order, an identical term↔id
    /// bijection, AND an identical final
    /// `dict.heap_bytes()`. The last assertion is the ratchet guard: `dict_bytes_per_term` /
    /// `store_bytes_per_triple` count `capacity()`, and this pins that a partial's reservation
    /// never leaks into the final dict (`merge_partials` builds it independently), so the
    /// deterministic byte ratchets are provably neutral.
    #[cfg(feature = "parallel")]
    #[test]
    fn presizing_is_pure_capacity_hint() {
        // Multi-block corpus: repeated predicate/type IRIs (heavy dict reuse), distinct
        // subjects/objects, typed + language literals, blank nodes, and a nested triple term.
        let mut nt = String::new();
        for i in 0..2000u32 {
            nt.push_str(&format!("<http://ex/n{}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Person> .\n", i));
            nt.push_str(&format!("<http://ex/n{}> <http://ex/name> \"name{}\"@en .\n", i, i));
            nt.push_str(&format!("<http://ex/n{}> <http://ex/age> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n", i, i % 91));
            nt.push_str(&format!("_:b{} <http://ex/reifies> <<( <http://ex/n{}> <http://ex/knows> <http://ex/n{}> )>> .\n", i, i, (i + 1) % 2000));
        }
        let bytes = nt.as_bytes();

        // Split at newline boundaries into several chunks (the same shape `parse_block` produces),
        // then build TWO partial sets differing ONLY in the partial dict's reserved capacity.
        // `parse_chunk` is identical in both, so the sole variable is the partial-dict capacity.
        let bounds = newline_chunk_bounds(bytes, 8);
        let build = |presize: bool| -> Vec<(Dict, Vec<[Id; 3]>)> {
            bounds
                .iter()
                .map(|&(s, e)| {
                    let mut d = if presize {
                        Dict::with_capacity(nt_partial_capacity(e - s))
                    } else {
                        Dict::new()
                    };
                    let t = nt::parse_chunk(&bytes[s..e], &mut d).unwrap();
                    (d, t)
                })
                .collect()
        };

        // Consolidate BOTH through the identical merge under one fixed thread pool, so the two
        // runs take the same merge branch and differ only by the isolated capacity variable.
        let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
        let (dict_pre, tri_pre) = pool.install(|| merge_partials(build(true)));
        let (dict_plain, tri_plain) = pool.install(|| merge_partials(build(false)));

        // (1) Identical id-triples INCLUDING order.
        assert_eq!(tri_pre, tri_plain, "pre-sizing changed the merged id-triples or their order");
        // (2) Identical term set + bijection.
        assert_eq!(dict_pre.len(), dict_plain.len(), "pre-sizing changed the distinct-term count");
        for id in 1..=dict_pre.len() as Id {
            assert_eq!(dict_pre.term(id), dict_plain.term(id), "pre-sizing changed the term for id {}", id);
        }
        // (3) Identical FINAL dict footprint — `heap_bytes` counts `capacity()`, so this pins
        // that the partial reservation does NOT reach the ratcheted final dict.
        assert_eq!(
            dict_pre.heap_bytes(),
            dict_plain.heap_bytes(),
            "pre-sizing changed the final dict heap bytes (the dict_bytes_per_term ratchet would move)"
        );
    }

    /// The streaming pipelined loader must be byte-exact against the serial loader for
    /// readers with SHORT reads (a gzip/zstd decompressor returns a fraction of the block
    /// per `read()` — the measured streaming-ingest defect), read boundaries landing
    /// mid-line, an EOF mid-line (final line without a trailing newline), and empty input.
    #[cfg(feature = "parallel")]
    #[test]
    fn load_reader_parallel_short_reads_match_sequential() {
        /// Returns at most `max` bytes per `read()` call.
        struct ShortReader<'a> {
            data: &'a [u8],
            pos: usize,
            max: usize,
        }
        impl std::io::Read for ShortReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = (self.data.len() - self.pos).min(self.max).min(buf.len());
                buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }
        let mut nt = String::new();
        for i in 0..if cfg!(miri) { 60 } else { 3000 } {
            nt.push_str(&format!(
                "<http://ex/n{}> <http://ex/p{}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
                i % 211,
                i % 13,
                i % 700
            ));
        }
        nt.push_str("<http://ex/last> <http://ex/p0> \"no trailing newline\" ."); // EOF mid-line
        let seq = Graph::load_reader(nt.as_bytes(), "ntriples").unwrap();
        // 7 B forces hundreds of reads per line; the others land boundaries mid-line.
        for max in [7usize, 1024, 1 << 16] {
            let par = Graph::load_reader_parallel(ShortReader { data: nt.as_bytes(), pos: 0, max }, "ntriples").unwrap();
            assert_eq!(par.len(), seq.len(), "triple count differs at max={max}");
            assert_eq!(par.dict.len(), seq.dict.len(), "dict size differs at max={max}");
            assert_eq!(dump_terms(&par), dump_terms(&seq), "stored triples differ at max={max}");
        }
        // MULTI-BLOCK: a small block size (vs the production 32 MiB) makes the same
        // document span ~60 blocks, with triple lines (each ~70-100 B, never a multiple
        // of 4096) straddling every block boundary and partial lines carried across
        // pipelined rounds — and the per-block dict merges must still agree.
        for (block, max) in [(4096usize, 997usize), (4096, 1 << 16), (8192, 7)] {
            let par = Graph::load_ntriples_pipelined(ShortReader { data: nt.as_bytes(), pos: 0, max }, block).unwrap();
            assert_eq!(par.len(), seq.len(), "triple count differs at block={block} max={max}");
            assert_eq!(par.dict.len(), seq.dict.len(), "dict size differs at block={block} max={max}");
            assert_eq!(dump_terms(&par), dump_terms(&seq), "stored triples differ at block={block} max={max}");
        }
        // A single line LONGER than the block size (carry outgrows the block).
        let long = format!("<http://ex/s> <http://ex/p> \"{}\" .\n<http://ex/s2> <http://ex/p> \"x\" .", "y".repeat(20_000));
        let lseq = Graph::load_reader(long.as_bytes(), "ntriples").unwrap();
        let lpar = Graph::load_ntriples_pipelined(ShortReader { data: long.as_bytes(), pos: 0, max: 333 }, 4096).unwrap();
        assert_eq!(lpar.len(), lseq.len());
        assert_eq!(dump_terms(&lpar), dump_terms(&lseq));
        // Empty input and input with no final newline at all.
        let empty = Graph::load_reader_parallel(ShortReader { data: b"", pos: 0, max: 7 }, "ntriples").unwrap();
        assert_eq!(empty.len(), 0);
        let one = Graph::load_reader_parallel(
            ShortReader { data: b"<http://ex/s> <http://ex/p> <http://ex/o> .", pos: 0, max: 3 },
            "ntriples",
        )
        .unwrap();
        assert_eq!(one.len(), 1);
        // A malformed document must surface the parse error, not hang the pipeline.
        let bad = Graph::load_reader_parallel(ShortReader { data: b"not ntriples\n", pos: 0, max: 5 }, "ntriples");
        assert!(bad.is_err());
    }

    /// `read_line_blocks` (stage 1 of every pipelined N-Triples ingest) must cut blocks
    /// exactly where the former fixed-read-buffer loop did — `carry + up to block_size fresh
    /// bytes`, cut after the last `\n` — minus that loop's empty blocks: covering short
    /// reads, no trailing newline, a line longer than a block, empty input, CRLF lines,
    /// downstream hang-up and read-error propagation.
    #[cfg(feature = "parallel")]
    #[test]
    fn read_line_blocks_cuts_at_newlines() {
        struct ShortReader<'a> {
            data: &'a [u8],
            pos: usize,
            max: usize,
        }
        impl std::io::Read for ShortReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = (self.data.len() - self.pos).min(self.max).min(buf.len());
                buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }
        fn run(data: &[u8], block: usize, max: usize) -> Vec<Vec<u8>> {
            let mut out = Vec::new();
            read_line_blocks(ShortReader { data, pos: 0, max }, block, |b| {
                if !b.is_empty() {
                    out.push(b);
                }
                true
            })
            .unwrap();
            out
        }
        // The pre-refactor algorithm (fixed read buffer + `carry.to_vec()`), as the oracle.
        fn reference(data: &[u8], block: usize) -> Vec<Vec<u8>> {
            let (mut out, mut carry, mut pos) = (Vec::new(), Vec::new(), 0);
            loop {
                let filled = (data.len() - pos).min(block);
                if filled == 0 {
                    if !carry.is_empty() {
                        out.push(carry);
                    }
                    return out;
                }
                let mut b = std::mem::take(&mut carry);
                b.extend_from_slice(&data[pos..pos + filled]);
                pos += filled;
                let cut = b.iter().rposition(|&c| c == b'\n').map_or(0, |p| p + 1);
                carry = b[cut..].to_vec();
                b.truncate(cut);
                if !b.is_empty() {
                    out.push(b);
                }
            }
        }
        let mut lines = String::new();
        for i in 0..500u32 {
            lines.push_str(&format!(
                "<http://ex/s{i}> <http://ex/p> \"{}\" .\n",
                "x".repeat((i % 37) as usize)
            ));
        }
        let crlf = lines.replace('\n', "\r\n");
        let no_trailing = format!("{lines}<http://ex/last> <http://ex/p> \"tail\" .");
        let long_line = format!(
            "{lines}<http://ex/s> <http://ex/p> \"{}\" .\n{lines}",
            "L".repeat(10_000)
        );
        for (name, data) in [
            ("lf", lines.as_str()),
            ("crlf", crlf.as_str()),
            ("no trailing newline", no_trailing.as_str()),
            ("line longer than a block", long_line.as_str()),
            ("empty", ""),
            ("newline only", "\n"),
        ] {
            let data = data.as_bytes();
            for block in [1usize, 64, 4096, 1 << 20] {
                for max in [1usize, 7, 1000, usize::MAX] {
                    let got = run(data, block, max);
                    let ctx = format!("{name} block={block} max={max}");
                    let want = reference(data, block);
                    assert_eq!(got, want, "{ctx}: blocks differ from the reference cut");
                    assert_eq!(got.concat(), data, "{ctx}: blocks do not reassemble");
                    assert!(got.iter().all(|b| !b.is_empty()), "{ctx}: empty block");
                    if let Some((last, init)) = got.split_last() {
                        let aligned = init.iter().all(|b| b.ends_with(b"\n"));
                        assert!(aligned, "{ctx}: block not newline-aligned");
                        let ends_nl = last.ends_with(b"\n");
                        assert_eq!(ends_nl, data.ends_with(b"\n"), "{ctx}: final partial line");
                    }
                    if name == "crlf" {
                        let pairs = got.iter().all(|b| b.ends_with(b"\r\n"));
                        assert!(pairs, "{ctx}: CRLF pair split");
                    }
                }
            }
        }
        assert!(run(b"", 64, 7).is_empty(), "empty input must emit nothing");
        // Downstream hang-up: `emit` returning false stops reading cleanly after that block.
        let mut calls = 0;
        read_line_blocks(lines.as_bytes(), 64, |_| {
            calls += 1;
            false
        })
        .unwrap();
        assert_eq!(calls, 1);
        // A read error propagates as `Err`.
        struct Failing;
        impl std::io::Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("boom"))
            }
        }
        let err = read_line_blocks(Failing, 64, |_| true).unwrap_err();
        assert!(err.contains("boom"), "{err}");
        // A hang-up during a newline-free run stops the read: "!\n" then an endless line.
        struct Endless {
            head: &'static [u8],
            served: usize,
        }
        impl std::io::Read for Endless {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = buf.len().min(4096);
                for (i, b) in buf[..n].iter_mut().enumerate() {
                    *b = self.head.get(self.served + i).copied().unwrap_or(b'a');
                }
                self.served += n;
                assert!(self.served < 1 << 20, "reader kept going after the hang-up");
                Ok(n)
            }
        }
        // The first block is accepted (sent), then the parser rejects it and hangs up, so
        // every later emit fails; only the empty probes can observe that.
        let mut calls = 0;
        read_line_blocks(Endless { head: b"!\n", served: 0 }, 64, |_| {
            calls += 1;
            calls == 1
        })
        .unwrap();
        assert_eq!(calls, 2);
    }

    #[test]
    fn load_and_scan() {
        let ttl = "@prefix ex: <http://ex/> . ex:a ex:p ex:b, ex:c . ex:d ex:p ex:b .";
        let g = Graph::load_str(ttl, "turtle").unwrap();
        assert_eq!(g.len(), 3);

        let p = NamedNode::new("http://ex/p").unwrap();
        let b = Term::NamedNode(NamedNode::new("http://ex/b").unwrap());
        // ?s ex:p ex:b  -> ex:a and ex:d
        let pat = g.pattern(None, Some(&p), Some(&b)).unwrap();
        let scan = g.store.scan(&pat);
        assert_eq!(scan.rows.len(), 2);
    }

    /// sq-bif — `is_integer_datatype` decides whether a datatype's values are
    /// exact integers (an `xsd:integer` subtype), which gates the exact-lexical disambiguation
    /// path. It must accept `xsd:integer` and every derived integer subtype, but REJECT the
    /// other numeric datatypes (`decimal` is exact but not an integer; `double`/`float` ARE
    /// their f64) and every non-numeric datatype. Previously it had no direct test, so a typo
    /// dropping a subtype — or accidentally admitting `decimal` — would go unnoticed.
    #[test]
    fn is_integer_datatype_accepts_integer_subtypes_only() {
        // Every integer family member is accepted.
        for dt in [
            xsd::INTEGER,
            xsd::LONG,
            xsd::INT,
            xsd::SHORT,
            xsd::BYTE,
            xsd::NON_NEGATIVE_INTEGER,
            xsd::POSITIVE_INTEGER,
            xsd::NON_POSITIVE_INTEGER,
            xsd::NEGATIVE_INTEGER,
            xsd::UNSIGNED_INT,
            xsd::UNSIGNED_LONG,
            xsd::UNSIGNED_SHORT,
            xsd::UNSIGNED_BYTE,
        ] {
            assert!(is_integer_datatype(dt.as_str()), "{} must be an integer datatype", dt.as_str());
        }
        // Numeric-but-not-integer and non-numeric datatypes are rejected.
        for dt in [xsd::DECIMAL, xsd::DOUBLE, xsd::FLOAT, xsd::STRING, xsd::BOOLEAN, xsd::DATE_TIME] {
            assert!(!is_integer_datatype(dt.as_str()), "{} must NOT be an integer datatype", dt.as_str());
        }
        assert!(!is_integer_datatype("http://ex/custom"), "an unknown IRI is not an integer datatype");
        assert!(!is_integer_datatype(""), "the empty datatype is not an integer datatype");
    }

    /// sq-bif — `exact_numeric_lexical` is the disambiguator the engine reaches for
    /// only when two operands' f64 values compare EQUAL: it returns the EXACT lexical of an
    /// integer-subtype or `xsd:decimal` literal (so `9007199254740993` ≠ `9007199254740992`
    /// survives the f64 collapse at 2^53) and `None` for everything whose value already IS its
    /// f64 (float/double) or is non-numeric. It had no test. We pin: the inline-integer path,
    /// the dictionary integer path (including a value beyond f64's exact range), the decimal
    /// path, and every `None` case.
    #[test]
    fn exact_numeric_lexical_returns_exact_form_or_none() {
        // A big integer past 2^53 (where f64 cannot represent consecutive integers) and its
        // neighbour: both are dictionary terms (out of the inline range), and their EXACT
        // lexicals must survive even though their f64s are equal.
        let big = "9007199254740993"; // 2^53 + 1
        let big_neighbour = "9007199254740992"; // 2^53 — same f64 as `big`
        let nt = format!(
            "<http://ex/s> <http://ex/i> \"42\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
             <http://ex/s> <http://ex/big> \"{big}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
             <http://ex/s> <http://ex/big2> \"{big_neighbour}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
             <http://ex/s> <http://ex/long> \"-5\"^^<http://www.w3.org/2001/XMLSchema#long> .\n\
             <http://ex/s> <http://ex/dec> \"1.50\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n\
             <http://ex/s> <http://ex/dbl> \"1.5\"^^<http://www.w3.org/2001/XMLSchema#double> .\n\
             <http://ex/s> <http://ex/flt> \"1.5\"^^<http://www.w3.org/2001/XMLSchema#float> .\n\
             <http://ex/s> <http://ex/str> \"hello\" .\n\
             <http://ex/s> <http://ex/lang> \"bonjour\"@fr .\n"
        );
        let g = Graph::load_str(&nt, "ntriples").unwrap();

        let lexical = |value: &str, dt: oxrdf::NamedNodeRef| -> Option<String> {
            let lit = Term::Literal(Literal::new_typed_literal(value, dt));
            g.exact_numeric_lexical(g.id_of(&lit).unwrap_or_else(|| panic!("{value} not interned")))
        };

        // Inline integer (small, in range): the inline id formats its value directly.
        let small_id = g.id_of(&Term::Literal(Literal::new_typed_literal("42", xsd::INTEGER))).unwrap();
        assert!(dict::is_inline(small_id), "42 is an inline integer");
        assert_eq!(g.exact_numeric_lexical(small_id).as_deref(), Some("42"));

        // Big dictionary integers: the EXACT lexical is preserved, disambiguating the f64 tie.
        assert_eq!(lexical(big, xsd::INTEGER).as_deref(), Some(big));
        assert_eq!(lexical(big_neighbour, xsd::INTEGER).as_deref(), Some(big_neighbour));
        // The two lexicals differ even though they are the same f64 (the whole point).
        assert_eq!(g.numeric_value(g.id_of(&Term::Literal(Literal::new_typed_literal(big, xsd::INTEGER))).unwrap()),
                   g.numeric_value(g.id_of(&Term::Literal(Literal::new_typed_literal(big_neighbour, xsd::INTEGER))).unwrap()),
                   "the two big integers collapse to the same f64");
        assert_ne!(lexical(big, xsd::INTEGER), lexical(big_neighbour, xsd::INTEGER));

        // An integer SUBTYPE (long) is also exact.
        assert_eq!(lexical("-5", xsd::LONG).as_deref(), Some("-5"));
        // `xsd:decimal` is exact (the trailing zero of "1.50" is preserved verbatim).
        assert_eq!(lexical("1.50", xsd::DECIMAL).as_deref(), Some("1.50"));

        // None: double / float values ARE their f64 (no exact-lexical disambiguation needed).
        assert_eq!(lexical("1.5", xsd::DOUBLE), None);
        assert_eq!(lexical("1.5", xsd::FLOAT), None);
        // None: a plain string and a language-tagged literal are not numeric.
        assert_eq!(g.exact_numeric_lexical(g.id_of(&Term::Literal(Literal::new_simple_literal("hello"))).unwrap()), None);
        assert_eq!(
            g.exact_numeric_lexical(g.id_of(&Term::Literal(Literal::new_language_tagged_literal_unchecked("bonjour", "fr"))).unwrap()),
            None
        );
        // None: an IRI is not numeric.
        assert_eq!(g.exact_numeric_lexical(g.id_of(&Term::NamedNode(NamedNode::new_unchecked("http://ex/s"))).unwrap()), None);
    }

    #[test]
    fn decimal_comparison_precision_and_magnitude() {
        for safe in [
            "1",
            "1.5",
            "007.50",
            "0.00123",
            "+2.5",
            "0.0",
            "-0",
            "123456789012345",
        ] {
            assert!(!decimal_needs_exact_comparison(safe), "{safe}");
        }
        for unsafe_lexical in [
            "-1.000000000000000001",
            "9007199254740992",
            "1e5",
            "",
            "abc",
            ".",
            " 1 ",
        ] {
            assert!(
                decimal_needs_exact_comparison(unsafe_lexical),
                "{unsafe_lexical}"
            );
        }
        let tiny = format!("0.{}1", "0".repeat(324));
        assert!(decimal_needs_exact_comparison(&tiny));
        assert!(decimal_needs_exact_comparison(&format!("-{tiny}")));
        assert!(!decimal_needs_exact_comparison(&format!(
            "-0.{}",
            "0".repeat(400)
        )));
        // Overflow is already excluded by the significant-digit guard.
        assert!(decimal_needs_exact_comparison(&format!(
            "1{}",
            "0".repeat(309)
        )));
    }

    #[test]
    fn decimal_comparison_binary64_normal_boundary() {
        assert_eq!(f64::MIN_POSITIVE, 2.0_f64.powi(f64::MIN_EXP - 1));
        // Adjacent 15-digit decimal values bracketing 2^-1022. The first normal
        // one is the boundary for this decimal grid; check it and either neighbor.
        for (digits, unsafe_value) in [
            ("222507385850720", true),
            ("222507385850721", false),
            ("222507385850722", false),
        ] {
            let lexical = format!("0.{}{digits}", "0".repeat(307));
            let cached = lexical.parse::<f64>().unwrap();
            assert_eq!(cached < f64::MIN_POSITIVE, unsafe_value);
            for sign in ["", "-"] {
                assert_eq!(
                    decimal_needs_exact_comparison(&format!("{sign}{lexical}")),
                    unsafe_value
                );
            }
        }
    }

    #[test]
    fn decimal_cache_requires_a_round_trip() {
        let tiny = format!("0.{}1", "0".repeat(324));
        let subnormal = format!("0.{}11", "0".repeat(322));
        let zero = format!("0.{}", "0".repeat(400));
        let normal = format!("0.{}222507385850721", "0".repeat(307));
        for (value, expected) in [
            (tiny.as_str(), None),
            (subnormal.as_str(), None),
            ("1.000000000000000001", None),
            (zero.as_str(), Some(0.0)),
            (normal.as_str(), Some(2.22507385850721e-308)),
            ("007.50", Some(7.5)),
            (".1", Some(0.1)),
            ("5.", Some(5.0)),
        ] {
            for sign in ["", "+", "-"] {
                let lexical = format!("{sign}{value}");
                let expected = expected.map(|v| if sign == "-" { -v } else { v });
                let graph = Graph::load_str(
                    &format!("<urn:s> <urn:v> \"{lexical}\"^^<http://www.w3.org/2001/XMLSchema#decimal> ."),
                    "ntriples",
                )
                .unwrap();
                let id = graph.iter_ids().next().unwrap()[2];
                assert_eq!(numeric_cache_value(&lexical, xsd::DECIMAL.as_str()), expected, "{lexical}");
                assert_eq!(graph.numeric_value(id), expected, "{lexical}");
                assert_eq!(graph.exact_numeric_lexical(id).as_deref(), Some(lexical.as_str()));
                assert_eq!(graph.has_decimal_needing_exact_comparison(), expected.is_none());
            }
        }
        // A zero image is the actual value of an underflowing floating-point literal.
        for datatype in [xsd::FLOAT, xsd::DOUBLE] {
            assert_eq!(numeric_cache_value(&tiny, datatype.as_str()), Some(0.0));
        }
    }

    #[test]
    #[allow(deprecated)]
    fn deprecated_decimal_comparison_alias_forwards_memo() {
        let tiny = format!("0.{}1", "0".repeat(324));
        let fresh = Graph::load_str(
            &format!("<urn:s> <urn:v> \"{tiny}\"^^<http://www.w3.org/2001/XMLSchema#decimal> ."),
            "ntriples",
        )
        .unwrap();
        assert!(
            fresh.has_high_precision_decimal(),
            "legacy alias must compute an unknown unsafe memo"
        );
        let mut graph = Graph::load_str("<urn:s> <urn:v> 1.5 .", "turtle").unwrap();
        assert!(!graph.has_high_precision_decimal());
        assert_eq!(
            graph.has_high_precision_decimal(),
            graph.has_decimal_needing_exact_comparison()
        );
        let before = graph.dict.len();
        precision_gate_cost::SCANNED.with(|count| count.set(0));
        graph
            .apply_delta(
                &[[
                    Term::NamedNode(NamedNode::new_unchecked("urn:tiny")),
                    Term::NamedNode(NamedNode::new_unchecked("urn:v")),
                    Term::Literal(Literal::new_typed_literal(tiny, xsd::DECIMAL)),
                ]],
                &[],
            )
            .unwrap();
        // Only the new subject and decimal object are appended; the predicate exists.
        assert_eq!(graph.dict.len(), before + 2);
        assert_eq!(
            precision_gate_cost::SCANNED.with(|count| count.replace(0)),
            2
        );
        assert!(graph.has_high_precision_decimal());
        assert_eq!(
            graph.has_high_precision_decimal(),
            graph.has_decimal_needing_exact_comparison()
        );
    }

    /// sq-lr2ii — `has_decimal_needing_exact_comparison` is the engine's sargable-safety gate:
    /// Decimals with unsafe precision or magnitude miss the cache and set the guard.
    /// Cached integers, floats/doubles, and ordinary decimals do not.
    #[test]
    fn has_decimal_needing_exact_comparison_flags_only_inexact_decimals() {
        let xsd_ = |ty: &str| format!("http://www.w3.org/2001/XMLSchema#{ty}");
        let build = |obj: &str| {
            let nt = format!("<http://ex/s> <http://ex/p> {obj} .\n");
            Graph::load_str(&nt, "ntriples").unwrap()
        };

        // The bug value: 19-sig-digit decimal collapsing onto f64 1.0.
        assert!(build(&format!("\"1.000000000000000001\"^^<{}>", xsd_("decimal"))).has_decimal_needing_exact_comparison());
        // A <1 high-precision decimal.
        assert!(build(&format!("\"0.1234567890123456789\"^^<{}>", xsd_("decimal"))).has_decimal_needing_exact_comparison());

        // NOT flagged: an exactly-representable decimal (<=15 sig digits).
        assert!(!build(&format!("\"1.5\"^^<{}>", xsd_("decimal"))).has_decimal_needing_exact_comparison());
        assert!(!build(&format!("\"123456789012345\"^^<{}>", xsd_("decimal"))).has_decimal_needing_exact_comparison(), "15 sig digits round-trips");
        // NOT flagged: a big integer (constant-side guard's job, not this one).
        assert!(!build(&format!("\"9007199254740993\"^^<{}>", xsd_("integer"))).has_decimal_needing_exact_comparison());
        // NOT flagged: a high-precision double — its value IS its f64.
        assert!(!build(&format!("\"1.000000000000000001\"^^<{}>", xsd_("double"))).has_decimal_needing_exact_comparison());
        // NOT flagged: an empty / non-numeric graph.
        assert!(!build("\"hello\"").has_decimal_needing_exact_comparison());
        assert!(!Graph::new().has_decimal_needing_exact_comparison());
    }

    #[test]
    fn has_decimal_needing_exact_comparison_detects_uncached_exact_values() {
        let huge = "340282366920938463463374607431768211456001";
        for (value, datatype, expected) in [
            (huge.to_owned(), "integer", true),
            (format!("-{huge}"), "integer", true),
            (format!("{huge}.5"), "decimal", true),
            (format!("7.{}", "0".repeat(50)), "decimal", true),
            (huge.to_owned(), "positiveInteger", true),
            (huge.to_owned(), "nonNegativeInteger", true),
            (format!("-{huge}"), "negativeInteger", true),
            (format!("-{huge}"), "nonPositiveInteger", true),
            ("0.1234567890123456789012345678901234567890123".to_owned(), "decimal", true),
            (format!(" {huge}"), "integer", false),
            (format!("{huge}.5"), "integer", false),
            (huge.to_owned(), "byte", false),
            (huge.to_owned(), "negativeInteger", false),
            (huge.to_owned(), "string", false),
            ("NaN".to_owned(), "double", false),
        ] {
            let data = format!("<http://ex/s> <http://ex/p> \"{value}\"^^<http://www.w3.org/2001/XMLSchema#{datatype}> .");
            let graph = Graph::load_str(&data, "ntriples").unwrap();
            let id = graph.iter_ids().next().unwrap()[2];
            assert!(graph.numeric_value(id).is_none(), "fixture must miss the numeric cache");
            assert_eq!(graph.has_decimal_needing_exact_comparison(), expected, "{value}^^{datatype}");
            assert_eq!(graph.has_decimal_needing_exact_comparison(), expected, "memoised {value}^^{datatype}");
        }
    }

    /// sq-lr2ii — the memoised flag must NOT go stale: inserting an f64-inexact
    /// decimal via a delta AFTER the flag was computed as `false` must flip it to `true`.
    #[test]
    fn has_decimal_needing_exact_comparison_memo_survives_delta_insert() {
        let mut g = Graph::load_str("<http://ex/s> <http://ex/p> \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n", "ntriples").unwrap();
        // Compute (and memoise) the flag as false over the integer-only graph.
        assert!(!g.has_decimal_needing_exact_comparison());
        // Insert a high-precision decimal; the memo must be invalidated + recomputed to true.
        let s = Term::NamedNode(NamedNode::new_unchecked("http://ex/s"));
        let p = Term::NamedNode(NamedNode::new_unchecked("http://ex/d"));
        let o = Term::Literal(Literal::new_typed_literal("2.000000000000000003", xsd::DECIMAL));
        g.apply_delta(&[[s, p, o]], &[]).unwrap();
        assert!(g.has_decimal_needing_exact_comparison(), "delta-inserted inexact decimal must flip the memo");
    }

    #[test]
    fn decimal_magnitude_memo_delta_and_reopen() {
        let tiny = format!("0.{}1", "0".repeat(324));
        let mut g = Graph::load_str("<urn:s> <urn:v> 1.5 .", "turtle").unwrap();
        assert!(!g.has_decimal_needing_exact_comparison());
        assert_eq!(
            g.decimal_needs_exact_comparison
                .load(std::sync::atomic::Ordering::Relaxed)
                & 3,
            1
        );
        let object = Term::Literal(Literal::new_typed_literal(tiny, xsd::DECIMAL));
        let triple = [
            Term::NamedNode(NamedNode::new_unchecked("urn:s")),
            Term::NamedNode(NamedNode::new_unchecked("urn:v")),
            object.clone(),
        ];
        let before = g.dict.len();
        precision_gate_cost::SCANNED.with(|count| count.set(0));
        g.apply_delta(&[triple], &[]).unwrap();
        assert_eq!(g.dict.len(), before + 1);
        assert_eq!(
            precision_gate_cost::SCANNED.with(|count| count.replace(0)),
            1
        );
        assert_eq!(
            g.decimal_needs_exact_comparison
                .load(std::sync::atomic::Ordering::Relaxed)
                & 3,
            2
        );
        assert!(g.has_decimal_needing_exact_comparison());
        assert_eq!(g.numeric_value(g.id_of(&object).unwrap()), None);
        #[cfg(feature = "mmap")]
        {
            let directory =
                std::env::temp_dir().join(format!("sparq_decimal_magnitude_{}", std::process::id()));
            std::fs::remove_dir_all(&directory).ok();
            g.save(&directory).unwrap();
            let reopened = Graph::open(&directory).unwrap();
            assert!(
                reopened.has_decimal_needing_exact_comparison(),
                "current caches gain the guard on open"
            );
            assert!(
                reopened.has_decimal_needing_exact_comparison(),
                "memoised result stays true"
            );
            assert_eq!(
                reopened.numeric_value(reopened.id_of(&object).unwrap()),
                None
            );
            drop(reopened);
            std::fs::remove_dir_all(directory).unwrap();
        }
    }

    // #6485: observe the memo itself so an unnecessary rescan fails.
    #[test]
    fn has_decimal_needing_exact_comparison_memo_preserves_unchanged_dictionary() {
        use std::sync::atomic::Ordering::Relaxed;
        for sparse in [false, true] {
            let mut g = Graph::load_str(
                "@prefix : <urn:> . :s :p 7 . :other :p 8 . :s :exact 1.5 .",
                "turtle",
            )
            .unwrap();
            if sparse {
                g.numerics = NumData::Sparse(
                    (1..=g.dict.len() as Id)
                        .filter_map(|id| g.numerics.lookup(id).map(|value| (id, value)))
                        .collect(),
                );
            }
            let triple = |s: &str, value: i32| {
                [
                    Term::NamedNode(NamedNode::new(s).unwrap()),
                    Term::NamedNode(NamedNode::new("urn:p").unwrap()),
                    Term::Literal(Literal::from(value)),
                ]
            };
            let d = g.dict.len();
            assert!(!g.has_decimal_needing_exact_comparison());
            let removed = triple("urn:other", 8);
            g.apply_delta(&[], std::slice::from_ref(&removed)).unwrap();
            assert_eq!(g.len(), 2);
            assert_eq!(
                g.decimal_needs_exact_comparison.load(Relaxed) & 3,
                1,
                "delete, sparse={sparse}"
            );
            let absent = triple("urn:s", 8);
            assert!(absent.iter().all(|term| g.id_of(term).is_some()));
            g.apply_delta(&[], &[absent]).unwrap();
            assert_eq!(g.len(), 2);
            assert_eq!(g.decimal_needs_exact_comparison.load(Relaxed) & 3, 1, "absent delete");
            g.apply_delta(&[removed], &[]).unwrap();
            assert_eq!(g.len(), 3);
            assert_eq!(
                g.decimal_needs_exact_comparison.load(Relaxed) & 3,
                1,
                "known reinsertion"
            );
            g.apply_delta(&[], &[]).unwrap();
            assert_eq!(g.decimal_needs_exact_comparison.load(Relaxed) & 3, 1, "empty delta");
            let inline = triple("urn:s", 999999);
            g.apply_delta(std::slice::from_ref(&inline), &[]).unwrap();
            assert_eq!(g.id_of(&inline[2]), Some(dict::INLINE_BASE + 999999));
            assert_eq!(g.dict.len(), d);
            assert_eq!(g.decimal_needs_exact_comparison.load(Relaxed) & 3, 1, "inline integer");
            assert!(!g.has_decimal_needing_exact_comparison());
        }
    }

    #[test]
    fn has_decimal_needing_exact_comparison_memo_checks_stored_growth() {
        use std::sync::atomic::Ordering::Relaxed;
        for sparse in [false, true] {
            let mut g = Graph::load_str("@prefix : <urn:> . :s :p 7 .", "turtle").unwrap();
            if sparse {
                g.numerics = NumData::Sparse(rustc_hash::FxHashMap::default());
            }
            assert!(!g.has_decimal_needing_exact_comparison());
            for (lexical, datatype, high_precision) in [
                ("1.5", xsd::DECIMAL, false),
                ("007", xsd::INTEGER, false),
                ("2.000000000000000003", xsd::DECIMAL, true),
            ] {
                let d = g.dict.len();
                let triple = [
                    Term::NamedNode(NamedNode::new("urn:s").unwrap()),
                    Term::NamedNode(NamedNode::new("urn:p").unwrap()),
                    Term::Literal(Literal::new_typed_literal(lexical, datatype)),
                ];
                precision_gate_cost::SCANNED.with(|count| count.set(0));
                g.apply_delta(std::slice::from_ref(&triple), &[]).unwrap();
                assert_eq!(g.dict.len(), d + 1, "only the literal is new: {lexical}");
                assert_eq!(
                    precision_gate_cost::SCANNED.with(|count| count.replace(0)),
                    1,
                    "eager suffix: {lexical}"
                );
                let id = g.id_of(&triple[2]).unwrap();
                assert_eq!(g.numeric_value(id).is_none(), high_precision, "{lexical}");
                assert_eq!(g.dict.term(id), triple[2]);
                assert_eq!(
                    g.decimal_needs_exact_comparison.load(Relaxed) & 3,
                    if high_precision { 2 } else { 1 },
                    "growth: {lexical}"
                );
                assert_eq!(g.has_decimal_needing_exact_comparison(), high_precision);
                if high_precision {
                    g.apply_delta(&[], &[triple]).unwrap();
                    assert_eq!(
                        g.decimal_needs_exact_comparison.load(Relaxed) & 3,
                        2,
                        "sticky found"
                    );
                    assert!(g.has_decimal_needing_exact_comparison());
                }
            }
        }
    }

    #[test]
    fn has_decimal_needing_exact_comparison_memo_scans_only_new_ids() {
        for storage in ["dense", "sparse", "compressed"] {
            let mut parent = Graph::load_str("<urn:s> <urn:p> 1.5 .", "turtle").unwrap();
            match storage {
                "sparse" => {
                    parent.numerics = NumData::Sparse(
                        (1..=parent.dict.len() as Id)
                            .filter_map(|id| parent.numerics.lookup(id).map(|v| (id, v)))
                            .collect(),
                    );
                }
                "compressed" => parent = parent.into_compressed(),
                _ => {}
            }
            precision_gate_cost::SCANNED.with(|count| count.set(0));
            assert!(!parent.has_decimal_needing_exact_comparison());
            assert_eq!(
                precision_gate_cost::SCANNED.with(|count| count.replace(0)),
                parent.dict.len(),
                "initial scan: {storage}"
            );
            let mut child = parent.fork();
            assert!(!child.has_decimal_needing_exact_comparison());
            assert!(!child.snapshot().has_decimal_needing_exact_comparison());
            assert_eq!(
                precision_gate_cost::SCANNED.with(|count| count.get()),
                0,
                "forks must inherit the memo: {storage}"
            );
            for i in 0..3 {
                let old_len = child.dict.len();
                let triple = [
                    Term::NamedNode(NamedNode::new(format!("urn:new-subject:{i}")).unwrap()),
                    Term::NamedNode(NamedNode::new(format!("urn:new-predicate:{i}")).unwrap()),
                    Term::Literal(Literal::new_simple_literal(format!("new-value:{i}"))),
                ];
                child.apply_delta(&[triple], &[]).unwrap();
                assert!(!child.has_decimal_needing_exact_comparison());
                assert_eq!(child.dict.len(), old_len + 3);
                assert_eq!(
                    precision_gate_cost::SCANNED.with(|count| count.replace(0)),
                    3,
                    "scan only appended IDs: {storage}, batch {i}"
                );
                assert!(!child.fork().has_decimal_needing_exact_comparison());
                assert!(!parent.has_decimal_needing_exact_comparison());
                assert_eq!(precision_gate_cost::SCANNED.with(|count| count.get()), 0);
            }
            let huge = [
                Term::NamedNode(NamedNode::new_unchecked("urn:s")),
                Term::NamedNode(NamedNode::new_unchecked("urn:p")),
                Term::Literal(Literal::new_typed_literal(
                    "340282366920938463463374607431768211456001",
                    xsd::INTEGER,
                )),
            ];
            child.apply_delta(std::slice::from_ref(&huge), &[]).unwrap();
            assert!(child.has_decimal_needing_exact_comparison());
            assert_eq!(
                precision_gate_cost::SCANNED.with(|count| count.replace(0)),
                1
            );
            let mut unsafe_fork = child.fork();
            assert!(unsafe_fork.has_decimal_needing_exact_comparison());
            unsafe_fork.apply_delta(&[], &[huge]).unwrap();
            unsafe_fork.compact().unwrap();
            assert!(unsafe_fork.has_decimal_needing_exact_comparison());
            assert!(!parent.has_decimal_needing_exact_comparison());
            assert_eq!(precision_gate_cost::SCANNED.with(|count| count.get()), 0);
        }
    }

    #[test]
    fn has_decimal_needing_exact_comparison_memo_fork_compact_isolation() {
        use std::sync::atomic::Ordering::Relaxed;
        let mut parent =
            Graph::load_str("@prefix : <urn:> . :s :p 1.5 . :other :p 7 .", "turtle").unwrap();
        assert!(!parent.has_decimal_needing_exact_comparison());
        let mut child = parent.fork();
        assert!(matches!(&child.numerics, NumData::Forked { .. }));
        assert_eq!(child.decimal_needs_exact_comparison.load(Relaxed) & 3, 1);
        assert!(!child.has_decimal_needing_exact_comparison());
        let d = child.dict.len();
        let removed = [
            Term::NamedNode(NamedNode::new("urn:other").unwrap()),
            Term::NamedNode(NamedNode::new("urn:p").unwrap()),
            Term::Literal(Literal::from(7)),
        ];
        child
            .apply_delta(&[], std::slice::from_ref(&removed))
            .unwrap();
        assert_eq!(child.decimal_needs_exact_comparison.load(Relaxed) & 3, 1);
        assert_eq!(parent.len(), 2);
        assert_eq!(child.len(), 1);
        child.compact().unwrap();
        assert_eq!(child.dict.len(), d);
        assert_eq!(child.decimal_needs_exact_comparison.load(Relaxed) & 3, 1);
        assert!(!child.has_decimal_needing_exact_comparison());
        child.apply_delta(&[removed], &[]).unwrap();
        assert_eq!(child.decimal_needs_exact_comparison.load(Relaxed) & 3, 1);
        let snapshot = child.snapshot();
        assert!(!snapshot.has_decimal_needing_exact_comparison());
        let inexact = [
            Term::NamedNode(NamedNode::new("urn:s").unwrap()),
            Term::NamedNode(NamedNode::new("urn:p").unwrap()),
            Term::Literal(Literal::new_typed_literal(
                "2.000000000000000003",
                xsd::DECIMAL,
            )),
        ];
        parent
            .apply_delta(std::slice::from_ref(&inexact), &[])
            .unwrap();
        assert!(parent.has_decimal_needing_exact_comparison());
        assert!(child.id_of(&inexact[2]).is_none());
        assert!(!child.has_decimal_needing_exact_comparison());
        child
            .apply_delta(std::slice::from_ref(&inexact), &[])
            .unwrap();
        assert_eq!(child.decimal_needs_exact_comparison.load(Relaxed) & 3, 2);
        assert!(child.has_decimal_needing_exact_comparison());
        assert!(snapshot.id_of(&inexact[2]).is_none());
        assert!(!snapshot.has_decimal_needing_exact_comparison());
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn has_decimal_needing_exact_comparison_memo_mapped_wal_precision() {
        use std::sync::atomic::Ordering::Relaxed;
        let dir = std::env::temp_dir().join(format!("sparq_numeric_memo_{}", std::process::id()));
        Graph::load_str("@prefix : <urn:> . :s :p 1.5 . :other :p 7 .", "turtle")
            .unwrap()
            .save(&dir)
            .unwrap();
        let mut g = backing::with_threshold(0, || Graph::open(&dir)).unwrap();
        assert!(matches!(&g.numerics, NumData::Mapped(..)));
        assert!(!g.has_decimal_needing_exact_comparison());
        let d = g.dict.len();
        let removed = [
            Term::NamedNode(NamedNode::new("urn:other").unwrap()),
            Term::NamedNode(NamedNode::new("urn:p").unwrap()),
            Term::Literal(Literal::from(7)),
        ];
        g.apply_delta(&[], &[removed]).unwrap();
        assert_eq!(g.dict.len(), d);
        assert_eq!(g.decimal_needs_exact_comparison.load(Relaxed) & 3, 1);
        let inexact = [
            Term::NamedNode(NamedNode::new("urn:s").unwrap()),
            Term::NamedNode(NamedNode::new("urn:p").unwrap()),
            Term::Literal(Literal::new_typed_literal(
                "2.000000000000000003",
                xsd::DECIMAL,
            )),
        ];
        g.apply_delta(std::slice::from_ref(&inexact), &[]).unwrap();
        assert_eq!(g.decimal_needs_exact_comparison.load(Relaxed) & 3, 2);
        assert_eq!(g.numeric_value(g.id_of(&inexact[2]).unwrap()), None);
        drop(g); // Reopen must obtain the new term and numeric cache through WAL replay.
        let mut reopened = Graph::open(&dir).unwrap();
        assert_eq!(reopened.decimal_needs_exact_comparison.load(Relaxed) & 3, 0);
        assert!(reopened.has_decimal_needing_exact_comparison());
        reopened.apply_delta(&[], &[inexact]).unwrap();
        assert_eq!(reopened.decimal_needs_exact_comparison.load(Relaxed) & 3, 2);
        reopened.compact().unwrap(); // The dictionary retains the now-orphaned decimal.
        assert!(reopened.has_decimal_needing_exact_comparison());
        drop(reopened);
        let final_graph = Graph::open(&dir).unwrap();
        assert!(final_graph.has_decimal_needing_exact_comparison());
        drop(final_graph);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The full sorted term-triple set of a graph (overlay merged), for state comparison.
    fn dump_terms(g: &Graph) -> Vec<(String, String, String)> {
        let scan = g.store.scan(&[None, None, None]);
        let mut v: Vec<(String, String, String)> = scan
            .rows
            .iter()
            .map(|r| {
                let spo = scan.to_spo(r);
                (g.dict.term(spo[0]).to_string(), g.dict.term(spo[1]).to_string(), g.dict.term(spo[2]).to_string())
            })
            .collect();
        v.sort();
        v
    }

    fn term_iri(n: u32, ns: &str) -> Term {
        Term::NamedNode(NamedNode::new_unchecked(format!("http://ex/{ns}{n}")))
    }

    /// DIFFERENTIAL: a random sequence of 200 insert/delete batches applied through the
    /// delta-overlay must yield exactly the same sorted triple set as applying each batch
    /// by full set-ops + rebuild — including across periodic `compact()` calls.
    #[test]
    fn overlay_differential_200_batches() {
        let base_ttl = "@prefix : <http://ex/> . :s0 :p0 :o0 . :s1 :p0 :o1 . :s2 :p1 :o2 .";
        let mut g = Graph::load_str(base_ttl, "turtle").unwrap();
        let mut reference: std::collections::BTreeSet<(String, String, String)> =
            dump_terms(&g).into_iter().collect();

        let mut st = 0xDEADBEEFu32;
        let mut rng = move || {
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            st
        };
        let mk = |r: &mut dyn FnMut() -> u32| -> [Term; 3] {
            // A small term universe so inserts/deletes collide often (the hard cases:
            // re-insert, delete-of-pending-insert, delete-absent, re-insert-of-deleted).
            [term_iri(r() % 30, "s"), term_iri(r() % 5, "p"), term_iri(r() % 40, "o")]
        };
        for batch in 0..200 {
            let n_ins = (rng() % 6) as usize;
            let n_del = (rng() % 6) as usize;
            let inserts: Vec<[Term; 3]> = (0..n_ins).map(|_| mk(&mut rng)).collect();
            let deletes: Vec<[Term; 3]> = (0..n_del).map(|_| mk(&mut rng)).collect();

            // Reference semantics: deletes first, then inserts (SPARQL order).
            for [s, p, o] in &deletes {
                reference.remove(&(s.to_string(), p.to_string(), o.to_string()));
            }
            for [s, p, o] in &inserts {
                reference.insert((s.to_string(), p.to_string(), o.to_string()));
            }
            g.apply_delta(&inserts, &deletes).unwrap();

            if batch % 50 == 49 {
                g.compact().unwrap(); // fold the overlay periodically
                assert!(!g.store.has_overlay());
            }
            let got = dump_terms(&g);
            let want: Vec<(String, String, String)> = reference.iter().cloned().collect();
            assert_eq!(got, want, "state diverged after batch {batch}");
            assert_eq!(g.len(), reference.len(), "len diverged after batch {batch}");
        }
    }

    /// Durability roundtrip: updates on a directory-backed graph are WAL-logged and
    /// replayed on re-open; `compact()` folds them into a new persisted base atomically
    /// and truncates the log; the compacted state re-opens identically.
    #[cfg(feature = "mmap")]
    #[test]
    fn wal_replay_and_compact_roundtrip() {
        let mut nt = String::new();
        for i in 0..2000u32 {
            nt.push_str(&format!("<http://ex/s{}> <http://ex/p{}> <http://ex/o{}> .\n", i % 97, i % 7, i % 311));
        }
        let dir = std::env::temp_dir().join(format!("sparq_wal_rt_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_str(&nt, "ntriples").unwrap().save(&dir).unwrap();

        // Open from disk, apply two update batches (one with a NEW term + a numeric
        // literal — exercising dict append + numeric-cache growth), drop WITHOUT compacting.
        let expected = {
            let mut g = Graph::open(&dir).unwrap();
            let lit = Term::Literal(Literal::new_typed_literal("31250000000", xsd::INTEGER));
            g.apply_delta(
                &[[term_iri(1000, "s"), term_iri(50, "p"), lit.clone()], [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")]],
                &[[term_iri(0, "s"), term_iri(0, "p"), term_iri(0, "o")]],
            )
            .unwrap();
            g.apply_delta(&[], &[[term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")]]).unwrap();
            assert!(g.store.has_overlay());
            // The appended numeric literal must be live in the numeric cache.
            let id = g.id_of(&lit).expect("appended literal must be interned");
            assert_eq!(g.numeric_value(id), Some(31_250_000_000.0));
            dump_terms(&g)
        };
        assert!(dir.join("wal.log").metadata().unwrap().len() > 0, "WAL must persist the batches");

        // Re-open: the WAL replays into the overlay — identical state.
        let mut g2 = Graph::open(&dir).unwrap();
        assert!(g2.store.has_overlay(), "replayed WAL must rebuild the overlay");
        assert_eq!(dump_terms(&g2), expected, "WAL replay must restore the exact state");
        let lit = Term::Literal(Literal::new_typed_literal("31250000000", xsd::INTEGER));
        let id = g2.id_of(&lit).expect("replayed literal must be interned");
        assert_eq!(g2.numeric_value(id), Some(31_250_000_000.0), "numeric cache must cover replayed terms");

        // Compact: overlay folded, base re-persisted atomically, WAL truncated.
        g2.compact().unwrap();
        assert!(!g2.store.has_overlay());
        assert_eq!(dump_terms(&g2), expected);
        assert_eq!(dir.join("wal.log").metadata().unwrap().len(), 0, "compact must truncate the WAL");
        assert!(!staging_path(&dir, "compact-new").exists());
        assert!(!staging_path(&dir, "compact-old").exists());
        drop(g2);

        // The compacted base re-opens to the same state, with nothing left to replay.
        let g3 = Graph::open(&dir).unwrap();
        assert!(!g3.store.has_overlay());
        assert_eq!(dump_terms(&g3), expected);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn wal_record_count_at_and_above_the_encoding_limit() {
        let max = u32::MAX as usize;
        assert_eq!(Wal::record_count(max - 2, 2).unwrap(), u32::MAX);

        for (inserts, deletes, total) in [
            (max - 2, 3, u128::from(u32::MAX) + 1),
            (7, usize::MAX, usize::MAX as u128 + 7),
        ] {
            let err = Wal::record_count(inserts, deletes).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
            assert_eq!(
                err.to_string(),
                format!(
                    "WAL batch refused: the record count is {total}, which does not fit \
                     the on-disk u32 field"
                )
            );
        }
    }

    /// Kill-during-write simulation: a WAL whose trailing BATCH is torn (header, body, or
    /// commit trailer) must replay only the fully-COMMITTED batches and truncate the torn
    /// tail. (review 1593) Each `apply_delta` is one atomic batch frame:
    /// `[magic][n][body_len] <records> [crc][commit]`.
    #[cfg(feature = "mmap")]
    #[test]
    fn wal_torn_batch_replay() {
        let dir = std::env::temp_dir().join(format!("sparq_wal_torn_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_str("<http://ex/s0> <http://ex/p0> <http://ex/o0> .", "ntriples").unwrap().save(&dir).unwrap();

        {
            let mut g = Graph::open(&dir).unwrap();
            g.apply_delta(&[[term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")]], &[]).unwrap();
            g.apply_delta(&[[term_iri(2, "s"), term_iri(2, "p"), term_iri(2, "o")]], &[]).unwrap();
        }
        let wal_path = dir.join("wal.log");
        let full = std::fs::read(&wal_path).unwrap();
        // Length of the FIRST batch frame: 12 (header) + body_len + 12 (crc+commit).
        let body_len = u32::from_le_bytes([full[8], full[9], full[10], full[11]]) as usize;
        let first_batch_len = 12 + body_len + 12;
        assert!(full.len() > first_batch_len, "test needs two batches");

        // (a) Sever the SECOND batch mid-body (a crash before its commit trailer is synced):
        //     the uncommitted batch is discarded WHOLE — never partially applied.
        let torn = &full[..first_batch_len + 14]; // header + a few body bytes, no trailer
        std::fs::write(&wal_path, torn).unwrap();
        let g = Graph::open(&dir).unwrap();
        let got = dump_terms(&g);
        assert_eq!(got.len(), 2, "only the first committed batch replays");
        assert!(got.iter().any(|(s, _, _)| s.contains("s1")));
        assert!(!got.iter().any(|(s, _, _)| s.contains("s2")));
        assert_eq!(std::fs::read(&wal_path).unwrap().len(), first_batch_len, "torn tail truncated to the batch boundary");
        drop(g);

        // (b) Corrupt the FIRST batch's body (flip a byte inside it): the checksum fails, so
        //     the whole batch is rejected and replay stops at the base — never a partial apply.
        let mut corrupt = full[..first_batch_len].to_vec();
        corrupt[14] ^= 0xFF; // a byte inside the first record's body
        std::fs::write(&wal_path, &corrupt).unwrap();
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(dump_terms(&g2).len(), 1, "checksum-failing batch must not apply");
        assert_eq!(std::fs::read(&wal_path).unwrap().len(), 0, "corrupt leading batch truncates the whole log");
        drop(g2);
        let expected: Vec<_> = (0..=1)
            .map(|i| {
                (
                    term_iri(i, "s").to_string(),
                    term_iri(i, "p").to_string(),
                    term_iri(i, "o").to_string(),
                )
            })
            .collect();
        for header_bytes in 0..12 {
            std::fs::write(&wal_path, &full[..first_batch_len + header_bytes]).unwrap();
            let reopened = std::panic::catch_unwind(|| Graph::open(&dir))
                .expect("a header prefix returns an I/O result")
                .unwrap();
            assert_eq!(dump_terms(&reopened), expected);
            assert_eq!(
                std::fs::read(&wal_path).unwrap().as_slice(),
                &full[..first_batch_len]
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (review 1593) A MULTI-record batch must be atomic: if a crash severs the
    /// batch after some of its records are on disk but before the commit trailer, NONE of the
    /// batch's records may be applied (the pre-fix per-record WAL would apply a prefix).
    #[cfg(feature = "mmap")]
    #[test]
    fn wal_torn_multi_record_batch_is_all_or_nothing() {
        let dir = std::env::temp_dir().join(format!("sparq_wal_multi_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_str("<http://ex/s0> <http://ex/p0> <http://ex/o0> .", "ntriples").unwrap().save(&dir).unwrap();
        {
            let mut g = Graph::open(&dir).unwrap();
            // ONE batch of three inserts.
            let ins: Vec<[Term; 3]> = (1..=3)
                .map(|i| [term_iri(i, "s"), term_iri(i, "p"), term_iri(i, "o")])
                .collect();
            g.apply_delta(&ins, &[]).unwrap();
        }
        let wal_path = dir.join("wal.log");
        let full = std::fs::read(&wal_path).unwrap();
        let body_len = u32::from_le_bytes([full[8], full[9], full[10], full[11]]) as usize;
        // Drop the commit trailer (last 12 bytes) AND part of the last record — a torn append
        // with two of the three records' bytes present but no commit point.
        let torn = &full[..12 + body_len - 5]; // header + most of the body, no trailer
        std::fs::write(&wal_path, torn).unwrap();
        let g = Graph::open(&dir).unwrap();
        // NONE of the three records may have applied — only the base triple remains.
        assert_eq!(dump_terms(&g).len(), 1, "uncommitted multi-record batch must apply nothing");
        assert_eq!(std::fs::read(&wal_path).unwrap().len(), 0, "the torn batch is the whole log → truncated empty");
        std::fs::remove_dir_all(&dir).ok();
    }

    // (sq-ycle) ---- atomic multi-op UPDATE redo journal (`txn.log`) -----------------

    /// A unique temp dir per test (pid + a process-local counter) so the journal tests never
    /// collide when run in parallel; cleaned with `remove_dir_all` at the end of each test.
    #[cfg(feature = "mmap")]
    fn txn_tmp_dir(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static CTR: AtomicU64 = AtomicU64::new(0);
        let n = CTR.fetch_add(1, Ordering::Relaxed);
        std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("sparq_txn_{tag}_{}_{n}", std::process::id()))
    }

    /// (sq-ycle) The slot ids a store's manifest declares, in manifest order — what an
    /// `open` will try to open, and what recovery reconciles a candidate sub-tree against.
    #[cfg(feature = "mmap")]
    fn declared_manifest_slots(dir: &std::path::Path) -> Vec<u32> {
        read_named_manifest(dir)
            .expect("the manifest reads")
            .expect("the store has a manifest")
            .entries
            .iter()
            .map(|(slot, _)| *slot)
            .collect()
    }

    /// A graph is directory-backed when it, or any named graph under it, was opened from a
    /// directory: an in-memory graph holding such a named graph counts too.
    #[cfg(feature = "mmap")]
    #[test]
    fn directory_backing_covers_named_graphs() {
        let dir = txn_tmp_dir("backed");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_str("<http://ex/s> <http://ex/p> <http://ex/o> .", "ntriples")
            .unwrap()
            .save(&dir)
            .unwrap();
        let mut g = Graph::load_str("", "ntriples").unwrap();
        assert!(!g.is_directory_backed());
        assert!(Graph::open(&dir).unwrap().is_directory_backed());
        g.push_named(named("child"), Graph::open(&dir).unwrap());
        assert!(g.is_directory_backed(), "a durable named graph makes the dataset durable");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn an_interrupted_named_drop_is_resolved_by_the_manifest_not_by_which_sibling_survived() {
        let dir = txn_tmp_dir("drop-reconcile");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .\n\
             <http://ex/n1> <http://ex/p> <http://ex/o1> <http://ex/g1> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let named_dir = dir.join(NAMED_SUBDIR);
        // Build the post-drop (one-survivor) sub-tree as `named.drop-new` and move `named/`
        // aside as `named.drop-old`: the exact on-disk state of a crash between the two renames,
        // with the manifest still naming the PRE-drop set of two.
        let one = staging_sibling(&named_dir, "drop-new");
        let scratch = dir.with_file_name("drop-scratch");
        std::fs::remove_dir_all(&scratch).ok();
        std::fs::create_dir_all(&one).unwrap();
        Graph::load_dataset("<http://ex/n1> <http://ex/p> <http://ex/o1> .", "nquads")
            .unwrap()
            .save(&scratch)
            .unwrap();
        write_store_marker(&scratch, Role::Child).unwrap();
        std::fs::rename(&scratch, one.join("0")).unwrap();
        mark_staging(
            &one,
            "drop-new",
            &read_marker(&dir).unwrap().unwrap().id.unwrap(),
        )
        .unwrap();
        std::fs::rename(&named_dir, staging_sibling(&named_dir, "drop-old")).unwrap();
        mark_staging(
            &staging_sibling(&named_dir, "drop-old"),
            "drop-old",
            &read_marker(&dir).unwrap().unwrap().id.unwrap(),
        )
        .unwrap();
        assert_eq!(
            declared_manifest_slots(&dir),
            vec![0, 1],
            "the manifest is the pre-drop one"
        );

        // The manifest names two graphs, so the two-slot `drop-old` is the sub-tree it describes.
        let g = Graph::open(&dir).expect("the store opens: the drop is rolled back, not completed");
        let mut names: Vec<String> = g.named.iter().map(|(n, _)| n.to_string()).collect();
        names.sort();
        assert_eq!(
            names,
            vec!["<http://ex/g0>".to_string(), "<http://ex/g1>".to_string()],
            "both pre-drop graphs are back"
        );
        drop(g);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn an_unreconcilable_named_drop_refuses_the_open_and_keeps_both_siblings() {
        let dir = txn_tmp_dir("drop-stuck");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let named_dir = dir.join(NAMED_SUBDIR);
        let old = staging_sibling(&named_dir, "drop-old");
        let new = staging_sibling(&named_dir, "drop-new");
        // The manifest names one graph; `drop-old` has none and `drop-new` has two.
        std::fs::rename(&named_dir, &old).unwrap();
        std::fs::remove_dir_all(old.join("0")).unwrap();
        std::fs::create_dir_all(new.join("0")).unwrap();
        std::fs::create_dir_all(new.join("1")).unwrap();
        mark_staging(
            &old,
            "drop-old",
            &read_marker(&dir).unwrap().unwrap().id.unwrap(),
        )
        .unwrap();
        mark_staging(
            &new,
            "drop-new",
            &read_marker(&dir).unwrap().unwrap().id.unwrap(),
        )
        .unwrap();
        match Graph::open(&dir) {
            Ok(_) => panic!("an unreconcilable interrupted drop must refuse the open"),
            Err(e) => assert!(
                e.to_string().contains("cannot be reconciled"),
                "unexpected error: {}",
                e
            ),
        }
        assert!(
            old.exists() && new.exists(),
            "both candidates are kept for a manual recovery"
        );
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&old).ok();
        std::fs::remove_dir_all(&new).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_journal_frame_is_refused_on_a_store_with_no_format_marker() {
        let dir = txn_tmp_dir("legacy-dict");
        std::fs::remove_dir_all(&dir).ok();
        let seed = Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap();
        seed.save(&dir).unwrap();
        // Construct a legacy single-file dictionary fixture.
        seed.dict.save(&dir.join("dict.bin")).unwrap();
        std::fs::remove_file(dir.join("dict-meta.bin")).unwrap();
        let mut g = Graph::open(&dir).expect("such a store still OPENS: reads are unaffected");
        let err = g
            .commit_txn_ops(&[TxnOp::Insert {
                slot: None,
                triple: [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")],
            }])
            .expect_err("an atomic UPDATE on an unmarkable store is refused");
        assert!(
            err.contains("legacy single-file dict.bin"),
            "unexpected error: {}",
            err
        );
        assert!(
            std::fs::metadata(TxnJournal::path(&dir))
                .map(|m| m.len())
                .unwrap_or(0)
                == 0,
            "the refused frame wrote no bytes"
        );
        drop(g);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_graph_that_lost_its_log_refuses_creates_and_batch_drops() {
        let dir = txn_tmp_dir("logless");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        // Inject a failed swap rename after the log is released.
        let blocker = staging_sibling(&dir, "compact-old");
        std::fs::write(&blocker, b"not a directory").unwrap();
        let t = [term_iri(3, "s"), term_iri(3, "p"), term_iri(3, "o")];
        g.apply_delta(std::slice::from_ref(&t), &[]).unwrap();
        g.compact()
            .expect_err("the swap fails after the log is released");
        assert!(g.wal.is_durable());
        assert!(!g.is_frozen());
        g.wal = WriteState::Poisoned;

        let create = g.ensure_named(&named("g-new"));
        assert!(
            create.is_err(),
            "a named-graph create is refused, not served in memory"
        );
        assert_eq!(
            g.named.iter().filter(|(n, _)| *n == named("g-new")).count(),
            0,
            "no in-memory child was attached"
        );
        assert!(
            g.drop_all_named_durable().is_err(),
            "a batch drop is refused rather than clearing the set in memory"
        );
        assert_eq!(
            g.named.len(),
            1,
            "the named set is untouched by the refusal"
        );
        assert!(
            g.apply_delta(
                &[[term_iri(4, "s"), term_iri(4, "p"), term_iri(4, "o")]],
                &[]
            )
            .is_err(),
            "a plain delta is refused too"
        );
        drop(g);
        std::fs::remove_file(&blocker).ok();

        // Check refused write state independently of shared poison and generations.
        let mut lone = Graph::open(&dir).unwrap();
        lone.wal = WriteState::Poisoned;
        assert!(
            !lone.txn_poisoned(),
            "the tree is NOT poisoned: only the write state is"
        );
        assert_eq!(
            lone.generation,
            lone.tree.generation(),
            "and the generation still matches"
        );
        assert!(
            lone.ensure_named(&named("g-lone")).is_err(),
            "a create is refused by the state alone"
        );
        assert!(
            lone.drop_all_named_durable().is_err(),
            "a batch drop is refused by the state alone"
        );
        assert!(
            lone.clear_default_durable().is_err(),
            "a durable clear is refused by the state alone"
        );
        assert!(
            lone.apply_delta(
                &[[term_iri(5, "s"), term_iri(5, "p"), term_iri(5, "o")]],
                &[]
            )
            .is_err(),
            "a delta is refused by the state alone"
        );
        assert!(
            lone.compact().is_err(),
            "a compaction is refused by the state alone"
        );
        assert!(
            lone.vacuum().is_err(),
            "a vacuum is refused by the state alone"
        );
        drop(lone);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_compaction_that_fails_to_stage_can_be_retried_without_losing_the_batch() {
        let dir = txn_tmp_dir("compact-retry");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        let t = [term_iri(5, "s"), term_iri(5, "p"), term_iri(5, "o")];
        g.apply_delta(std::slice::from_ref(&t), &[]).unwrap();
        let blocker = staging_sibling(&dir, "compact-new");
        std::fs::write(&blocker, b"not a directory").unwrap();
        g.compact().expect_err("staging fails");
        std::fs::remove_file(&blocker).unwrap();
        // The retry must do the work, not skip it.
        g.compact().expect("the retry compacts");
        drop(g);
        let reopened = Graph::open(&dir).unwrap();
        assert_eq!(
            reopened.len(),
            2,
            "the acknowledged insert survived the failed compaction and its retry"
        );
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn an_external_build_replaces_an_inactive_checkpointed_store_under_its_lock() {
        let dir = txn_tmp_dir("ext-dest");
        Graph::new().save(&dir).unwrap();
        let held = Graph::open(&dir).unwrap();
        let data = b"<http://ex/new> <http://ex/p> <http://ex/o> .\n";
        assert!(Graph::build_external(&data[..], "ntriples", &dir, 64).is_err());
        drop(held);
        Graph::build_external(&data[..], "ntriples", &dir, 64).unwrap();
        assert_eq!(Graph::open(&dir).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
    #[cfg(feature = "mmap")]
    #[test]
    fn a_triple_that_could_not_be_replayed_is_refused_before_it_is_logged() {
        let dir = txn_tmp_dir("bad-position");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        let literal_predicate = [
            term_iri(6, "s"),
            Term::Literal(oxrdf::Literal::new_simple_literal("not a predicate")),
            term_iri(6, "o"),
        ];
        let err = g
            .apply_delta(std::slice::from_ref(&literal_predicate), &[])
            .expect_err("a literal predicate is refused");
        assert!(
            err.contains("not a valid RDF predicate"),
            "unexpected error: {}",
            err
        );
        assert_eq!(
            g.len(),
            1,
            "the refused triple did not reach the in-memory image either"
        );
        assert_eq!(
            std::fs::metadata(dir.join("wal.log")).unwrap().len(),
            0,
            "nothing was written to the log"
        );
        drop(g);
        assert_eq!(
            Graph::open(&dir).unwrap().len(),
            1,
            "and nothing is replayed"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_committed_wal_batch_that_cannot_be_read_back_is_an_error_not_a_truncation() {
        let dir = txn_tmp_dir("wal-hostile");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        let record = {
            let mut body = Vec::new();
            Wal::push_record(
                &mut body,
                Wal::INSERT,
                &[term_iri(7, "s"), term_iri(7, "p"), term_iri(7, "o")],
            )
            .unwrap();
            body
        };
        let frame = |n_records: u32, body: &[u8]| -> Vec<u8> {
            let mut buf = Vec::new();
            buf.extend_from_slice(&Wal::BATCH_MAGIC.to_le_bytes());
            buf.extend_from_slice(&n_records.to_le_bytes());
            buf.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
            buf.extend_from_slice(body);
            let crc = Wal::checksum(&buf);
            buf.extend_from_slice(&crc.to_le_bytes());
            buf.extend_from_slice(&Wal::COMMIT_MARKER.to_le_bytes());
            buf
        };
        let mut unknown_opcode = record.clone();
        unknown_opcode[0] = 9;
        let mut trailing = record.clone();
        trailing.extend_from_slice(b"junk!");
        for (what, bytes, expect) in [
            (
                "an oversized record count",
                frame(u32::MAX, &record),
                "more than its",
            ),
            ("an unknown opcode", frame(1, &unknown_opcode), "opcode 9"),
            (
                "trailing body bytes",
                frame(1, &trailing),
                "byte(s) follow the last record",
            ),
        ] {
            std::fs::write(dir.join("wal.log"), &bytes).unwrap();
            match Graph::open(&dir) {
                Ok(_) => panic!("{} must not open", what),
                Err(e) => assert!(
                    e.to_string().contains(expect),
                    "{}: unexpected error: {}",
                    what,
                    e
                ),
            }
            assert_eq!(
                std::fs::read(dir.join("wal.log")).unwrap(),
                bytes,
                "{}: the committed batch was truncated instead of reported",
                what
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Staging provenance distinguishes stores even when their names are not UTF-8.
    #[cfg(all(feature = "mmap", unix))]
    #[test]
    fn non_utf8_store_names_use_recorded_staging_provenance() {
        use std::os::unix::ffi::OsStrExt;
        let base = txn_tmp_dir("nonutf8");
        std::fs::remove_dir_all(&base).ok();
        std::fs::create_dir_all(&base).unwrap();
        let name = std::ffi::OsStr::from_bytes(b"bad\xff.compact-old");
        let dir = base.join(name);
        Graph::load_dataset("<http://ex/s> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        assert_eq!(Graph::open(&dir).unwrap().len(), 1);
        let id = read_marker(&dir).unwrap().unwrap().id.unwrap();
        mark_staging(&dir, "compact-old", &id).unwrap();
        let before = std::fs::read(dir.join("dict-meta.bin")).unwrap();
        let err = Graph::open(&dir)
            .err()
            .expect("recorded staging is refused");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(dir.join(STAGING_MARKER).is_file());
        assert_eq!(std::fs::read(dir.join("dict-meta.bin")).unwrap(), before);
        std::fs::remove_dir_all(&base).ok();
    }

    /// Legacy stem-based staging requires explicit owner-confirmed adoption.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_legacy_stem_named_staging_sibling_is_never_adopted_without_being_asked() {
        let base = txn_tmp_dir("legacy-stem");
        std::fs::remove_dir_all(&base).ok();
        std::fs::create_dir_all(&base).unwrap();
        let dir = base.join("data.a");
        let scratch = base.join("scratch");
        Graph::load_dataset("<http://ex/kept> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&scratch)
            .unwrap();
        // Construct a missing root with a recorded legacy staging sibling.
        let legacy = dir.with_extension("compact-new");
        std::fs::rename(&scratch, &legacy).unwrap();
        assert!(!dir.exists());
        match Graph::open(&dir) {
            Ok(_) => panic!("a stem-named sibling must not be adopted silently"),
            Err(e) => {
                let msg = e.to_string();
                assert!(
                    msg.contains("data.compact-new"),
                    "the error names the sibling: {}",
                    msg
                );
                assert!(msg.contains("no staging record"), "{msg}");
            }
        }
        assert!(legacy.exists(), "the sibling is left where it is");
        Graph::adopt_legacy_staging(&dir).expect("the explicit call finishes the swap");
        assert_eq!(
            Graph::open(&dir).unwrap().len(),
            1,
            "the store is recovered"
        );
        std::fs::remove_dir_all(&base).ok();
    }

    // Windows refuses to rename a directory while files inside it are open, so this base swap
    // cannot happen there.
    #[cfg(unix)]
    #[cfg(feature = "mmap")]
    #[test]
    fn a_child_detached_from_its_parent_refuses_writes_once_the_parent_swaps_its_base() {
        let dir = txn_tmp_dir("detached-child");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut parent = Graph::open(&dir).unwrap();
        let (_, mut child) = parent.pop_named().expect("one named graph");
        let t = [term_iri(8, "s"), term_iri(8, "p"), term_iri(8, "o")];
        child
            .apply_delta(std::slice::from_ref(&t), &[])
            .expect("the detached child is writable until the parent moves the ground");
        parent
            .vacuum()
            .expect("the parent rewrites its whole directory");
        let t2 = [term_iri(9, "s"), term_iri(9, "p"), term_iri(9, "o")];
        let err = child
            .apply_delta(std::slice::from_ref(&t2), &[])
            .expect_err("the child's directory is gone: the write is refused, not acknowledged");
        assert!(
            err.contains("is stale at layout generation"),
            "unexpected error: {}",
            err
        );
        drop(child);
        drop(parent);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[cfg(feature = "mmap")]
    #[test]
    fn a_child_detached_from_its_parent_keeps_acknowledged_writes_when_a_base_swap_fails() {
        let dir = txn_tmp_dir("detached-child-failed-swap");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        // Small files are read into owned memory and closed at open; force the mapped
        // backing so the open files this scenario depends on stay open on Windows.
        let mut parent = backing::with_threshold(0, || Graph::open(&dir)).unwrap();
        let (_, mut child) = parent.pop_named().expect("one named graph");
        let t = [term_iri(8, "s"), term_iri(8, "p"), term_iri(8, "o")];
        child
            .apply_delta(std::slice::from_ref(&t), &[])
            .expect("the detached child's write is acknowledged");
        assert!(
            parent.vacuum().is_err(),
            "the detached child's open files prevent the directory rename on Windows"
        );
        drop(child);
        drop(parent);
        let reopened = Graph::open(&dir).unwrap();
        assert_eq!(
            dump_terms(&reopened),
            vec![(
                "<http://ex/base>".into(),
                "<http://ex/p>".into(),
                "<http://ex/o>".into(),
            )]
        );
        assert_eq!(
            dump_terms(
                reopened
                    .named_graph(&named("g0"))
                    .expect("the named graph survives")
            ),
            vec![
                (
                    "<http://ex/n0>".into(),
                    "<http://ex/p>".into(),
                    "<http://ex/o0>".into(),
                ),
                (
                    "<http://ex/s8>".into(),
                    "<http://ex/p8>".into(),
                    "<http://ex/o8>".into(),
                ),
            ]
        );
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Restore recovers an interrupted swap before replacing the store.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_restore_after_an_interrupted_swap_recovers_the_store_instead_of_deleting_it() {
        let dir = txn_tmp_dir("restore-heal");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/kept> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        // The state of a crash between the two renames: `dir` gone, the old base aside.
        let old = staging_sibling(&dir, "compact-old");
        std::fs::rename(&dir, &old).unwrap();
        let id = read_marker(&old).unwrap().unwrap().id.unwrap();
        mark_staging(&old, "compact-old", &id).unwrap();
        let fresh =
            Graph::load_dataset("<http://ex/new> <http://ex/p> <http://ex/o> .", "nquads").unwrap();
        let restored = Graph::restore_into_durable(&dir, fresh)
            .expect("the restore heals the interrupted swap and then replaces the store");
        assert_eq!(
            restored.len(),
            1,
            "the restored image is the one that was asked for"
        );
        drop(restored);
        assert!(
            !old.exists(),
            "the recovered sibling is consumed, not left behind"
        );
        assert_eq!(
            Graph::open(&dir).unwrap().len(),
            1,
            "and the store at the canonical path is readable"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_directory_inside_a_store_cannot_be_claimed_as_a_store_of_its_own() {
        let dir = txn_tmp_dir("inside-store");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        assert_eq!(
            read_store_marker(&dir).unwrap(),
            Some(Role::Root),
            "the store is marked as a root"
        );
        assert_eq!(
            read_store_marker(&dir.join(NAMED_SUBDIR).join("0")).unwrap(),
            Some(Role::Child),
            "its named graph is marked as a child"
        );
        // An existing named slot, a path that does not exist yet, and the `named/` container
        // itself are all inside the store.
        for inside in [
            dir.join(NAMED_SUBDIR).join("0"),
            dir.join(NAMED_SUBDIR).join("7"),
            dir.join("scratch"),
        ] {
            match Graph::open(&inside) {
                Ok(_) => panic!("{} must not open as a store of its own", inside.display()),
                Err(e) => assert!(
                    e.to_string().contains("is inside the graph store at"),
                    "{}",
                    e
                ),
            }
            let err = Graph::load_str("<http://ex/s> <http://ex/p> <http://ex/o> .", "ntriples")
                .unwrap()
                .save(&inside)
                .expect_err("and must not be saved to as a store of its own");
            assert!(
                err.to_string().contains("is inside the graph store at"),
                "{}",
                err
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_root_marked_store_in_a_named_slot_is_refused_rather_than_adopted() {
        let dir = txn_tmp_dir("nested-root");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let slot = dir.join(NAMED_SUBDIR).join("0");
        write_store_marker(&slot, Role::Root).unwrap();
        match Graph::open(&dir) {
            Ok(_) => panic!("a root-marked slot must not be adopted as a named graph"),
            Err(e) => assert!(
                e.to_string().contains("not a named graph directory"),
                "unexpected error: {}",
                e
            ),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_destination_holding_another_store_says_so() {
        let base = txn_tmp_dir("foreign-store");
        std::fs::remove_dir_all(&base).ok();
        let inner = base.join("inner");
        Graph::load_dataset("<http://ex/s> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&inner)
            .unwrap();
        let err = Graph::load_dataset("<http://ex/a> <http://ex/b> <http://ex/c> .", "nquads")
            .unwrap()
            .save(&base)
            .expect_err("a destination holding another store is refused");
        assert!(
            err.to_string().contains("holds another graph store"),
            "unexpected error: {}",
            err
        );
        std::fs::remove_dir_all(&base).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn an_interrupted_named_drop_removes_no_candidate_until_one_agrees() {
        let dir = txn_tmp_dir("drop-no-removal");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .\n\
             <http://ex/n1> <http://ex/p> <http://ex/o1> <http://ex/g1> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let named_dir = dir.join(NAMED_SUBDIR);
        assert_eq!(
            declared_manifest_slots(&dir),
            vec![0, 1],
            "the manifest names two slots"
        );
        // Neither candidate contains the complete declared slot set.
        let old_dir = staging_sibling(&named_dir, "drop-old");
        copy_tree(&named_dir, &old_dir).unwrap();
        mark_staging(
            &old_dir,
            "drop-old",
            &read_marker(&dir).unwrap().unwrap().id.unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(old_dir.join("2")).unwrap();
        std::fs::remove_dir_all(named_dir.join("1")).unwrap();

        let e = match Graph::open(&dir) {
            Ok(_) => panic!("neither candidate matches the manifest: the open must be refused"),
            Err(e) => e,
        };
        assert!(
            e.to_string().contains("cannot be reconciled automatically"),
            "unexpected error: {}",
            e
        );
        // EVERY candidate is still on disk: nothing was removed on the way to the refusal.
        assert!(named_dir.join("0").is_dir(), "named/ must not be removed");
        assert!(
            old_dir.join("0").is_dir() && old_dir.join("2").is_dir(),
            "drop-old must not be removed"
        );
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&old_dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_manifest_is_not_published_when_what_it_names_cannot_be_made_durable() {
        let dir = txn_tmp_dir("barrier");
        std::fs::remove_dir_all(&dir).ok();
        let named_dir = dir.join(NAMED_SUBDIR);
        let slot = named_dir.join("0");
        std::fs::create_dir_all(&named_dir).unwrap();
        let entries = vec![(0u32, named("g0"))];
        // Publication requires every declared child to be present.
        let e = publish_named_manifest(&dir, &[&slot], &entries, 1)
            .expect_err("the barrier fails, so the publish must not happen");
        assert_eq!(
            e.kind(),
            std::io::ErrorKind::NotFound,
            "unexpected error: {}",
            e
        );
        assert!(
            !dir.join(NAMED_MANIFEST).exists(),
            "no manifest may be published once the barrier has failed"
        );
        // Publication succeeds after the declared child is available.
        std::fs::create_dir_all(&slot).unwrap();
        publish_named_manifest(&dir, &[&slot], &entries, 1).expect("a syncable tree publishes");
        assert_eq!(declared_manifest_slots(&dir), vec![0]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn dropped_named_data_never_returns_under_a_graph_created_afterwards() {
        let dir = txn_tmp_dir("slot-reuse");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/secret> <http://ex/p> <http://ex/o> <http://ex/gone> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let named_dir = dir.join(NAMED_SUBDIR);
        let keep = dir.with_file_name("slot-residue");
        std::fs::remove_dir_all(&keep).ok();
        copy_tree(&named_dir.join("0"), &keep).unwrap();
        {
            let mut g = Graph::open(&dir).unwrap();
            g.drop_all_named_durable().unwrap();
        }
        // The residue a failed/interrupted cleanup leaves: slot 0 back on disk, triples and all.
        copy_tree(&keep, &named_dir.join("0")).unwrap();
        {
            let mut g = Graph::open(&dir).unwrap();
            assert!(
                g.named.is_empty(),
                "the manifest names nothing, so the orphan is not opened"
            );
            let i = g.ensure_named(&named("fresh")).unwrap();
            assert_eq!(g.named[i].1.len(), 0, "the new graph starts empty");
            assert!(
                g.named[i].1.wal.dir().unwrap() != named_dir.join("0"),
                "the new graph must not be put in the dropped graph's slot"
            );
        }
        let reopened = Graph::open(&dir).unwrap();
        assert_eq!(
            reopened.named.len(),
            1,
            "one named graph: the one just created"
        );
        assert_eq!(reopened.named[0].0, named("fresh"));
        assert_eq!(
            reopened.named[0].1.len(),
            0,
            "and the dropped graph's triples do not come back under its name"
        );
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&keep).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_named_drop_that_cannot_remove_its_directories_is_an_error_not_a_success() {
        let dir = txn_tmp_dir("drop-cleanup-fails");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        // Construct an in-memory attachment and an invalid named container.
        g.push_named(named("mem"), Graph::from_parts(Dict::new(), Vec::new()));
        std::fs::write(dir.join(NAMED_SUBDIR), b"not a directory").unwrap();
        let e = g
            .drop_all_named_durable()
            .expect_err("the sub-tree is still on disk, so the drop must not report success");
        assert!(
            e.contains("frozen until it is reopened"),
            "unexpected error: {}",
            e
        );
        let t = [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")];
        assert!(
            g.apply_delta(std::slice::from_ref(&t), &[]).is_err(),
            "a write after a drop that failed part-way must be refused"
        );
        drop(g);
        std::fs::remove_file(dir.join(NAMED_SUBDIR)).ok();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_root_with_children_compacts_in_one_swap_and_stays_writable() {
        for children in 1..=2u32 {
            let dir = txn_tmp_dir(&format!("compact-tree-{children}"));
            std::fs::remove_dir_all(&dir).ok();
            let mut dataset = String::from("<http://ex/base> <http://ex/p> <http://ex/o> .\n");
            for c in 0..children {
                dataset.push_str(&format!(
                    "<http://ex/n{c}> <http://ex/p> <http://ex/o{c}> <http://ex/g{c}> .\n"
                ));
            }
            Graph::load_dataset(&dataset, "nquads")
                .unwrap()
                .save(&dir)
                .unwrap();
            let mut g = Graph::open(&dir).unwrap();
            // Pending work in the root AND in every child, so the compaction has something to
            // fold everywhere.
            let t = [term_iri(7, "s"), term_iri(7, "p"), term_iri(7, "o")];
            g.apply_delta(std::slice::from_ref(&t), &[]).unwrap();
            for c in 0..children {
                g.apply_delta_nquads(
                    &format!(
                        "<http://ex/extra{c}> <http://ex/p> <http://ex/o> <http://ex/g{c}> .\n"
                    ),
                    "",
                )
                .unwrap();
            }
            g.compact().expect("the whole tree compacts in one swap");
            // And the writer carries on: the root and every child are still writable.
            let t2 = [term_iri(8, "s"), term_iri(8, "p"), term_iri(8, "o")];
            g.apply_delta(std::slice::from_ref(&t2), &[])
                .expect("the root is writable after compacting its own tree");
            for c in 0..children {
                g.apply_delta_nquads(
                    &format!(
                        "<http://ex/after{c}> <http://ex/p> <http://ex/o> <http://ex/g{c}> .\n"
                    ),
                    "",
                )
                .unwrap_or_else(|e| panic!("child g{c} is writable after the compaction: {e}"));
            }
            assert_eq!(
                g.len(),
                3,
                "the root holds its base triple and both later ones"
            );
            for c in 0..children {
                assert_eq!(
                    g.named_graph(&named(&format!("g{c}"))).map(|s| s.len()),
                    Some(3),
                    "child g{c} holds its base triple and both later ones"
                );
            }
            drop(g);
            // All of it survives the reopen.
            let reopened = Graph::open(&dir).unwrap();
            assert_eq!(reopened.len(), 3);
            for c in 0..children {
                assert_eq!(
                    reopened
                        .named_graph(&named(&format!("g{c}")))
                        .map(|s| s.len()),
                    Some(3)
                );
            }
            drop(reopened);
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    // Windows refuses to rename a directory while files inside it are open, so this base swap
    // cannot happen there.
    #[cfg(unix)]
    #[cfg(feature = "mmap")]
    #[test]
    fn a_write_cannot_overtake_a_base_swap_that_holds_the_writer_permit() {
        let dir = txn_tmp_dir("permit");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut parent = Graph::open(&dir).unwrap();
        let (_, mut child) = parent.pop_named().expect("one named graph");
        let tree = std::sync::Arc::clone(&parent.tree);
        // Hold the permit, then start the writer: it blocks before its first check.
        let permit = tree.write_permit();
        let started = std::sync::Arc::new(std::sync::Barrier::new(2));
        let writer_started = std::sync::Arc::clone(&started);
        let writer = std::thread::spawn(move || {
            let t = [term_iri(9, "s"), term_iri(9, "p"), term_iri(9, "o")];
            writer_started.wait();
            child.apply_delta(std::slice::from_ref(&t), &[])
        });
        started.wait();
        // The vacuum replaces the whole store directory, including the child's log, while the
        // writer is held outside the permit. (The permit is reentrant, so the vacuum's own take
        // succeeds on this thread.)
        parent
            .vacuum()
            .expect("the parent rewrites its whole directory");
        drop(permit);
        let refused = writer.join().expect("the writer thread does not panic");
        let e = refused.expect_err("a write that lands after the swap must be refused");
        assert!(
            e.contains("is stale at layout generation"),
            "unexpected error: {}",
            e
        );
        drop(parent);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Copies a directory tree for recovery fixtures.
    #[cfg(feature = "mmap")]
    pub(super) fn copy_tree(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy_tree(&entry.path(), &target)?;
            } else {
                std::fs::copy(entry.path(), &target)?;
            }
        }
        Ok(())
    }

    /// (sq-ycle) The named-graph term used by the journal tests.
    #[cfg(feature = "mmap")]
    fn named(n: &str) -> Term {
        Term::NamedNode(NamedNode::new_unchecked(format!("http://ex/{n}")))
    }

    /// (sq-ycle) The single named-graph triple the torn-tail test starts with.
    #[cfg(feature = "mmap")]
    fn base_named() -> Vec<(String, String, String)> {
        vec![(
            "<http://ex/n0>".into(),
            "<http://ex/p>".into(),
            "<http://ex/o0>".into(),
        )]
    }

    /// (sq-ycle) Build one well-formed journal frame: `magic`, a record count, a body,
    /// and the checksum + commit marker trailer the reader requires. Used by the format and
    /// malformed-frame tests, which need bytes a correct reader would otherwise accept.
    #[cfg(feature = "mmap")]
    fn txn_frame(magic: u32, n_records: u32, body: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&magic.to_le_bytes());
        buf.extend_from_slice(&n_records.to_le_bytes());
        buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
        buf.extend_from_slice(body);
        let crc = Wal::checksum(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&Wal::COMMIT_MARKER.to_le_bytes());
        buf
    }

    /// One journal record body: `[op][slot]` plus, for a data op, the triple as a
    /// length-prefixed N-Triples line.
    #[cfg(feature = "mmap")]
    fn txn_record(op: u8, line: Option<&str>) -> Vec<u8> {
        let mut body = vec![op, 2u8]; // slot kind 2 = the default graph
        if let Some(l) = line {
            body.extend_from_slice(&(l.len() as u32).to_le_bytes());
            body.extend_from_slice(l.as_bytes());
        }
        body
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_future_journal_format_is_an_error_and_is_never_truncated() {
        let dir = txn_tmp_dir("future-fmt");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        // "WTX9": this journal's own family, a version this build does not know.
        let future = u32::from_le_bytes(*b"WTX9");
        let frame = txn_frame(
            future,
            1,
            &txn_record(0, Some("<http://ex/s1> <http://ex/p> <http://ex/o1> .\n")),
        );
        let journal = TxnJournal::path(&dir);
        for bytes in [&frame[..], &frame[..12]] {
            std::fs::write(&journal, bytes).unwrap();
            match Graph::open(&dir) {
                Ok(_) => panic!("a future journal format must not open"),
                Err(e) => assert!(
                    e.to_string().contains("newer build"),
                    "unexpected error: {}",
                    e
                ),
            }
            assert_eq!(
                std::fs::read(&journal).unwrap().as_slice(),
                bytes,
                "the frame must still be on disk, byte for byte"
            );
        }
        std::fs::write(
            &journal,
            txn_frame(
                0x4A_4E_55_4A,
                1,
                &txn_record(0, Some("<http://ex/s2> <http://ex/p> <http://ex/o2> .\n")),
            ),
        )
        .unwrap();
        let g = Graph::open(&dir).expect("foreign bytes are a torn tail, as before");
        assert!(!dump_terms(&g).iter().any(|(s, _, _)| s.contains("s2")));
        assert!(
            std::fs::read(&journal).unwrap().is_empty(),
            "and are truncated"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_committed_frame_marks_the_store_format_for_older_builds() {
        let dir = txn_tmp_dir("fmt-marker");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        // Rewind the marker to the version an older build wrote, so this store looks like one.
        let meta = dir.join("dict-meta.bin");
        let mut bytes = std::fs::read(&meta).unwrap();
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        std::fs::write(&meta, &bytes).unwrap();
        let version_on_disk = |path: &std::path::Path| {
            let b = std::fs::read(path).unwrap();
            u32::from_le_bytes(b[4..8].try_into().unwrap())
        };
        assert_eq!(
            version_on_disk(&meta),
            1,
            "the store starts on the older marker"
        );
        {
            let mut g = Graph::open(&dir).expect("a store on the older marker still opens");
            g.commit_txn_ops(&[TxnOp::Insert {
                slot: None,
                triple: [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")],
            }])
            .unwrap();
        }
        assert_eq!(
            version_on_disk(&meta),
            dict::DICT_META_VERSION,
            "a committed frame must leave the marker an older build refuses"
        );
        // And the store this build wrote is still readable by this build, frame included.
        let g = Graph::open(&dir).unwrap();
        assert!(
            dump_terms(&g).iter().any(|(s, _, _)| s.contains("s1")),
            "the frame replayed"
        );
        drop(g);
        // Unsupported metadata versions are refused without consuming journal bytes.
        let mut unknown = std::fs::read(&meta).unwrap();
        unknown[4..8].copy_from_slice(&7u32.to_le_bytes());
        std::fs::write(&meta, &unknown).unwrap();
        match Graph::open(&dir) {
            Ok(_) => panic!("a store whose format version this build does not know must not open"),
            Err(e) => assert!(
                e.to_string().contains("not supported"),
                "unexpected error: {}",
                e
            ),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn malformed_journal_frames_apply_nothing_and_never_over_reserve() {
        let line = "<http://ex/s1> <http://ex/p> <http://ex/o1> .\n";
        let cases: Vec<(&str, &str, Vec<u8>)> = vec![
            // A record count exceeding the available body.
            (
                "huge record count",
                "more than its",
                txn_frame(TxnJournal::TXN_MAGIC, u32::MAX, &txn_record(0, Some(line))),
            ),
            // Trailing bytes after the declared records, inside a frame that checksums.
            ("trailing body bytes", "byte(s) follow the last record", {
                let mut body = txn_record(0, Some(line));
                body.extend_from_slice(b"junk");
                txn_frame(TxnJournal::TXN_MAGIC, 1, &body)
            }),
            // A triple record containing two statements.
            (
                "two statements in one record",
                "not one readable N-Triples statement",
                {
                    let both = format!(
                        "{}{}",
                        line, "<http://ex/s2> <http://ex/p> <http://ex/o2> .\n"
                    );
                    txn_frame(TxnJournal::TXN_MAGIC, 1, &txn_record(0, Some(&both)))
                },
            ),
            // An existence record (CREATE) whose slot says "default graph": the default graph
            // can be cleared but neither created nor dropped.
            (
                "CREATE of the default graph",
                "graph-existence record has no named graph",
                txn_frame(TxnJournal::TXN_MAGIC, 1, &txn_record(2, None)),
            ),
            // A record count the body cannot reach (one record declared, none present).
            (
                "count exceeds the body",
                "more than its",
                txn_frame(TxnJournal::TXN_MAGIC, 1, &[]),
            ),
            // An unsupported operation code.
            (
                "unknown record opcode",
                "is not insert, delete, create or drop",
                {
                    let mut body = txn_record(0, Some(line));
                    body[0] = 9;
                    txn_frame(TxnJournal::TXN_MAGIC, 1, &body)
                },
            ),
        ];
        for (what, expect, frame) in cases {
            let dir = txn_tmp_dir("malformed");
            std::fs::remove_dir_all(&dir).ok();
            Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
                .unwrap()
                .save(&dir)
                .unwrap();
            std::fs::write(TxnJournal::path(&dir), &frame).unwrap();
            match Graph::open(&dir) {
                Ok(_) => panic!(
                    "{}: a committed frame this build cannot decode must not open",
                    what
                ),
                Err(e) => assert!(
                    e.to_string().contains(expect),
                    "{}: unexpected error: {}",
                    what,
                    e
                ),
            }
            assert_eq!(
                std::fs::read(TxnJournal::path(&dir)).unwrap(),
                frame,
                "{}: the committed frame must be left on disk, not truncated",
                what
            );
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    /// Dotted store names retain independent whole-name staging siblings.
    #[cfg(feature = "mmap")]
    #[test]
    fn two_stores_whose_names_differ_after_a_dot_do_not_share_staging_directories() {
        let root = txn_tmp_dir("staging-collide");
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).unwrap();
        let a = root.join("data.a");
        let b = root.join("data.b");
        Graph::load_str("<http://ex/sa> <http://ex/p> <http://ex/oa> .", "ntriples")
            .unwrap()
            .save(&a)
            .unwrap();
        Graph::load_str("<http://ex/sb> <http://ex/p> <http://ex/ob> .", "ntriples")
            .unwrap()
            .save(&b)
            .unwrap();
        // Stage the state a crash between `data.a`'s two renames leaves: `data.a` is gone and its
        // base is held in ITS OWN retained sibling.
        let a_old = staging_sibling(&a, "compact-old");
        std::fs::rename(&a, &a_old).unwrap();
        let id = read_marker(&a_old).unwrap().unwrap().id.unwrap();
        mark_staging(&a_old, "compact-old", &id).unwrap();
        assert!(!a.exists(), "data.a is mid-swap");

        // Opening the second store preserves the first store staging.
        let gb = Graph::open(&b).expect("the other store opens");
        assert!(dump_terms(&gb).iter().any(|(s, _, _)| s.contains("sb")));
        assert!(
            a_old.exists(),
            "the neighbour's retained staging directory survived"
        );
        drop(gb);

        // And `data.a` recovers from its own sibling.
        let ga = Graph::open(&a).expect("data.a is recovered from its own retained sibling");
        assert!(
            dump_terms(&ga).iter().any(|(s, _, _)| s.contains("sa")),
            "the rolled-back store is data.a's, not data.b's"
        );
        assert!(!a_old.exists(), "and the sibling is consumed");
        std::fs::remove_dir_all(&root).ok();
    }

    /// Staging provenance distinguishes ordinary stores from recorded staging directories.
    #[cfg(feature = "mmap")]
    #[test]
    fn staging_provenance_distinguishes_stores_from_recorded_staging() {
        let root = txn_tmp_dir("staging-name");
        std::fs::create_dir_all(&root).unwrap();
        for suffix in STAGING_SUFFIXES {
            let path = root.join(format!("data.{suffix}"));
            Graph::new().save(&path).unwrap();
            assert!(Graph::open(&path).is_ok());
            let id = read_marker(&path).unwrap().unwrap().id.unwrap();
            mark_staging(&path, suffix, &id).unwrap();
            assert!(Graph::open(&path).is_err());
            assert!(path.join("dict-meta.bin").is_file());
        }
        std::fs::remove_dir_all(root).ok();
    }
    /// Recorded legacy named-container staging is reconciled with the declared set.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_crash_between_the_drop_swap_and_its_manifest_rewrite_rolls_back() {
        let dir = txn_tmp_dir("drop-window");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .\n\
             <http://ex/n1> <http://ex/p> <http://ex/o1> <http://ex/g1> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let named_dir = dir.join(NAMED_SUBDIR);
        let old_dir = named_dir.with_extension("drop-old");
        // Construct a recorded pre-publication container swap.
        let survivor = {
            let root = Graph::open(&dir).unwrap();
            // Copy slot 1 (the survivor of dropping g0) into a fresh single-slot sub-tree.
            let staging = named_dir.with_extension("drop-new");
            std::fs::remove_dir_all(&staging).ok();
            std::fs::create_dir_all(&staging).unwrap();
            // A named slot is reached through the root's claim, not by claiming it (it is
            // inside a store), and written as a CHILD.
            Graph::open_dir(&named_dir.join("1"), root.lock.clone(), true, Role::Child)
                .unwrap()
                .save_unlocked(&staging.join("0"), Role::Child)
                .unwrap();
            staging
        };
        std::fs::rename(&named_dir, &old_dir).unwrap();
        std::fs::rename(&survivor, &named_dir).unwrap();
        mark_staging(
            &old_dir,
            "drop-old",
            &read_marker(&dir).unwrap().unwrap().id.unwrap(),
        )
        .unwrap();
        mark_staging(
            &named_dir,
            "drop-new",
            &read_marker(&dir).unwrap().unwrap().id.unwrap(),
        )
        .unwrap();
        assert_eq!(
            declared_manifest_slots(&dir),
            vec![0, 1],
            "the pre-drop manifest is still in place"
        );
        assert_eq!(
            present_named_slots(&named_dir).unwrap().len(),
            1,
            "but the sub-tree holds one slot"
        );

        // The store must OPEN, and must open as the pre-drop dataset: the drop's commit point
        // (the manifest rewrite) never ran, so the drop did not happen.
        let g = Graph::open(&dir).expect("the store must open after a crash in the drop window");
        let mut names: Vec<String> = g.named.iter().map(|(n, _)| n.to_string()).collect();
        names.sort();
        assert_eq!(
            names,
            vec!["<http://ex/g0>".to_string(), "<http://ex/g1>".to_string()],
            "an uncommitted drop rolls back to the set the manifest names"
        );
        assert!(!old_dir.exists(), "and the retained sub-tree is consumed");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_committed_drop_is_not_rolled_back_by_a_retained_sub_tree() {
        let dir = txn_tmp_dir("drop-committed");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .\n\
             <http://ex/n1> <http://ex/p> <http://ex/o1> <http://ex/g1> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let named_dir = dir.join(NAMED_SUBDIR);
        let old_dir = named_dir.with_extension("drop-old");
        {
            // A real, completed drop: the manifest now names one graph.
            let mut g = Graph::open(&dir).unwrap();
            g.drop_named_durable(&named("g0")).unwrap();
        }
        assert_eq!(declared_manifest_slots(&dir).len(), 1, "the drop committed");
        // Re-create the retained sub-tree a crash after the manifest rewrite would leave behind.
        std::fs::create_dir_all(old_dir.join("0")).unwrap();
        // A staging sibling lives inside the store, so it is written as the root's own child,
        // not claimed on its own.
        Graph::load_str("<http://ex/n0> <http://ex/p> <http://ex/o0> .", "ntriples")
            .unwrap()
            .save_unlocked(&old_dir.join("0"), Role::Child)
            .unwrap();

        mark_staging(
            &old_dir,
            "drop-old",
            &read_marker(&dir).unwrap().unwrap().id.unwrap(),
        )
        .unwrap();
        let g = Graph::open(&dir).expect("the store opens");
        let names: Vec<String> = g.named.iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(
            names,
            vec!["<http://ex/g1>".to_string()],
            "the committed drop stands"
        );
        // The reopened survivor retains its own contents.
        let survivor = dump_terms(&g.named[0].1);
        assert!(
            survivor.iter().any(|(s, _, _)| s.contains("n1")),
            "the surviving graph keeps its own triples: {:?}",
            survivor
        );
        assert!(
            !survivor.iter().any(|(s, _, _)| s.contains("n0")),
            "and not the dropped graph's: {:?}",
            survivor
        );
        assert!(!old_dir.exists(), "and the leftover sub-tree is removed");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Unsupported graph-name kinds are refused before manifest publication.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_graph_name_that_cannot_be_decoded_is_refused_before_it_is_written() {
        let dir = txn_tmp_dir("bad-name");
        std::fs::remove_dir_all(&dir).ok();
        let mut g = Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap();
        g.push_named(
            Term::Literal(oxrdf::Literal::new_simple_literal("not a graph name")),
            Graph::load_str("<http://ex/a> <http://ex/b> <http://ex/c> .", "ntriples").unwrap(),
        );
        let e = g
            .save(&dir)
            .expect_err("a literal graph name must be refused");
        assert!(
            e.to_string().contains("neither an IRI nor a blank node"),
            "unexpected error: {}",
            e
        );
        assert!(
            !dir.join(NAMED_MANIFEST).exists(),
            "and no manifest may be published naming it"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Failed durable create and drop operations refuse subsequent tree writes.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_durable_path_that_fails_part_way_freezes_the_tree() {
        // (a) A create that cannot build its sub-tree.
        let dir = txn_tmp_dir("freeze-create");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        {
            let mut g = Graph::open(&dir).unwrap();
            std::fs::write(dir.join(NAMED_SUBDIR), b"not a directory").unwrap();
            let e = g
                .ensure_named(&named("fresh"))
                .expect_err("the create cannot succeed");
            assert!(
                e.contains("frozen until it is reopened"),
                "unexpected error: {}",
                e
            );
            let t = [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")];
            assert!(
                g.apply_delta(std::slice::from_ref(&t), &[]).is_err(),
                "a write after a half-done create must be refused"
            );
        }
        std::fs::remove_file(dir.join(NAMED_SUBDIR)).ok();
        std::fs::remove_dir_all(&dir).ok();

        // Refuse a drop whose manifest cannot be published.
        let dir = txn_tmp_dir("freeze-drop");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .\n\
             <http://ex/n1> <http://ex/p> <http://ex/o1> <http://ex/g1> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        {
            let mut g = Graph::open(&dir).unwrap();
            // A directory at the temporary manifest path refuses publication.
            std::fs::create_dir_all(dir.join("named.bin.tmp")).unwrap();
            let e = g
                .drop_named_durable(&named("g0"))
                .expect_err("the drop cannot commit its manifest");
            assert!(
                e.contains("frozen until it is reopened"),
                "unexpected error: {}",
                e
            );
            let t = [term_iri(2, "s"), term_iri(2, "p"), term_iri(2, "o")];
            assert!(
                g.apply_delta(std::slice::from_ref(&t), &[]).is_err(),
                "a write after a half-done drop must be refused"
            );
            std::fs::remove_dir_all(dir.join("named.bin.tmp")).ok();
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A journal whose frame failed to materialise keeps it for the reopen to redo, and
    /// refuses later commits unwritten until then.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_poisoned_txn_journal_keeps_its_frame_and_refuses_more() {
        let dir = txn_tmp_dir("poisoned");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        let first: Vec<(bool, Option<Term>, [Term; 3])> =
            vec![(true, None, [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")])];
        g.commit_txn_checked(&first).unwrap();
        g.poison_txn();
        assert!(g.clear_txn().is_err(), "a poisoned journal is not cleared");
        assert!(!g.commit_txn_checked(&[]).unwrap_err().0, "nor takes an empty frame");
        let held = std::fs::read(TxnJournal::path(&dir)).unwrap();
        assert!(!held.is_empty(), "the frame stays for the reopen");
        let second: Vec<(bool, Option<Term>, [Term; 3])> =
            vec![(true, None, [term_iri(2, "s"), term_iri(2, "p"), term_iri(2, "o")])];
        let refused = g.commit_txn_checked(&second).unwrap_err();
        assert!(!refused.0, "refused unwritten");
        assert_eq!(std::fs::read(TxnJournal::path(&dir)).unwrap(), held);
        assert!(g.compact().is_err(), "nor is the base rewritten without it");
        assert!(g.vacuum().is_err());
        drop(g);
        let reopened = Graph::open(&dir).unwrap();
        let nt = format!("{:?}", dump_terms(&reopened));
        assert!(nt.contains("http://ex/s1"), "the kept frame is redone: {nt}");
        assert!(!nt.contains("http://ex/s2"), "the refused one is not: {nt}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A poisoned journal of a named graph refuses the parent's compaction and vacuum too.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_poisoned_named_graph_journal_refuses_the_parents_rewrite() {
        let dir = txn_tmp_dir("poisoned-named");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        g.named[0].1.poison_txn();
        assert!(g.vacuum().is_err(), "vacuum is refused");
        assert!(g.compact().is_err(), "compaction is refused");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_committed_graph_creation_is_redone_on_reopen() {
        let dir = txn_tmp_dir("create-redo");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        {
            let mut g = Graph::open(&dir).unwrap();
            assert!(g.named.is_empty(), "no named graph to start with");
            g.commit_txn_ops(&[TxnOp::Create(named("fresh"))]).unwrap();
            // Crash right after the commit fsync: no materialisation, no clear_txn.
        }
        let reopened = Graph::open(&dir).unwrap();
        assert_eq!(
            reopened
                .named
                .iter()
                .map(|(n, _)| n.clone())
                .collect::<Vec<_>>(),
            vec![named("fresh")],
            "the acknowledged empty graph exists after the crash"
        );
        assert!(reopened.named[0]
            .1
            .store
            .scan(&[None, None, None])
            .rows
            .is_empty());
        // The journal was truncated once its frame was materialised by the redo.
        assert_eq!(std::fs::read(TxnJournal::path(&dir)).unwrap().len(), 0);
        // And the redo is idempotent: a second reopen neither duplicates nor drops the slot.
        drop(reopened);
        assert_eq!(Graph::open(&dir).unwrap().named.len(), 1, "idempotent redo");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Empty-graph existence and ordered create/drop records survive recovery.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_committed_graph_drop_is_redone_on_reopen_in_commit_order() {
        let dir = txn_tmp_dir("drop-redo");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        // Give the store an EMPTY named graph (no triples at all), durably.
        {
            let mut g = Graph::open(&dir).unwrap();
            g.ensure_named(&named("empty")).unwrap();
        }
        assert_eq!(
            Graph::open(&dir).unwrap().named.len(),
            1,
            "the empty graph is on disk"
        );

        {
            let mut g = Graph::open(&dir).unwrap();
            g.commit_txn_ops(&[TxnOp::Drop(named("empty"))]).unwrap();
            // Crash before materialisation.
        }
        assert!(
            Graph::open(&dir).unwrap().named.is_empty(),
            "the acknowledged drop of an empty graph survives the crash"
        );

        // COMMIT ORDER: drop-then-create and create-then-drop of one name differ only in order.
        {
            let mut g = Graph::open(&dir).unwrap();
            g.commit_txn_ops(&[TxnOp::Drop(named("z")), TxnOp::Create(named("z"))])
                .unwrap();
        }
        assert_eq!(
            Graph::open(&dir).unwrap().named.len(),
            1,
            "drop-then-create leaves the graph existing"
        );
        {
            let mut g = Graph::open(&dir).unwrap();
            g.commit_txn_ops(&[TxnOp::Create(named("z")), TxnOp::Drop(named("z"))])
                .unwrap();
        }
        assert!(
            Graph::open(&dir).unwrap().named.is_empty(),
            "create-then-drop leaves it absent — the frame replays in commit order"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-ycle) A `WTX1` journal written by a build predating the graph-existence
    /// records is still replayed (its data records apply), rather than discarded as a torn tail.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_previous_version_journal_frame_still_replays() {
        let dir = txn_tmp_dir("v1-frame");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        {
            let mut j = TxnJournal::open(&dir).unwrap();
            j.append(&[TxnOp::Insert {
                slot: None,
                triple: [term_iri(7, "s"), term_iri(7, "p"), term_iri(7, "o")],
            }])
            .unwrap();
        }
        // Rewrite the frame's magic as the PREVIOUS version's and re-checksum it, exactly as an
        // older build would have written the same data records.
        let path = TxnJournal::path(&dir);
        let mut bytes = std::fs::read(&path).unwrap();
        let body_end = bytes.len() - 12;
        bytes[0..4].copy_from_slice(&TxnJournal::TXN_MAGIC_V1.to_le_bytes());
        let crc = Wal::checksum(&bytes[..body_end]);
        bytes[body_end..body_end + 8].copy_from_slice(&crc.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();

        let reopened = Graph::open(&dir).unwrap();
        let nt = format!("{:?}", dump_terms(&reopened));
        assert!(
            nt.contains("http://ex/s7"),
            "a WTX1 frame still replays: {}",
            nt
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Retained committed frames refuse durable mutations throughout the tree.
    #[cfg(feature = "mmap")]
    #[test]
    fn every_durable_mutator_in_the_tree_is_refused_while_a_frame_is_retained() {
        let dir = txn_tmp_dir("gate-tree");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g> .\n\
             <http://ex/n1> <http://ex/p> <http://ex/o1> <http://ex/h> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        assert_eq!(g.named.len(), 2, "two named graphs");
        let t = [term_iri(9, "s"), term_iri(9, "p"), term_iri(9, "o")];
        // Before the frame is retained every one of these is accepted.
        g.apply_delta(std::slice::from_ref(&t), &[])
            .expect("the root writes");
        g.named[0]
            .1
            .apply_delta(std::slice::from_ref(&t), &[])
            .expect("a child writes");

        g.commit_txn_ops(&[TxnOp::Insert {
            slot: None,
            triple: t.clone(),
        }])
        .unwrap();
        g.poison_txn(); // materialisation failed: the frame is kept for the reopen

        assert!(
            g.apply_delta(&[], std::slice::from_ref(&t)).is_err(),
            "the root's delta"
        );
        assert!(
            g.named[0]
                .1
                .apply_delta(&[], std::slice::from_ref(&t))
                .is_err(),
            "the POISONED journal's own named graph — through the shared flag, not its own journal"
        );
        assert!(
            g.named[1]
                .1
                .apply_delta(std::slice::from_ref(&t), &[])
                .is_err(),
            "a SIBLING named graph, which has no frame of its own"
        );
        assert!(
            g.clear_txn().is_err(),
            "the journal clear, which would erase the frame"
        );
        // The checked commit says the frame was refused UNWRITTEN, not half-appended.
        assert!(
            !g.commit_txn_ops_checked(&[TxnOp::Create(named("nope"))])
                .unwrap_err()
                .0,
            "a commit on a poisoned tree is refused unwritten"
        );
        assert!(g.ensure_named(&named("new")).is_err(), "a graph creation");
        assert!(g.drop_named_durable(&named("h")).is_err(), "a graph drop");
        assert!(g.compact().is_err(), "a base rewrite");
        assert!(g.vacuum().is_err());
        // The kept frame is still on disk, byte-for-byte: nothing truncated it.
        assert!(
            !std::fs::read(TxnJournal::path(&dir)).unwrap().is_empty(),
            "the frame stays for the reopen"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A retained child journal frame also refuses root mutations.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_frame_retained_by_a_child_refuses_the_roots_durable_writes() {
        let dir = txn_tmp_dir("gate-upward");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        let t = [term_iri(5, "s"), term_iri(5, "p"), term_iri(5, "o")];
        // The CHILD's journal keeps a frame; the ROOT's journal is untouched and unpoisoned.
        g.named[0]
            .1
            .commit_txn_ops(&[TxnOp::Insert {
                slot: None,
                triple: t.clone(),
            }])
            .unwrap();
        g.named[0].1.poison_txn();
        assert!(
            g.clear_txn().is_err(),
            "the ROOT's journal clear is refused while a CHILD keeps a frame"
        );
        assert!(
            g.apply_delta(std::slice::from_ref(&t), &[]).is_err(),
            "and the root's delta"
        );
        assert!(
            !std::fs::read(TxnJournal::path(&dir.join(NAMED_SUBDIR).join("0")))
                .unwrap()
                .is_empty(),
            "the child's frame is still on disk for the reopen"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Refused batch drops preserve both the attached and persisted named sets.
    #[cfg(feature = "mmap")]
    #[test]
    fn drop_all_named_durable_is_refused_while_a_frame_is_retained() {
        let dir = txn_tmp_dir("gate-dropall");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        g.commit_txn_ops(&[TxnOp::Insert {
            slot: None,
            triple: [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")],
        }])
        .unwrap();
        g.poison_txn();
        assert!(
            g.drop_all_named_durable().is_err(),
            "the batch drop is refused while a frame is retained"
        );
        assert_eq!(
            g.named.len(),
            1,
            "a refused drop leaves the in-memory named set intact"
        );
        assert!(
            dir.join(NAMED_MANIFEST).exists(),
            "and the manifest on disk"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// N-Quads graph creation respects and shares the tree write state.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_named_graph_created_from_nquads_is_gated_and_joins_the_tree() {
        let dir = txn_tmp_dir("nquads-create");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        // (a) The creating insert SUCCEEDS on a clean store, and the new child shares the flag:
        //     poisoning the CHILD refuses the ROOT's durable writes.
        let mut g = Graph::open(&dir).unwrap();
        g.apply_delta_nquads(
            "<http://ex/s1> <http://ex/p> <http://ex/o1> <http://ex/fresh> .",
            "",
        )
        .unwrap();
        assert_eq!(g.named.len(), 1, "the named graph was created");
        g.named[0].1.poison_txn();
        let t = [term_iri(2, "s"), term_iri(2, "p"), term_iri(2, "o")];
        assert!(
            g.apply_delta(std::slice::from_ref(&t), &[]).is_err(),
            "the child created from N-Quads shares the tree's poison flag"
        );
        drop(g);
        // (b) On an ALREADY-frozen store the creating insert is refused, and no graph appears.
        let mut g2 = Graph::open(&dir).unwrap();
        g2.commit_txn_ops(&[TxnOp::Insert {
            slot: None,
            triple: t.clone(),
        }])
        .unwrap();
        g2.poison_txn();
        let before = g2.named.len();
        assert!(
            g2.apply_delta_nquads(
                "<http://ex/s3> <http://ex/p> <http://ex/o3> <http://ex/frozen> .",
                "",
            )
            .is_err(),
            "creating a named graph on a frozen store is refused"
        );
        assert_eq!(g2.named.len(), before, "and no graph is attached");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn drop_survivors_keep_the_trees_shared_poison_flag() {
        let dir = txn_tmp_dir("drop-survivors");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g0> .\n\
             <http://ex/n1> <http://ex/p> <http://ex/o1> <http://ex/g1> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        assert_eq!(g.named.len(), 2, "two named graphs to start");
        g.drop_named_durable(&named("g0")).unwrap();
        assert_eq!(
            g.named.len(),
            1,
            "one survivor, re-opened from its new slot"
        );
        g.named[0].1.poison_txn();
        let t = [term_iri(9, "s"), term_iri(9, "p"), term_iri(9, "o")];
        assert!(
            g.apply_delta(std::slice::from_ref(&t), &[]).is_err(),
            "a surviving child's retained frame still refuses the root's writes after a drop"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_compaction_keeps_the_tree_sharing_one_poison_flag() {
        let dir = txn_tmp_dir("compact-tree");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        // Child compaction preserves the shared tree state.
        let t = [term_iri(7, "s"), term_iri(7, "p"), term_iri(7, "o")];
        g.named[0]
            .1
            .apply_delta(std::slice::from_ref(&t), &[])
            .unwrap();
        g.named[0].1.compact().unwrap();
        assert_eq!(g.named.len(), 1, "the named graph survived the compaction");
        // The post-compaction tree must still be ONE tree.
        g.named[0].1.poison_txn();
        let t2 = [term_iri(8, "s"), term_iri(8, "p"), term_iri(8, "o")];
        assert!(
            g.apply_delta(std::slice::from_ref(&t2), &[]).is_err(),
            "after a compaction a child's retained frame still refuses the root's writes"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_failed_base_swap_refuses_further_writes_and_loses_nothing() {
        let dir = txn_tmp_dir("swap-fail");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        let blocker = dir.with_extension("compact-old");
        std::fs::remove_dir_all(&blocker).ok();
        let acked = [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")];
        {
            let mut g = Graph::open(&dir).unwrap();
            let old = blocker.clone();
            fault::fail_every(move |step, path| step == "mark" && path == old);
            g.apply_delta(std::slice::from_ref(&acked), &[]).unwrap();
            assert!(g.compact().is_err());
            assert!(fault::disarm() > 0);
            assert!(g.is_frozen());
            let after = [term_iri(2, "s"), term_iri(2, "p"), term_iri(2, "o")];
            assert!(
                g.apply_delta(std::slice::from_ref(&after), &[]).is_err(),
                "a write after a failed swap must be refused, not acknowledged into a closed log"
            );
        }
        std::fs::remove_file(&blocker).ok();
        let reopened = Graph::open(&dir).unwrap();
        let got = dump_terms(&reopened);
        assert!(
            got.iter().any(|(s, _, _)| s.contains("s1")),
            "the write acknowledged before the failed swap survives the reopen: {:?}",
            got
        );
        assert!(
            !got.iter().any(|(s, _, _)| s.contains("s2")),
            "and the refused one is absent: {:?}",
            got
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_failed_base_staging_keeps_the_store_writable_and_durable() {
        let dir = txn_tmp_dir("stage-fail");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset("<http://ex/base> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        let blocker = dir.with_extension("compact-new");
        std::fs::remove_dir_all(&blocker).ok();
        {
            let mut g = Graph::open(&dir).unwrap();
            std::fs::write(&blocker, b"not a directory").unwrap();
            let first = [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")];
            g.apply_delta(std::slice::from_ref(&first), &[]).unwrap();
            assert!(
                g.compact().is_err(),
                "the new base cannot be staged over a file"
            );
            let after = [term_iri(2, "s"), term_iri(2, "p"), term_iri(2, "o")];
            g.apply_delta(std::slice::from_ref(&after), &[]).expect(
                "staging failed before anything was given up, so the store is still writable",
            );
        }
        std::fs::remove_file(&blocker).ok();
        let got = dump_terms(&Graph::open(&dir).unwrap());
        for tag in ["s1", "s2"] {
            assert!(
                got.iter().any(|(s, _, _)| s.contains(tag)),
                "{} must survive a staging failure: {:?}",
                tag,
                got
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_save_destination_that_would_destroy_durable_state_is_refused() {
        let dir = txn_tmp_dir("save-dest");
        let other = txn_tmp_dir("save-dest-other");
        for d in [&dir, &other] {
            std::fs::remove_dir_all(d).ok();
        }
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        // Saving over a live backing directory is refused.
        let e = g
            .save(&dir)
            .expect_err("a save over the live backing directory is refused");
        assert!(
            e.to_string()
                .contains("is the directory this graph is open from"),
            "unexpected error: {}",
            e
        );
        // (b) A store that keeps a committed frame is not a destination either — for a save
        //     from another graph, or for a durable restore.
        g.named[0]
            .1
            .commit_txn_ops(&[TxnOp::Insert {
                slot: None,
                triple: [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")],
            }])
            .unwrap();
        drop(g);
        let fresh =
            Graph::load_dataset("<http://ex/new> <http://ex/p> <http://ex/o> .", "nquads").unwrap();
        // The exclusive claim also refuses an unrelated image writer.
        let e = fresh
            .save(&dir)
            .expect_err("a save over a store keeping a frame is refused");
        assert!(
            e.to_string().contains("unreplayed journal"),
            "unexpected error: {}",
            e
        );
        // Restore refuses an unreplayed journal before replacing an inactive store.
        let e = match Graph::restore_into_durable(&dir, fresh) {
            Ok(_) => panic!("a restore over a store keeping a frame must be refused"),
            Err(e) => e,
        };
        assert!(
            e.to_string().contains("unreplayed journal"),
            "unexpected error: {}",
            e
        );
        // The frame is still on disk for the reopen to replay.
        assert!(
            !std::fs::read(TxnJournal::path(&dir.join(NAMED_SUBDIR).join("0")))
                .unwrap()
                .is_empty(),
            "the retained frame was not destroyed"
        );
        // A fresh destination is unaffected.
        Graph::load_dataset("<http://ex/new> <http://ex/p> <http://ex/o> .", "nquads")
            .unwrap()
            .save(&other)
            .expect("a fresh destination still saves");
        for d in [&dir, &other] {
            std::fs::remove_dir_all(d).ok();
        }
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn an_acknowledged_write_after_a_poisoned_commit_survives_the_reopen() {
        let dir = txn_tmp_dir("poisoned-ack");
        std::fs::remove_dir_all(&dir).ok();
        // Retain a committed retraction before attempting a direct insertion.
        Graph::load_dataset(
            "<http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let iri = |u: &str| Term::NamedNode(NamedNode::new_unchecked(u));
        let retracted = [iri("http://ex/n0"), iri("http://ex/p"), iri("http://ex/o0")];
        let wrote = {
            let mut g = Graph::open(&dir).unwrap();
            g.commit_txn_ops(&[TxnOp::Delete {
                slot: Some(named("g")),
                triple: retracted.clone(),
            }])
            .unwrap();
            g.poison_txn();
            // The write the server would acknowledge next: put the triple back.
            g.named[0]
                .1
                .apply_delta(std::slice::from_ref(&retracted), &[])
                .is_ok()
        };
        let reopened = Graph::open(&dir).unwrap();
        let present = dump_terms(&reopened.named[0].1) == base_named();
        assert_eq!(
            present, wrote,
            "a durable write is either refused (and absent after the reopen) or accepted (and \
             still present after it) — never acknowledged and then undone by the kept frame's redo"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-ycle) TORN-TAIL guarantee: a multi-slot redo frame (a default-graph record
    /// PLUS a named-graph record) whose commit trailer + part of the last record were severed by a
    /// crash must apply NOTHING on `open`, and the torn `txn.log` must be truncated to empty.
    /// Mirrors `wal_torn_multi_record_batch_is_all_or_nothing` for the parent-level journal.
    #[cfg(feature = "mmap")]
    #[test]
    fn txn_journal_torn_tail_is_all_or_nothing() {
        let dir = txn_tmp_dir("torn");
        std::fs::remove_dir_all(&dir).ok();
        // Base graph with one default triple + one named graph holding one triple — so a torn
        // frame redo would, if it leaked, change BOTH slots (and the assert below would fire).
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let base = dump_terms(&Graph::open(&dir).unwrap());

        // Write ONE valid frame with a default-slot insert AND a named-slot insert.
        let records: Vec<TxnOp> = vec![
            TxnOp::Insert {
                slot: None,
                triple: [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")],
            },
            TxnOp::Insert {
                slot: Some(named("g")),
                triple: [term_iri(2, "s"), term_iri(2, "p"), term_iri(2, "o")],
            },
        ];
        {
            let mut j = TxnJournal::open(&dir).unwrap();
            j.append(&records).unwrap();
        }
        let path = TxnJournal::path(&dir);
        let full = std::fs::read(&path).unwrap();
        assert!(full.len() > 24, "frame must have a header + body + trailer");
        // Sever the commit trailer (last 12 bytes) AND part of the last record (a torn append).
        let torn = &full[..full.len() - 12 - 5];
        std::fs::write(&path, torn).unwrap();

        let g = Graph::open(&dir).unwrap();
        // NONE of the journaled records applied: the state equals the pre-frame base, and neither
        // the default `s1` triple nor the named `s2` triple is present.
        assert_eq!(dump_terms(&g), base, "torn frame must apply nothing to the default graph");
        let gnamed = g.named.iter().find(|(n, _)| n == &named("g")).map(|(_, sub)| dump_terms(sub));
        assert_eq!(gnamed, Some(base_named()), "torn frame must apply nothing to the named graph");
        assert_eq!(std::fs::read(&path).unwrap().len(), 0, "torn journal is truncated to empty on open");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-ycle) The PURE journal guarantee that underwrites atomicity: a committed
    /// `txn.log` frame ALONE — with NO per-graph WAL materialisation at all — reconstructs the
    /// FULL all-or-nothing record set on `open`, across BOTH the default graph and a named graph
    /// (the PSS `INSERT DATA { GRAPH <r> ... ; GRAPH <parent> contains <r> }` shape). This is the
    /// reliable simulation of "a crash after the journal commit but before materialisation":
    /// the journal redo heals the desync. The journal is truncated afterwards.
    #[cfg(feature = "mmap")]
    #[test]
    fn apply_effects_multi_slot_is_atomic_via_journal() {
        let dir = txn_tmp_dir("multislot");
        std::fs::remove_dir_all(&dir).ok();
        // Empty base default graph; no named graphs yet (the frame must CREATE the named graph).
        Graph::load_str("", "ntriples").unwrap().save(&dir).unwrap();

        // The PSS body resolved to records: a child-graph triple under <r>, and a containment
        // triple under <parent>. Commit them to the journal with NO materialisation, then close.
        let r = named("r");
        let parent = named("parent");
        let child = [
            term_iri(1, "x"),
            Term::NamedNode(NamedNode::new_unchecked("http://www.w3.org/1999/02/22-rdf-syntax-ns#type")),
            named("Resource"),
        ];
        let contains = [
            parent.clone(),
            Term::NamedNode(NamedNode::new_unchecked("http://www.w3.org/ns/ldp#contains")),
            r.clone(),
        ];
        let records: Vec<(bool, Option<Term>, [Term; 3])> = vec![
            (true, Some(r.clone()), child.clone()),
            (true, Some(parent.clone()), contains.clone()),
        ];
        {
            let mut g = Graph::open(&dir).unwrap();
            g.commit_txn(&records).unwrap(); // THE commit point — NO materialisation follows.
            assert!(TxnJournal::path(&dir).metadata().unwrap().len() > 0, "frame must be on disk");
            // Drop without materialising: simulates a crash right after the commit fsync.
        }
        // Reopen: the journal redo must reconstruct BOTH slots (child + containment), all-or-nothing.
        let g = Graph::open(&dir).unwrap();
        let r_sub = g.named.iter().find(|(n, _)| n == &r).map(|(_, s)| dump_terms(s));
        let p_sub = g.named.iter().find(|(n, _)| n == &parent).map(|(_, s)| dump_terms(s));
        assert_eq!(
            r_sub,
            Some(vec![(child[0].to_string(), child[1].to_string(), child[2].to_string())]),
            "journal redo must materialise the child graph <r>"
        );
        assert_eq!(
            p_sub,
            Some(vec![(contains[0].to_string(), contains[1].to_string(), contains[2].to_string())]),
            "journal redo must materialise the containment under <parent>"
        );
        assert_eq!(std::fs::read(TxnJournal::path(&dir)).unwrap().len(), 0, "journal truncated after redo");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (Copilot #135) DOUBLE-RESTART DURABILITY (default graph): the load-bearing
    /// regression test for the recovery-durability fix. A committed `txn.log` frame with NO
    /// per-graph WAL materialisation (the crash-after-commit-fsync / before-materialisation window)
    /// must be REDONE INTO THE DURABLE WAL on the first reopen and then SURVIVE a SECOND reopen.
    ///
    /// Under the OLD behaviour (`apply_delta_mem` then truncate) the first reopen applied the record
    /// only IN MEMORY and erased `txn.log`, so the data was present after the first open but GONE
    /// after the second — exactly the durability defect this asserts against. The second reopen is
    /// what distinguishes "durable" from "in-memory-on-first-open".
    #[cfg(feature = "mmap")]
    #[test]
    fn txn_default_redo_survives_double_restart() {
        let dir = txn_tmp_dir("double_default");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_str("<http://ex/base> <http://ex/p> <http://ex/o> .", "ntriples").unwrap().save(&dir).unwrap();

        // Two default-graph inserts committed to the journal with NO materialisation, then dropped
        // — simulating a crash right after the journal commit, before any per-graph WAL write.
        let a = [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")];
        let b = [term_iri(2, "s"), term_iri(2, "p"), term_iri(2, "o")];
        let records: Vec<(bool, Option<Term>, [Term; 3])> = vec![(true, None, a.clone()), (true, None, b.clone())];
        {
            let mut g = Graph::open(&dir).unwrap();
            g.commit_txn(&records).unwrap(); // THE commit point — NO materialisation follows.
            assert!(TxnJournal::path(&dir).metadata().unwrap().len() > 0, "frame must be on disk");
        }

        let want = |g: &Graph| {
            let d = dump_terms(g);
            assert!(d.iter().any(|(s, _, _)| s.contains("/s1")), "record a must be present");
            assert!(d.iter().any(|(s, _, _)| s.contains("/s2")), "record b must be present");
            assert!(d.iter().any(|(s, _, _)| s.contains("/base")), "base must be present");
        };

        // First reopen: recovery REDOES the frame INTO THE DURABLE WAL, then truncates `txn.log`.
        {
            let g = Graph::open(&dir).unwrap();
            want(&g);
            assert_eq!(std::fs::read(TxnJournal::path(&dir)).unwrap().len(), 0, "journal truncated after redo");
            // The WAL — not the (now empty) journal — must now hold the recovered records.
            assert!(Wal::path(&dir).metadata().unwrap().len() > 0, "records must be durably in the per-graph WAL");
        }
        // SECOND reopen: `txn.log` is empty, so the data can ONLY come from the durable WAL. This is
        // the assertion the OLD in-memory-only redo failed.
        {
            let g = Graph::open(&dir).unwrap();
            want(&g);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (Copilot #135) DOUBLE-RESTART DURABILITY (named graphs): the named-graph twin of
    /// `txn_default_redo_survives_double_restart` — the PSS `INSERT DATA { GRAPH <r> ... ; GRAPH
    /// <parent> contains <r> }` shape. A committed frame that CREATES a named graph and writes a
    /// containment triple under another, with NO materialisation, must be redone into the durable
    /// per-graph WALs on the first reopen and STILL be present after a SECOND reopen (`txn.log`
    /// empty → the data must come from each sub-graph's own WAL).
    #[cfg(feature = "mmap")]
    #[test]
    fn txn_named_redo_survives_double_restart() {
        let dir = txn_tmp_dir("double_named");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_str("", "ntriples").unwrap().save(&dir).unwrap();

        let r = named("r");
        let parent = named("parent");
        let child = [
            term_iri(1, "x"),
            Term::NamedNode(NamedNode::new_unchecked("http://www.w3.org/1999/02/22-rdf-syntax-ns#type")),
            named("Resource"),
        ];
        let contains = [
            parent.clone(),
            Term::NamedNode(NamedNode::new_unchecked("http://www.w3.org/ns/ldp#contains")),
            r.clone(),
        ];
        let records: Vec<(bool, Option<Term>, [Term; 3])> =
            vec![(true, Some(r.clone()), child.clone()), (true, Some(parent.clone()), contains.clone())];
        {
            let mut g = Graph::open(&dir).unwrap();
            g.commit_txn(&records).unwrap(); // THE commit point — NO materialisation follows.
            assert!(TxnJournal::path(&dir).metadata().unwrap().len() > 0, "frame must be on disk");
        }

        let want = |g: &Graph| {
            let r_sub = g.named.iter().find(|(n, _)| n == &r).map(|(_, s)| dump_terms(s));
            let p_sub = g.named.iter().find(|(n, _)| n == &parent).map(|(_, s)| dump_terms(s));
            assert_eq!(
                r_sub,
                Some(vec![(child[0].to_string(), child[1].to_string(), child[2].to_string())]),
                "child graph <r> must be present"
            );
            assert_eq!(
                p_sub,
                Some(vec![(contains[0].to_string(), contains[1].to_string(), contains[2].to_string())]),
                "containment under <parent> must be present"
            );
        };

        // First reopen: recovery redoes the frame into each sub-graph's DURABLE WAL, then truncates.
        {
            let g = Graph::open(&dir).unwrap();
            want(&g);
            assert_eq!(std::fs::read(TxnJournal::path(&dir)).unwrap().len(), 0, "journal truncated after redo");
        }
        // SECOND reopen: `txn.log` empty → both records must come from the per-graph WALs (durable).
        {
            let g = Graph::open(&dir).unwrap();
            want(&g);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-ycle) An UNCOMMITTED frame (no commit trailer written — the crash landed
    /// before the complete trailer was synced) must apply NOTHING and leave the pre-body
    /// state intact; the torn tail is truncated.
    #[cfg(feature = "mmap")]
    #[test]
    fn txn_uncommitted_frame_applies_nothing() {
        let dir = txn_tmp_dir("uncommitted");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_str("<http://ex/base> <http://ex/p> <http://ex/o> .", "ntriples").unwrap().save(&dir).unwrap();
        let base = dump_terms(&Graph::open(&dir).unwrap());

        // A valid frame, then strip JUST the commit trailer (the last 12 bytes) — header + body
        // present, no commit marker → an uncommitted frame.
        let records: Vec<TxnOp> = vec![TxnOp::Insert {
            slot: None,
            triple: [term_iri(9, "s"), term_iri(9, "p"), term_iri(9, "o")],
        }];
        {
            let mut j = TxnJournal::open(&dir).unwrap();
            j.append(&records).unwrap();
        }
        let path = TxnJournal::path(&dir);
        let full = std::fs::read(&path).unwrap();
        std::fs::write(&path, &full[..full.len() - 12]).unwrap(); // drop the commit trailer

        let g = Graph::open(&dir).unwrap();
        assert_eq!(dump_terms(&g), base, "uncommitted frame must apply nothing");
        assert_eq!(std::fs::read(&path).unwrap().len(), 0, "uncommitted tail truncated to empty");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-ycle) IDEMPOTENCY: a committed `txn.log` frame whose records were ALSO
    /// already materialised into the per-graph WALs (the normal, crash-free case) must, on `open`,
    /// yield EXACTLY the committed set — no duplicate triples (set semantics) — and truncate the
    /// journal. This is what guarantees the redundant-on-crash redo is harmless in the happy path.
    #[cfg(feature = "mmap")]
    #[test]
    fn txn_idempotent_when_already_materialized() {
        let dir = txn_tmp_dir("idempotent");
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/base> <http://ex/p> <http://ex/o> .\n\
             <http://ex/n0> <http://ex/p> <http://ex/o0> <http://ex/g> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();

        let g_default = [term_iri(1, "s"), term_iri(1, "p"), term_iri(1, "o")];
        let g_named = [term_iri(2, "s"), term_iri(2, "p"), term_iri(2, "o")];
        let records: Vec<(bool, Option<Term>, [Term; 3])> =
            vec![(true, None, g_default.clone()), (true, Some(named("g")), g_named.clone())];
        {
            let mut g = Graph::open(&dir).unwrap();
            // Commit the frame AND materialise the SAME records into the per-graph WALs (the
            // crash-free path: both the journal and the per-graph WALs hold the change).
            g.commit_txn(&records).unwrap();
            g.apply_delta(std::slice::from_ref(&g_default), &[]).unwrap();
            let i = g.ensure_named(&named("g")).unwrap();
            g.named[i].1.apply_delta(std::slice::from_ref(&g_named), &[]).unwrap();
        }
        // Reopen: the per-graph WALs replay the records, THEN the journal redoes the SAME records —
        // set semantics means no duplicates; the committed set is present exactly once.
        let g = Graph::open(&dir).unwrap();
        let mut def = dump_terms(&g);
        def.retain(|(s, _, _)| s.contains("/s1"));
        assert_eq!(def.len(), 1, "the default record is present exactly once (no duplicate)");
        let nsub = g.named.iter().find(|(n, _)| n == &named("g")).map(|(_, s)| {
            let mut v = dump_terms(s);
            v.retain(|(x, _, _)| x.contains("/s2"));
            v
        });
        assert_eq!(nsub.map(|v| v.len()), Some(1), "the named record is present exactly once");
        assert_eq!(std::fs::read(TxnJournal::path(&dir)).unwrap().len(), 0, "journal truncated after idempotent redo");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The logs append at their end when reopened and start again at the beginning once
    /// emptied, opened writable rather than in append mode (an append-mode handle cannot be
    /// truncated on Windows).
    #[cfg(feature = "mmap")]
    #[test]
    fn logs_append_after_reopen_and_restart_after_truncate() {
        let dir = std::env::temp_dir().join(format!("sparq_log_cursor_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Graph::new().save(&dir).unwrap();
        let t = |s: &str| {
            let iri = |x: &str| {
                Term::NamedNode(oxrdf::NamedNode::new_unchecked(format!("http://ex/{x}")))
            };
            [iri(s), iri("p"), iri("o")]
        };
        // WAL: two sessions append; a truncate restarts at the beginning.
        Wal::open(&dir)
            .unwrap()
            .append_batch(&[t("a")], &[])
            .unwrap();
        let mut wal = Wal::open(&dir).unwrap();
        wal.append_batch(&[t("b")], &[]).unwrap();
        let subjects = |ops: Vec<(bool, [Term; 3])>| {
            ops.into_iter()
                .map(|(_, t)| t[0].to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            subjects(Wal::replay(&dir).unwrap()),
            ["<http://ex/a>", "<http://ex/b>"]
        );
        wal.truncate().unwrap();
        wal.append_batch(&[t("c")], &[]).unwrap();
        assert_eq!(subjects(Wal::replay(&dir).unwrap()), ["<http://ex/c>"]);
        // Journal: the same.
        TxnJournal::open(&dir)
            .unwrap()
            .append(&[TxnOp::Insert {
                slot: None,
                triple: t("a"),
            }])
            .unwrap();
        let mut j = TxnJournal::open(&dir).unwrap();
        j.append(&[TxnOp::Insert {
            slot: None,
            triple: t("b"),
        }])
        .unwrap();
        assert_eq!(TxnJournal::replay(&dir).unwrap().len(), 2);
        j.truncate().unwrap();
        j.append(&[TxnOp::Insert {
            slot: None,
            triple: t("c"),
        }])
        .unwrap();
        let left = TxnJournal::replay(&dir).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(
            left[0],
            TxnOp::Insert {
                slot: None,
                triple: t("c")
            }
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Marks the store saved at `d` as `kind` staging of one store (a fixed identity), as a
    /// swap does before its renames: recovery promotes or removes only recorded staging.
    #[cfg(feature = "mmap")]
    fn stage(d: &std::path::Path, kind: &str) {
        const ID: &str = "0123456789abcdef0123456789abcdef";
        write_marker(d, Role::Root, ID).unwrap();
        mark_staging(d, kind, ID).unwrap();
    }

    /// (review 1593) Compaction directory swap must be crash-recoverable: if `dir`
    /// is missing but the new base survives in `compact-new`, `Graph::open` completes the
    /// swap; if only `compact-old` survives, it rolls back — `dir` is never lost.
    #[cfg(feature = "mmap")]
    #[test]
    fn compact_swap_crash_recovery() {
        let base = std::env::temp_dir().join(format!("sparq_compact_recover_{}", std::process::id()));
        let dir = base.join("g");
        // Helper: build a graph dir with one triple naming `tag`.
        // A staging sibling is built by saving to a scratch name and renaming it into place:
        // `save` refuses a reserved staging name as a STORE destination (sq-ycle), which is
        // exactly the protection this fixture is working around to stage a crash state.
        let build = |d: &std::path::Path, tag: &str| {
            std::fs::remove_dir_all(d).ok();
            let scratch = d.with_file_name(format!(
                "{}-scratch",
                d.file_name().and_then(|n| n.to_str()).unwrap_or("x")
            ));
            std::fs::remove_dir_all(&scratch).ok();
            Graph::load_str(
                &format!("<http://ex/{tag}> <http://ex/p> <http://ex/o> ."),
                "ntriples",
            )
            .unwrap()
            .save(&scratch)
            .unwrap();
            std::fs::rename(&scratch, d).unwrap();
        };

        // (a) Crash BETWEEN the two renames: dir missing, both siblings present. Recovery must
        //     COMPLETE the swap by promoting compact-new (the fully-synced new base).
        build(&staging_path(&dir, "compact-old"), "old");
        stage(&staging_path(&dir, "compact-old"), "compact-old");
        build(&staging_path(&dir, "compact-new"), "new");
        stage(&staging_path(&dir, "compact-new"), "compact-new");
        assert!(!dir.exists());
        let g = Graph::open(&dir).unwrap();
        assert!(dump_terms(&g).iter().any(|(s, _, _)| s.contains("/new")), "must promote compact-new");
        assert!(!staging_path(&dir, "compact-new").exists());
        assert!(!staging_path(&dir, "compact-old").exists());
        drop(g);

        // (b) Crash BEFORE the new base was ready: dir missing, only compact-old present.
        //     Recovery must ROLL BACK by restoring compact-old.
        std::fs::remove_dir_all(&dir).ok();
        build(&staging_path(&dir, "compact-old"), "old");
        stage(&staging_path(&dir, "compact-old"), "compact-old");
        assert!(!dir.exists());
        let g = Graph::open(&dir).unwrap();
        assert!(dump_terms(&g).iter().any(|(s, _, _)| s.contains("/old")), "must roll back to compact-old");
        assert!(!staging_path(&dir, "compact-old").exists());

        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-ft7u) The PUBLIC `restore_into_durable` seam: replacing a directory-backed
    /// store's contents with a fresh image must (a) round-trip the fresh live triple set after the
    /// swap AND after a reopen (the on-disk base IS the restored image), and (b) leave NO sibling
    /// cruft. The restored graph must also be WAL-backed (a subsequent durable update survives a
    /// reopen), proving the re-open carried a real WAL.
    #[cfg(feature = "mmap")]
    #[test]
    fn restore_into_durable_round_trips_and_is_wal_backed() {
        let dir = std::env::temp_dir().join(format!("sparq_restore_durable_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        // Establish an ORIGINAL durable store with one triple.
        Graph::load_str("<http://ex/orig> <http://ex/p> <http://ex/o> .", "ntriples")
            .unwrap()
            .save(&dir)
            .unwrap();
        assert_eq!(Graph::open(&dir).unwrap().len(), 1);

        // Restore a DIFFERENT, larger fresh image THROUGH to the durable dir.
        let mut fresh = Graph::load_str(
            "<http://ex/r1> <http://ex/p> <http://ex/o1> .\n\
             <http://ex/r2> <http://ex/p> <http://ex/o2> .",
            "ntriples",
        )
        .unwrap();
        // A named graph too, to exercise the whole sub-tree write.
        fresh
            .apply_delta_nquads(
                "<http://ex/n> <http://ex/q> <http://ex/w> <http://ex/g> .",
                "",
            )
            .unwrap();
        let restored = Graph::restore_into_durable(&dir, fresh).unwrap();
        // The original triple is GONE; the restored set is present (round-trip of the live set).
        let live = dump_terms(&restored);
        assert!(!live.iter().any(|(s, _, _)| s.contains("/orig")), "original content replaced");
        assert!(live.iter().any(|(s, _, _)| s.contains("/r1")), "restored content present");
        assert_eq!(restored.len(), 2, "two default-graph triples after restore");
        // No sibling leftovers from the swap.
        assert!(!staging_path(&dir, "compact-new").exists());
        assert!(!staging_path(&dir, "compact-old").exists());

        // The restored graph is genuinely WAL-backed: a durable update + a fresh reopen sees it.
        let mut g = restored;
        g.apply_delta_nquads("<http://ex/post> <http://ex/p> <http://ex/v> .", "").unwrap();
        drop(g);
        let reopened = Graph::open(&dir).unwrap();
        let live2 = dump_terms(&reopened);
        assert!(live2.iter().any(|(s, _, _)| s.contains("/r1")), "restored content survives reopen");
        assert!(live2.iter().any(|(s, _, _)| s.contains("/post")), "post-restore update is WAL-durable");
        assert!(!live2.iter().any(|(s, _, _)| s.contains("/orig")), "original never resurrects");
        let g_name = Term::NamedNode(NamedNode::new_unchecked("http://ex/g".to_string()));
        let named = reopened
            .named_graph(&g_name)
            .expect("the restored named graph survives the reopen");
        assert_eq!(named.len(), 1, "the named graph holds its one triple after reopen");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// (review 1593) A durable CLEAR of a directory-backed graph must SURVIVE a
    /// reopen. The pre-fix CLEAR replaced the graph with a fresh in-memory empty graph,
    /// dropping the WAL/dir association, so the on-disk base was untouched and a reopen
    /// restored the cleared data. `clear_default_durable` retracts the triples through the
    /// WAL instead, so the emptiness is persistent.
    #[cfg(feature = "mmap")]
    #[test]
    fn clear_default_durable_survives_reopen() {
        let dir = std::env::temp_dir().join(format!("sparq_clear_durable_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let mut nt = String::new();
        for i in 0..20u32 {
            nt.push_str(&format!("<http://ex/s{i}> <http://ex/p> <http://ex/o{i}> .\n"));
        }
        Graph::load_str(&nt, "ntriples").unwrap().save(&dir).unwrap();

        {
            let mut g = Graph::open(&dir).unwrap();
            assert_eq!(dump_terms(&g).len(), 20);
            g.clear_default_durable().unwrap();
            assert_eq!(dump_terms(&g).len(), 0, "clear empties the graph in memory");
            assert!(g.wal.is_durable(), "the WAL/dir association is preserved");
        }
        // Reopen: the WAL-logged retractions replay, so the graph stays empty.
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(dump_terms(&g2).len(), 0, "durable CLEAR must survive the reopen");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-glw2) `clear_named_durable` empties an EXISTING named sub-graph durably
    /// (WAL-logged retraction) while PRESERVING its slot/dir/WAL — the named-graph twin of
    /// `clear_default_durable_survives_reopen`. The pre-fix engine path did `entry.1 =
    /// empty_graph()`, dropping the sub-graph's WAL so the clear survived only a compaction.
    #[cfg(feature = "mmap")]
    #[test]
    fn clear_named_durable_survives_reopen() {
        let dir = std::env::temp_dir().join(format!("sparq_clear_named_durable_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/x> <http://ex/q> <http://ex/y> <http://ex/g1> .\n\
             <http://ex/z> <http://ex/q> <http://ex/w> <http://ex/g1> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let g1 = |g: &Graph| g.named.iter().find(|(n, _)| n.to_string().contains("g1")).map(|(_, s)| s.len());

        {
            let mut g = Graph::open(&dir).unwrap();
            assert_eq!(g1(&g), Some(2));
            let cleared =
                g.clear_named_durable(&Term::NamedNode(NamedNode::new_unchecked("http://ex/g1"))).unwrap();
            assert!(cleared, "an existing graph reports cleared = true");
            assert_eq!(g1(&g), Some(0), "cleared in memory, slot kept");
            // A clear of an ABSENT graph is a no-op reporting false (CLEAR no-op-on-absent).
            assert!(!g
                .clear_named_durable(&Term::NamedNode(NamedNode::new_unchecked("http://ex/absent")))
                .unwrap());
        }
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g1(&g2), Some(0), "durable CLEAR of a named graph survives the reopen (slot present, empty)");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Durable drops preserve survivor slots and acknowledged writes across restart.
    #[cfg(feature = "mmap")]
    #[test]
    fn drop_named_durable_removes_subdir_and_keeps_survivor_slots() {
        let dir =
            std::env::temp_dir().join(format!("sparq_drop_named_durable_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/a1> <http://ex/p> <http://ex/o> <http://ex/g1> .\n\
             <http://ex/a2> <http://ex/p> <http://ex/o> <http://ex/g2> .\n\
             <http://ex/a3> <http://ex/p> <http://ex/o> <http://ex/g3> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let nn = |s: &str| Term::NamedNode(NamedNode::new_unchecked(s));
        let count =
            |g: &Graph, frag: &str| g.named.iter().find(|(n, _)| n.to_string().contains(frag)).map(|(_, s)| s.len());

        {
            let mut g = Graph::open(&dir).unwrap();
            assert_eq!(g.named.len(), 3);
            // The on-disk sub-tree has 3 positional sub-dirs before the drop.
            assert!(dir.join("named").join("0").exists() && dir.join("named").join("2").exists());
            // Drop the MIDDLE graph; g3 keeps slot 2.
            assert!(
                g.drop_named_durable(&nn("http://ex/g2")).unwrap(),
                "existing graph reports dropped = true"
            );
            assert_eq!(g.named.len(), 2);
            assert_eq!(count(&g, "g2"), None);
            // The DROPPED graph's slot is gone and the survivors' slots are untouched.
            assert!(
                !dir.join("named").join("1").exists(),
                "the dropped graph's slot is removed"
            );
            assert!(
                dir.join("named").join("0").exists() && dir.join("named").join("2").exists(),
                "the survivors keep the slots they were in"
            );
            assert_eq!(
                declared_manifest_slots(&dir),
                vec![0, 2],
                "and the manifest names those slots"
            );
            // A post-drop mutation of a survivor proves its WAL was re-indexed correctly.
            g.apply_delta_nquads("<http://ex/extra> <http://ex/p> <http://ex/o> <http://ex/g3> .", "").unwrap();
            assert_eq!(count(&g, "g3"), Some(2));
            // Dropping an ABSENT graph is a no-op reporting false (DROP no-op-on-absent).
            assert!(!g.drop_named_durable(&nn("http://ex/absent")).unwrap());
        }
        // Reopen: dropped graph stays gone; survivors keep their contents.
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g2.named.len(), 2, "exactly the two survivors after reopen");
        assert_eq!(
            count(&g2, "g2"),
            None,
            "dropped graph is NOT resurrected on reopen"
        );
        assert_eq!(count(&g2, "g1"), Some(1));
        assert_eq!(
            count(&g2, "g3"),
            Some(2),
            "the survivor keeps its original + post-drop triple"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-ycle) A three-named-graph store at slots 0, 1 and 2, one triple in each.
    #[cfg(feature = "mmap")]
    fn save_named_store(dir: &std::path::Path, graphs: &[&str]) {
        std::fs::remove_dir_all(dir).ok();
        let mut doc = String::from("<http://ex/d> <http://ex/p> <http://ex/o> .\n");
        for g in graphs {
            doc.push_str(&format!(
                "<http://ex/s-{g}> <http://ex/p> <http://ex/o> <http://ex/{g}> .\n"
            ));
        }
        Graph::load_dataset(&doc, "nquads")
            .unwrap()
            .save(dir)
            .unwrap();
    }

    #[cfg(feature = "mmap")]
    fn one_triple() -> [Term; 3] {
        [named("probe-s"), named("probe-p"), named("probe-o")]
    }

    /// (sq-ycle) A FORMAT-1 manifest for `names`, as a build before the slot ids wrote it:
    /// a 12-byte header and no per-entry slot, so the ids ARE the positions.
    #[cfg(feature = "mmap")]
    fn write_v1_manifest(dir: &std::path::Path, names: &[Term]) {
        let mut buf = Vec::new();
        buf.extend_from_slice(&NAMED_MANIFEST_MAGIC.to_le_bytes());
        buf.extend_from_slice(&NAMED_FORMAT_VERSION_V1.to_le_bytes());
        buf.extend_from_slice(&(names.len() as u32).to_le_bytes());
        for name in names {
            encode_graph_name(&mut buf, name).unwrap();
        }
        std::fs::write(dir.join(NAMED_MANIFEST), &buf).unwrap();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn empty_v1_manifest_allocates_slot_zero_and_preserves_the_first_graph() {
        let root = txn_tmp_dir("empty-v1");
        let dir = root.join("store");
        save_named_store(&dir, &[]);
        write_v1_manifest(&dir, &[]);
        assert_eq!(dir.join(NAMED_MANIFEST).metadata().unwrap().len(), 12);

        let name = named("first");
        {
            let mut g = Graph::open(&dir).unwrap();
            assert!(g.named().is_empty());
            let i = g.ensure_named(&name).unwrap();
            g.apply_delta_to_named(i, &[one_triple()], &[]).unwrap();
        }
        let reopened = Graph::open(&dir).unwrap();
        assert_eq!(declared_manifest_slots(&dir), [0]);
        let child = reopened.named_graph(&name).unwrap();
        let [s, p, o] = one_triple().map(|term| term.to_string());
        assert_eq!(dump_terms(child), [(s, p, o)]);
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_create_never_adopts_an_orphan_slot_directory() {
        let dir = txn_tmp_dir("orphan-slot-create");
        save_named_store(&dir, &["g0"]);
        let named_dir = dir.join(NAMED_SUBDIR);
        let orphan = named_dir.join("1");
        assert_eq!(declared_manifest_slots(&dir), vec![0]);
        {
            let mut g = Graph::open(&dir).unwrap();
            copy_tree(&named_dir.join("0"), &orphan).unwrap();
            assert_eq!(
                present_named_slots(&named_dir).unwrap(),
                [0, 1].into_iter().collect(),
                "the reserved slot is occupied"
            );
            let i = g.ensure_named(&named("fresh")).unwrap();
            assert_eq!(
                g.named[i].1.named_slot_in(&named_dir),
                Some(2),
                "the create moves PAST the occupied id instead of adopting it"
            );
            assert_eq!(g.named[i].1.len(), 0, "and the new graph starts empty");
        }
        let reopened = Graph::open(&dir).unwrap();
        let fresh = reopened
            .named_graph(&named("fresh"))
            .expect("the created graph is there");
        assert_eq!(
            fresh.len(),
            0,
            "the orphan's records never replay under the new graph's name"
        );
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_create_never_adopts_an_orphan_slot_on_the_format_1_upgrade_path() {
        let dir = txn_tmp_dir("orphan-slot-v1");
        save_named_store(&dir, &["g0"]);
        let named_dir = dir.join(NAMED_SUBDIR);
        write_v1_manifest(&dir, &[named("g0")]);
        let orphan = named_dir.join("1");
        {
            let mut g = Graph::open(&dir).unwrap();
            copy_tree(&named_dir.join("0"), &orphan).unwrap();
            let i = g.ensure_named(&named("fresh")).unwrap();
            assert_eq!(
                g.named[i].1.named_slot_in(&named_dir),
                Some(2),
                "a v1 store's next id is its count, and an occupied one is skipped"
            );
        }
        let reopened = Graph::open(&dir).unwrap();
        assert_eq!(
            reopened.named_graph(&named("fresh")).map(Graph::len),
            Some(0),
            "the upgraded store's new graph is empty, not the orphan's contents"
        );
        assert_eq!(
            reopened.named_graph(&named("g0")).map(Graph::len),
            Some(1),
            "and the v1 graph keeps its own triple"
        );
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_root_file_that_cannot_be_synced_refuses_the_manifest_publish() {
        let _serialised = io_fault::lock();
        let dir = txn_tmp_dir("root-sync-refuses");
        save_named_store(&dir, &["g0"]);
        {
            let _fault = io_fault::fail_sync_for(&dir.join(NUMERIC_CACHE_FILE));
            let mut g = Graph::open(&dir).unwrap();
            let err = g
                .ensure_named(&named("fresh"))
                .expect_err("the publish cannot make the root's numeric cache durable");
            assert!(
                err.contains("injected fsync fault"),
                "the publish is refused with the reason: {}",
                err
            );
            assert_eq!(
                declared_manifest_slots(&dir),
                vec![0],
                "and the manifest never named the new graph"
            );
        }
        let plain = txn_tmp_dir("root-sync-default-only");
        std::fs::remove_dir_all(&plain).ok();
        {
            let _fault = io_fault::fail_sync_for(&plain.join(NUMERIC_CACHE_FILE));
            let err = Graph::load_dataset("<http://ex/s> <http://ex/p> <http://ex/o> .", "nt")
                .unwrap()
                .save(&plain)
                .expect_err("a default-graph-only save syncs its files too");
            assert!(err.to_string().contains("injected fsync fault"), "{}", err);
        }
        let plain2 = txn_tmp_dir("root-sync-default-only-ok");
        std::fs::remove_dir_all(&plain2).ok();
        Graph::load_dataset("<http://ex/s> <http://ex/p> <http://ex/o> .", "nt")
            .unwrap()
            .save(&plain2)
            .unwrap();
        assert_eq!(Graph::open(&plain2).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&plain).ok();
        std::fs::remove_dir_all(&plain2).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_torn_wal_append_freezes_the_tree_and_keeps_every_acknowledged_batch() {
        let _serialised = io_fault::lock();
        let dir = txn_tmp_dir("torn-wal-append");
        save_named_store(&dir, &[]);
        let tr = |s: &str| [named(s), named("p"), named("o")];
        let mut g = Graph::open(&dir).unwrap();
        g.apply_delta(&[tr("acked-a")], &[]).unwrap();
        g.apply_delta(&[tr("acked-b")], &[]).unwrap();

        io_fault::arm(&io_fault::WAL_DROP_TAIL, 1);
        let failed = g
            .apply_delta(&[tr("torn-c")], &[])
            .expect_err("the injected append reports its failure");
        assert!(
            failed.contains("a WAL append failed; the store is frozen"),
            "the failure freezes the tree and says so: {}",
            failed
        );
        let refused = g
            .apply_delta(&[tr("after-d")], &[])
            .expect_err("the frozen tree refuses");
        assert!(
            refused.contains("durable write refused"),
            "and later writes are refused rather than acknowledged: {}",
            refused
        );
        drop(g);

        let reopened = Graph::open(&dir).unwrap();
        assert_eq!(
            reopened.len(),
            3,
            "the seed plus both acknowledged batches survive the reopen"
        );
        assert!(reopened.id_of(&named("acked-a")).is_some());
        assert!(reopened.id_of(&named("acked-b")).is_some());
        assert!(
            reopened.id_of(&named("torn-c")).is_none(),
            "the torn batch was never acknowledged, so it is not there"
        );
        assert!(
            reopened.id_of(&named("after-d")).is_none(),
            "and the refused batch reached no log"
        );
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_torn_journal_append_poisons_the_tree_and_keeps_every_acknowledged_batch() {
        let _serialised = io_fault::lock();
        let dir = txn_tmp_dir("torn-journal-append");
        save_named_store(&dir, &["g0"]);
        let tr = |s: &str| [named(s), named("p"), named("o")];
        let mut g = Graph::open(&dir).unwrap();
        g.apply_delta(&[tr("acked-a")], &[]).unwrap();

        io_fault::arm(&io_fault::JOURNAL_DROP_TAIL, 1);
        let (applied, failed) = g
            .commit_txn_ops_checked(&[TxnOp::Insert {
                slot: None,
                triple: tr("torn-c"),
            }])
            .expect_err("the injected frame append reports its failure");
        assert!(
            applied,
            "part of the frame may be on disk, so the commit is reported as possibly applied"
        );
        assert!(
            failed.contains("txn journal commit failed"),
            "and it says the journal commit failed: {}",
            failed
        );
        let refused = g
            .apply_delta(&[tr("after-d")], &[])
            .expect_err("the poisoned tree refuses this graph's own write");
        assert!(refused.contains("durable write refused"), "{}", refused);
        let refused_child = g.named[0]
            .1
            .apply_delta(&[tr("after-child")], &[])
            .expect_err("and a named graph's write in the same tree");
        assert!(
            refused_child.contains("durable write refused"),
            "the whole TREE stops taking durable writes, not just the graph that failed: {}",
            refused_child
        );
        let refused_frame = g
            .commit_txn_ops_checked(&[TxnOp::Insert {
                slot: None,
                triple: tr("after-e"),
            }])
            .expect_err("and so is a second frame");
        assert!(!refused_frame.0, "refused unwritten");
        drop(g);

        let reopened = Graph::open(&dir).unwrap();
        assert_eq!(
            reopened.len(),
            2,
            "the seed plus the acknowledged batch survive the reopen"
        );
        assert!(reopened.id_of(&named("acked-a")).is_some());
        assert_eq!(
            reopened.named.len(),
            1,
            "and the named graph is still there"
        );
        assert_eq!(
            reopened.named[0].1.len(),
            1,
            "with exactly the triple it was saved with"
        );
        for never_acked in ["torn-c", "after-d", "after-e", "after-child"] {
            assert!(
                reopened.id_of(&named(never_acked)).is_none(),
                "{} was never acknowledged",
                never_acked
            );
        }
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_detached_named_handle_keeps_its_manifest_entry_after_a_sibling_drop() {
        let dir = txn_tmp_dir("detached-sibling-drop");
        save_named_store(&dir, &["g0", "g1", "g2"]);
        let mut root = Graph::open(&dir).unwrap();
        let (name, mut detached) = root.pop_named().unwrap();
        root.drop_named_durable(&named("g0")).unwrap();
        detached.apply_delta(&[one_triple()], &[]).unwrap();
        drop(detached);
        drop(root);
        let reopened = Graph::open(&dir).unwrap();
        assert!(reopened
            .named_graph(&name)
            .unwrap()
            .id_of(&named("probe-s"))
            .is_some());
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_detached_named_handle_keeps_the_container_after_the_last_attached_drop() {
        let dir = txn_tmp_dir("detached-last-drop");
        save_named_store(&dir, &["g0", "g1"]);
        let mut root = Graph::open(&dir).unwrap();
        let (name, mut detached) = root.pop_named().unwrap();
        root.drop_named_durable(&named("g0")).unwrap();
        assert_eq!(declared_manifest_slots(&dir), vec![1]);
        assert!(dir.join(NAMED_SUBDIR).join("1").is_dir());
        detached.apply_delta(&[one_triple()], &[]).unwrap();
        drop(detached);
        drop(root);
        let reopened = Graph::open(&dir).unwrap();
        assert!(reopened
            .named_graph(&name)
            .unwrap()
            .id_of(&named("probe-s"))
            .is_some());
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_detached_named_handle_keeps_its_manifest_entry_after_a_create() {
        let dir = txn_tmp_dir("detached-create");
        save_named_store(&dir, &["g0", "g1"]);
        let mut root = Graph::open(&dir).unwrap();
        let (name, mut detached) = root.pop_named().unwrap();
        root.ensure_named(&named("fresh")).unwrap();
        detached.apply_delta(&[one_triple()], &[]).unwrap();
        drop(detached);
        drop(root);
        let reopened = Graph::open(&dir).unwrap();
        assert!(reopened
            .named_graph(&name)
            .unwrap()
            .id_of(&named("probe-s"))
            .is_some());
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn no_drop_path_removes_a_path_outside_the_stores_named_root() {
        let dir = txn_tmp_dir("drop-stays-inside");
        let other = txn_tmp_dir("drop-stays-inside-other");
        let outside = txn_tmp_dir("drop-stays-inside-outside");
        save_named_store(&dir, &["g0"]);
        save_named_store(&other, &["x0"]);
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("sentinel"), b"keep me").unwrap();

        {
            let mut root = Graph::open(&dir).unwrap();
            let mut foreign = Graph::open(&other).unwrap();
            let (_, foreign_child) = foreign.pop_named().expect("the other store's named graph");
            root.push_named(named("foreign"), foreign_child);
            let err = root
                .drop_named_durable(&named("foreign"))
                .expect_err("a graph that is not in a slot of this store cannot be dropped by it");
            assert!(
                err.contains("does not live in a slot of its own under"),
                "{}",
                err
            );
            assert_eq!(declared_manifest_slots(&dir), vec![0]);
            assert!(other.join(NAMED_SUBDIR).join("0").exists());

            root.drop_all_named_durable().unwrap();
            assert!(!dir.join(NAMED_SUBDIR).exists());
            assert!(
                other.join(NAMED_SUBDIR).join("0").exists(),
                "a batch drop removes this store's container, never a foreign child's directory"
            );
        }
        assert_eq!(
            Graph::open(&other).unwrap().named.len(),
            1,
            "the other store still has its named graph"
        );

        #[cfg(unix)]
        {
            let named_dir = dir.join(NAMED_SUBDIR);
            std::fs::create_dir_all(&named_dir).unwrap();
            std::os::unix::fs::symlink(&outside, named_dir.join("7")).unwrap();
            let err = remove_named_slot(&named_dir, 7).expect_err("a symlink is not a slot");
            assert!(err.to_string().contains("is not a directory"), "{}", err);
            assert!(
                outside.join("sentinel").exists(),
                "the link target is untouched"
            );
            std::fs::remove_file(named_dir.join("7")).unwrap();
        }

        #[cfg(unix)]
        {
            let staged = staging_sibling(&dir.join(NAMED_SUBDIR), "drop-old");
            std::os::unix::fs::symlink(&outside, &staged).unwrap();
            let err = recover_named_drop(&dir).expect_err("a symlinked staging sibling");
            assert!(err.to_string().contains("is not a directory"), "{}", err);
            assert!(
                outside.join("sentinel").exists(),
                "recovery does not follow the link out of the store"
            );
            std::fs::remove_file(&staged).unwrap();
        }

        assert_eq!(parse_slot_name(".."), None);
        {
            let escaped = dir
                .join(NAMED_SUBDIR)
                .join("..")
                .join("..")
                .join(format!("sparq_escaped_{}", std::process::id()));
            std::fs::remove_dir_all(&escaped).ok();
            Graph::default().save(&escaped).unwrap();
            let mut root = Graph::open(&dir).unwrap();
            let child = Graph::open(&escaped).unwrap();
            assert_eq!(
                child.named_slot_in(&dir.join(NAMED_SUBDIR)),
                None,
                "a directory reached through `..` is not a slot of this store"
            );
            root.push_named(named("escaped"), child);
            assert!(root
                .drop_named_durable(&named("escaped"))
                .expect_err("refused")
                .contains("does not live in a slot of its own under"));
            assert!(
                escaped.join("dict-meta.bin").exists(),
                "and it is still there"
            );
            drop(root);
            std::fs::remove_dir_all(&escaped).ok();
        }

        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&other).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn an_in_memory_child_of_a_durable_parent_refuses_manifest_changes() {
        let dir = txn_tmp_dir("drop-in-memory-child");
        save_named_store(&dir, &["g0"]);
        let mut root = Graph::open(&dir).unwrap();
        assert!(root.set_named(named("ram"), Graph::default()).is_err());
        root.push_named(named("ram"), Graph::default());
        assert!(root.drop_named_durable(&named("ram")).is_err());
        assert_eq!(declared_manifest_slots(&dir), vec![0]);
        assert!(dir.join(NAMED_SUBDIR).join("0").is_dir());
        drop(root);
        assert_eq!(Graph::open(&dir).unwrap().named.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_foreign_named_child_is_never_recorded_in_this_stores_manifest() {
        let dir = txn_tmp_dir("foreign-slot");
        let other = txn_tmp_dir("foreign-slot-other");
        save_named_store(&dir, &["g0", "g1"]);
        save_named_store(&other, &["x0", "x1"]);
        {
            let mut root = Graph::open(&dir).unwrap();
            let mut foreign = Graph::open(&other).unwrap();
            let (_, foreign_child) = foreign.pop_named().expect("the other store's slot 1");
            assert_eq!(
                foreign_child.named_slot_in(&other.join(NAMED_SUBDIR)),
                Some(1),
                "it is slot 1 of the store it belongs to"
            );
            assert_eq!(
                foreign_child.named_slot_in(&dir.join(NAMED_SUBDIR)),
                None,
                "and no slot at all of this one"
            );
            root.push_named(named("foreign"), foreign_child);
            let err = root
                .ensure_named(&named("fresh"))
                .expect_err("the set cannot be recorded in this store's manifest");
            assert!(
                err.contains("does not live in a slot of its own under"),
                "{}",
                err
            );
            assert_eq!(declared_manifest_slots(&dir), vec![0, 1]);
            assert_eq!(
                present_named_slots(&dir.join(NAMED_SUBDIR)).unwrap(),
                [0, 1].into_iter().collect(),
                "and no half-created slot was left behind"
            );
        }
        let dup = vec![(0u32, named("a")), (0u32, named("b"))];
        let err = write_named_manifest(&dir, &dup, 2).expect_err("duplicate slots");
        assert!(err.to_string().contains("claim slot 0"), "{}", err);
        let path = dir.join(NAMED_MANIFEST);
        let mut bytes = std::fs::read(&path).unwrap();
        let name_len = u32::from_le_bytes(bytes[21..25].try_into().unwrap()) as usize;
        let second_slot = 16 + 4 + 1 + 4 + name_len;
        assert_eq!(
            u32::from_le_bytes(bytes[second_slot..second_slot + 4].try_into().unwrap()),
            1,
            "the second entry is slot 1 before it is corrupted"
        );
        bytes[second_slot..second_slot + 4].copy_from_slice(&0u32.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        match read_named_manifest(&dir) {
            Err(e) => assert!(e.to_string().contains("two entries claim slot 0"), "{}", e),
            Ok(_) => panic!("a manifest naming one slot twice must not be read"),
        }
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&other).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn the_layout_log_collapses_when_an_ancestor_is_replaced() {
        let tree = TreeState::detached();
        let root = std::path::Path::new("/store");
        let slot = |i: u32| root.join(NAMED_SUBDIR).join(i.to_string());
        for i in 0..64 {
            tree.record_replacement(&slot(i));
        }
        let entries = |t: &TreeState| {
            t.layout
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replaced
                .len()
        };
        assert_eq!(
            entries(&tree),
            64,
            "sibling slots do not subsume one another"
        );
        assert!(
            tree.replaced_since(&slot(7), 0).is_some(),
            "a handle in a replaced slot is stale"
        );
        assert!(
            tree.replaced_since(root, 0).is_none(),
            "and the root, which was not replaced, is not"
        );
        let generation = tree.record_tree_replacement(root);
        assert_eq!(
            entries(&tree),
            1,
            "the root's replacement subsumes every entry beneath it"
        );
        assert_eq!(tree.replaced_since(&slot(7), 0).unwrap().1, generation);
        assert_eq!(tree.replaced_since(root, 0).unwrap().1, generation);
        assert!(
            tree.replaced_since(&slot(7), generation).is_none(),
            "a handle stamped at the swap is not stale"
        );
        assert!(
            tree.replaced_since(std::path::Path::new("/other/named/7"), 0)
                .is_none(),
            "and another tree's directory is not this tree's business"
        );
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_compaction_collapses_the_layout_entries_left_by_dropped_named_graphs() {
        let dir = txn_tmp_dir("layout-collapse");
        save_named_store(&dir, &["g0"]);
        let mut g = Graph::open(&dir).unwrap();
        let entries = |g: &Graph| {
            g.tree
                .layout
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replaced
                .len()
        };
        assert_eq!(
            entries(&g),
            0,
            "a freshly opened store has replaced nothing"
        );
        for i in 0..8 {
            let name = named(&format!("cycle-{i}"));
            g.ensure_named(&name).unwrap();
            assert!(g.drop_named_durable(&name).unwrap());
        }
        assert_eq!(
            entries(&g),
            8,
            "one entry per dropped slot, each a distinct directory"
        );
        g.apply_delta(&[one_triple()], &[]).unwrap();
        g.compact().unwrap();
        assert_eq!(entries(&g), 1, "the whole-tree swap subsumes them all");
        drop(g);
        let reopened = Graph::open(&dir).unwrap();
        assert_eq!(reopened.named.len(), 1, "g0 survives");
        assert!(
            reopened.id_of(&named("probe-s")).is_some(),
            "and the write made after the compaction is there"
        );
        drop(reopened);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_drop_records_the_removed_slot_with_detached_handles() {
        let dir = txn_tmp_dir("drop-records-removed-slot");
        save_named_store(&dir, &["g0", "g1"]);
        let named_dir = dir.join(NAMED_SUBDIR);
        let mut root = Graph::open(&dir).unwrap();
        let mut detached =
            Graph::open_dir(&named_dir.join("1"), root.lock.clone(), true, Role::Child).unwrap();
        detached.tree = root.tree.clone();
        detached.generation = root.tree.generation();
        root.drop_named_durable(&named("g1")).unwrap();
        assert_eq!(declared_manifest_slots(&dir), vec![0]);
        assert!(!named_dir.join("1").exists());
        assert!(detached.apply_delta(&[one_triple()], &[]).is_err());
        drop(detached);
        drop(root);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn two_attached_children_on_one_slot_are_refused_before_anything_is_published() {
        let dir = txn_tmp_dir("duplicate-attached-slot");
        save_named_store(&dir, &["g0", "g1"]);
        let named_dir = dir.join(NAMED_SUBDIR);
        {
            let mut root = Graph::open(&dir).unwrap();
            let mut alias =
                Graph::open_dir(&named_dir.join("1"), root.lock.clone(), true, Role::Child)
                    .unwrap();
            alias.tree = std::sync::Arc::clone(&root.tree);
            alias.generation = root.tree.generation();
            root.push_named(named("alias"), alias);
            let err = root
                .ensure_named(&named("fresh"))
                .expect_err("a set that names one slot twice is not published");
            assert!(err.contains("claim slot 1 of"), "{}", err);
            assert_eq!(declared_manifest_slots(&dir), vec![0, 1]);
            assert_eq!(
                present_named_slots(&named_dir).unwrap(),
                [0, 1].into_iter().collect(),
                "and no slot was reserved for the graph that was not created"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn drop_all_named_records_the_container_once_whatever_the_store_holds() {
        let dir = txn_tmp_dir("drop-all-one-record");
        save_named_store(&dir, &["g0", "g1", "g2", "g3", "g4", "g5"]);
        {
            let mut g = Graph::open(&dir).unwrap();
            assert_eq!(g.named.len(), 6);
            let entries = |g: &Graph| {
                g.tree
                    .layout
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .replaced
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
            };
            assert!(entries(&g).is_empty(), "nothing replaced yet");
            g.drop_all_named_durable().unwrap();
            assert_eq!(
                entries(&g),
                vec![dir.join(NAMED_SUBDIR)],
                "one entry, the container, however many graphs were dropped"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_manifest_with_bytes_after_its_last_entry_is_refused() {
        let dir = txn_tmp_dir("manifest-trailing-bytes");
        save_named_store(&dir, &["g0", "g1"]);
        let path = dir.join(NAMED_MANIFEST);
        let good = std::fs::read(&path).unwrap();
        assert_eq!(declared_manifest_slots(&dir), vec![0, 1]);

        let mut trailing = good.clone();
        trailing.extend_from_slice(b"an older, longer manifest's tail");
        std::fs::write(&path, &trailing).unwrap();
        match read_named_manifest(&dir) {
            Err(e) => assert!(
                e.to_string().contains("bytes follow the last of the"),
                "{}",
                e
            ),
            Ok(_) => panic!("a manifest with trailing bytes must not be read"),
        }
        assert!(Graph::open(&dir).is_err(), "the open is refused too");
        std::fs::write(&path, &good).unwrap();
        assert_eq!(
            Graph::open(&dir).unwrap().named.len(),
            2,
            "the intact manifest still opens"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn a_writable_open_cleans_undeclared_slots_and_keeps_declared_children() {
        let dir = txn_tmp_dir("undeclared-slot-cleanup");
        save_named_store(&dir, &["g0", "g1"]);
        let named_dir = dir.join(NAMED_SUBDIR);
        copy_tree(&named_dir.join("1"), &named_dir.join("9")).unwrap();
        let before = tree_image(&named_dir.join("1"));
        let g = Graph::open(&dir).unwrap();
        assert_eq!(g.named.len(), 2);
        assert!(!named_dir.join("9").exists());
        // A writable open may create empty log files in a declared child.
        assert!(before
            .iter()
            .all(|entry| tree_image(&named_dir.join("1")).contains(entry)));
        drop(g);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    fn tree_image(dir: &std::path::Path) -> Vec<(std::path::PathBuf, u64)> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(at) = stack.pop() {
            for entry in std::fs::read_dir(&at).expect("the sub-tree is readable") {
                let entry = entry.unwrap();
                let meta = entry.metadata().unwrap();
                if meta.is_dir() {
                    stack.push(entry.path());
                } else {
                    let rel = entry.path().strip_prefix(dir).unwrap().to_path_buf();
                    out.push((rel, meta.len()));
                }
            }
        }
        out.sort();
        out
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn only_a_canonical_slot_name_is_a_slot_id() {
        assert_eq!(parse_slot_name("5"), Some(5));
        assert_eq!(parse_slot_name("0"), Some(0));
        assert_eq!(parse_slot_name("4294967295"), Some(u32::MAX));
        for not_a_slot in ["05", "+5", " 5", "5 ", "", "5x", "-1", "4294967296"] {
            assert_eq!(parse_slot_name(not_a_slot), None, "{}", not_a_slot);
        }
        let dir = txn_tmp_dir("non-canonical-slot");
        save_named_store(&dir, &["g0"]);
        let named_dir = dir.join(NAMED_SUBDIR);
        std::fs::create_dir_all(named_dir.join("05")).unwrap();
        assert_eq!(
            present_named_slots(&named_dir).unwrap(),
            [0].into_iter().collect(),
            "`05` is not slot 5, and not a slot at all"
        );
        let g = Graph::open(&dir).unwrap();
        assert_eq!(g.named.len(), 1, "the store opens with its one named graph");
        assert!(
            named_dir.join("05").exists(),
            "and an open removes nothing it did not open"
        );
        drop(g);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn drop_last_named_graph_leaves_an_empty_manifest_and_no_subtree() {
        let dir =
            std::env::temp_dir().join(format!("sparq_drop_last_named_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/d> <http://ex/p> <http://ex/e> .\n\
             <http://ex/x> <http://ex/q> <http://ex/y> <http://ex/only> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        assert!(dir.join("named.bin").exists() && dir.join("named").exists());
        {
            let mut g = Graph::open(&dir).unwrap();
            assert!(g
                .drop_named_durable(&Term::NamedNode(NamedNode::new_unchecked("http://ex/only")))
                .unwrap());
            assert_eq!(g.named.len(), 0);
        }
        assert!(
            declared_manifest_slots(&dir).is_empty(),
            "the manifest names no graphs once the last one is dropped"
        );
        assert!(!dir.join("named").exists(), "and its sub-tree is gone");
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g2.named.len(), 0, "no named graphs resurrected; default graph intact");
        assert_eq!(g2.len(), 1, "the default-graph triple survives");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn drop_all_named_durable_batch_survives_restart() {
        let dir = std::env::temp_dir().join(format!("sparq_drop_all_named_batch_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Graph::load_dataset(
            "<http://ex/d> <http://ex/p> <http://ex/e> .\n\
             <http://ex/a1> <http://ex/p> <http://ex/o> <http://ex/g1> .\n\
             <http://ex/a2> <http://ex/p> <http://ex/o> <http://ex/g2> .\n\
             <http://ex/a3> <http://ex/p> <http://ex/o> <http://ex/g3> .\n\
             <http://ex/a4> <http://ex/p> <http://ex/o> <http://ex/g4> .",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        assert!(dir.join("named.bin").exists());
        for i in 0..4 {
            assert!(dir.join("named").join(i.to_string()).exists(), "sub-dir {i} present before DROP ALL");
        }
        {
            let mut g = Graph::open(&dir).unwrap();
            assert_eq!(g.named.len(), 4);
            g.drop_all_named_durable().unwrap();
            assert_eq!(
                g.named.len(),
                0,
                "every named graph gone in memory after the batch drop"
            );
            g.drop_all_named_durable().unwrap();
            assert_eq!(g.named.len(), 0);
        }
        assert!(
            declared_manifest_slots(&dir).is_empty(),
            "the manifest names no graphs after the batch drop"
        );
        assert!(
            !dir.join("named").exists(),
            "named/ sub-tree removed by the batch drop"
        );
        assert!(!dir.join("named.drop-new").exists() && !dir.join("named.drop-old").exists());
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g2.named.len(), 0, "no named graph resurrected after restart");
        assert_eq!(g2.len(), 1, "the default-graph triple survives the batch DROP ALL");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_str_with_base_resolves_relative_iris() {
        let g = Graph::load_str_with_base("<a> <p> <../up/o> .", "turtle", "http://ex/dir/").unwrap();
        let scan = g.store.scan(&[None, None, None]);
        let t = scan.to_spo(&scan.rows.as_ref()[0]);
        assert_eq!(g.dict.term(t[0]).to_string(), "<http://ex/dir/a>");
        assert_eq!(g.dict.term(t[1]).to_string(), "<http://ex/dir/p>");
        assert_eq!(g.dict.term(t[2]).to_string(), "<http://ex/up/o>");

        // A document's own @base still wins over the parameter (RFC 3986 layering).
        let g = Graph::load_str_with_base("@base <http://other/> . <a> <p> <o> .", "turtle", "http://ex/").unwrap();
        let scan = g.store.scan(&[None, None, None]);
        let t = scan.to_spo(&scan.rows.as_ref()[0]);
        assert_eq!(g.dict.term(t[0]).to_string(), "<http://other/a>");

        // TriG routes through the base-aware parser too (named graphs folded, as load_str).
        let g = Graph::load_str_with_base("<g> { <a> <p> <o> . }", "trig", "http://ex/").unwrap();
        assert_eq!(g.len(), 1);

        // N-Triples has no relative IRIs: base is accepted and ignored.
        let g = Graph::load_str_with_base("<http://ex/a> <http://ex/p> <http://ex/o> .", "ntriples", "http://b/")
            .unwrap();
        assert_eq!(g.len(), 1);

        assert!(Graph::load_str_with_base("<a> <p> <o> .", "turtle", "not a iri").is_err());
    }

    /// `Dict::iter` covers exactly the real ids `1..=len()` in order, with parts that
    /// reconstruct to the same terms as `term()`.
    #[test]
    fn dict_iter_is_dense_and_complete() {
        let g = Graph::load_str(
            "@prefix : <http://ex/> . :a :p \"lit\"@en . :a :q 99999999999 . _:b :p :a .",
            "turtle",
        )
        .unwrap();
        let d = &g.dict;
        let items: Vec<(Id, String)> = d.iter().map(|(id, _)| (id, d.term(id).to_string())).collect();
        assert_eq!(items.len(), d.len());
        assert_eq!(d.iter().len(), d.len(), "ExactSizeIterator must agree with len()");
        for (i, (id, _)) in items.iter().enumerate() {
            assert_eq!(*id, (i + 1) as Id, "ids must be dense and 1-based");
        }
        let all: Vec<String> = items.into_iter().map(|(_, t)| t).collect();
        assert!(all.iter().any(|t| t == "<http://ex/a>"));
        assert!(all.iter().any(|t| t == "\"lit\"@en"));
    }

    /// `Graph::iter_ids` / `iter_ids_sorted`: full coverage in canonical order, the
    /// requested sort column actually sorted, and the delta-overlay merged in.
    #[test]
    fn graph_iter_ids_orders_and_overlay() {
        let mut g = Graph::load_str(
            "@prefix : <http://ex/> . :b :p :x . :a :p :y . :a :q :x . :c :r 5 .",
            "turtle",
        )
        .unwrap();
        let spo: Vec<[Id; 3]> = g.iter_ids().collect();
        assert_eq!(spo.len(), g.len());
        assert!(spo.windows(2).all(|w| w[0] <= w[1]), "iter_ids must be (S,P,O)-sorted");
        // Same triple set through the object-sorted order.
        let mut by_obj: Vec<[Id; 3]> = g.iter_ids_sorted(2).collect();
        assert!(by_obj.windows(2).all(|w| w[0][2] <= w[1][2]), "col 2 must be sorted");
        let mut spo_sorted = spo.clone();
        spo_sorted.sort_unstable();
        by_obj.sort_unstable();
        assert_eq!(spo_sorted, by_obj);
        // Distinct subjects via run boundaries == 3 (:a :b :c).
        let mut subjects: Vec<Id> = spo.iter().map(|t| t[0]).collect();
        subjects.dedup();
        assert_eq!(subjects.len(), 3);
        // Overlay: an applied delta must appear in (and disappear from) the iterator.
        let t = |s: &str| Term::NamedNode(NamedNode::new_unchecked(format!("http://ex/{s}")));
        g.apply_delta(&[[t("z"), t("p"), t("x")]], &[]).unwrap();
        assert_eq!(g.iter_ids().len(), 5);
        assert_eq!(g.iter_ids().count(), 5);
        g.apply_delta(&[], &[[t("z"), t("p"), t("x")]]).unwrap();
        assert_eq!(g.iter_ids().count(), 4);
    }

    /// REGRESSION (sparq-py TODO): `Graph::save` on a graph whose numeric cache went
    /// SPARSE (`into_compressed`) must not panic — the dense cache is recomputed from
    /// the dictionary on save, and the round-trip preserves numeric query behaviour.
    #[cfg(feature = "mmap")]
    #[test]
    fn save_after_into_compressed_sparse_numerics() {
        let dir = std::env::temp_dir().join(format!("sparq_sparse_save_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let g = Graph::load_str(
            "@prefix : <http://ex/> . :a :v 1.5 . :b :v 2.5 . :c :p :a .",
            "turtle",
        )
        .unwrap()
        .into_compressed();
        g.save(&dir).unwrap();
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(g2.len(), 3);
        // The numeric cache must have round-tripped: 1.5 / 2.5 still resolve.
        let vals: Vec<f64> =
            g2.dict.iter().filter_map(|(id, _)| g2.numeric_value(id)).collect();
        assert!(vals.contains(&1.5) && vals.contains(&2.5), "numerics must survive: {vals:?}");
        drop(g2);
        // And save_compressed takes the same path.
        std::fs::remove_dir_all(&dir).ok();
        g.save_compressed(&dir).unwrap();
        assert_eq!(Graph::open(&dir).unwrap().len(), 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-7ph8) The streamed numerics/temporals save must write BYTE-IDENTICAL
    /// `numerics-v3.bin`/`temporals-v4.bin` to the old dense-materialise path — for a DENSE-owned
    /// cache, a SPARSE cache (`into_compressed`), AND a graph carrying temporal literals — so
    /// the bounded-RSS finalize is purely a memory optimisation, never an on-disk format change.
    /// We prove it by comparing the streamed files against a reference dense computation done
    /// directly off the dictionary, and by checking the exact on-disk sizes (`n*8`, `n*9`).
    #[cfg(feature = "mmap")]
    #[test]
    fn streamed_caches_byte_identical_to_dense() {
        // A mix: numeric literals, temporal literals (dateTime + date), and many plain IRIs/
        // strings so the caches are MOSTLY empty — the case that used to spike a dense buffer.
        let ttl = "@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
             :a :v 1.5 . :b :v 2.5 . :c :n \"42\"^^xsd:integer .\n\
             :d :t \"2020-01-02T03:04:05Z\"^^xsd:dateTime .\n\
             :e :t \"2021-06-07\"^^xsd:date .\n\
             :f :label \"just a string\" . :g :p :a . :h :p :b .";

        // Reference dense bytes computed straight from a dict (the pre-streaming layout):
        // `n` LE f64 numerics; then `n` LE f64 temporal instants followed by `n` flag bytes.
        let reference = |dict: &Dict| -> (Vec<u8>, Vec<u8>) {
            let n = dict.len();
            let mut num = NUMERICS_MAGIC.to_vec();
            let mut inst = Vec::new();
            let mut flags = Vec::new();
            for id in 1..=n as Id {
                num.extend_from_slice(&numeric_of(&dict.term(id)).to_le_bytes());
                match temporal_of_id(dict, id) {
                    Some(t) => {
                        inst.extend_from_slice(&t.instant.to_le_bytes());
                        flags.push(temp_flag(t));
                    }
                    None => {
                        inst.extend_from_slice(&f64::NAN.to_le_bytes());
                        flags.push(0);
                    }
                }
            }
            inst.extend_from_slice(&flags); // temporals-v4.bin = instants || flags
            (num, inst)
        };

        for sparse in [false, true] {
            for compressed in [false, true] {
                let g = {
                    let g = Graph::load_str(ttl, "turtle").unwrap();
                    if sparse { g.into_compressed() } else { g }
                };
                let (want_num, want_temp) = reference(&g.dict);
                let dir = std::env::temp_dir()
                    .join(format!("sparq_stream_caches_{}_{sparse}_{compressed}", std::process::id()));
                std::fs::remove_dir_all(&dir).ok();
                if compressed {
                    g.save_compressed(&dir).unwrap();
                } else {
                    g.save(&dir).unwrap();
                }

                let got_num = std::fs::read(dir.join(NUMERIC_CACHE_FILE)).unwrap();
                let got_temp = std::fs::read(dir.join(TEMPORAL_CACHE_FILE)).unwrap();
                let n = g.dict.len();
                assert_eq!(got_num.len(), 8 + n * 8, "numerics-v3.bin size (sparse={sparse} compressed={compressed})");
                assert_eq!(got_temp.len(), n * 9, "temporals-v4.bin size (sparse={sparse} compressed={compressed})");
                assert_eq!(got_num, want_num, "streamed numerics != dense (sparse={sparse} compressed={compressed})");
                assert_eq!(got_temp, want_temp, "streamed temporals != dense (sparse={sparse} compressed={compressed})");

                // And the caches still resolve after a re-open (mmap path).
                let g2 = Graph::open(&dir).unwrap();
                // 42 is an xsd:integer, inline-encoded into its id (never in numerics-v3.bin); the
                // decimals 1.5/2.5 are the cache entries that must round-trip.
                let nums: Vec<f64> = g2.dict.iter().filter_map(|(id, _)| g2.numeric_value(id)).collect();
                assert!(nums.contains(&1.5) && nums.contains(&2.5), "numerics survive: {nums:?}");
                let temporal_count = g2.dict.iter().filter(|(id, _)| g2.temporal_value(*id).is_some()).count();
                assert_eq!(temporal_count, 2, "both temporal literals survive (sparse={sparse} compressed={compressed})");
                std::fs::remove_dir_all(&dir).ok();
            }
        }
    }

    /// (sq-7d3dj.6) The borrowed-path `numerics_of` must produce the SAME f64 cache
    /// as the old owned-path for every dictionary id — including numerics (xsd:decimal/double/float/
    /// integer-subtypes), temporals, plain IRIs, strings, and lang-tagged literals. This is the
    /// load-bearing invariant for the allocation-removal optimisation: the cache bytes are identical
    /// whether built via `dict.term(id)` (old) or `dict.term_parts(id)` (new borrowed path).
    #[test]
    fn numerics_of_borrowed_path_byte_identical_to_owned() {
        let ttl = "@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
            @prefix ex: <http://ex/> .\n\
            ex:a ex:v \"1.5\"^^xsd:decimal .\n\
            ex:b ex:v \"2.5\"^^xsd:double .\n\
            ex:c ex:v \"3.0\"^^xsd:float .\n\
            ex:d ex:v \"42\"^^xsd:integer .\n\
            ex:e ex:v \"100\"^^xsd:long .\n\
            ex:f ex:v \"hello\" .\n\
            ex:g ex:v \"bonjour\"@fr .\n\
            ex:h ex:v ex:iri .\n\
            ex:i ex:v \"2020-01-01T00:00:00Z\"^^xsd:dateTime .";
        let g = Graph::load_str(ttl, "turtle").unwrap();
        let dict = &g.dict;
        let n = dict.len();
        // Owned-path reference: the old `numerics_of` logic byte-for-byte.
        let owned: Vec<f64> = (0..n).map(|i| numeric_of(&dict.term(i as Id + 1))).collect();
        // Borrowed-path: current `numerics_of`.
        let borrowed = numerics_of(dict);
        assert_eq!(owned.len(), borrowed.len(), "length mismatch");
        for (idx, (a, b)) in owned.iter().zip(borrowed.iter()).enumerate() {
            let id = idx as Id + 1;
            // Compare as bits: NaN == NaN in the cache (we want byte-identical, not IEEE equality).
            assert_eq!(
                a.to_bits(), b.to_bits(),
                "id {}: owned bits {:016x} != borrowed bits {:016x}",
                id, a.to_bits(), b.to_bits()
            );
        }
    }

    /// (sq-9781x) Direct unit test for the shared public `parse_xsd_f64`: the XSD
    /// lexical space (specials `NaN`/`INF`/`+INF`/`-INF`), the Rust-only spellings it MUST
    /// reject, ordinary decimals/exponents, and untrimmed padding (this fn does NOT trim —
    /// string constructors preprocess separately). Kept in lock-step with the substrate re-export's own test.
    #[test]
    fn parse_xsd_f64_shared_acceptance_set() {
        assert_eq!(parse_xsd_f64("NaN").map(f64::to_bits), Some(f64::NAN.to_bits()));
        assert_eq!(parse_xsd_f64("INF"), Some(f64::INFINITY));
        assert_eq!(parse_xsd_f64("+INF"), Some(f64::INFINITY));
        assert_eq!(parse_xsd_f64("-INF"), Some(f64::NEG_INFINITY));
        assert_eq!(parse_xsd_f64("6"), Some(6.0));
        assert_eq!(parse_xsd_f64("+1"), Some(1.0));
        assert_eq!(parse_xsd_f64("1.5E2"), Some(150.0));
        assert_eq!(parse_xsd_f64("-0.0").map(f64::to_bits), Some((-0.0f64).to_bits()));
        // Rust-`FromStr`-only spellings the XSD lexical space forbids: rejected.
        for bad in ["inf", "+inf", "-inf", "infinity", "-infinity", "Infinity", "nan", "NAN"] {
            // Positional arg (not inline `{bad}`) to dodge the CodeQL false positive.
            assert_eq!(parse_xsd_f64(bad), None, "must reject {:?}", bad);
        }
        // Ill-formed / non-numeric: rejected.
        for bad in ["", "abc", "1_000", "0x1p4", " 1", "1 "] {
            assert_eq!(parse_xsd_f64(bad), None, "must reject {:?}", bad);
        }
    }

    /// (sq-74oy4 / sq-6b1lj) DIRECT unit test of the public DATATYPE-AWARE cache
    /// acceptance `numeric_cache_value` (and thereby `cached_numeric_f64` /
    /// `numeric_literal_f64`): raw lexical/facet validation and finite capacity.
    /// Decimal notation and boundary whitespace are invalid integer lexicals. This is the
    /// in-crate coverage anchor for the new fns; the CROSS-crate agreement with
    /// `Num::of_literal` is pinned in `sparq-substrate`'s `cache_f64_seam_vs_as_numeric_differential`.
    #[test]
    fn numeric_cache_value_datatype_aware_acceptance() {
        let xi = xsd::INTEGER.as_str();
        let xd = xsd::DECIMAL.as_str();
        let xdbl = xsd::DOUBLE.as_str();
        let xf = xsd::FLOAT.as_str();
        // Raw integer lexicals are signed digits, without XML preprocessing.
        assert_eq!(numeric_cache_value("5", xi), Some(5.0));
        assert_eq!(numeric_cache_value(" 5 ", xi), None); // raw RDF lexical, not a string cast
        assert_eq!(numeric_cache_value("+7", xi), Some(7.0));
        assert_eq!(numeric_cache_value("5.", xi), None); // decimal notation is not an integer lexical
        assert_eq!(numeric_cache_value("5.0", xi), None); // zero fractional value does not change the grammar
        assert_eq!(numeric_cache_value("5.5", xi), None); // fraction on an integer
        assert_eq!(numeric_cache_value(".5", xi), None); // no integer part, scale 1
        assert_eq!(numeric_cache_value("1E2", xi), None); // exponent on an integer
        assert_eq!(numeric_cache_value("9999999999999999999999999999999999999999", xi), None); // >i128
        // Decimal cache hits also require a safe round trip.
        assert_eq!(numeric_cache_value("1.5", xd), Some(1.5));
        assert_eq!(numeric_cache_value(".5", xd), Some(0.5));
        assert_eq!(numeric_cache_value("007.50", xd), Some(7.5));
        assert_eq!(numeric_cache_value("1E2", xd), None); // exponent on a decimal
        assert_eq!(numeric_cache_value("9999999999999999999999999999999999999999.5", xd), None);
        // float/double: XSD doubleRep spellings; genuine NaN reads back as a cache MISS.
        assert_eq!(numeric_cache_value("1.5E2", xdbl), Some(150.0));
        assert_eq!(numeric_cache_value("INF", xdbl), Some(f64::INFINITY));
        assert_eq!(numeric_cache_value("3.0", xf), Some(3.0));
        assert_eq!(numeric_cache_value("inf", xdbl), None); // Rust-only spelling
        assert_eq!(numeric_cache_value("NaN", xdbl), None); // genuine NaN -> sentinel miss
        // non-numeric datatype: always None.
        assert_eq!(numeric_cache_value("5", xsd::STRING.as_str()), None);
    }

    /// (sq-9781x / sq-6b1lj) PLUMBING check that the numeric-value cache's decision
    /// matches the cache's OWN documented acceptance function `numeric_cache_value` (the
    /// DATATYPE-AWARE gate over the shared `parse_xsd_f64`): a cache HIT
    /// (`numeric_value(id).is_some()`) is EQUIVALENT to `numeric_cache_value(value, datatype)`
    /// being `Some`, and the cached f64 is EXACTLY that value. Because the model here is the
    /// SAME function the cache calls, this pins the wiring (build path ⟺ the acceptance fn),
    /// not the cross-crate agreement with `Num::of_literal` — that TRUE differential is
    /// `sparq_substrate::numeric` `cache_f64_seam_vs_as_numeric_differential`. A stored-NaN
    /// value folds to a cache MISS (the cache uses NaN as its "not cached" sentinel, so a
    /// genuine `NaN`^^xsd:double falls through to the evaluator). Covers whitespace padding,
    /// leading `+`, the XSD specials, the Rust-only spellings, exponent forms, empty/`abc`,
    /// high-precision decimals, `2^53 ± 1`, and the sq-6b1lj per-datatype-ill-formed lexicals.
    #[test]
    fn numeric_cache_hit_matches_shared_parse_xsd_f64_plumbing() {
        // (lexical, datatype-suffix). Each becomes one distinct dictionary literal.
        let cases: &[(&str, &str)] = &[
            (" 1", "xsd:integer"),      // whitespace-padded (leading): invalid raw lexical
            ("1 ", "xsd:integer"),      // whitespace-padded (trailing)
            ("\t2\n", "xsd:integer"),   // other whitespace
            ("+3", "xsd:integer"),      // leading +
            ("INF", "xsd:double"),      // XSD special
            ("-INF", "xsd:double"),     // XSD special
            ("+INF", "xsd:double"),     // XSD special
            ("NaN", "xsd:double"),      // XSD special -> NaN value -> cache MISS (sentinel)
            ("inf", "xsd:double"),      // Rust-only spelling -> REJECTED
            ("infinity", "xsd:double"), // Rust-only spelling -> REJECTED
            ("Infinity", "xsd:double"), // Rust-only spelling -> REJECTED
            ("nan", "xsd:double"),      // Rust-only spelling -> REJECTED
            ("1.5E2", "xsd:double"),    // exponent
            ("-2.5e-1", "xsd:double"),  // exponent, negative
            ("abc", "xsd:integer"),     // not a number -> REJECTED
            ("", "xsd:integer"),        // empty -> REJECTED
            ("1.000000000000000001", "xsd:decimal"), // high-precision decimal
            ("9007199254740993", "xsd:integer"),     // 2^53 + 1
            ("9007199254740991", "xsd:integer"),     // 2^53 - 1
            ("3.0", "xsd:float"),       // ordinary float
            ("007.50", "xsd:decimal"),  // leading zeros
            // sq-6b1lj: datatype-ill-formed lexicals -> cache MISS (of_literal type-errors).
            ("1.5", "xsd:integer"),     // fraction on an integer -> REJECTED
            ("1E2", "xsd:decimal"),     // exponent on a decimal -> REJECTED
            ("1E2", "xsd:integer"),     // exponent on an integer -> REJECTED
        ];
        let mut ttl = String::from(
            "@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n@prefix ex: <http://ex/> .\n",
        );
        // Use a fresh subject per case so every literal is a distinct object term (equal
        // (lexical, datatype) pairs would intern to one id, but ours are all distinct).
        for (i, (lex, dt)) in cases.iter().enumerate() {
            // Escape the lexical for a Turtle string literal (only \, ", \t, \n occur here).
            let esc: String = lex
                .chars()
                .flat_map(|c| match c {
                    '\\' => vec!['\\', '\\'],
                    '"' => vec!['\\', '"'],
                    '\t' => vec!['\\', 't'],
                    '\n' => vec!['\\', 'n'],
                    other => vec![other],
                })
                .collect();
            ttl.push_str(&format!("ex:s{} ex:v \"{}\"^^{} .\n", i, esc, dt));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        // For each object literal, compare the cache decision to the evaluator model.
        for (id, tp) in g.dict.iter() {
            let dict::TermParts::Lit { value, datatype, lang: None } = tp else { continue };
            if !is_numeric_datatype_str(datatype) {
                continue;
            }
            // Model: the cache's OWN datatype-aware acceptance (`numeric_cache_value`), which
            // gates on raw lexical/facet validity and folds a NaN value to a miss.
            let model = numeric_cache_value(value, datatype);
            let cached = g.numeric_value(id);
            match (model, cached) {
                (Some(m), Some(c)) => assert_eq!(
                    m.to_bits(),
                    c.to_bits(),
                    "id {}: lexical {:?} cache f64 {:016x} != evaluator f64 {:016x}",
                    id,
                    value,
                    c.to_bits(),
                    m.to_bits()
                ),
                (None, None) => {}
                (m, c) => panic!(
                    "cache/evaluator disagree on acceptance for lexical {:?}: model={:?} cache={:?}",
                    value,
                    m,
                    c
                ),
            }
        }
    }

    /// Raw whitespace and Rust-only spellings must miss the numeric cache.
    #[test]
    fn numeric_cache_rejects_raw_whitespace_and_non_xsd_spellings() {
        let ttl = "@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
            @prefix ex: <http://ex/> .\n\
            ex:pad  ex:v \" 7 \"^^xsd:decimal .\n\
            ex:inf  ex:v \"inf\"^^xsd:double .\n\
            ex:nan  ex:v \"nan\"^^xsd:double .\n\
            ex:good ex:v \"INF\"^^xsd:double .";
        let g = Graph::load_str(ttl, "turtle").unwrap();
        let by_val = |needle: &str| -> Option<f64> {
            g.dict.iter().find_map(|(id, tp)| match tp {
                dict::TermParts::Lit { value, .. } if value == needle => Some(g.numeric_value(id)),
                _ => None,
            }).flatten()
        };
        // Earlier alignment tests wrongly normalized this raw RDF lexical.
        assert_eq!(by_val(" 7 "), None, "padded raw decimal must miss the cache");
        // (b) previously a raw-parse HIT storing inf/NaN, now a MISS (XSD rejects the spelling).
        assert_eq!(by_val("inf"), None, "'inf'^^xsd:double must NOT hit the cache");
        assert_eq!(by_val("nan"), None, "'nan'^^xsd:double must NOT hit the cache");
        // The genuine XSD spelling still hits with the infinity value.
        assert_eq!(by_val("INF"), Some(f64::INFINITY), "'INF'^^xsd:double still hits");
    }

    // Exercise the outlined storage dispatch directly so the coverage
    // ratchet sees every non-mmap cache shape, not only the dominant owned fast path.
    #[test]
    fn numeric_cache_lookup_covers_outlined_storage_variants() {
        let mut sparse_values = rustc_hash::FxHashMap::default();
        sparse_values.insert(2, 2.5);
        let sparse = NumData::Sparse(sparse_values);
        assert_eq!(sparse.lookup(2), Some(2.5));
        assert_eq!(sparse.lookup(1), None);

        let base = std::sync::Arc::new(NumData::Owned(vec![1.5, f64::NAN]));
        let mut extra = rustc_hash::FxHashMap::default();
        extra.insert(3, 3.5);
        let forked = NumData::Forked { base, extra };
        assert_eq!(forked.lookup(1), Some(1.5));
        assert_eq!(forked.lookup(2), None);
        assert_eq!(forked.lookup(3), Some(3.5));
    }

    /// (sq-x32t) Recursively reads every regular file under `dir` and returns true iff
    /// `needle`'s bytes appear in ANY of them — used to prove a deleted term's bytes are PHYSICALLY
    /// gone from the on-disk store (not merely logically hidden by the overlay).
    #[cfg(feature = "mmap")]
    fn on_disk_contains(dir: &std::path::Path, needle: &[u8]) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if on_disk_contains(&p, needle) {
                    return true;
                }
            } else if let Ok(bytes) = std::fs::read(&p) {
                if bytes.windows(needle.len()).any(|w| w == needle) {
                    return true;
                }
            }
        }
        false
    }

    /// (sq-x32t, epic sq-toze.33) ERASURE-COMPLETENESS — the load-bearing test. After
    /// INSERT + DELETE + DROP GRAPH, a `vacuum` (the admin WAL compact/vacuum) must (1) preserve the
    /// LIVE triple set exactly (round-trip), and (2) physically REMOVE the erased data's bytes from
    /// the on-disk store — including a deleted LITERAL VALUE that is no longer referenced (the
    /// dictionary purge), not just hide it behind the delta-overlay. We prove (2) by asserting the
    /// distinctive deleted bytes are present on disk BEFORE the vacuum (so the test can actually
    /// fail) and ABSENT after, and by re-opening to confirm durability.
    #[cfg(feature = "mmap")]
    #[test]
    fn vacuum_erases_deleted_data_bytes_on_disk() {
        let dir = std::env::temp_dir().join(format!("sparq_vacuum_erase_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        // Seed: a default-graph triple to KEEP, a default-graph triple whose object literal will be
        // DELETED, and a NAMED graph that will be DROPped. Distinctive byte markers per datum.
        let g0 = Graph::load_dataset(
            "<http://ex/keep> <http://ex/p> \"KEEP-ME-LIVE-MARKER\" .\n\
             <http://ex/alice> <http://ex/ssn> \"SECRET-SSN-555-00-1234\" .\n\
             <http://ex/n1> <http://ex/p> \"NAMED-GRAPH-DROP-MARKER\" <http://ex/secretgraph> .",
            "nquads",
        )
        .unwrap();
        g0.save(&dir).unwrap();

        // The marked secrets are on disk to begin with (dictionary blob holds the literal values).
        assert!(on_disk_contains(&dir, b"SECRET-SSN-555-00-1234"), "deleted-literal seed must be on disk first");
        assert!(on_disk_contains(&dir, b"NAMED-GRAPH-DROP-MARKER"), "dropped-graph seed must be on disk first");

        {
            let mut g = Graph::open(&dir).unwrap();
            // Logical erasure: DELETE the SSN triple and DROP the named graph (via retraction).
            g.apply_delta(
                &[],
                &[[
                    Term::NamedNode(NamedNode::new_unchecked("http://ex/alice")),
                    Term::NamedNode(NamedNode::new_unchecked("http://ex/ssn")),
                    Term::Literal(Literal::new_simple_literal("SECRET-SSN-555-00-1234")),
                ]],
            )
            .unwrap();
            g.drop_named_durable(&named("secretgraph")).unwrap();

            // Logically hidden — but the WAL/dict bytes still hold the secrets pre-vacuum.
            assert_eq!(dump_terms(&g).len(), 1, "only the KEEP triple remains live");
            assert!(on_disk_contains(&dir, b"SECRET-SSN-555-00-1234"), "pre-vacuum: still on disk (logical only)");

            // VACUUM: physically rewrite the store + purge the dictionary.
            g.vacuum().unwrap();

            // Round-trip: the live set is preserved exactly.
            let live = dump_terms(&g);
            assert_eq!(live.len(), 1);
            assert_eq!(live[0].0, "<http://ex/keep>");
            assert!(g.named.is_empty(), "dropped named graph is gone");
        }

        // The KEEP marker survives; the erased data's bytes are PHYSICALLY GONE from disk.
        assert!(on_disk_contains(&dir, b"KEEP-ME-LIVE-MARKER"), "live data must survive the vacuum");
        assert!(!on_disk_contains(&dir, b"SECRET-SSN-555-00-1234"), "DELETED literal value bytes must be physically erased");
        assert!(!on_disk_contains(&dir, b"NAMED-GRAPH-DROP-MARKER"), "DROPped-graph data bytes must be physically erased");

        // Durability: a fresh open sees exactly the live triple and nothing resurrects.
        let g2 = Graph::open(&dir).unwrap();
        assert_eq!(dump_terms(&g2).len(), 1, "erasure survives reopen");
        assert!(g2.named.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// (sq-x32t) `vacuum` ROUND-TRIP equality across the whole dataset (default + named),
    /// independent of the byte-level erasure check: the post-vacuum quad set must EQUAL the pre-vacuum
    /// live quad set exactly, and survive a reopen.
    #[cfg(feature = "mmap")]
    #[test]
    fn vacuum_preserves_live_dataset_exactly() {
        let dir = std::env::temp_dir().join(format!("sparq_vacuum_roundtrip_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let mut nq = String::new();
        for i in 0..40u32 {
            nq.push_str(&format!("<http://ex/s{i}> <http://ex/p> <http://ex/o{i}> .\n"));
            nq.push_str(&format!("<http://ex/s{i}> <http://ex/q> <http://ex/o{i}> <http://ex/g{}> .\n", i % 3));
        }
        Graph::load_dataset(&nq, "nquads").unwrap().save(&dir).unwrap();

        let mut g = Graph::open(&dir).unwrap();
        // Mutate (insert + delete + drop a graph) so the overlay is non-trivial before vacuum.
        g.apply_delta(
            &[[
                Term::NamedNode(NamedNode::new_unchecked("http://ex/new")),
                Term::NamedNode(NamedNode::new_unchecked("http://ex/p")),
                Term::NamedNode(NamedNode::new_unchecked("http://ex/v")),
            ]],
            &[[
                Term::NamedNode(NamedNode::new_unchecked("http://ex/s0")),
                Term::NamedNode(NamedNode::new_unchecked("http://ex/p")),
                Term::NamedNode(NamedNode::new_unchecked("http://ex/o0")),
            ]],
        )
        .unwrap();
        g.drop_named_durable(&named("g0")).unwrap();

        let before = dump_quads(&g);
        g.vacuum().unwrap();
        let after = dump_quads(&g);
        assert_eq!(before, after, "vacuum must preserve the live dataset exactly (default + named)");
        // The vacuumed graph keeps the directory's lock: a second open is refused while it lives.
        let second = Graph::open(&dir).err().expect("a second open while the vacuumed graph lives");
        assert_eq!(second.kind(), std::io::ErrorKind::WouldBlock, "{second}");
        drop(g);

        let reopened = dump_quads(&Graph::open(&dir).unwrap());
        assert_eq!(before, reopened, "the vacuumed dataset must survive a reopen unchanged");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A swap that fails after the directory changed (here: the new base cannot be opened, nor
    /// can it after recovery) leaves the graph frozen: every later write is refused, never
    /// applied in memory only.
    #[cfg(feature = "mmap")]
    #[test]
    fn a_swap_whose_new_base_does_not_open_freezes_the_graph() {
        let base = std::env::temp_dir().join(format!("sparq_swap_detach_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("g");
        Graph::load_dataset(
            "<http://ex/a> <http://ex/p> <http://ex/o> .\n<http://ex/b> <http://ex/p> <http://ex/o> <http://ex/g0> .\n",
            "nquads",
        )
        .unwrap()
        .save(&dir)
        .unwrap();
        let mut g = Graph::open(&dir).unwrap();
        let t = [
            Term::NamedNode(NamedNode::new_unchecked("http://ex/x")),
            Term::NamedNode(NamedNode::new_unchecked("http://ex/p")),
            Term::NamedNode(NamedNode::new_unchecked("http://ex/o")),
        ];
        // An empty staging directory: the renames succeed, re-opening the new base does not.
        let err = g.publish_staged_base_or_freeze(|_, new_dir, _| std::fs::create_dir_all(new_dir));
        assert!(err.is_err());
        assert!(g.apply_delta(std::slice::from_ref(&t), &[]).is_err(), "a write was accepted");
        // The graph released its files for the renames and could not re-open the directory
        // (its new base is empty here): it is frozen, empty, and holds its lock.
        assert!(g.is_frozen() && g.named.is_empty());
        assert!(
            matches!(Graph::open(&dir), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "the frozen graph lost the directory's lock"
        );
        assert!(g.apply_delta_nquads("<http://ex/x> <http://ex/p> <http://ex/o> <http://ex/g9> .", "").is_err());
        assert!(g.ensure_named(&named("g9")).is_err());
        assert!(g.commit_txn(&[(true, None, t.clone())]).is_err());
        assert!(g.compact().is_err() && g.vacuum().is_err());
        assert!(g.restore_in_place(Graph::new()).is_err());
        drop(g);
        std::fs::remove_dir_all(&base).ok();
    }

    /// Every mapped part of a graph carries the directory's lock: a fork of its triple indexes
    /// or a clone of its dictionary keeps the directory locked after the graph is gone.
    #[cfg(feature = "mmap")]
    #[test]
    fn mapped_parts_carry_the_lock() {
        let base = std::env::temp_dir().join(format!("sparq_mapped_pin_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("g");
        Graph::load_str("<http://ex/a> <http://ex/p> <http://ex/o> .", "ntriples")
            .unwrap()
            .save(&dir)
            .unwrap();
        let blocked =
            || matches!(Graph::open(&dir), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
        let g = Graph::open(&dir).unwrap();
        let store = g.store.fork();
        drop(g);
        assert!(blocked(), "the forked indexes lost the lock");
        assert_eq!(store.len(), 1);
        drop(store);
        let g = Graph::open(&dir).unwrap();
        let dict = g.dict.clone();
        drop(g);
        assert!(blocked(), "the cloned dictionary lost the lock");
        assert_eq!(dict.len(), 3);
        drop(dict);
        drop(Graph::open(&dir).expect("released with the last mapped part"));
        std::fs::remove_dir_all(&base).ok();
    }

    /// A fresh file replaces its target only when committed: dropped before, the target keeps
    /// its old bytes and no temporary is left; a stale temporary that links elsewhere is
    /// replaced, never written through.
    #[cfg(all(feature = "mmap", unix))]
    #[test]
    fn a_fresh_file_replaces_its_target_only_on_commit() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("sparq_fresh_file_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        std::fs::create_dir_all(&base).unwrap();
        let target = base.join("f.bin");
        let tmp = base.join("f.bin.tmp");
        std::fs::write(&target, b"old").unwrap();
        let mut f = FreshFile::create(&target).unwrap();
        f.write_all(b"new").unwrap();
        drop(f);
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(!tmp.exists(), "an uncommitted temporary was left behind");
        let outside = base.join("outside");
        std::fs::write(&outside, b"keep").unwrap();
        std::fs::hard_link(&outside, &tmp).unwrap();
        let mut f = FreshFile::create(&target).unwrap();
        f.write_all(b"new").unwrap();
        f.commit().unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(
            std::fs::read(&outside).unwrap(),
            b"keep",
            "written through a stale link"
        );
        assert!(!tmp.exists());
        std::fs::remove_dir_all(&base).ok();
    }

    /// (sq-x32t) CRASH-SAFETY of `vacuum`: it uses the SAME rollback-safe directory swap
    /// (`<dir>.compact-new` / `<dir>.compact-old` siblings, healed by `recover_compaction` on open)
    /// as `compact`, so an interrupted vacuum must never lose or corrupt the store. We simulate the
    /// two crash windows directly on the sibling dirs and assert the open recovers a VALID store.
    #[cfg(feature = "mmap")]
    #[test]
    fn vacuum_swap_crash_recovery() {
        let base =
            std::env::temp_dir().join(format!("sparq_vacuum_recover_{}", std::process::id()));
        let dir = base.join("g");
        // A staging sibling is built by saving to a scratch name and renaming it into place:
        // `save` refuses a reserved staging name as a STORE destination (sq-ycle), which is
        // exactly the protection this fixture is working around to stage a crash state.
        let build = |d: &std::path::Path, tag: &str| {
            std::fs::remove_dir_all(d).ok();
            let scratch = d.with_file_name(format!(
                "{}-scratch",
                d.file_name().and_then(|n| n.to_str()).unwrap_or("x")
            ));
            std::fs::remove_dir_all(&scratch).ok();
            Graph::load_str(
                &format!("<http://ex/{tag}> <http://ex/p> <http://ex/o> ."),
                "ntriples",
            )
            .unwrap()
            .save(&scratch)
            .unwrap();
            std::fs::rename(&scratch, d).unwrap();
        };
        // (a) Crash BETWEEN the two renames (dir missing, both siblings present): the open must
        //     COMPLETE the swap by promoting the fully-synced new base.
        build(&staging_path(&dir, "compact-old"), "old");
        stage(&staging_path(&dir, "compact-old"), "compact-old");
        build(&staging_path(&dir, "compact-new"), "new");
        stage(&staging_path(&dir, "compact-new"), "compact-new");
        assert!(!dir.exists());
        let g = Graph::open(&dir).unwrap();
        assert!(dump_terms(&g).iter().any(|(s, _, _)| s.contains("/new")), "must promote the new base");
        assert!(!staging_path(&dir, "compact-new").exists() && !staging_path(&dir, "compact-old").exists());
        drop(g);
        // (b) Crash BEFORE the new base was ready (dir missing, only old present): roll back.
        std::fs::remove_dir_all(&dir).ok();
        build(&staging_path(&dir, "compact-old"), "old");
        stage(&staging_path(&dir, "compact-old"), "compact-old");
        assert!(!dir.exists());
        let g = Graph::open(&dir).unwrap();
        assert!(dump_terms(&g).iter().any(|(s, _, _)| s.contains("/old")), "must roll back to the old base");
        std::fs::remove_dir_all(&base).ok();
    }

    // ---- gh-1118 / gh-1122: ergonomic constructors + single-triple mutation ----

    /// gh-1118: `Graph::new()` and `Graph::default()` both yield an EMPTY in-memory graph
    /// (no error handling, no `load_str("", …)` workaround) and are interchangeable.
    #[test]
    fn new_and_default_are_empty_graphs() {
        let n = Graph::new();
        assert!(n.is_empty(), "Graph::new() must be empty");
        assert_eq!(n.len(), 0, "Graph::new() must have zero triples");
        assert!(n.named.is_empty(), "Graph::new() must have no named graphs");
        let d = Graph::default();
        assert!(d.is_empty(), "Graph::default() must be empty");
        assert_eq!(d.len(), 0, "Graph::default() must have zero triples");
        // An empty graph is immediately usable for incremental build-up.
        let mut g = Graph::new();
        g.insert_triple(
            NamedNode::new_unchecked("http://ex/s"),
            NamedNode::new_unchecked("http://ex/p"),
            NamedNode::new_unchecked("http://ex/o"),
        )
        .unwrap();
        assert_eq!(g.len(), 1);
    }

    /// gh-1122: `insert_triple` takes oxrdf terms directly, makes the triple queryable
    /// (REAL overlay path — `id_of` resolves the interned terms and a pattern scan finds the
    /// row), and is SET-VALUED — re-inserting the same triple is a no-op, not a duplicate.
    #[test]
    fn insert_triple_interns_and_is_set_valued() {
        let mut g = Graph::new();
        let s = NamedNode::new_unchecked("http://ex/alice");
        let p = NamedNode::new_unchecked("http://schema.org/age");
        let o = Term::Literal(Literal::new_typed_literal("30", xsd::INTEGER));
        // Mixed term kinds: NamedNode (subject), NamedNode (predicate), Literal (object).
        g.insert_triple(s.clone(), p.clone(), o.clone()).unwrap();
        assert_eq!(g.len(), 1);
        // Real path: the terms are interned, so the pattern scan finds exactly this row.
        let pat = g
            .pattern(Some(&Term::NamedNode(s.clone())), Some(&p), Some(&o))
            .expect("all three terms interned");
        assert_eq!(g.store.scan(&pat).rows.len(), 1, "the inserted triple must be queryable");
        // Set semantics: re-inserting the identical triple does not grow the graph.
        g.insert_triple(s, p, o).unwrap();
        assert_eq!(g.len(), 1, "re-inserting an existing triple is a no-op");
    }

    /// gh-1122: `remove_triple` retracts a present triple and is a NO-OP (never an error)
    /// for an absent one — the retraction twin of `insert_triple`.
    #[test]
    fn remove_triple_retracts_and_absent_is_noop() {
        let mut g = Graph::new();
        let s = NamedNode::new_unchecked("http://ex/s");
        let p = NamedNode::new_unchecked("http://ex/p");
        let o = Term::NamedNode(NamedNode::new_unchecked("http://ex/o"));
        let other = Term::NamedNode(NamedNode::new_unchecked("http://ex/never"));
        g.insert_triple(s.clone(), p.clone(), o.clone()).unwrap();
        assert_eq!(g.len(), 1);
        // Removing an absent triple is a no-op (the object term is not even in the dict).
        g.remove_triple(s.clone(), p.clone(), other).unwrap();
        assert_eq!(g.len(), 1, "removing an absent triple must not change the graph");
        // Removing the present triple retracts it.
        g.remove_triple(s, p, o).unwrap();
        assert!(g.is_empty(), "removing the present triple must empty the graph");
    }

    /// gh-1122: the load-bearing invariant — a graph built with `Graph::new()` +
    /// `insert_triple` is RESULT-EQUIVALENT to the same triples parsed from Turtle text
    /// (same materialised term set), so the convenience API is not a separate semantics.
    #[test]
    fn insert_triple_equivalent_to_text_load() {
        let mut built = Graph::new();
        let s = NamedNode::new_unchecked("http://ex/alice");
        built
            .insert_triple(
                s.clone(),
                NamedNode::new_unchecked("http://ex/name"),
                Term::Literal(Literal::new_simple_literal("Alice")),
            )
            .unwrap();
        built
            .insert_triple(
                s,
                NamedNode::new_unchecked("http://ex/knows"),
                NamedNode::new_unchecked("http://ex/bob"),
            )
            .unwrap();
        let loaded = Graph::load_str(
            "<http://ex/alice> <http://ex/name> \"Alice\" .\n\
             <http://ex/alice> <http://ex/knows> <http://ex/bob> .",
            "ntriples",
        )
        .unwrap();
        let mut a = dump_terms(&built);
        let mut b = dump_terms(&loaded);
        a.sort();
        b.sort();
        assert_eq!(a, b, "insert_triple build must match the text-loaded graph");
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn named_manifest_pending_roundtrip() {
        for promoted in [false, true] {
            let dir = txn_tmp_dir("pending-named-roundtrip");
            save_named_store(&dir, &["g0", "g1"]);
            let (default, survivor) = {
                let graph = Graph::open(&dir).unwrap();
                (
                    dump_terms(&graph),
                    dump_terms(graph.named_graph(&named("g1")).unwrap()),
                )
            };
            let manifest = dir.join(NAMED_MANIFEST);
            let original = std::fs::read(&manifest).unwrap();
            write_named_manifest(&dir, &[(1, named("g1"))], 2).unwrap();
            let pending_bytes = std::fs::read(&manifest).unwrap();
            std::fs::write(&manifest, original).unwrap();

            let container = dir.join(NAMED_SUBDIR);
            let fresh = staging_path(&container, "drop-new");
            let old = staging_path(&container, "drop-old");
            copy_tree(&container.join("1"), &fresh.join("1")).unwrap();
            std::fs::write(fresh.join(PENDING_NAMED_MANIFEST), &pending_bytes).unwrap();
            let owner = read_marker(&dir).unwrap().unwrap().id.unwrap();
            mark_staging(&fresh, "drop-new", &owner).unwrap();
            std::fs::rename(&container, &old).unwrap();
            mark_staging(&old, "drop-old", &owner).unwrap();
            if promoted {
                std::fs::rename(&fresh, &container).unwrap();
            }

            for _ in 0..2 {
                let graph = Graph::open(&dir).unwrap();
                assert_eq!(dump_terms(&graph), default);
                assert_eq!(graph.named.len(), 1);
                assert_eq!(graph.named[0].0, named("g1"));
                assert_eq!(dump_terms(&graph.named[0].1), survivor);
                assert_eq!(std::fs::read(&manifest).unwrap(), pending_bytes);
            }
            assert!(!fresh.exists());
            assert!(!old.exists());
            let pending = container.join(PENDING_NAMED_MANIFEST);
            assert!(!pending.exists());
            complete_named_manifest(&dir).unwrap();
            std::fs::create_dir(&pending).unwrap();
            assert!(complete_named_manifest(&dir).is_err());
            assert_eq!(std::fs::read(&manifest).unwrap(), pending_bytes);
            assert!(pending.is_dir());
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn replay_readers_report_io_results() {
        type Reader = fn(&std::path::Path, LogReplay<'_>) -> std::io::Result<usize>;
        let readers: [(&str, Reader); 2] = [
            ("wal.log", |dir, replay| {
                Wal::read(dir, replay).map(|records| records.len())
            }),
            ("txn.log", |dir, replay| {
                TxnJournal::read(dir, replay).map(|(records, _)| records.len())
            }),
        ];
        for (filename, read) in readers {
            let dir = txn_tmp_dir("replay-reader-results");
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(filename);
            let checked = std::cell::Cell::new(false);
            let modes = [LogReplay::ReadOnly, LogReplay::WritableLazy(&checked)];
            for replay in modes {
                assert_eq!(read(&dir, replay).unwrap(), 0);
                assert!(!path.exists());
            }
            std::fs::create_dir(&path).unwrap();
            let expected = std::fs::read(&path).unwrap_err().kind();
            assert_ne!(expected, std::io::ErrorKind::NotFound);
            for replay in modes {
                assert_eq!(read(&dir, replay).unwrap_err().kind(), expected);
                assert!(path.is_dir());
            }
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn committed_record_boundaries_report_errors() {
        let triple = one_triple();
        let mut wal_record = Vec::new();
        Wal::push_record(&mut wal_record, Wal::INSERT, &triple).unwrap();
        let line = format!("{} {} {} .\n", triple[0], triple[1], triple[2]);
        let cases = [
            (
                "wal.log",
                Wal::BATCH_MAGIC,
                wal_record,
                vec![Wal::INSERT, 0, 0, 0, 0],
            ),
            (
                "txn.log",
                TxnJournal::TXN_MAGIC,
                txn_record(TxnJournal::INSERT, Some(&line)),
                vec![TxnJournal::INSERT, 2, 0, 0, 0, 0],
            ),
        ];
        for (filename, magic, first, header) in cases {
            let dir = txn_tmp_dir("record-boundaries");
            save_named_store(&dir, &[]);
            let original = dump_terms(&Graph::open(&dir).unwrap());
            let path = dir.join(filename);
            for len in 0..=header.len() {
                let mut body = first.clone();
                body.extend_from_slice(&header[..len]);
                let frame = txn_frame(magic, 2, &body);
                std::fs::write(&path, &frame).unwrap();
                let result = std::panic::catch_unwind(|| Graph::open(&dir));
                assert!(matches!(result, Ok(Err(_))), "{filename}: prefix {len}");
                assert_eq!(std::fs::read(&path).unwrap(), frame);
            }
            std::fs::write(&path, []).unwrap();
            assert_eq!(dump_terms(&Graph::open(&dir).unwrap()), original);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn read_only_journal_operations_roundtrip() {
        let dir = txn_tmp_dir("read-only-journal-operations");
        save_named_store(&dir, &["g0", "g1"]);
        let default = dump_terms(&Graph::open(&dir).unwrap());
        let updated = [named("updated"), named("p"), named("o")];
        let inserted = one_triple();
        {
            let mut journal = TxnJournal::open(&dir).unwrap();
            journal
                .append(&[
                    TxnOp::Drop(named("g0")),
                    TxnOp::Delete {
                        slot: Some(named("absent")),
                        triple: one_triple(),
                    },
                    TxnOp::Create(named("empty")),
                    TxnOp::Insert {
                        slot: Some(named("new")),
                        triple: inserted.clone(),
                    },
                    TxnOp::Delete {
                        slot: Some(named("g1")),
                        triple: [named("s-g1"), named("p"), named("o")],
                    },
                    TxnOp::Insert {
                        slot: Some(named("g1")),
                        triple: updated.clone(),
                    },
                ])
                .unwrap();
        }
        let paths = [
            dir.join(NAMED_MANIFEST),
            dir.join("wal.log"),
            TxnJournal::path(&dir),
            dir.join("named/0/wal.log"),
            dir.join("named/1/wal.log"),
        ];
        let before = paths.each_ref().map(|path| std::fs::read(path).unwrap());
        let tuple = |t: &[Term; 3]| (t[0].to_string(), t[1].to_string(), t[2].to_string());
        let mut expected = vec![
            (named("empty").to_string(), vec![]),
            (named("g1").to_string(), vec![tuple(&updated)]),
            (named("new").to_string(), vec![tuple(&inserted)]),
        ];
        expected.sort();
        for _ in 0..2 {
            let graph = Graph::open_read_only(&dir).unwrap();
            assert_eq!(dump_terms(&graph), default);
            let mut actual: Vec<_> = graph
                .named
                .iter()
                .map(|(name, sub)| (name.to_string(), dump_terms(sub)))
                .collect();
            actual.sort();
            assert_eq!(actual, expected);
            for (path, bytes) in paths.iter().zip(&before) {
                assert_eq!(&std::fs::read(path).unwrap(), bytes);
            }
        }
        for _ in 0..2 {
            let graph = Graph::open(&dir).unwrap();
            assert_eq!(dump_terms(&graph), default);
            let mut actual: Vec<_> = graph
                .named
                .iter()
                .map(|(name, sub)| (name.to_string(), dump_terms(sub)))
                .collect();
            actual.sort();
            assert_eq!(actual, expected);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(all(feature = "mmap", unix))]
    #[test]
    fn journal_inspection_reports_io_results() {
        let dir = txn_tmp_dir("journal-inspection-results");
        std::fs::create_dir_all(&dir).unwrap();
        let journal = TxnJournal::path(&dir);
        assert_eq!(retained_journal_under(&dir).unwrap(), None);
        std::fs::write(&journal, []).unwrap();
        assert_eq!(retained_journal_under(&dir).unwrap(), None);
        std::fs::write(&journal, b"journal fixture").unwrap();
        assert_eq!(retained_journal_under(&dir).unwrap(), Some(journal.clone()));
        std::fs::remove_file(&journal).unwrap();

        std::os::unix::fs::symlink("txn.log", &journal).unwrap();
        let expected = std::fs::metadata(&journal).unwrap_err().kind();
        assert_ne!(expected, std::io::ErrorKind::NotFound);
        assert_eq!(retained_journal_under(&dir).unwrap_err().kind(), expected);
        assert!(
            std::fs::symlink_metadata(&journal)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        std::fs::remove_file(&journal).unwrap();

        let named = dir.join(NAMED_SUBDIR);
        std::fs::write(&named, b"directory fixture").unwrap();
        let expected = std::fs::read_dir(&named).unwrap_err().kind();
        assert_ne!(expected, std::io::ErrorKind::NotFound);
        assert_eq!(retained_journal_under(&dir).unwrap_err().kind(), expected);
        assert_eq!(std::fs::read(&named).unwrap(), b"directory fixture");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn journal_format_metadata_reports_results() {
        let dir = txn_tmp_dir("journal-format-metadata");
        std::fs::create_dir_all(&dir).unwrap();
        let meta = dir.join("dict-meta.bin");
        let mut current = Vec::new();
        current.extend_from_slice(&dict::DICT_META_MAGIC.to_le_bytes());
        current.extend_from_slice(&dict::DICT_META_VERSION.to_le_bytes());
        let mut invalid: Vec<Vec<u8>> = (0..8).map(|len| current[..len].to_vec()).collect();
        let mut other_magic = current.clone();
        other_magic[0] ^= 1;
        invalid.push(other_magic);
        for bytes in invalid {
            std::fs::write(&meta, &bytes).unwrap();
            let mut journal = TxnJournal::open(&dir).unwrap();
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| journal.mark_store_format()));
            assert!(
                matches!(result, Ok(Err(_))),
                "header length {}",
                bytes.len()
            );
            assert_eq!(std::fs::read(&meta).unwrap(), bytes);
            assert!(std::fs::read(TxnJournal::path(&dir)).unwrap().is_empty());
        }
        for version in [1u32, dict::DICT_META_VERSION] {
            let mut bytes = current.clone();
            bytes[4..8].copy_from_slice(&version.to_le_bytes());
            std::fs::write(&meta, bytes).unwrap();
            let mut journal = TxnJournal::open(&dir).unwrap();
            journal.mark_store_format().unwrap();
            journal.mark_store_format().unwrap();
            assert_eq!(std::fs::read(&meta).unwrap(), current);
            assert!(std::fs::read(TxnJournal::path(&dir)).unwrap().is_empty());
        }
        std::fs::remove_file(&meta).unwrap();
        std::fs::create_dir(&meta).unwrap();
        let expected = std::fs::read(&meta).unwrap_err().kind();
        assert_ne!(expected, std::io::ErrorKind::NotFound);
        let mut journal = TxnJournal::open(&dir).unwrap();
        assert_eq!(journal.mark_store_format().unwrap_err().kind(), expected);
        assert!(meta.is_dir());
        assert!(std::fs::read(TxnJournal::path(&dir)).unwrap().is_empty());
        drop(journal);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod dir_roundtrip_test {
    /// `apply_delta_nquads` routes per graph: default-graph lines to the main graph,
    /// named-graph lines to the matching sub-graph (auto-created on first insert),
    /// deletes-before-inserts, bnodes matched by label, absent-graph deletes a no-op.
    #[test]
    fn apply_delta_nquads_routes_per_graph() {
        use oxrdf::{Literal, NamedNode, Term};
        let mut g = crate::Graph::load_dataset(
            "<http://ex/a> <http://ex/p> \"keep\" .\n\
             <http://ex/a> <http://ex/p> \"drop\" .\n\
             _:b <http://ex/p> \"bnode\" .\n\
             <http://ex/x> <http://ex/p> \"g1-drop\" <http://ex/g1> .",
            "nquads",
        )
        .unwrap();
        g.apply_delta_nquads(
            // inserts: default graph, existing named graph, and a NEW named graph
            "<http://ex/a> <http://ex/p> \"new\" .\n\
             <http://ex/x> <http://ex/p> \"g1-new\" <http://ex/g1> .\n\
             <http://ex/y> <http://ex/p> \"g2-new\" <http://ex/g2> .",
            // deletes: default-graph literal, a bnode triple BY LABEL, and one
            // against an absent graph (must be a no-op, not an error)
            "<http://ex/a> <http://ex/p> \"drop\" .\n\
             _:b <http://ex/p> \"bnode\" .\n\
             <http://ex/x> <http://ex/p> \"g1-drop\" <http://ex/g1> .\n\
             <http://ex/z> <http://ex/p> \"nope\" <http://ex/absent> .",
        )
        .unwrap();
        let lit = |v: &str| Term::Literal(Literal::new_simple_literal(v));
        assert_eq!(g.len(), 2); // keep + new (drop and the bnode triple retracted)
        assert!(g.id_of(&lit("keep")).is_some() && g.id_of(&lit("new")).is_some());
        let named = |g: &crate::Graph, name: &str| {
            let name = Term::NamedNode(NamedNode::new_unchecked(name));
            g.named.iter().find(|(n, _)| *n == name).map(|(_, sub)| sub.len())
        };
        assert_eq!(named(&g, "http://ex/g1"), Some(1)); // g1-drop out, g1-new in
        assert_eq!(named(&g, "http://ex/g2"), Some(1)); // auto-created
        assert_eq!(named(&g, "http://ex/absent"), None); // delete-only: never created
    }

    #[test]
    fn dir_literal_roundtrip() {
        let g = crate::Graph::load_str("@prefix : <http://ex/> . :a :p \"abc\"@en--ltr .", "turtle").unwrap();
        let scan = g.store.scan(&[None, None, None]);
        let t = scan.to_spo(&scan.rows.as_ref()[0]);
        assert_eq!(g.dict.term(t[2]).to_string(), "\"abc\"@en--ltr");
    }

    /// (sq-langcase / KamiQuasi #1119) Cross-format CONSISTENCY: loading the SAME
    /// language-tagged triple as N-Triples, N-Quads, and Turtle must yield the SAME stored term —
    /// a lowercased tag (`en-us`), not the format-dependent `en-US` (N-Triples) / `en-us` (Turtle)
    /// split that existed before the byte parser was taught to normalise the tag. This is the
    /// public-API regression for the reported bug: pick the literal object back out via the store
    /// scan and compare its serialised form across all three load paths.
    #[test]
    fn language_tag_casing_consistent_across_formats() {
        let only_obj = |g: &crate::Graph| -> String {
            let scan = g.store.scan(&[None, None, None]);
            let t = scan.to_spo(&scan.rows.as_ref()[0]);
            g.dict.term(t[2]).to_string()
        };
        let nt = crate::Graph::load_str("<http://ex/s> <http://ex/p> \"hi\"@en-US .\n", "ntriples").unwrap();
        let ttl = crate::Graph::load_str("<http://ex/s> <http://ex/p> \"hi\"@en-US .\n", "turtle").unwrap();
        let nq = crate::Graph::load_str("<http://ex/s> <http://ex/p> \"hi\"@en-US .\n", "nquads").unwrap();
        assert_eq!(only_obj(&nt), "\"hi\"@en-us", "N-Triples must lowercase the language tag");
        assert_eq!(only_obj(&ttl), "\"hi\"@en-us", "Turtle must lowercase the language tag");
        assert_eq!(only_obj(&nq), "\"hi\"@en-us", "N-Quads must lowercase the language tag");
        // The three load paths agree (the format-dependent split is gone).
        assert_eq!(only_obj(&nt), only_obj(&ttl));
        assert_eq!(only_obj(&nt), only_obj(&nq));
    }

    /// Fork-after-compact must stay O(delta): compaction folds the numeric/temporal
    /// caches into a FRESH shared base but keeps them in the shareable `Forked`
    /// shape (Arc base + empty side map) and re-freezes the dict — so the next
    /// `fork()` is Arc bumps, never an O(dict) cache/dict re-freeze. (Roborev
    /// finding on the initial fold-to-flat implementation.)
    #[test]
    fn compact_keeps_caches_shareable_for_the_next_fork() {
        use crate::{Graph, NumData, TempData};
        use oxrdf::vocab::xsd;
        use oxrdf::{Literal, NamedNode, Term};
        let g = Graph::load_str(
            "@prefix : <http://ex/> . :a :age 30 . :b :p :c .",
            "turtle",
        )
        .unwrap();
        let mut f = g.fork();
        let lit = |v: &str| Term::Literal(Literal::new_typed_literal(v, xsd::DECIMAL));
        let iri = |s: &str| Term::NamedNode(NamedNode::new_unchecked(s));
        f.apply_delta(&[[iri("http://ex/n"), iri("http://ex/age"), lit("4.5")]], &[]).unwrap();
        f.compact().unwrap();
        assert_eq!(f.pending_delta_len(), 0);
        // Caches stay in the shareable Forked shape with an EMPTY side map…
        assert!(
            matches!(&f.numerics, NumData::Forked { extra, .. } if extra.is_empty()),
            "numeric cache must be folded into a fresh shared base"
        );
        assert!(
            matches!(&f.temporals, TempData::Forked { extra, .. } if extra.is_empty()),
            "temporal cache must be folded into a fresh shared base"
        );
        // …and still answer: the folded base covers the post-fork term.
        let id = f.id_of(&lit("4.5")).unwrap();
        assert_eq!(f.numeric_value(id), Some(4.5));
        // The next fork shares those bases (no re-freeze) and keeps working.
        let f2 = f.fork();
        let same_base = match (&f.numerics, &f2.numerics) {
            (NumData::Forked { base: a, .. }, NumData::Forked { base: b, .. }) => {
                std::sync::Arc::ptr_eq(a, b)
            }
            _ => false,
        };
        assert!(same_base, "fork after compact must share the folded cache base");
        assert_eq!(f2.numeric_value(id), Some(4.5));
    }
}

#[cfg(test)]
mod exact_temporal_cache_tests {
    // Cache reuse and graph lifecycle behavior, including fractional storage.
    use super::*;
    use std::cmp::Ordering;

    fn literal(value: &str) -> Term {
        Term::Literal(oxrdf::Literal::new_typed_literal(value, oxrdf::NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#dateTime")))
    }

    #[test]
    fn exact_cache_reuses_validation_and_preserves_fractional_precision() {
        for compressed in [false, true] {
            let first = "2024-01-01T00:00:00.000000001Z";
            let later = "2024-01-01T00:00:00.000000002Z";
            let nt = format!("<http://ex/s> <http://ex/p> {} .\n<http://ex/s> <http://ex/p> {} .", literal(first), literal(later));
            let graph = Graph::load_str(&nt, "nt").unwrap();
            let graph = if compressed { graph.into_compressed() } else { graph };
            let a = graph.id_of(&literal(first)).unwrap();
            let b = graph.id_of(&literal(later)).unwrap();
            assert!(graph.exact_temporals.get().is_none());
            for absent in [dict::NO_ID, dict::INLINE_BASE, Id::MAX] {
                assert!(graph.exact_temporal_value(absent).is_none());
            }
            assert_eq!(graph.exact_temporal_value(a).unwrap().compare(graph.exact_temporal_value(b).unwrap()), Some(Ordering::Less));
            let parsed = temporal::EXACT_PARSE_CALLS.with(|calls| calls.get());
            for _ in 0..100 {
                assert_eq!(graph.exact_temporal_value(a).unwrap().compare(graph.exact_temporal_value(b).unwrap()), Some(Ordering::Less));
            }
            assert_eq!(temporal::EXACT_PARSE_CALLS.with(|calls| calls.get()), parsed, "warm lookups must not reparse dates");
            assert_eq!(graph.exact_temporals.get().unwrap().len(), 2);
        }
    }

    fn append_fixture() -> Graph {
        let source = (2000..2128).map(|year| {
            format!("<http://ex/s> <http://ex/p> {} .", literal(&format!("{year}-01-01T00:00:00.000000001Z")))
        }).collect::<Vec<_>>().join("\n");
        Graph::load_str(&source, "nt").unwrap()
    }

    fn assert_incremental_parse_work(mut graph: Graph) {
        let old = literal("2000-01-01T00:00:00.000000001Z");
        let later = literal("2200-01-01T00:00:00.000000002Z");
        let old_id = graph.id_of(&old).unwrap();
        graph.exact_temporal_value(old_id).unwrap();
        let parsed = temporal::EXACT_PARSE_CALLS.with(|calls| calls.get());
        let iri = |s| Term::NamedNode(oxrdf::NamedNode::new_unchecked(s));
        let ordinary = [iri("http://ex/unrelated"), iri("http://ex/text"), Term::Literal(oxrdf::Literal::new_simple_literal("ordinary new value"))];
        graph.apply_delta(std::slice::from_ref(&ordinary), &[]).unwrap();
        graph.exact_temporal_value(old_id).unwrap();
        assert_eq!(temporal::EXACT_PARSE_CALLS.with(|calls| calls.get()), parsed,
            "an unrelated dictionary append must not reparse old temporal values");
        let triple = [iri("http://ex/new"), iri("http://ex/p"), later.clone()];
        graph.apply_delta(std::slice::from_ref(&triple), &[]).unwrap();
        let new_id = graph.id_of(&later).unwrap();
        assert_eq!(graph.exact_temporal_value(old_id).unwrap().compare(graph.exact_temporal_value(new_id).unwrap()), Some(Ordering::Less));
        assert_eq!(temporal::EXACT_PARSE_CALLS.with(|calls| calls.get()) - parsed, 2,
            "one new temporal value is validated once for each approximate/exact cache");
        let parsed = temporal::EXACT_PARSE_CALLS.with(|calls| calls.get());
        for _ in 0..8 {
            graph.apply_delta(std::slice::from_ref(&triple), &[]).unwrap();
            graph.exact_temporal_value(old_id).unwrap();
            graph.exact_temporal_value(new_id).unwrap();
        }
        graph.apply_delta(&[], &[ordinary, triple]).unwrap();
        graph.exact_temporal_value(old_id).unwrap();
        assert_eq!(temporal::EXACT_PARSE_CALLS.with(|calls| calls.get()), parsed,
            "existing-ID insertions, deletes and warm lookups reuse all parsed cells");
        assert_eq!(graph.exact_temporals.get().unwrap().len(), 129);
    }

    #[test]
    fn appends_parse_only_new_temporal_ids_in_dense_compressed_and_forked_graphs() {
        assert_incremental_parse_work(append_fixture());
        assert_incremental_parse_work(append_fixture().into_compressed());
        assert_incremental_parse_work(append_fixture().fork());
    }

    #[test]
    fn appends_preserve_initialized_memo_with_sparse_temporal_backing() {
        // Compression alone does not select sparse temporal storage:
        // more than three quarters of dictionary terms must be non-temporal.
        let mut graph = append_fixture();
        let strings: Vec<_> = (0..512).map(|i| [
            Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://ex/s")),
            Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://ex/text")),
            Term::Literal(oxrdf::Literal::new_simple_literal(format!("ordinary {i}"))),
        ]).collect();
        graph.apply_delta(&strings, &[]).unwrap();
        let sparse = graph.into_compressed();
        assert!(matches!(sparse.temporals, TempData::Sparse(_)), "fixture must activate sparse backing");
        let fork = sparse.fork();
        assert!(matches!(&fork.temporals, TempData::Forked { base, .. }
            if matches!(base.as_ref(), TempData::Sparse(_))));
        assert_incremental_parse_work(sparse);
        assert_incremental_parse_work(fork);
    }

    #[test]
    fn appends_do_not_initialize_an_unused_exact_memo() {
        let mut graph = append_fixture();
        let new = literal("2300-01-01T00:00:00Z");
        graph.apply_delta(&[[Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://ex/s")), Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://ex/p")), new]], &[]).unwrap();
        assert!(graph.exact_temporals.get().is_none());
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn mapped_dictionary_appends_preserve_the_initialized_exact_memo() {
        let dir = std::env::temp_dir().join(format!("sparq_exact_append_{}", std::process::id()));
        append_fixture().save(&dir).unwrap();
        assert_incremental_parse_work(Graph::open(&dir).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn exact_cache_tracks_fork_compression_and_dictionary_appends() {
        let old = literal("2024-01-01T00:00:00Z");
        let new = literal("2024-01-01T00:00:00.000000001Z");
        let mut graph = Graph::load_str(&format!("<http://ex/s> <http://ex/p> {old} ."), "nt").unwrap();
        let id = graph.id_of(&old).unwrap();
        graph.exact_temporal_value(id).unwrap();
        let fork = graph.fork();
        assert!(fork.exact_temporals.get().is_none());
        assert_eq!(fork.exact_temporal_value(id).unwrap().compare(graph.exact_temporal_value(id).unwrap()), Some(Ordering::Equal));
        graph.apply_delta(&[[Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://ex/s")), Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://ex/p")), new.clone()]], &[]).unwrap();
        assert_eq!(graph.exact_temporals.get().unwrap().len(), 2);
        let new_id = graph.id_of(&new).unwrap();
        assert_eq!(graph.exact_temporal_value(id).unwrap().compare(graph.exact_temporal_value(new_id).unwrap()), Some(Ordering::Less));
        assert!(fork.id_of(&new).is_none());
        let compressed = graph.into_compressed();
        assert!(compressed.exact_temporals.get().is_none());
        assert_eq!(compressed.exact_temporal_value(id).unwrap().compare(compressed.exact_temporal_value(new_id).unwrap()), Some(Ordering::Less));
    }

    #[cfg(feature = "mmap")]
    #[test]
    fn exact_cache_is_rebuilt_from_persisted_lexicals() {
        let dir = std::env::temp_dir().join(format!("sparq_exact_cache_{}", std::process::id()));
        let a = literal("2024-01-01T00:00:00.000000000000000000000000000000001Z");
        let b = literal("2024-01-01T00:00:00.000000000000000000000000000000002Z");
        let graph = Graph::load_str(&format!("<http://ex/s> <http://ex/p> {a} .\n<http://ex/s> <http://ex/p> {b} ."), "nt").unwrap();
        graph.exact_temporal_value(graph.id_of(&a).unwrap()).unwrap();
        graph.save(&dir).unwrap();
        let reopened = Graph::open(&dir).unwrap();
        assert!(reopened.exact_temporals.get().is_none());
        assert_eq!(reopened.exact_temporal_value(reopened.id_of(&a).unwrap()).unwrap().compare(reopened.exact_temporal_value(reopened.id_of(&b).unwrap()).unwrap()), Some(Ordering::Less));
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

// Re-exported here, below every registered unsafe site, so the register's line numbers hold.
#[cfg(any(test, debug_assertions))]
#[doc(hidden)]
pub use named_index::take_named_lookups;

#[cfg(all(test, feature = "mmap"))]
mod layout_tests;

#[cfg(test)]
mod scoped_fork_cost {
    use super::*;
    thread_local! {
        pub(super) static NAMED_FORKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn scoped_named_fork_count_depends_on_selected_members() {
        let mut graph = Graph::load_str("", "ntriples").unwrap();
        for i in 0..1000 {
            graph
                .add_named(
                    oxrdf::NamedNode::new(format!("urn:graph{i}"))
                        .unwrap()
                        .into(),
                    Graph::load_str("", "ntriples").unwrap(),
                )
                .unwrap();
        }
        let name = graph.named()[999].0.clone();
        NAMED_FORKS.with(|count| count.set(0));
        let scoped = graph.fork_scoped(&[name.clone(), name]);
        assert_eq!(NAMED_FORKS.with(|count| count.replace(0)), 1);
        assert_eq!(scoped.named().len(), 1);
        let full = graph.fork();
        assert_eq!(NAMED_FORKS.with(|count| count.replace(0)), 1000);
        assert_eq!(full.named().len(), 1000);
    }
}
