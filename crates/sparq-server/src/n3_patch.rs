//! OPT-IN Solid **N3 Patch** (`text/n3`) for the Graph Store Protocol `PATCH` method: how a patch
//! reads and writes the store. What a patch document means is [`sparq_n3_patch`]'s, which the LWS
//! server shares (<https://solidproject.org/TR/protocol#n3-patch>).
//!
//! The patch is ONE writer submission: the sequenced writer solves `solid:where`, checks the
//! deletes and applies the changes on the same working copy, so no other write comes between.
//!
//! Compiled only behind the default-OFF `n3-patch` feature; served only with `--n3-patch`.

use std::borrow::Cow;
use std::cell::Cell;

use axum::http::StatusCode;
use axum::response::Response;
use oxrdf::{NamedNode, Term, Triple};
use sparq_core::dict::Id;
use sparq_core::Graph;
use sparq_engine::{QueryBudget, UpdateEffect};
use sparq_n3_patch::{GraphView, Limits, N3Patch, PatchError, ResolveError};

use crate::http::{content_error, json_error};

/// A valid patch and the graph it is for.
pub(crate) struct GraphPatch {
    patch: N3Patch,
    /// `None` is the default graph.
    target: Option<NamedNode>,
    /// The document, for the running-query list and the slow-query log.
    pub(crate) text: String,
}

/// What a patch may take, whatever the size of the store. The update budget holds too.
const LIMITS: Limits = Limits {
    steps: 4_000_000,
    copied_text: 16 << 20,
};

/// Marks a writer error as [`rejection`]'s, with the status it answers. Never leaves the process.
const CONFLICT_PREFIX: &str = "\u{1}n3-patch-conflict\u{1}";
const INVALID_PREFIX: &str = "\u{1}n3-patch-invalid\u{1}";

const TOO_MUCH_COPYING: &str =
    "the solid:where clause takes too much work to match against the target graph";

impl GraphPatch {
    /// Parses a request body, or says what the client gets: `422` for a document that is not one
    /// valid patch. The answer never quotes the document; the log has the detail.
    pub(crate) fn parse(
        body: &[u8],
        target: Option<NamedNode>,
        redact: bool,
    ) -> Result<Self, Response> {
        let patch =
            sparq_n3_patch::parse(body, target.as_ref().map(NamedNode::as_str)).map_err(|e| {
                let safe = match &e {
                    PatchError::Invalid(rule) => rule,
                    PatchError::UnboundVariable(_) => {
                        "an N3 patch may only insert or delete variables that solid:where has"
                    }
                    PatchError::Syntax(_) | PatchError::BaseIri(_) => "malformed N3 patch body",
                };
                content_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "n3-patch-parse",
                    safe,
                    &e.to_string(),
                    redact,
                )
            })?;
        Ok(GraphPatch {
            patch,
            target,
            text: String::from_utf8_lossy(body).into_owned(),
        })
    }

    pub(crate) fn target(&self) -> Option<&NamedNode> {
        self.target.as_ref()
    }

    /// What the patch does to `dataset` as it is now. Changes nothing.
    pub(crate) fn effects(
        &self,
        dataset: &Graph,
        budget: &QueryBudget,
    ) -> Result<Vec<UpdateEffect>, String> {
        self.effects_within(dataset, budget, LIMITS)
    }

    fn effects_within(
        &self,
        dataset: &Graph,
        budget: &QueryBudget,
        limits: Limits,
    ) -> Result<Vec<UpdateEffect>, String> {
        let slot = self.target.clone().map(Term::from);
        let store = Store {
            graph: match &slot {
                Some(name) => dataset.named_graph(name),
                None => Some(dataset),
            },
            budget,
            reads: Cell::new(0),
            may_copy: Cell::new(limits.steps),
            held: Cell::new(0),
        };
        let changes = self.patch.resolve(&store, limits).map_err(|e| match e {
            ResolveError::Conflict(conflict) => format!("{CONFLICT_PREFIX}{conflict}"),
            ResolveError::Invalid(why) | ResolveError::Limit(why) => {
                format!("{INVALID_PREFIX}{why}")
            }
            ResolveError::Graph(budget) => budget,
        })?;
        let terms = |triples: Vec<Triple>| {
            triples
                .into_iter()
                .map(|t| [t.subject.into(), t.predicate.into(), t.object])
                .collect()
        };
        Ok(vec![UpdateEffect::Delta {
            slot,
            inserts: terms(changes.inserts),
            deletes: terms(changes.deletes),
        }])
    }
}

/// The response for a writer error that [`GraphPatch::effects`] made; `None` for any other. The
/// text is one of `sparq_n3_patch`'s fixed ones.
pub(crate) fn rejection(error: &str) -> Option<Response> {
    if let Some(conflict) = error.strip_prefix(CONFLICT_PREFIX) {
        return Some(json_error(StatusCode::CONFLICT, conflict));
    }
    let rule = error.strip_prefix(INVALID_PREFIX)?;
    Some(json_error(StatusCode::UNPROCESSABLE_ENTITY, rule))
}

/// One graph of the store, read within an update's budget.
struct Store<'a> {
    /// `None`: a named graph that does not exist, which is an empty one.
    graph: Option<&'a Graph>,
    budget: &'a QueryBudget,
    reads: Cell<u32>,
    /// The rows that scans may still copy. Copying one is work like looking at one, so a patch may
    /// copy as many as [`Limits::steps`].
    may_copy: Cell<usize>,
    /// The copied rows in memory now, of all open scans.
    held: Cell<usize>,
}

/// The rows of one copied scan, counted in [`Store::held`] until the scan ends.
struct Held<'a> {
    total: &'a Cell<usize>,
    rows: usize,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.total.set(self.total.get() - self.rows);
    }
}

impl Store<'_> {
    /// Counts one read, and checks the time now and then.
    fn check(&self) -> Result<(), String> {
        let reads = self.reads.get();
        self.reads.set(reads.wrapping_add(1));
        if reads.is_multiple_of(64) {
            self.check_time()?;
        }
        Ok(())
    }

    /// Counts a scan that copied `rows` rows: a working set, unlike a borrowed range.
    fn hold(&self, rows: usize) -> Result<Held<'_>, String> {
        let left = self.may_copy.get().checked_sub(rows);
        self.may_copy
            .set(left.ok_or_else(|| format!("{INVALID_PREFIX}{TOO_MUCH_COPYING}"))?);
        self.held.set(self.held.get() + rows);
        let held = Held {
            total: &self.held,
            rows,
        };
        let now = self.held.get();
        if self.budget.max_rows.is_some_and(|max| now > max) {
            return Err("query budget exceeded (max-rows)".into());
        }
        let bytes = now.saturating_mul(std::mem::size_of::<[Id; 3]>());
        if self.budget.max_bytes.is_some_and(|max| bytes > max) {
            return Err("query budget exceeded (max-bytes)".into());
        }
        self.check_time()?;
        Ok(held)
    }

    /// The engine's own budget errors, so they get the engine's responses.
    fn check_time(&self) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        if self
            .budget
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
        {
            return Err("query budget exceeded (cancelled)".into());
        }
        if self
            .budget
            .deadline
            .is_some_and(|end| std::time::Instant::now() >= end)
        {
            return Err("query budget exceeded (timeout)".into());
        }
        Ok(())
    }
}

impl GraphView for Store<'_> {
    type Id = Id;
    type Error = String;

    fn id(&self, term: &Term) -> Option<Id> {
        self.graph?.id_of(term)
    }

    fn term(&self, id: Id) -> Term {
        let graph = self.graph.expect("ids come from a graph");
        graph.dict().term(id)
    }

    fn matches(
        &self,
        pattern: [Option<Id>; 3],
    ) -> impl Iterator<Item = Result<[Id; 3], String>> + '_ {
        let mut over = None;
        let rows = self.graph.and_then(|graph| {
            let scan = graph.store().scan(&pattern);
            let copied = matches!(scan.rows, Cow::Owned(_));
            let held = match self.hold(if copied { scan.rows.len() } else { 0 }) {
                Ok(held) => held,
                Err(e) => {
                    over = Some(Err(e));
                    return None;
                }
            };
            Some((0..scan.rows.len()).map(move |i| {
                let _until_the_end = &held;
                self.check()?;
                Ok(scan.to_spo(&scan.rows[i]))
            }))
        });
        over.into_iter().chain(rows.into_iter().flatten())
    }

    fn estimate(&self, pattern: [Option<Id>; 3]) -> usize {
        self.graph
            .map_or(0, |graph| graph.store().estimate(&pattern))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{atomic::AtomicBool, Arc};

    const ROWS: usize = 100;

    /// A graph whose scans copy, since it has a change that is not in its index yet, and which has
    /// one subject with [`ROWS`] values.
    fn graph() -> Graph {
        let data: String = (1..ROWS)
            .map(|i| format!("<http://ex/s> <http://ex/p> <http://ex/o{i}> .\n"))
            .collect();
        let mut graph = Graph::load_str(&data, "ntriples").unwrap();
        sparq_engine::update_in_place(
            &mut graph,
            "INSERT DATA { <http://ex/s> <http://ex/p> <http://ex/o0> }",
        )
        .unwrap();
        let scan = graph.store().scan(&[None; 3]);
        assert!(matches!(scan.rows, Cow::Owned(_)) && scan.rows.len() == ROWS);
        drop(scan);
        graph
    }

    /// The error of a patch with `conditions` of which each matches every row.
    fn error(conditions: usize, budget: &QueryBudget, steps: usize) -> String {
        let conditions: String = (0..conditions)
            .map(|i| format!("?x <http://ex/p> ?v{i} . "))
            .collect();
        let document = format!(
            "_:p a <http://www.w3.org/ns/solid/terms#InsertDeletePatch>;
             <http://www.w3.org/ns/solid/terms#where> {{ {conditions} }};
             <http://www.w3.org/ns/solid/terms#inserts> {{ ?x <http://ex/q> 1 }}."
        );
        let Ok(patch) = GraphPatch::parse(document.as_bytes(), None, false) else {
            panic!("a valid patch was refused");
        };
        let limits = Limits { steps, ..LIMITS };
        patch
            .effects_within(&graph(), budget, limits)
            .expect_err("every one of these patches is refused")
    }

    #[test]
    fn the_copied_rows_of_all_open_scans_count_together() {
        let several = format!(
            "{CONFLICT_PREFIX}{}",
            sparq_n3_patch::Conflict::MultipleSolutions
        );
        let row = std::mem::size_of::<[Id; 3]>();
        for (held, rows_error, bytes_error) in [
            (5 * ROWS, several.as_str(), several.as_str()),
            (
                5 * ROWS - 1,
                "query budget exceeded (max-rows)",
                "query budget exceeded (max-bytes)",
            ),
        ] {
            let rows = QueryBudget {
                max_rows: Some(held),
                ..QueryBudget::unlimited()
            };
            assert_eq!(error(5, &rows, usize::MAX), rows_error, "{held} rows");
            let bytes = QueryBudget {
                max_bytes: Some(held * row),
                ..QueryBudget::unlimited()
            };
            assert_eq!(error(5, &bytes, usize::MAX), bytes_error, "{held} rows");
        }
    }

    /// With no budget set, copying is still work that the step limit bounds.
    #[test]
    fn copied_rows_count_as_work() {
        let unlimited = QueryBudget::unlimited();
        let refused = error(5, &unlimited, 5 * ROWS - 1);
        assert_eq!(refused, format!("{INVALID_PREFIX}{TOO_MUCH_COPYING}"));
        assert!(rejection(&refused).is_some());
        assert!(error(5, &unlimited, 5 * ROWS).starts_with(CONFLICT_PREFIX));
    }

    fn store<'a>(graph: Option<&'a Graph>, budget: &'a QueryBudget) -> Store<'a> {
        Store {
            graph,
            budget,
            reads: Cell::new(0),
            may_copy: Cell::new(usize::MAX),
            held: Cell::new(0),
        }
    }

    #[test]
    fn a_closed_scan_is_no_longer_held() {
        let graph = graph();
        let budget = QueryBudget {
            max_rows: Some(ROWS),
            ..QueryBudget::unlimited()
        };
        let store = store(Some(&graph), &budget);
        for _ in 0..3 {
            assert!(store.matches([None; 3]).all(|row| row.is_ok()));
        }
        let open = store.matches([None; 3]);
        assert!(store.matches([None; 3]).next().unwrap().is_err());
        drop(open);
        assert_eq!(store.held.get(), 0);
    }

    #[test]
    fn a_cancelled_patch_stops() {
        let cancelled = QueryBudget {
            cancel: Some(Arc::new(AtomicBool::new(true))),
            ..QueryBudget::unlimited()
        };
        assert_eq!(
            error(1, &cancelled, usize::MAX),
            "query budget exceeded (cancelled)"
        );
    }

    #[test]
    fn a_patch_past_its_deadline_stops() {
        let budget = |deadline| QueryBudget {
            deadline: Some(deadline),
            ..QueryBudget::unlimited()
        };
        let now = std::time::Instant::now();
        let late = error(1, &budget(now), usize::MAX);
        assert_eq!(late, "query budget exceeded (timeout)");
        let in_time = budget(now + std::time::Duration::from_secs(3600));
        assert!(error(1, &in_time, usize::MAX).starts_with(CONFLICT_PREFIX));
    }

    /// The time is checked while a scan is read, not only when it starts.
    #[test]
    fn a_scan_stops_when_its_patch_is_cancelled() {
        let cancel = Arc::new(AtomicBool::new(false));
        let budget = QueryBudget {
            cancel: Some(Arc::clone(&cancel)),
            ..QueryBudget::unlimited()
        };
        let graph = graph();
        let store = store(Some(&graph), &budget);
        let mut rows = store.matches([None; 3]);
        assert!(rows.next().unwrap().is_ok());
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let read = rows.take_while(Result::is_ok).count();
        assert!(read < ROWS - 1, "{read} more rows were read");
    }

    #[test]
    fn a_patch_knows_the_graph_it_is_for() {
        let document = "_:p a <http://www.w3.org/ns/solid/terms#InsertDeletePatch>;
            <http://www.w3.org/ns/solid/terms#inserts> { <http://ex/a> <http://ex/q> 1 }.";
        let graph = NamedNode::new_unchecked("http://ex/graph");
        for target in [None, Some(graph)] {
            let patch = GraphPatch::parse(document.as_bytes(), target.clone(), false);
            assert_eq!(patch.expect("a valid patch").target(), target.as_ref());
        }
    }

    #[test]
    fn estimates_follow_the_graph() {
        let graph = graph();
        let budget = QueryBudget::unlimited();
        let some = store(Some(&graph), &budget);
        assert_eq!(some.estimate([None; 3]), ROWS);
        let first = NamedNode::new_unchecked("http://ex/o0").into();
        assert_eq!(some.estimate([None, None, some.id(&first)]), 1);
        // A named graph that does not exist is an empty one.
        let none = store(None, &budget);
        assert_eq!(none.estimate([None; 3]), 0);
        assert!(none.id(&first).is_none() && none.matches([None; 3]).next().is_none());
    }
}
