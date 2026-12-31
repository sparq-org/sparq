//! [`ApplyUpdates`] for the production store: `sparq_core::Graph` snapshots,
//! SPARQL Update strings as the update type.
//!
//! ## Snapshot production: the STRUCTURAL FORK (supersedes the A2 rebuild)
//!
//! A2 originally produced each generation via a full engine rebuild
//! (`sparq_engine::update(base, "")` — decode + re-intern + re-index), because
//! `Graph` shared no internal structure between instances. That fork was the
//! measured write-path bottleneck: **56 ms / 100 k triples, 1.07 s / 1 M**
//! (release, Apple Silicon), making batch-commit cost O(graph).
//!
//! [`Graph::fork`] now shares the base's immutable storage structurally — the
//! six permutation indexes, planner stats, the dictionary's frozen base and the
//! numeric/temporal caches are `Arc`-shared; only the pending delta (store
//! overlay + dict extension + cache side maps) is copied by value. So:
//!
//! - [`fork`](ApplyUpdates::fork) is `base.fork()` — **O(pending delta)**, not
//!   O(graph). (The very first fork of a freshly loaded flat graph pays a
//!   one-time O(n) dictionary/cache freeze to mint the shared base; every later
//!   generation is cheap, and compaction re-freezes, so the cost never recurs.)
//!   Named graphs that a commit leaves alone are shared with the generation before it, and
//!   compaction passes over them too.
//! - [`apply`](ApplyUpdates::apply) is the unchanged T17 delta-overlay path
//!   (`update_in_place`, measured 17 µs/update §4.3).
//! - [`seal`](ApplyUpdates::seal) carries the **compaction policy**: published
//!   generations DO retain their pending overlay now (readers' scans
//!   merge-on-read — the overlay machinery is exactly what `update_in_place`
//!   already exercised), so the overlay must not grow unboundedly. When the
//!   working copy's [`pending_delta_len`](Graph::pending_delta_len) reaches
//!   [`compact_threshold`](GraphApplier::with_compact_threshold) (default
//!   [`DEFAULT_COMPACT_THRESHOLD`]), seal folds it flat via [`Graph::compact`]
//!   — the old O(graph) cost, now amortised over the ~threshold/batch-size
//!   commits between compactions instead of paid on EVERY commit, and bounding
//!   both the merge-on-read overhead and the per-fork delta copy. `compact` keeps every term
//!   that a generation ever had; an applier made with
//!   [`dropping_unused_terms`](GraphApplier::dropping_unused_terms) uses [`Graph::vacuum`]
//!   instead when more than half of the terms are unused. It counts them only when the
//!   dictionary is twice as large as after the last count.
//!
//! A compaction failure (impossible for the in-memory graphs this path serves —
//! `compact` only errs on directory-backed I/O) publishes the un-compacted
//! working copy: correct, merely uncompacted; the next seal retries.
//!
//! Extension functions: this applier runs the plain engine update entry points.
//! A server that registers SPARQL extension functions (sparq-server's
//! `with_extensions`) should wrap its own `ApplyUpdates` around these calls —
//! the trait is the seam for exactly that.

use sparq_core::Graph;

use crate::footprint::Footprint;
use crate::writer::ApplyUpdates;

/// Default [`GraphApplier`] compaction threshold (pending-delta entries: overlay
/// triples + extension terms). Measured sweep (Apple Silicon, release, 10-triple
/// commits): per-commit cost is U-shaped in the threshold — small thresholds pay
/// the O(graph) fold too often, large ones clone a big delta on every fork.
/// 16 Ki sat at/near the minimum at BOTH 100 k (245 µs/commit) and 1 M
/// (593 µs/commit) base sizes (4 Ki: 290 µs/1.97 ms, 64 Ki: 667/699 µs), and is
/// graph-size-independent, so commit cost does not grow with the store.
pub const DEFAULT_COMPACT_THRESHOLD: usize = 16_384;

/// The production [`ApplyUpdates`]: `Graph` snapshots, SPARQL Update strings.
/// See the module docs for the structural-fork design and the compaction policy.
#[derive(Debug, Default)]
pub struct GraphApplier {
    folds: Folds,
}

/// The compaction policy of both appliers (module docs).
#[derive(Debug)]
struct Folds {
    /// Fold the working copy's pending delta flat when it reaches this size
    /// (entries; see [`Graph::pending_delta_len`]).
    compact_threshold: usize,
    drops_unused_terms: bool,
    /// How many terms the dictionaries hold when the unused ones are counted next: twice as many
    /// as after the last time, so that counting costs little for each term that was added.
    count_unused_from: Option<usize>,
}

impl Default for Folds {
    fn default() -> Self {
        Self::at(DEFAULT_COMPACT_THRESHOLD)
    }
}

impl Folds {
    fn at(threshold: usize) -> Self {
        Self {
            compact_threshold: threshold.max(1),
            drops_unused_terms: false,
            count_unused_from: None,
        }
    }

    /// Fold the pending delta flat once it reaches the threshold, so overlay
    /// merge-on-read cost and per-fork delta copies stay bounded while the O(graph)
    /// fold runs only once per ~threshold/batch commits.
    ///
    /// In-memory compaction cannot fail; a (directory-backed) failure publishes the
    /// correct-but-uncompacted copy and retries next seal.
    fn fold_if_due(&mut self, working: &mut Graph) {
        if self.drops_unused_terms && self.count_unused_from.is_none() {
            self.count_unused_from = Some(2 * working.stored_terms());
        }
        if working.pending_delta_len() < self.compact_threshold {
            return;
        }
        let count = self
            .count_unused_from
            .is_some_and(|from| working.stored_terms() >= from);
        let _ = if count && working.unused_terms() > working.stored_terms() / 2 {
            working.vacuum()
        } else {
            working.compact()
        };
        if count {
            self.count_unused_from = Some(2 * working.stored_terms());
        }
    }
}

impl GraphApplier {
    /// An applier with the default compaction threshold.
    pub fn new() -> Self {
        Self::default()
    }

    /// An applier compacting once the pending delta reaches `threshold` entries
    /// (values below 1 are treated as 1 — compact after every batch).
    pub fn with_compact_threshold(threshold: usize) -> Self {
        GraphApplier {
            folds: Folds::at(threshold),
        }
    }

    /// Let a fold also drop the terms that no triple uses any more, once they are most of the
    /// terms. Without this, the memory of a graph whose values change all the time grows with
    /// every new value.
    ///
    /// **Such a fold gives the other terms new ids.** Don't use it with an index that is kept
    /// up to date from one generation to the next and holds ids, such as `sparq_text::TextIndex`
    /// or `sparq_geo::GeoIndex`.
    #[must_use]
    pub fn dropping_unused_terms(mut self) -> Self {
        self.folds.drops_unused_terms = true;
        self
    }
}

impl ApplyUpdates for GraphApplier {
    type Snapshot = Graph;
    type Working = Graph;
    type Update = String;

    /// O(pending delta): the structural fork — shared immutable base, copied
    /// delta. (One-time O(n) freeze on the first-ever fork of a flat graph.)
    fn fork(&mut self, base: &Graph) -> Result<Graph, String> {
        base.try_fork().map_err(|e| e.to_string())
    }

    /// O(batch): the T17 delta-overlay path. On `Err` the graph may hold a
    /// partially applied prefix of the update's operations — exactly the hazard
    /// the writer's re-fork-and-replay recovery handles.
    fn apply(&mut self, working: &mut Graph, update: &String) -> Result<(), String> {
        sparq_engine::update_in_place(working, update)
    }

    /// The compaction policy (module docs).
    fn seal(&mut self, mut working: Graph) -> Result<Graph, String> {
        self.folds.fold_if_due(&mut working);
        // [OPUS-4.8] (sq-vpx4) This applier has no durable side, so seal never fails.
        Ok(working)
    }

    /// Conservative graph-level write footprint parsed from the update text
    /// ([`Footprint::of_sparql`]). Costs one spargebra parse (~2 µs at
    /// prod-solid-server update sizes) on the writer thread, paid only under
    /// [`CommitGranularity::CommuteGroup`](crate::CommitGranularity) — the
    /// engine's own parse inside [`apply`](ApplyUpdates::apply) still happens
    /// (there is no pre-parsed update entry point in the engine today; an
    /// engine-seams ask if CommuteGroup mode ever carries hot traffic).
    fn footprint(&self, update: &String) -> Footprint {
        Footprint::of_sparql(update)
    }
}

/// [SONNET-5] (sq-artifact-keeper-topk) [`ApplyUpdates`] over
/// [`sparq_engine::PreparedUpdate`] instead of raw SPARQL Update text — for a caller that
/// submits the SAME update template repeatedly with only a bound value changing (a
/// job-queue claim, an upsert, any recurring parameterized write), avoiding the re-parse
/// [`GraphApplier`] pays on every single commit.
///
/// `GraphApplier::apply` calls [`sparq_engine::update_in_place`], which parses the update's
/// full text FRESH every time — measured ~13.5 µs of a ~21.2 µs total per-update cost
/// (~63%) on a representative claim template, because [`PreparedUpdate::bind`](sparq_engine::PreparedUpdate::bind) (a
/// structural placeholder substitution over the already-parsed algebra, never string
/// concatenation) costs under 1 µs by comparison. A caller parses its template ONCE (e.g.
/// [`PreparedUpdate::parse`](sparq_engine::PreparedUpdate::parse) at startup or on first use), binds a fresh value per
/// submission, and submits the bound [`PreparedUpdate`](sparq_engine::PreparedUpdate) —
/// this applier then pays only bind + eval + apply, roughly half the raw-text cost.
///
/// Same compaction policy as [`GraphApplier`] (module docs): `fork`/`seal` are identical,
/// only `apply`'s update type and engine entry point differ.
///
/// Only with the opt-in `params` feature — the serving core (ring + sequenced writer) is
/// fully buildable without it; a build without the feature is byte-identical to before.
#[cfg(feature = "params")]
#[derive(Debug, Default)]
pub struct PreparedGraphApplier {
    folds: Folds,
}

#[cfg(feature = "params")]
impl PreparedGraphApplier {
    /// An applier with the default compaction threshold.
    pub fn new() -> Self {
        Self::default()
    }

    /// An applier compacting once the pending delta reaches `threshold` entries
    /// (values below 1 are treated as 1 — compact after every batch).
    pub fn with_compact_threshold(threshold: usize) -> Self {
        PreparedGraphApplier {
            folds: Folds::at(threshold),
        }
    }

    /// See [`GraphApplier::dropping_unused_terms`].
    #[must_use]
    pub fn dropping_unused_terms(mut self) -> Self {
        self.folds.drops_unused_terms = true;
        self
    }
}

#[cfg(feature = "params")]
impl ApplyUpdates for PreparedGraphApplier {
    type Snapshot = Graph;
    type Working = Graph;
    type Update = sparq_engine::PreparedUpdate;

    /// O(pending delta): identical to [`GraphApplier::fork`] — see the module docs.
    fn fork(&mut self, base: &Graph) -> Result<Graph, String> {
        base.try_fork().map_err(|e| e.to_string())
    }

    /// O(batch): the same T17 delta-overlay path as [`GraphApplier::apply`]
    /// ([`sparq_engine::update_in_place_prepared`]), over an ALREADY-PARSED,
    /// already-bound update — no text re-parse on the writer thread. Same partial-apply
    /// hazard on `Err` as [`GraphApplier::apply`]; the writer's re-fork-and-replay
    /// recovery handles it identically.
    fn apply(&mut self, working: &mut Graph, update: &sparq_engine::PreparedUpdate) -> Result<(), String> {
        sparq_engine::update_in_place_prepared(working, update)
    }

    /// Identical compaction policy to [`GraphApplier::seal`] — see the module docs.
    fn seal(&mut self, mut working: Graph) -> Result<Graph, String> {
        self.folds.fold_if_due(&mut working);
        Ok(working)
    }

    /// Always [`Footprint::Barrier`] (the trait's own documented safe default): there is
    /// no parsed-algebra entry point into [`Footprint::of_sparql`] (text-only), and
    /// re-serialising the already-parsed update back to text just to re-parse it would
    /// defeat this applier's entire purpose. Under the opt-in
    /// [`CommitGranularity::CommuteGroup`](crate::CommitGranularity) mode this degrades to
    /// one generation per update (correct, just not maximally batched) — CommuteGroup is
    /// orthogonal to this applier's goal (avoiding re-parse under the default `Window`
    /// granularity, which never calls `footprint`).
    fn footprint(&self, _update: &sparq_engine::PreparedUpdate) -> Footprint {
        Footprint::Barrier
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pending changes of the copy that is published after each of three inserts.
    fn pending_after_each_insert<A>(mut applier: A, update: impl Fn(&str) -> A::Update) -> Vec<usize>
    where
        A: ApplyUpdates<Snapshot = Graph, Working = Graph>,
    {
        // With all terms present, one inserted triple is one pending entry.
        let triples = ["a", "b", "c"].map(|name| format!("<http://ex/{name}> <http://ex/p> <http://ex/o> .\n"));
        let mut graph = Graph::load_dataset(&triples.concat(), "nquads").expect("load");
        ["a", "b", "c"]
            .iter()
            .map(|name| {
                let mut working = applier.fork(&graph).expect("fork");
                let text = format!("INSERT DATA {{ <http://ex/o> <http://ex/p> <http://ex/{name}> }}");
                applier.apply(&mut working, &update(&text)).expect("apply");
                graph = applier.seal(working).expect("seal");
                graph.pending_delta_len()
            })
            .collect()
    }

    #[test]
    fn a_copy_is_folded_as_soon_as_it_reaches_the_threshold() {
        for (threshold, pending) in [(0, [0, 0, 0]), (1, [0, 0, 0]), (2, [1, 0, 1]), (3, [1, 2, 0])] {
            let applier = GraphApplier::with_compact_threshold(threshold);
            assert_eq!(pending_after_each_insert(applier, str::to_string), pending, "{threshold}");
            #[cfg(feature = "params")]
            {
                let parse = |text: &str| sparq_engine::PreparedUpdate::parse(text).expect("parse");
                let applier = PreparedGraphApplier::with_compact_threshold(threshold);
                assert_eq!(pending_after_each_insert(applier, parse), pending, "{threshold}");
            }
        }
        assert_eq!(
            GraphApplier::new().folds.compact_threshold,
            DEFAULT_COMPACT_THRESHOLD
        );
        #[cfg(feature = "params")]
        assert_eq!(
            PreparedGraphApplier::new().folds.compact_threshold,
            DEFAULT_COMPACT_THRESHOLD
        );
    }

    /// The terms that a graph of four rows holds after each of 40 commits. Each gives `changed`
    /// rows a new value.
    fn terms_over_time<A>(
        mut applier: A,
        update: impl Fn(&str) -> A::Update,
        changed: usize,
    ) -> Vec<usize>
    where
        A: ApplyUpdates<Snapshot = Graph, Working = Graph>,
    {
        let row = |row: usize, value: usize| {
            format!("<http://ex/s{row}> <http://ex/p> \"{row}-{value}\"")
        };
        let mut rows = [0; 4]
            .into_iter()
            .enumerate()
            .map(|(i, value)| row(i, value))
            .collect::<Vec<_>>();
        let mut graph = Graph::load_str(&(rows.join(" .\n") + " ."), "turtle").expect("load");
        (1..=40)
            .map(|commit| {
                let mut working = applier.fork(&graph).expect("fork");
                for i in (0..changed).map(|i| (commit + i) % 4) {
                    let new = row(i, commit);
                    let text = format!("DELETE DATA {{ {} }}; INSERT DATA {{ {new} }}", rows[i]);
                    applier.apply(&mut working, &update(&text)).expect("apply");
                    rows[i] = new;
                }
                graph = applier.seal(working).expect("seal");
                let mut held: Vec<_> = graph
                    .iter_ids()
                    .map(|ids| ids.map(|id| graph.dict().term(id).to_string()).join(" "))
                    .collect();
                held.sort();
                assert_eq!(held, rows, "commit {commit}");
                graph.stored_terms()
            })
            .collect()
    }

    #[test]
    fn unused_terms_go_when_they_are_most_of_twice_as_many() {
        // Four subjects, the predicate and four values.
        let growing = |by: usize| (1..=40).map(move |commit| 9 + by * commit);
        // The first count is due at twice the terms after the first commit, 26 or 20, and the
        // next one at twice the nine terms that are left. For four new values at a time that is
        // at 21, of which twelve are unused. For one it is at 18, of which nine are unused: too
        // few, so the count after that is at 36.
        let all: Vec<_> = [13, 17, 21, 25]
            .into_iter()
            .chain([9, 13, 17].into_iter().cycle())
            .take(40)
            .collect();
        let one: Vec<_> = (10..20).chain((9..36).cycle()).take(40).collect();
        let parse = |text: &str| text.to_owned();
        for (changed, dropping) in [(4, &all), (1, &one)] {
            let keeping = GraphApplier::with_compact_threshold(1);
            assert!(terms_over_time(keeping, parse, changed)
                .into_iter()
                .eq(growing(changed)));
            let applier = GraphApplier::with_compact_threshold(1).dropping_unused_terms();
            assert_eq!(terms_over_time(applier, parse, changed), *dropping);
            #[cfg(feature = "params")]
            {
                let parse = |text: &str| sparq_engine::PreparedUpdate::parse(text).expect("parse");
                let applier =
                    PreparedGraphApplier::with_compact_threshold(1).dropping_unused_terms();
                assert_eq!(terms_over_time(applier, parse, changed), *dropping);
            }
        }
    }

    /// Without its text, a prepared update may only stand alone in a group.
    #[cfg(feature = "params")]
    #[test]
    fn a_prepared_update_commutes_with_nothing() {
        let update = sparq_engine::PreparedUpdate::parse("INSERT DATA { <a:a> <a:b> <a:c> }").expect("parse");
        assert!(PreparedGraphApplier::new().footprint(&update).is_barrier());
    }
}
