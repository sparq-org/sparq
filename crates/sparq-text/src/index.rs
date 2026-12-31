//! [`TextIndex`]: an owned BM25 inverted index over the string literals of a
//! sparq [`Graph`]'s dictionary.
//!
//! ## What is indexed
//!
//! [`TextIndex::build`] scans the graph's dictionary ONCE (sharded across
//! rayon workers under the `parallel` feature; the resulting index is
//! identical) and indexes every **string literal**: plain/`xsd:string`
//! literals and language-tagged literals. Typed literals (numbers, dates,
//! `geo:wktLiteral`, …) are not text and are skipped. The literal's
//! dictionary term id ([`sparq_core::dict::Id`]) is its **document id** — a
//! search returns matching literal ids (or terms), and joining those back to
//! subjects/predicates is the store's ordinary permutation-index work, not
//! the text index's.
//!
//! Named graphs keep their own dictionaries (`Graph::named`), so an index is
//! per-graph: build one over `graph` for the default graph, or over a named
//! graph's `Graph` for that graph (ids are dictionary-local).
//! [`DatasetIndex`](crate::DatasetIndex) keeps one for each graph of a dataset.
//!
//! ## Index design
//!
//! A classic small inverted index, owned in full (no tantivy):
//!
//! - `postings: BTreeMap<token, (doc id, term frequency)...>` — posting
//!   lists sorted by doc id (AND = sorted-list intersection, OR = a merge); the
//!   `BTreeMap`'s ordered keys give prefix (`auto*`) expansion as a range scan.
//! - `lengths: doc id -> token count`, an array over the dictionary's ids, plus the
//!   total token count — the document lengths BM25 normalises by.
//!
//! **Scoring is BM25** (k1 = 1.2, b = 0.75, the standard Robertson/Sparck
//! Jones idf with the +1 floor) — chosen over raw tf because it is the
//! simplest scheme that both rewards rare terms and stops long literals from
//! dominating, and it costs only the two small tables above. A `*`-prefix
//! token scores as ONE pseudo-term: its expansions' postings are unioned
//! (term frequencies summed, document frequency = the union's size).
//!
//! ## Token positions (opt-in) and phrase queries
//!
//! By DEFAULT the base postings stay at 8 bytes per (token, doc) pair and no
//! positions are stored.
//! Positions are **opt-in**: [`TextIndex::build_with_positions`] (or
//! [`TextIndex::with_positions`] for the empty/delta-fed case) also records, for
//! each (token, doc), the token's 0-based offsets within that document: 4 more
//! bytes per pair and 4 per occurrence, next to the posting list of the token. The
//! BM25 tables and the single-/multi-term [`search`](TextIndex::search) path are
//! identical either way, so the cheap default never pays for what phrase search
//! needs.
//!
//! With positions on, [`phrase`](TextIndex::phrase) answers ordered-adjacency
//! queries: `"foo bar"` matches a document only where `foo` is immediately
//! followed by `bar` (consecutive positions, in order). It honours the SAME
//! analyzer (UAX #29 segmentation + Unicode casefolding) as indexing, so phrase
//! tokens match exactly how the literals were tokenized.
//!
//! [`phrase_near`](TextIndex::phrase_near) is the proximity/slop generalisation
//! over the same positional postings: tokens still in order, but spread over a
//! bounded total gap (the `slop`), and RELEVANCE-RANKED — tighter clustering
//! scores higher (`1 / (1 + gap)`, so adjacency scores 1.0). `phrase_near(q, 0)`
//! is exactly `phrase(q)` (gap 0 = adjacency), and the hit set grows
//! monotonically with `slop`.
//!
//! ## Incremental maintenance
//!
//! [`apply_delta`](TextIndex::apply_delta) mirrors a [`Graph::apply_delta`]
//! batch: not-yet-indexed string literals that are an object, or stand inside a
//! triple term, are tokenized and added (O(batch), independent of index size). Deletions
//! are deliberately a **no-op**: the dictionary retains terms after triple
//! deletion (only `Graph::compact` rebuilds it), so a rebuilt index would
//! contain the same documents — the incremental index stays EXACTLY equal to
//! a rebuild (the differential property `tests/delta.rs` pins). An orphaned
//! literal id is harmless downstream: joining it back to triples through the
//! permutations yields zero rows. In-process `Graph::compact` folds the fork
//! structure but keeps every dictionary id, so the index stays valid across it;
//! reach for a rebuild only when a *durably*-recompacted base is reopened in a
//! fresh process (the [`needs_rebuild`](TextIndex::needs_rebuild) case below).
//!
//! ## Durability / sharing: rebuild-on-boot + reconcile contract
//!
//! `TextIndex` is **in-memory, per-process, and not serialised** — there is no
//! on-disk index format and no cross-process sharing. Under a stateless-core
//! invariant (a server that rebuilds its in-memory state from the durable
//! [`Graph`] on every boot — the [`Graph`]'s WAL/blob *is* the source of truth)
//! the text index follows a **rebuild-on-boot + reconcile** contract rather than
//! a durable format:
//!
//! 1. **Boot:** call [`build`](TextIndex::build) (or
//!    [`build_with_positions`](TextIndex::build_with_positions)) over the freshly
//!    opened graph. This is the only sound entry point after a process restart —
//!    the index is a pure function of the dictionary, so a boot-time rebuild is
//!    always exactly what the live index would have been.
//! 2. **Reconcile (warm):** if a [`TextIndex`] survives in memory while the graph
//!    keeps growing (e.g. shared across requests),
//!    [`reconcile`](TextIndex::reconcile) brings it up to date in **O(new
//!    terms)** by scanning only the dictionary tail appended since the last
//!    build/reconcile — the boot-free fast path when you do not have the insert
//!    batches to hand for [`apply_delta`](TextIndex::apply_delta). After it
//!    returns, the index equals a fresh [`build`](TextIndex::build).
//! 3. **Staleness self-check:**
//!    [`is_consistent_with`](TextIndex::is_consistent_with) reports whether the
//!    index has seen every dictionary term the graph now holds (cheap — one
//!    `usize` compare), and [`needs_rebuild`](TextIndex::needs_rebuild) reports
//!    the one case reconcile canNOT repair incrementally: the graph's dictionary
//!    is **shorter** than what the index indexed, so dense ids must have been
//!    reassigned to *different* terms — the id→document mapping is stale and a
//!    full [`build`](TextIndex::build) is mandatory.
//!
//! The generation marker these methods pin to is
//! [`indexed_dict_len`](TextIndex::indexed_dict_len): the dictionary length
//! (count of interned terms) the index has indexed up to. Within one live
//! [`Graph`], dictionary ids are dense (`1..=len`) and the length only ever
//! GROWS — [`Graph::apply_delta`](sparq_core::Graph::apply_delta) appends and
//! [`Graph::compact`](sparq_core::Graph::compact) folds the fork structure
//! WITHOUT renumbering (every id `1..=len` keeps its term). So in-process a
//! longer dict always means "appends only since" (reconcilable) and
//! `is_consistent_with` is all you need. The shorter-dict case
//! [`needs_rebuild`](TextIndex::needs_rebuild) guards is the CROSS-process one: a
//! stateless core reopening a *durably compacted* base (whose persisted store
//! dropped orphaned terms and renumbered) loads a shorter dictionary than a
//! previously-built in-memory index expected — there the ids no longer line up,
//! so reconcile is unsound and a fresh boot-time [`build`](TextIndex::build) is
//! the contract. This marker is part of the index's state, so the incremental
//! and rebuilt indexes the differential test compares are equal on it too.

use crate::postings::{for_each_common, join, smallest_gap, union, Cursor, Postings, Row};
use crate::tokenize::{for_each_token, tokenize_query_with, tokenize_with, Analyzer, QueryToken};
use oxrdf::Term;
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Id, TermParts};
use sparq_core::Graph;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ops::{Bound, Range};

/// BM25 term-frequency saturation.
const K1: f32 = 1.2;
/// BM25 document-length normalisation strength.
const B: f32 = 0.75;

const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

/// The length that stands for "not a document" in [`TextIndex::lengths`].
const NO_DOCUMENT: u32 = u32::MAX;

/// One search hit: the matching literal's dictionary id and its BM25 score.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// The matching literal's dictionary term id (its document id).
    pub id: Id,
    /// BM25 relevance (higher is better; comparable within one query only).
    pub score: f32,
}

/// Corpus statistics for one analyzed index token. sq-rviwn
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TermStats {
    /// Number of indexed documents containing the token.
    pub doc_count: usize,
    /// Total number of token occurrences across those documents.
    pub total_tf: u32,
    /// BM25 inverse document frequency used by this index's scoring paths.
    pub idf: f32,
}

/// The BM25 inverse-document-frequency formula shared by every scoring path.
/// sq-rviwn
fn bm25_idf(document_count: usize, document_frequency: usize) -> f32 {
    let n = document_count as f32;
    let df = document_frequency as f32;
    ((n - df + 0.5) / (df + 0.5) + 1.0).ln()
}

/// The BM25 score of one term in a document of `length` tokens, `average` being the mean
/// length. Exact and fuzzy search share it, so that both rank alike.
fn bm25_score(idf: f32, tf: u32, length: u32, average: f32) -> f32 {
    let (tf, length) = (tf as f32, length as f32);
    idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * length / average))
}

/// A BM25 inverted index over the string literals of a sparq [`Graph`]'s
/// dictionary (see the module docs for design and maintenance).
///
/// `PartialEq` compares the full index state (postings, document lengths, and
/// — when enabled — positions) — the differential incremental-vs-rebuilt test
/// is `assert_eq!` over it. Two indexes differing only in whether positions are
/// recorded are NOT equal.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TextIndex {
    /// token -> posting list, with the token's offsets if `positions` is set.
    postings: BTreeMap<Box<str>, Postings>,
    /// At each doc id the document's length in tokens (every indexed literal, even
    /// empty), [`NO_DOCUMENT`] at every other id. Ends with the last document.
    lengths: Vec<u32>,
    /// Number of documents.
    documents: usize,
    /// Sum of all document lengths (for the BM25 average).
    total_tokens: u64,
    /// Whether the posting lists have the offsets that [`phrase`](Self::phrase) needs
    /// (off = the cheap 8-B default; see the module docs).
    positions: bool,
    /// Generation marker for the rebuild-on-boot + reconcile contract: the
    /// graph dictionary length (interned-term count) this index has indexed up
    /// to — every string literal with a dict id `<= indexed_dict_len` is
    /// accounted for. `0` for an empty/default index. Advanced by every
    /// [`build`](Self::build), [`reconcile`](Self::reconcile), and
    /// [`apply_delta`](Self::apply_delta) to the graph's current `dict.len()`.
    /// Part of the index state, so a rebuilt and an incrementally-maintained
    /// index over the same graph compare equal on it.
    indexed_dict_len: usize,
    /// The tokenization strategy this index was built with — used for BOTH
    /// indexing and querying so the two always agree. The default
    /// [`Analyzer::Unicode`] reproduces the historical behaviour exactly;
    /// [`Analyzer::CjkNgram`] is the opt-in CJK character-bigram analyzer. Part
    /// of the index state, so two indexes built with different analyzers are not
    /// equal. sq-m3ln
    analyzer: Analyzer,
    /// Bounded deletion-neighbour index, absent from feature-OFF builds.
    /// sq-lsp7k.14
    #[cfg(feature = "fuzzy")]
    fuzzy: crate::fuzzy::FuzzyTerms,
}

/// The lexical value of a string literal (plain `xsd:string` or
/// language-tagged), `None` for every other term kind.
pub(crate) fn text_value<'a>(parts: &TermParts<'a>) -> Option<&'a str> {
    match parts {
        TermParts::Lit {
            value,
            datatype,
            lang,
        } => (lang.is_some() || *datatype == XSD_STRING).then_some(*value),
        _ => None,
    }
}

impl TextIndex {
    /// Builds the index from the graph's dictionary: one scan over all real
    /// term ids, indexing every string literal (parallel-sharded under the
    /// `parallel` feature; the result is identical to the serial build). A
    /// graph with no string literals yields an empty (but usable) index.
    ///
    /// Positions are NOT recorded — this is the cheap 8-B-per-posting default;
    /// use [`build_with_positions`](Self::build_with_positions) for phrase
    /// search.
    pub fn build(graph: &Graph) -> TextIndex {
        Self::build_with(graph, false, Analyzer::Unicode)
    }

    /// Like [`build`](Self::build) but with an explicit [`Analyzer`] — pass
    /// [`Analyzer::CjkNgram`] for the opt-in CJK character-bigram analyzer (a
    /// multi-char CJK term then matches as the AND of *its* bigrams, not of its
    /// individual ideographs). The index records its analyzer, so
    /// [`search`](Self::search) and friends tokenize the query the same way.
    /// No positions; combine with positions via
    /// [`build_with_positions_analyzer`](Self::build_with_positions_analyzer).
    /// sq-m3ln
    pub fn build_with_analyzer(graph: &Graph, analyzer: Analyzer) -> TextIndex {
        Self::build_with(graph, false, analyzer)
    }

    /// The position-enabled counterpart of
    /// [`build_with_analyzer`](Self::build_with_analyzer): records token offsets
    /// (so [`phrase`](Self::phrase) / [`phrase_near`](Self::phrase_near) work)
    /// AND uses `analyzer` for tokenization. With [`Analyzer::CjkNgram`] a phrase
    /// is over the bigram stream, so `phrase("東京都")` requires the bigrams
    /// `東京` then `京都` consecutive — exactly the original ideograph adjacency.
    /// sq-m3ln
    pub fn build_with_positions_analyzer(graph: &Graph, analyzer: Analyzer) -> TextIndex {
        Self::build_with(graph, true, analyzer)
    }

    /// An empty index that records token positions and uses `analyzer`, for the
    /// incremental/delta-fed case (the [`with_positions`](Self::with_positions)
    /// counterpart with an explicit analyzer). sq-m3ln
    pub fn with_positions_analyzer(analyzer: Analyzer) -> TextIndex {
        TextIndex {
            positions: true,
            analyzer,
            ..Default::default()
        }
    }

    /// An empty index that uses `analyzer` (the `TextIndex::default()`
    /// counterpart with an explicit analyzer), for the delta-fed case without
    /// positions. sq-m3ln
    pub fn with_analyzer(analyzer: Analyzer) -> TextIndex {
        TextIndex {
            analyzer,
            ..Default::default()
        }
    }

    /// The [`Analyzer`] this index was built/seeded with. sq-m3ln
    pub fn analyzer(&self) -> Analyzer {
        self.analyzer
    }

    /// Like [`build`](Self::build) but additionally records token positions, so
    /// [`phrase`](Self::phrase) can answer ordered-adjacency queries. Costs an
    /// extra positional map (`u32` offset per indexed token occurrence) on top
    /// of the BM25 tables; reach for it only when phrase search is needed.
    pub fn build_with_positions(graph: &Graph) -> TextIndex {
        Self::build_with(graph, true, Analyzer::Unicode)
    }

    /// An empty index that records token positions as documents are added
    /// (via [`apply_delta`](Self::apply_delta)) — the position-enabled
    /// counterpart of `TextIndex::default()`, for the incremental/delta-fed
    /// case.
    pub fn with_positions() -> TextIndex {
        TextIndex {
            positions: true,
            ..Default::default()
        }
    }

    // Note: `Analyzer::default()` is `Unicode`, so `TextIndex::default()` and
    // `with_positions()` keep the historical analyzer. sq-m3ln

    /// Whether this index records token positions (i.e. supports
    /// [`phrase`](Self::phrase)).
    pub fn has_positions(&self) -> bool {
        self.positions
    }

    fn build_with(graph: &Graph, positions: bool, analyzer: Analyzer) -> TextIndex {
        let mut idx = Self::build_docs(graph, positions, analyzer);
        // Pin the generation marker to the dictionary we just scanned in full.
        idx.indexed_dict_len = graph.dict().len();
        idx
    }

    fn build_docs(graph: &Graph, positions: bool, analyzer: Analyzer) -> TextIndex {
        let n = graph.dict().len();
        #[cfg(feature = "parallel")]
        {
            const MIN_PARALLEL_TERMS: usize = 4096;
            if n >= MIN_PARALLEL_TERMS {
                use rayon::prelude::*;
                let parts = rayon::current_num_threads().max(1) * 2;
                let chunk = n.div_ceil(parts);
                // Every part has the lists of its documents in `parts` groups, a token always
                // in the same one, so that the groups can be joined independently.
                let mut lengths = Vec::new();
                let mut groups: Vec<Vec<_>> = Vec::new();
                groups.resize_with(parts, Vec::new);
                for (part_lengths, tokens) in (0..parts)
                    .into_par_iter()
                    .map(|part| {
                        let ids = (part * chunk).min(n)..((part + 1) * chunk).min(n);
                        let part = Part::scan(graph, ids, positions, analyzer);
                        (part.lengths, split(part.postings, parts))
                    })
                    .collect::<Vec<_>>()
                {
                    lengths.push(part_lengths);
                    for (group, tokens) in groups.iter_mut().zip(tokens) {
                        group.push(tokens);
                    }
                }
                let mut postings: Vec<_> = groups.into_par_iter().flat_map_iter(join).collect();
                postings.par_sort_unstable_by(|a, b| a.0.cmp(&b.0));
                return Self::from_parts(lengths, postings, positions, analyzer);
            }
        }
        let part = Part::scan(graph, 0..n, positions, analyzer);
        Self::from_parts(
            [part.lengths],
            join(vec![part.postings.into_iter().collect()]),
            positions,
            analyzer,
        )
    }

    /// An index with these posting lists. `lengths` has the lengths of the documents, starting
    /// with the first id of the dictionary.
    fn from_parts(
        lengths: impl IntoIterator<Item = Vec<u32>>,
        postings: Vec<(Box<str>, Postings)>,
        positions: bool,
        analyzer: Analyzer,
    ) -> TextIndex {
        // No term has the id 0.
        let mut all = vec![NO_DOCUMENT];
        for part in lengths {
            all.extend(part);
        }
        let end = all.iter().rposition(|&length| length != NO_DOCUMENT);
        all.truncate(end.map_or(0, |last| last + 1));
        all.shrink_to_fit();
        let documents = all.iter().filter(|&&length| length != NO_DOCUMENT);
        let (documents, total_tokens) =
            documents.fold((0, 0), |(n, sum), &length| (n + 1, sum + u64::from(length)));
        let postings: BTreeMap<_, _> = postings.into_iter().collect();
        TextIndex {
            #[cfg(feature = "fuzzy")]
            fuzzy: crate::fuzzy::FuzzyTerms::of(postings.keys()),
            postings,
            lengths: all,
            documents,
            total_tokens,
            positions,
            indexed_dict_len: 0,
            analyzer,
        }
    }

    /// Number of indexed literals (documents).
    pub fn len(&self) -> usize {
        self.documents
    }

    pub fn is_empty(&self) -> bool {
        self.documents == 0
    }

    /// The length of the document `id` in tokens, `None` if `id` is not a document.
    fn length(&self, id: Id) -> Option<u32> {
        let length = self.lengths.get(id as usize).copied();
        length.filter(|&length| length != NO_DOCUMENT)
    }

    /// Number of distinct tokens.
    pub fn token_count(&self) -> usize {
        self.postings.len()
    }

    /// Number of (token, document) posting pairs. sq-ukr2k
    pub fn total_postings(&self) -> usize {
        self.postings.values().map(|list| list.rows().len()).sum()
    }

    /// Returns corpus statistics for exactly one analyzed token.
    ///
    /// `token` is normalized with this index's [`Analyzer`], exactly as indexed
    /// text is. Input that analyzes to zero or multiple tokens, or whose token
    /// has no postings, returns `None`. Lookup is exact: this method does not
    /// expand query-prefix syntax such as `*`. sq-rviwn
    pub fn term_stats(&self, token: &str) -> Option<TermStats> {
        let mut tokens = tokenize_with(token, self.analyzer).into_iter();
        let token = tokens.next()?;
        if tokens.next().is_some() {
            return None;
        }
        let rows = self.postings.get(token.as_str())?.rows();
        let doc_count = rows.len();
        Some(TermStats {
            doc_count,
            total_tf: rows.iter().map(|(_, tf)| tf).sum(),
            idf: bm25_idf(self.documents, doc_count),
        })
    }

    /// A rough estimate of the index's heap footprint in bytes (for
    /// benchmarking): posting entries, token keys, the doc-length table, and —
    /// when enabled — the token offsets (one `u32` per token occurrence and one
    /// per posting).
    pub fn heap_bytes(&self) -> usize {
        let token = std::mem::size_of::<(Box<str>, Postings)>();
        let postings: usize = (self.postings.iter())
            .map(|(key, list)| key.len() + token + list.heap_bytes())
            .sum();
        let base = postings + self.lengths.capacity() * std::mem::size_of::<u32>();
        #[cfg(feature = "fuzzy")]
        {
            base + self.fuzzy.heap_bytes()
        }
        #[cfg(not(feature = "fuzzy"))]
        {
            base
        }
    }

    /// Tokenizes `text` and adds it as document `id`. Caller guarantees `id`
    /// is not already indexed.
    fn add_doc(&mut self, id: Id, text: &str) {
        let mut length = 0;
        for_each_token(text, self.analyzer, |token| {
            let list = match self.postings.get_mut(token) {
                Some(list) => list,
                None => {
                    #[cfg(feature = "fuzzy")]
                    self.fuzzy.insert(token);
                    let new = Postings::new(self.positions);
                    self.postings.entry(token.into()).or_insert(new)
                }
            };
            list.add(id, length);
            length += 1;
        });
        let slot = id as usize;
        if self.lengths.len() <= slot {
            self.lengths.resize(slot + 1, NO_DOCUMENT);
        }
        self.lengths[slot] = length;
        self.documents += 1;
        self.total_tokens += u64::from(length);
    }

    // ---- Incremental maintenance ---------------------------------------------------

    /// Mirrors a [`Graph::apply_delta`] batch into the index: call with the
    /// SAME graph (after its `apply_delta`) and the same insert/delete
    /// batches. Not-yet-indexed string literals that are an object, or stand inside
    /// a triple term, are indexed; everything else is ignored, so it is safe (just a
    /// no-op) to forward every update batch. Deletions are intentionally not
    /// mirrored — the dictionary retains deleted terms, so this keeps the
    /// index EXACTLY equal to a fresh [`build`](Self::build) (see the module
    /// docs; orphaned literal ids join to zero rows downstream).
    pub fn apply_delta(&mut self, graph: &Graph, inserts: &[[Term; 3]], deletes: &[[Term; 3]]) {
        let _ = deletes; // Documented no-op: rebuild-equality + join semantics.
        for [_, _, o] in inserts {
            // The dictionary also holds the literal inside a triple term, at any depth.
            let mut term = o;
            while let Term::Triple(triple) = term {
                term = &triple.object;
            }
            let Term::Literal(lit) = term else { continue };
            if lit.language().is_none() && lit.datatype().as_str() != XSD_STRING {
                continue;
            }
            // The literal was interned by the graph's own apply_delta.
            let Some(id) = graph.id_of(term) else {
                continue;
            };
            if self.length(id).is_none() {
                self.add_doc(id, lit.value());
            }
        }
        // Advance the generation marker to the post-delta dictionary, exactly as
        // a fresh `build` would — the batch may have interned more terms than it
        // indexed (subject/predicate IRIs, non-text objects), so pin to the
        // graph's current length, not just the literals seen here.
        self.indexed_dict_len = graph.dict().len();
    }

    // ---- Rebuild-on-boot + reconcile contract --------------------------------------
    // sq-oddt. See the module docs for the full contract.

    /// The graph dictionary length (count of interned terms) this index has
    /// indexed up to — the generation marker the reconcile contract pins to.
    /// `0` for an empty/default index; advanced by every [`build`](Self::build),
    /// [`reconcile`](Self::reconcile), and [`apply_delta`](Self::apply_delta) to
    /// the graph's `dict.len()` at that point. Dictionary ids are dense
    /// (`1..=len`), so this is exactly "every string literal with id ≤ this is
    /// accounted for".
    pub fn indexed_dict_len(&self) -> usize {
        self.indexed_dict_len
    }

    /// Whether this index reflects every term the `graph`'s dictionary now holds
    /// — i.e. it has indexed up to the graph's current length. A cheap `usize`
    /// compare; `false` means [`reconcile`](Self::reconcile) (dict grew) or a
    /// full [`build`](Self::build) (dict shrank — see
    /// [`needs_rebuild`](Self::needs_rebuild)) is required to make it current.
    ///
    /// Pass the SAME graph the index was built/reconciled against. Cross-graph
    /// or post-[`Graph::compact`](sparq_core::Graph::compact) comparisons are
    /// only meaningful through [`needs_rebuild`](Self::needs_rebuild).
    pub fn is_consistent_with(&self, graph: &Graph) -> bool {
        self.indexed_dict_len == graph.dict().len()
    }

    /// Whether the index MUST be discarded and rebuilt from scratch (rather than
    /// reconciled): the graph's dictionary is SHORTER than what the index
    /// indexed. Within one live [`Graph`] the dictionary length only grows (even
    /// across [`Graph::compact`](sparq_core::Graph::compact), which folds the
    /// fork structure WITHOUT renumbering ids), so this returns `false` there. It
    /// is the CROSS-process signal: reopening a durably-compacted base whose
    /// persisted store dropped orphaned terms and renumbered yields a shorter
    /// dictionary, where the index's dense id→document mapping no longer lines
    /// up. Reconcile is append-only and cannot repair that — call
    /// [`build`](Self::build) (or
    /// [`build_with_positions`](Self::build_with_positions)) afresh.
    pub fn needs_rebuild(&self, graph: &Graph) -> bool {
        graph.dict().len() < self.indexed_dict_len
    }

    /// The warm fast-path of the rebuild-on-boot + reconcile contract: bring this
    /// index up to date with `graph` by indexing ONLY the dictionary terms
    /// appended since the last build/reconcile/delta — `O(new terms)`, not a full
    /// rescan. Use it when a [`TextIndex`] outlives a single update and you do
    /// not have the insert batches to hand for
    /// [`apply_delta`](Self::apply_delta) (e.g. an index shared across requests
    /// against a growing graph). After it returns the index equals a fresh
    /// [`build`](Self::build) over `graph` (the same property the differential
    /// test pins for [`apply_delta`](Self::apply_delta)).
    ///
    /// Returns the number of newly indexed documents (string literals); `0` when
    /// already current. Reconcile preserves this index's positions mode: a
    /// positions-enabled index keeps recording offsets for the new terms.
    ///
    /// Dictionary ids being dense and monotonic, "appended since" is exactly the
    /// id range `(indexed_dict_len, dict.len()]`.
    ///
    /// # Panics
    ///
    /// Panics if [`needs_rebuild`](Self::needs_rebuild) holds (the dictionary
    /// shrank, invalidating the id→document mapping): reconcile is an append-only
    /// operation and cannot repair this — call [`build`](Self::build) instead.
    /// This cannot arise from in-process
    /// [`Graph::compact`](sparq_core::Graph::compact) (which keeps ids); guard
    /// with [`needs_rebuild`](Self::needs_rebuild) when the index might be
    /// applied to a reopened/durably-recompacted graph.
    pub fn reconcile(&mut self, graph: &Graph) -> usize {
        let now = graph.dict().len();
        assert!(
            now >= self.indexed_dict_len,
            "TextIndex::reconcile cannot repair a shrunken dictionary (the persisted base was recompacted + renumbered); rebuild with TextIndex::build"
        );
        let mut added = 0;
        // Scan only the appended tail: ids are 1-based and dense, so the new
        // terms are exactly (indexed_dict_len, now].
        for i in self.indexed_dict_len..now {
            let id = (i + 1) as Id;
            if let Some(text) = text_value(&graph.dict().term_parts(id)) {
                // The build/apply_delta path never indexes a term twice; the
                // tail is fresh, but guard for robustness against an unexpected
                // overlap (keeps reconcile idempotent).
                if self.length(id).is_none() {
                    self.add_doc(id, text);
                    added += 1;
                }
            }
        }
        self.indexed_dict_len = now;
        added
    }

    // ---- Queries --------------------------------------------------------------------

    /// The posting list for one query token.
    /// A prefix token unions every expansion in the `BTreeMap` range
    /// (tf summed, df = union size) — one pseudo-term for scoring.
    fn resolve(&self, t: &QueryToken) -> Cow<'_, [Row]> {
        let token = t.token.as_str();
        if !t.prefix {
            return self
                .postings
                .get(token)
                .map_or(&[][..], Postings::rows)
                .into();
        }
        let lists: Vec<&[Row]> = self.expansions(token).map(Postings::rows).collect();
        union(&lists, self.lengths.len()).into()
    }

    /// How many rows [`resolve`](Self::resolve) copies for this token.
    fn rows_to_unite(&self, t: &QueryToken) -> usize {
        let expansions = t.prefix.then(|| self.expansions(&t.token));
        expansions.map_or(0, |lists| lists.map(|list| list.rows().len()).sum())
    }

    /// The posting lists of the tokens that start with `prefix`.
    fn expansions<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a Postings> {
        let from = (Bound::Included(prefix), Bound::Unbounded);
        (self.postings.range::<str, _>(from))
            .take_while(move |(key, _)| key.starts_with(prefix))
            .map(|(_, list)| list)
    }

    /// Ranks the documents in the lists of a query's tokens, best first. `check` can stop it.
    fn rank<E>(
        &self,
        lists: &[&[Row]],
        idfs: &[f32],
        average: f32,
        all: bool,
        mut check: impl FnMut() -> Result<(), E>,
    ) -> Result<Vec<Hit>, E> {
        let score = |idf, tf, id: Id| bm25_score(idf, tf, self.lengths[id as usize], average);
        // Either way a score adds up the terms in the order of the query.
        let mut hits = Vec::new();
        if all {
            for_each_common(lists, |id, rows| {
                let mut sum = 0.0;
                for ((&idf, list), &row) in idfs.iter().zip(lists).zip(rows) {
                    sum += score(idf, list[row].1, id);
                }
                hits.push(Hit { id, score: sum });
            });
        } else {
            let mut terms: Vec<(f32, Cursor)> = (idfs.iter().copied())
                .zip(lists.iter().map(|rows| Cursor::new(rows)))
                .collect();
            while let Some((id, _)) = terms.iter().filter_map(|(_, cursor)| cursor.row()).min() {
                if hits.len() % CHECK_EVERY == 0 {
                    check()?;
                }
                let mut sum = 0.0;
                for (idf, cursor) in &mut terms {
                    if let Some((_, tf)) = cursor.row().filter(|row| row.0 == id) {
                        sum += score(*idf, tf, id);
                        cursor.advance();
                    }
                }
                hits.push(Hit { id, score: sum });
            }
        }
        Ok(best_first(hits))
    }

    /// Literals containing EVERY query token (`*`-suffixed tokens match as
    /// prefixes), BM25-ranked best-first (ties by id). An empty query — or
    /// any token with no matches — returns no hits.
    pub fn search(&self, query: &str) -> Vec<Hit> {
        self.run(query, true)
    }

    /// Literals containing AT LEAST ONE query token, BM25-ranked best-first
    /// (scores sum over the tokens present).
    pub fn search_any(&self, query: &str) -> Vec<Hit> {
        self.run(query, false)
    }

    /// Typo-tolerant single-token search behind the default-OFF `fuzzy`
    /// feature. Candidate terms come from a bounded deletion-neighbourhood
    /// index and are verified with exact Levenshtein distance; the token
    /// dictionary is never scanned at query time. Results are stably ordered
    /// by edit distance ascending, BM25 descending, matched term ascending,
    /// then dictionary id ascending. sq-lsp7k.14
    ///
    /// At `max_distance == 0`, this returns exactly the same hit set and BM25
    /// scores as [`search`](Self::search) for the same single-token query.
    #[cfg(feature = "fuzzy")]
    pub fn fuzzy(
        &self,
        query: &str,
        max_distance: u8,
    ) -> Result<Vec<crate::fuzzy::FuzzyHit>, crate::fuzzy::FuzzyError> {
        let hits = fuzzy_in(&[self], query, max_distance)?.pop();
        Ok(hits.unwrap_or_default())
    }

    /// Phrase query: literals where the query's tokens appear ADJACENT
    /// (consecutive positions) and IN ORDER. `phrase("foo bar")` matches a
    /// document only where `foo` is immediately followed by `bar`; the same
    /// tokens at non-adjacent positions do not match, and order is significant
    /// (`"foo bar"` ≠ `"bar foo"`). Returns the matching literal ids ascending
    /// (a phrase match is boolean adjacency, not a BM25 ranking).
    ///
    /// The query is analyzed by the SAME pipeline as the indexed text (UAX #29
    /// segmentation + Unicode casefolding, via [`tokenize`](crate::tokenize::tokenize)), so the phrase
    /// tokens match exactly how the literals were tokenized. A trailing `*` is
    /// NOT a prefix marker here — it is segmentation punctuation, as in any
    /// document text. An empty phrase (no word tokens) matches nothing.
    ///
    /// # Panics
    ///
    /// Panics if the index was built without positions; build it with
    /// [`build_with_positions`](Self::build_with_positions) (or seed it with
    /// [`with_positions`](Self::with_positions)). Guard with
    /// [`has_positions`](Self::has_positions) if unsure.
    pub fn phrase(&self, query: &str) -> Vec<Id> {
        assert!(
            self.positions,
            "phrase() requires a positional index: build with TextIndex::build_with_positions"
        );
        let gaps = self.phrase_gaps(query).into_iter();
        gaps.filter(|&(_, gap)| gap == 0)
            .map(|(id, _)| id)
            .collect()
    }

    /// The documents that have the query's tokens in order, ascending, and for each the
    /// fewest other tokens between them.
    fn phrase_gaps(&self, query: &str) -> Vec<(Id, u32)> {
        let tokens = tokenize_with(query, self.analyzer);
        // A missing token means an unsatisfiable phrase.
        let lists = tokens.iter().map(|token| self.postings.get(token.as_str()));
        let Some(lists) = lists.collect::<Option<Vec<&Postings>>>() else {
            return Vec::new();
        };
        let rows: Vec<&[Row]> = lists.iter().map(|list| list.rows()).collect();
        let mut places: Vec<&[u32]> = Vec::with_capacity(lists.len());
        let mut found = Vec::new();
        for_each_common(&rows, |id, rows| {
            places.clear();
            places.extend(lists.iter().zip(rows).map(|(list, &row)| list.offsets(row)));
            found.extend(smallest_gap(&mut places).map(|gap| (id, gap)));
        });
        found
    }

    /// Proximity ("slop") phrase query: literals where the query's tokens occur
    /// IN ORDER within a bounded total gap, RANKED by how tightly they cluster.
    ///
    /// `slop` is the maximum *extra* span the tokens may spread over their
    /// tightest possible (adjacent) packing — the same notion of slop Lucene's
    /// `PhraseQuery` uses. For a candidate alignment placing token `k` at
    /// position `p_k` (with `p_0 < p_1 < … < p_{n-1}`, i.e. strictly in order),
    /// its gap is `(p_{n-1} − p_0) − (n − 1)`: zero when the tokens are exactly
    /// adjacent, growing by one for every position of separation introduced.
    /// A document matches when SOME in-order alignment has gap ≤ `slop`; its
    /// score is `1 / (1 + g)` where `g` is the *smallest* gap any alignment in
    /// that document achieves (so 1.0 for an adjacent occurrence, decreasing
    /// monotonically as the best occurrence loosens).
    ///
    /// Relationship to [`phrase`](Self::phrase): `phrase_near(q, 0)` returns
    /// exactly [`phrase`](Self::phrase)`(q)`'s ids — gap 0 is adjacency — each
    /// at score 1.0; and the id SET grows monotonically with `slop` (a larger
    /// slop only ever admits more documents). Order remains significant:
    /// `"foo bar"` and `"bar foo"` are different queries (the reverse never
    /// matches, no matter how large the slop). Results are returned best-first
    /// (highest score), ties broken by ascending id — the same ordering
    /// [`search`](Self::search) uses.
    ///
    /// The query is analyzed by the SAME pipeline as the indexed text (UAX #29
    /// segmentation + Unicode casefolding, via [`tokenize`](crate::tokenize::tokenize)); a trailing `*` is
    /// NOT a prefix marker (it is segmentation punctuation). An empty phrase (no
    /// word tokens) returns no hits. A single-token phrase is presence (gap 0,
    /// score 1.0) for any `slop`.
    ///
    /// # Panics
    ///
    /// Panics if the index was built without positions; build it with
    /// [`build_with_positions`](Self::build_with_positions) (or seed it with
    /// [`with_positions`](Self::with_positions)). Guard with
    /// [`has_positions`](Self::has_positions) if unsure.
    pub fn phrase_near(&self, query: &str, slop: u32) -> Vec<Hit> {
        assert!(
            self.positions,
            "phrase_near() requires a positional index: build with TextIndex::build_with_positions"
        );
        let gaps = self.phrase_gaps(query).into_iter();
        let near = gaps.filter(|&(_, gap)| gap <= slop);
        best_first(near.map(|(id, gap)| Hit {
            id,
            score: 1.0 / (1.0 + gap as f32),
        }))
    }

    fn run(&self, query: &str, all: bool) -> Vec<Hit> {
        let found = search_in(&[self], query, all, |_| Ok::<_, Infallible>(()));
        match found {
            Ok(mut hits) => hits.pop().unwrap_or_default(),
            Err(never) => match never {},
        }
    }
}

/// What BM25 compares a document with: the documents of all the indexes that one ranking covers.
struct Corpus {
    documents: usize,
    average: f32,
}

impl Corpus {
    fn of(indexes: &[&TextIndex]) -> Self {
        let documents: usize = indexes.iter().map(|index| index.documents).sum();
        let tokens: u64 = indexes.iter().map(|index| index.total_tokens).sum();
        let average = (tokens as f32 / documents as f32).max(f32::MIN_POSITIVE);
        Self { documents, average }
    }
}

/// After how many hits of an OR query it is checked whether the search has to stop. With many
/// words each hit takes long.
const CHECK_EVERY: usize = 1024;

/// The hits of a search in each of the indexes, which have the same analyzer. They are ranked as
/// one: how rare a word is, and how long a document usually is, is counted over all of them, so
/// that the scores can be compared. A literal in several of them counts in each.
///
/// `spend` is told how many rows each step will hold, and can stop the search.
pub(crate) fn search_in<E>(
    indexes: &[&TextIndex],
    query: &str,
    all: bool,
    mut spend: impl FnMut(usize) -> Result<(), E>,
) -> Result<Vec<Vec<Hit>>, E> {
    let Some(first) = indexes.first() else {
        return Ok(Vec::new());
    };
    // A duplicated token must not double-score ("fox fox" == "fox").
    let mut words: Vec<QueryToken> = tokenize_query_with(query, first.analyzer);
    let mut seen = FxHashSet::default();
    words.retain(|word| seen.insert(word.clone()));
    let mut lists: Vec<Vec<Cow<[Row]>>> = Vec::with_capacity(indexes.len());
    for index in indexes {
        let mut found = Vec::with_capacity(words.len());
        for word in &words {
            spend(index.rows_to_unite(word))?;
            found.push(index.resolve(word));
        }
        lists.push(found);
    }
    let corpus = Corpus::of(indexes);
    let idfs: Vec<f32> = (0..words.len())
        .map(|word| lists.iter().map(|found| found[word].len()).sum())
        .map(|documents| bm25_idf(corpus.documents, documents))
        .collect();
    let ranked = indexes.iter().zip(lists).map(|(index, lists)| {
        let lists: Vec<&[Row]> = lists.iter().map(|rows| &**rows).collect();
        index.rank(&lists, &idfs, corpus.average, all, || spend(0))
    });
    ranked.collect()
}

/// Like [`search_in`], for words similar to the only one of the query.
#[cfg(feature = "fuzzy")]
pub(crate) fn fuzzy_in(
    indexes: &[&TextIndex],
    query: &str,
    max_distance: u8,
) -> Result<Vec<Vec<crate::fuzzy::FuzzyHit>>, crate::fuzzy::FuzzyError> {
    use crate::fuzzy::{FuzzyError, FuzzyHit, MAX_DISTANCE};

    if max_distance > MAX_DISTANCE {
        return Err(FuzzyError::DistanceTooLarge {
            requested: max_distance,
        });
    }
    let Some(first) = indexes.first() else {
        return Ok(Vec::new());
    };
    let tokens = tokenize_query_with(query, first.analyzer);
    if tokens.len() != 1 {
        return Err(FuzzyError::ExpectedSingleToken {
            found: tokens.len(),
        });
    }
    if tokens[0].prefix {
        return Err(FuzzyError::PrefixNotSupported);
    }
    let similar = |index: &&TextIndex| -> Vec<(Box<str>, u8)> {
        let candidates = index.fuzzy.candidates(&tokens[0].token, max_distance);
        let own = |(term, distance): (&str, u8)| (Box::from(term), distance);
        candidates.into_iter().map(own).collect()
    };
    let terms: Vec<Vec<(Box<str>, u8)>> = indexes.iter().map(similar).collect();
    let mut documents: FxHashMap<&str, usize> = FxHashMap::default();
    for (index, terms) in indexes.iter().zip(&terms) {
        for (term, _) in terms {
            *documents.entry(term).or_default() += index.postings[term].rows().len();
        }
    }
    let corpus = Corpus::of(indexes);
    let ranked = indexes.iter().zip(&terms).map(|(index, terms)| {
        let mut hits: Vec<FuzzyHit> = Vec::new();
        for (term, distance) in terms {
            let idf = bm25_idf(corpus.documents, documents[&**term]);
            let rows = index.postings[term].rows();
            hits.extend(rows.iter().map(|&(id, tf)| FuzzyHit {
                id,
                distance: *distance,
                score: bm25_score(idf, tf, index.lengths[id as usize], corpus.average),
                term: term.clone(),
            }));
        }
        hits.sort_unstable_by(|a, b| {
            a.distance
                .cmp(&b.distance)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.term.cmp(&b.term))
                .then_with(|| a.id.cmp(&b.id))
        });
        // Several terms of one literal can match: keep the first, which is the best.
        let mut seen = FxHashSet::default();
        hits.retain(|hit| seen.insert(hit.id));
        hits
    });
    Ok(ranked.collect())
}

/// The hits with the highest score first, equal ones by ascending id.
fn best_first(hits: impl IntoIterator<Item = Hit>) -> Vec<Hit> {
    // No score is negative or NaN, so the bits of the scores have the order of the scores, and
    // one comparison of integers does it all.
    let mut keys: Vec<u64> = (hits.into_iter())
        .map(|hit| (u64::from(!hit.score.to_bits()) << 32) + u64::from(hit.id))
        .collect();
    keys.sort_unstable();
    let hit = |key: u64| Hit {
        id: key as u32,
        score: f32::from_bits(!((key >> 32) as u32)),
    };
    keys.into_iter().map(hit).collect()
}

/// The posting lists and lengths of a range of the dictionary.
struct Part {
    postings: FxHashMap<Box<str>, Postings>,
    /// The length of each term, [`NO_DOCUMENT`] if it is not a string.
    lengths: Vec<u32>,
}

impl Part {
    /// Indexes the strings among the terms in `ids`, counted from 0.
    fn scan(graph: &Graph, ids: Range<usize>, positions: bool, analyzer: Analyzer) -> Self {
        let mut postings: FxHashMap<Box<str>, Postings> = FxHashMap::default();
        let lengths = ids.map(|i| {
            let id = (i + 1) as Id;
            let Some(text) = text_value(&graph.dict().term_parts(id)) else {
                return NO_DOCUMENT;
            };
            let mut length = 0;
            for_each_token(text, analyzer, |token| {
                let list = match postings.get_mut(token) {
                    Some(list) => list,
                    None => (postings.entry(token.into())).or_insert(Postings::new(positions)),
                };
                list.add(id, length);
                length += 1;
            });
            length
        });
        let lengths = lengths.collect();
        Self { postings, lengths }
    }
}

/// Splits posting lists into groups by their token.
#[cfg(feature = "parallel")]
fn split(postings: FxHashMap<Box<str>, Postings>, groups: usize) -> Vec<Vec<(Box<str>, Postings)>> {
    use std::hash::BuildHasher;
    let hasher = *postings.hasher();
    let mut out: Vec<Vec<_>> = Vec::new();
    out.resize_with(groups, Vec::new);
    for (token, list) in postings {
        out[hasher.hash_one(&token) as usize % groups].push((token, list));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heap_bytes_counts_every_part() {
        // A token's text, and its entry with the list that belongs to it.
        const TOKEN: usize = 3 + std::mem::size_of::<(Box<str>, Postings)>();
        let text = "<urn:a> <urn:p> \"fox fox fox dog\", \"dog\", 1 .";
        let graph = Graph::load_str(text, "turtle").unwrap();
        // The ids are 0, which is no term, up to that of "dog".
        let last = graph.id_of(&oxrdf::Literal::from("dog").into()).unwrap();
        for (index, positions) in [
            (TextIndex::build(&graph), 0),
            // Two lists: where the offsets of a row end, for 3 rows, and 5 offsets.
            (
                TextIndex::build_with_positions(&graph),
                2 * std::mem::size_of::<[Vec<u32>; 2]>() + 3 * 4 + 5 * 4,
            ),
        ] {
            let postings = 2 * TOKEN + 3 * 8;
            let lengths = (last as usize + 1) * 4;
            #[cfg(feature = "fuzzy")]
            let fuzzy = index.fuzzy.heap_bytes();
            #[cfg(not(feature = "fuzzy"))]
            let fuzzy = 0;
            assert_eq!(index.heap_bytes(), postings + positions + lengths + fuzzy);
        }
        assert_eq!(TextIndex::default().heap_bytes(), 0);
    }

    /// An OR query over many documents asks now and then whether it has to stop.
    #[test]
    fn a_long_search_can_be_stopped() {
        let texts: String = (0..2 * CHECK_EVERY + 1)
            .map(|i| format!("<urn:s> <urn:p> \"fox {i}\" .\n"))
            .collect();
        let graph = Graph::load_str(&texts, "turtle").unwrap();
        let index = TextIndex::build(&graph);
        let search = |stop_at| {
            let mut asked = 0;
            let hits = search_in(&[&index], "fox dog", false, |rows| {
                assert_eq!(rows, 0, "no prefix");
                asked += 1;
                if asked == stop_at {
                    Err(())
                } else {
                    Ok(())
                }
            });
            (asked, hits.map(|hits| hits[0].len()))
        };
        // Once for each word, then at the first hit, the 1025th and the last one.
        assert_eq!(search(0), (2 + 3, Ok(2 * CHECK_EVERY + 1)));
        assert_eq!(search(5), (5, Err(())));
    }

    #[test]
    fn postings_stay_sorted_when_documents_arrive_out_of_order() {
        let mut index = TextIndex::default();
        for id in [5, 2, 9, 3, 1] {
            index.add_doc(id, "fox");
        }
        assert_eq!(
            index.postings["fox"].rows(),
            [(1, 1), (2, 1), (3, 1), (5, 1), (9, 1)]
        );
        assert_eq!(index.len(), 5);
        assert_eq!(index.length(4), None);
    }

    #[test]
    fn hits_come_best_first_and_equal_ones_by_id() {
        let hit = |(id, score)| Hit { id, score };
        let hits = [
            (7, 0.5),
            (2, 0.0),
            (9, 2.0),
            (3, 0.5),
            (1, 0.25),
            (4, 1e-30),
        ]
        .map(hit);
        let ranked = [
            (9, 2.0),
            (3, 0.5),
            (7, 0.5),
            (1, 0.25),
            (4, 1e-30),
            (2, 0.0),
        ]
        .map(hit);
        assert_eq!(best_first(hits), ranked);
    }
}
