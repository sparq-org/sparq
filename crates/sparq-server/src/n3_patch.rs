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
use oxrdf::{NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_core::Graph;
use sparq_engine::{QueryBudget, UpdateEffect};
use sparq_n3_patch::{GraphView, N3Patch, PatchError, ResolveError, TriplePattern};

use crate::http::{content_error, json_error};

/// A valid patch and the graph it is for.
pub(crate) struct GraphPatch {
    patch: N3Patch,
    /// `None` is the default graph.
    target: Option<NamedNode>,
    /// The document, for the running-query list.
    #[cfg(feature = "query-registry")]
    pub(crate) text: String,
}

/// The most work a `solid:where` may be, in the steps of [`N3Patch::resolve`]. The update budget
/// holds too.
const MAX_STEPS: usize = 2_000_000;

/// Marks a writer error as [`rejection`]'s, with the status it answers. Never leaves the process.
const CONFLICT_PREFIX: &str = "\u{1}n3-patch-conflict\u{1}";
const INVALID_PREFIX: &str = "\u{1}n3-patch-invalid\u{1}";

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
            #[cfg(feature = "query-registry")]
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
        let slot = self.target.clone().map(Term::from);
        let store = Store {
            graph: match &slot {
                Some(name) => dataset.named_graph(name),
                None => Some(dataset),
            },
            budget,
            reads: Cell::new(0),
        };
        let changes = self.patch.resolve(&store, MAX_STEPS).map_err(|e| match e {
            ResolveError::Conflict(conflict) => format!("{CONFLICT_PREFIX}{conflict}"),
            ResolveError::Invalid(rule) => format!("{INVALID_PREFIX}{rule}"),
            ResolveError::TooMuchWork => {
                format!("{INVALID_PREFIX}the solid:where clause takes too much work to solve")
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
}

impl Store<'_> {
    /// The ids of `pattern`, unless the graph does not have one of its terms.
    fn ids(&self, pattern: &TriplePattern) -> Option<(&Graph, sparq_core::store::Pattern)> {
        let graph = self.graph?;
        let id = |term: &Option<Term>| match term {
            Some(term) => graph.id_of(term).map(Some),
            None => Some(None),
        };
        let ids = [
            id(&pattern.subject)?,
            id(&pattern.predicate)?,
            id(&pattern.object)?,
        ];
        Some((graph, ids))
    }

    /// The engine's own budget errors, so they get the engine's responses.
    fn check(&self) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        let reads = self.reads.get();
        self.reads.set(reads.wrapping_add(1));
        if !reads.is_multiple_of(64) {
            return Ok(());
        }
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
    type Error = String;

    fn matches(
        &self,
        pattern: TriplePattern,
    ) -> impl Iterator<Item = Result<Option<Triple>, String>> + '_ {
        let mut over = None;
        let rows = self.ids(&pattern).and_then(|(graph, ids)| {
            let scan = graph.store().scan(&ids);
            // A borrowed range costs nothing to hold. A copied one is a working set.
            let held = matches!(scan.rows, Cow::Owned(_)).then_some(scan.rows.len());
            if self
                .budget
                .max_rows
                .zip(held)
                .is_some_and(|(max, held)| held > max)
            {
                over = Some(Err("query budget exceeded (max-rows)".into()));
                return None;
            }
            Some((0..scan.rows.len()).map(move |i| {
                self.check()?;
                let [s, p, o] = scan.to_spo(&scan.rows[i]).map(|id| graph.dict().term(id));
                let subject: NamedOrBlankNode = match s {
                    Term::NamedNode(s) => s.into(),
                    Term::BlankNode(s) => s.into(),
                    _ => return Err("stored subject is not a node".into()),
                };
                let Term::NamedNode(predicate) = p else {
                    return Err("stored predicate is not an IRI".into());
                };
                Ok(Some(Triple::new(subject, predicate, o)))
            }))
        });
        over.into_iter().chain(rows.into_iter().flatten())
    }

    fn estimate(&self, pattern: &TriplePattern) -> usize {
        self.ids(pattern)
            .map_or(0, |(graph, ids)| graph.store().estimate(&ids))
    }
}
