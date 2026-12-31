//! Which graphs of the store a query reads (opt-in `read-trace` feature).

use crate::algebra_walk::{all_pattern, Visitor};
use crate::exec::view;
use oxrdf::Term;
use rustc_hash::FxHashSet;
use spargebra::algebra::GraphPattern;
use spargebra::Query;
use std::sync::{Arc, Mutex, MutexGuard};

/// Collects the graphs that queries read inside [`with_read_trace`].
#[derive(Debug)]
pub struct ReadTrace {
    max_named: usize,
    seen: Mutex<Seen>,
}

#[derive(Debug, Default)]
struct Seen {
    default_graph: bool,
    named: FxHashSet<Term>,
    truncated: bool,
}

/// What a [`ReadTrace`] collected.
///
/// Unless the list is truncated, a graph that is missing from it did not influence the answer. A
/// listed one was read, which does not mean that it contributed a solution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct GraphReads {
    /// The store's own default graph. A query with a dataset clause does not read it.
    pub default_graph: bool,
    /// The named graphs, sorted by name.
    pub named: Vec<Term>,
    /// More named graphs were read than the trace keeps.
    pub truncated: bool,
}

impl ReadTrace {
    /// A trace that keeps at most `max_named` graph names.
    pub fn new(max_named: usize) -> Arc<Self> {
        Arc::new(Self {
            max_named,
            seen: Mutex::default(),
        })
    }

    /// The graphs read so far.
    pub fn reads(&self) -> GraphReads {
        let seen = self.seen();
        let mut named: Vec<Term> = seen.named.iter().cloned().collect();
        named.sort_by_cached_key(Term::to_string);
        GraphReads {
            default_graph: seen.default_graph,
            named,
            truncated: seen.truncated,
        }
    }

    pub(crate) fn named(&self, name: &Term) {
        let mut seen = self.seen();
        if seen.named.contains(name) {
            return;
        }
        if seen.named.len() < self.max_named {
            seen.named.insert(name.clone());
        } else {
            seen.truncated = true;
        }
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Runs `f` and records in `trace` which graphs its queries read.
///
/// ```
/// use sparq_engine::{query, with_read_trace, ReadTrace};
/// let data = "<urn:a> <urn:p> <urn:b> <urn:g> .\n<urn:c> <urn:p> <urn:d> <urn:h> .";
/// let graph = sparq_core::Graph::load_dataset(data, "nquads").unwrap();
/// let trace = ReadTrace::new(100);
/// with_read_trace(&trace, || query(&graph, "SELECT * { GRAPH <urn:g> { ?s ?p ?o } }")).unwrap();
/// let reads = trace.reads();
/// assert!(!reads.default_graph);
/// assert_eq!(reads.named, [oxrdf::NamedNode::new("urn:g").unwrap().into()]);
/// ```
///
/// A named graph counts as read when a `GRAPH` pattern is evaluated in it, or when a dataset clause
/// lists it. `GRAPH ?g` reads every graph it tries. The default graph counts as read when the query
/// has a triple pattern or a path outside `GRAPH`, or is a `DESCRIBE`, even if evaluation ended
/// before it got there. A graph that a [`DatasetView`](crate::DatasetView) hides is never read.
///
/// Not recorded: what an update or a `SERVICE` reads, and the labels that `BNODE` avoids. An answer
/// that comes from a result cache reads no graph. The trace follows the query to its worker
/// threads. As with [`with_view`](crate::with_view), call it from threads of your own and not from
/// tasks on Rayon's global pool.
pub fn with_read_trace<T>(trace: &Arc<ReadTrace>, f: impl FnOnce() -> T) -> T {
    let _guard = view::install_trace(trace);
    f()
}

/// Every query entry point calls this once.
pub(crate) fn query(q: &Query) {
    let Some(trace) = view::trace() else { return };
    if q.dataset().is_none() && !view::default_is_empty() && names_default_graph(q) {
        trace.seen().default_graph = true;
    }
}

fn names_default_graph(q: &Query) -> bool {
    struct OnlyNamed;
    impl Visitor for OnlyNamed {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            match p {
                GraphPattern::Bgp { patterns } => patterns.is_empty(),
                GraphPattern::Path { .. } => false,
                _ => true,
            }
        }
        fn descend(&mut self, p: &GraphPattern) -> bool {
            match p {
                #[cfg(feature = "window-functions")]
                GraphPattern::Service { name, .. } if crate::window_syntax::is_window(name) => true,
                GraphPattern::Graph { .. } | GraphPattern::Service { .. } => false,
                _ => true,
            }
        }
    }
    match q {
        Query::Describe { .. } => true,
        Query::Select { pattern, .. }
        | Query::Construct { pattern, .. }
        | Query::Ask { pattern, .. } => !all_pattern(pattern, &mut OnlyNamed),
    }
}
