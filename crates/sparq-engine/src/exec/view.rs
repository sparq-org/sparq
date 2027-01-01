use crate::{DatasetView, DefaultGraphMode};
use oxrdf::Term;
use rustc_hash::FxHashSet;
use sparq_core::{Graph, NamedGraph};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// The installed view, plus the "inside GRAPH" suspend flag:
/// `eval_graph_named` swaps evaluation to the named sub-`Graph`, whose inner
/// patterns must NOT be empty-defaulted (only the TOP-LEVEL graph scope is).
#[derive(Clone, Default)]
pub(crate) struct State {
    named: Option<Arc<FxHashSet<Term>>>,
    default_empty: bool,
    suspended: bool,
    #[cfg(feature = "read-trace")]
    trace: Option<Arc<crate::ReadTrace>>,
}

thread_local! {
    static ACTIVE: RefCell<State> = RefCell::new(State::default());
}

/// Restores the pre-install state when the installing entry point returns
/// (also on error/unwind, so a poisoned thread never leaks a stale view).
pub(crate) struct Guard(State);
impl Drop for Guard {
    fn drop(&mut self) {
        ACTIVE.with(|a| *a.borrow_mut() = std::mem::take(&mut self.0));
    }
}

pub(crate) fn install(v: &DatasetView) -> Guard {
    let new = State {
        named: Some(Arc::clone(&v.named)),
        default_empty: matches!(v.default, DefaultGraphMode::Empty),
        #[cfg(feature = "read-trace")]
        trace: trace(),
        ..State::default()
    };
    Guard(ACTIVE.with(|a| std::mem::replace(&mut *a.borrow_mut(), new)))
}

/// Records what the query reads in `trace`, under the view that is already installed.
#[cfg(feature = "read-trace")]
pub(crate) fn install_trace(trace: &Arc<crate::ReadTrace>) -> Guard {
    let new = State { trace: Some(Arc::clone(trace)), ..snapshot() };
    Guard(ACTIVE.with(|a| std::mem::replace(&mut *a.borrow_mut(), new)))
}

#[cfg(feature = "read-trace")]
pub(crate) fn trace() -> Option<Arc<crate::ReadTrace>> {
    ACTIVE.with(|a| a.borrow().trace.clone())
}

/// Installs a read view of exactly `named` with an empty default graph, without
/// borrowing the store (the update path mutates it while the view is installed).
pub(crate) fn install_reads(named: &Arc<FxHashSet<Term>>) -> Guard {
    let new = State { named: Some(Arc::clone(named)), default_empty: true, ..State::default() };
    Guard(ACTIVE.with(|a| std::mem::replace(&mut *a.borrow_mut(), new)))
}

/// Fully suspends the view (named filter AND empty default) for a scope —
/// used by the entry points once `dataset::build_active` has folded the view
/// into a dataset-clause ACTIVE graph: the restriction is already applied,
/// and re-filtering would make a non-visible FROM NAMED graph behave
/// differently from an absent one (both must be the EMPTY active graph).
pub(crate) fn suspend_all() -> Guard {
    Guard(ACTIVE.with(|a| std::mem::take(&mut *a.borrow_mut())))
}

/// RAII suspension of the empty-default short-circuit only, for GRAPH scope
/// (the named-graph visibility filter stays active). Restores the previous
/// flag on drop, so nested scopes compose.
pub(crate) struct GraphScope(bool);
impl Drop for GraphScope {
    fn drop(&mut self) {
        ACTIVE.with(|a| a.borrow_mut().suspended = self.0);
    }
}

pub(crate) fn enter_graph() -> GraphScope {
    GraphScope(ACTIVE.with(|a| std::mem::replace(&mut a.borrow_mut().suspended, true)))
}

/// `true` when `name` is a visible named graph under the installed view
/// (always true with no view installed).
#[inline]
pub(crate) fn allows(name: &Term) -> bool {
    ACTIVE.with(|a| a.borrow().allows(name))
}

#[cfg(feature = "stream-joins")]
pub(super) fn active() -> bool {
    ACTIVE.with(|a| a.borrow().named.is_some())
}

impl State {
    fn allows(&self, name: &Term) -> bool {
        self.named.as_ref().is_none_or(|s| s.contains(name))
    }

    /// Neither a view nor a read trace is installed.
    #[cfg_attr(not(feature = "parallel"), allow(dead_code))]
    fn is_plain(&self) -> bool {
        #[cfg(feature = "read-trace")]
        if self.trace.is_some() {
            return false;
        }
        self.named.is_none()
    }
}

#[cfg(test)]
thread_local! {
    static NAMED_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DICT_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) const BNODE_PREFIX: &str = "fnb";

#[derive(Default)]
struct NamedIndex {
    scan_cost: OnceLock<usize>,
    probes: AtomicUsize,
    labels: OnceLock<FxHashSet<Box<str>>>,
}

/// BNODE checks the query's dataset even inside GRAPH, where the default
/// scan rule is suspended. Updates reserve the entire destination instead.
/// The default dictionary always needs just one probe. For larger catalogs
/// share a lazy index of candidate labels across GRAPH, EXISTS and workers.
#[derive(Clone)]
pub(super) struct BlankNodes<'a> {
    dataset: &'a Graph,
    view: State,
    index: Option<Arc<NamedIndex>>,
}

impl<'a> BlankNodes<'a> {
    pub(super) fn new(dataset: &'a Graph, view: State) -> Self {
        Self {
            dataset,
            view,
            index: (dataset.named().len() > 8).then(Arc::default),
        }
    }

    fn named(&self) -> impl Iterator<Item = &'a (Term, NamedGraph)> + '_ {
        self.dataset.named().iter().filter(|(name, _)| {
            #[cfg(test)]
            NAMED_VISITS.set(NAMED_VISITS.get() + 1);
            self.view.allows(name)
        })
    }

    pub(super) fn contains(&self, node: &Term) -> Result<bool, String> {
        if !self.view.default_empty && self.dataset.id_of(node).is_some() {
            return Ok(true);
        }
        let matches = |(name, g): &(Term, NamedGraph)| -> Result<bool, String> {
            Ok(name == node || open(g)?.id_of(node).is_some())
        };
        let Some(index) = &self.index else {
            for pair in self.named() {
                if matches(pair)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        };
        // A free candidate visits the entire catalog. Use the first such
        // pass to estimate the cost of indexing the visible dictionaries.
        // Races affect only the estimate. OnceLock publishes the index once.
        let cost = index.scan_cost.get();
        if index.labels.get().is_none()
            && cost.is_none_or(|&entries| index.probes.load(Ordering::Relaxed) < entries)
        {
            let mut entries = 0usize;
            let mut probes = 0;
            let mut found = false;
            for pair in self.named() {
                probes += 1;
                if cost.is_none() {
                    entries = entries.saturating_add(open(&pair.1)?.dict().len());
                }
                if matches(pair)? {
                    found = true;
                    break;
                }
            }
            if !found {
                // A complete pass also checks visibility for omitted graphs.
                probes = self.dataset.named().len();
                if cost.is_none() {
                    let _ = index.scan_cost.set(entries);
                }
            }
            index.probes.fetch_add(probes, Ordering::Relaxed);
            return Ok(found);
        }
        if index.labels.get().is_none() {
            // The index reads every graph: one that cannot open fails here, as an error.
            for (_, graph) in self
                .dataset
                .named()
                .iter()
                .filter(|(name, _)| self.view.allows(name))
            {
                open(graph)?;
            }
        }
        let labels = index.labels.get_or_init(|| {
            let mut labels = FxHashSet::default();
            let mut reserve = |label: &str| {
                if label.starts_with(BNODE_PREFIX) {
                    labels.insert(Box::<str>::from(label));
                }
            };
            for (name, graph) in self.named() {
                // Graph names need not occur in any dictionary. Triple term
                // components, on the other hand, are interned individually.
                if let Term::BlankNode(b) = name {
                    reserve(b.as_str());
                }
                for (_, part) in graph.dict().iter() {
                    #[cfg(test)]
                    DICT_VISITS.set(DICT_VISITS.get() + 1);
                    if let sparq_core::dict::TermParts::Blank(label) = part {
                        reserve(label);
                    }
                }
            }
            labels
        });
        Ok(matches!(node, Term::BlankNode(b) if labels.contains(b.as_str())))
    }
}

/// A named graph, open. One whose store has not opened it yet is opened first, once the query's
/// budget allows; a slot that cannot be opened fails the query instead of panicking.
#[inline]
pub(crate) fn open(graph: &NamedGraph) -> Result<&Graph, String> {
    if !graph.is_open() {
        super::budget::check(0)?;
    }
    graph.try_graph().map_err(|e| e.to_string())
}

/// [`open`] for a graph that the query evaluates a pattern in, or merges into its dataset.
#[inline]
pub(crate) fn read<'a>(
    #[cfg_attr(not(feature = "read-trace"), allow(unused_variables))] name: &Term,
    graph: &'a NamedGraph,
) -> Result<&'a Graph, String> {
    let graph = open(graph)?;
    #[cfg(feature = "read-trace")]
    ACTIVE.with(|a| {
        if let Some(trace) = &a.borrow().trace {
            trace.named(name);
        }
    });
    Ok(graph)
}

/// Resolve a fixed GRAPH target against the query's catalog in both
/// execution and EXPLAIN. A graph outside the view behaves as absent.
pub(crate) fn named_graph<'a>(
    dataset: &'a Graph,
    name: &Term,
) -> Result<Option<&'a Graph>, String> {
    if !allows(name) {
        return Ok(None);
    }
    dataset
        .named_graph_index(name)
        .map(|i| read(name, &dataset.named()[i].1))
        .transpose()
}

/// `true` when the view's default graph is EMPTY at the current scope —
/// false with no view, under `StoreDefault`, or inside a GRAPH pattern.
#[inline]
pub(crate) fn default_is_empty() -> bool {
    ACTIVE.with(|a| {
        let s = a.borrow();
        s.default_empty && !s.suspended
    })
}

/// Snapshot the initiating query's view, including an unrestricted view.
pub(crate) fn snapshot() -> State {
    ACTIVE.with(|a| a.borrow().clone())
}

/// A worker can steal work while running a different query. Replace its
/// state even for unrestricted work and restore it on return or unwind.
#[cfg_attr(not(feature = "parallel"), allow(dead_code))]
pub(crate) fn worker_install(snap: &State) -> Option<Guard> {
    ACTIVE.with(|a| {
        // Skip the swap only when neither thread has a view or a trace installed.
        if snap.is_plain() && a.borrow().is_plain() {
            None
        } else {
            Some(Guard(a.replace(snap.clone())))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bnode_worker_installs_unrestricted_snapshot_and_restores_view() {
        let dataset = Graph::load_str("_:fnb0 <urn:p> <urn:v> .", "ntriples").unwrap();
        let node = Term::BlankNode(oxrdf::BlankNode::new("fnb0").unwrap());
        let unrestricted = snapshot();
        let other = Graph::new();
        let view = DatasetView {
            base: &other,
            named: Arc::default(),
            default: DefaultGraphMode::Empty,
        };
        crate::with_view(&view, || {
            assert!(!BlankNodes::new(&dataset, snapshot())
                .contains(&node)
                .unwrap());
            {
                let _worker = worker_install(&unrestricted);
                assert!(BlankNodes::new(&dataset, snapshot())
                    .contains(&node)
                    .unwrap());
                assert!(!default_is_empty());
                assert!(allows(&node));
            }
            assert!(!BlankNodes::new(&dataset, snapshot())
                .contains(&node)
                .unwrap());
            assert!(default_is_empty());
            assert!(!allows(&node));
        });
    }

    #[test]
    fn bnode_pair_avoids_scanning_large_named_dictionaries() {
        let mut data = String::new();
        for g in 0..9 {
            for i in 0..1024 {
                data.push_str(&format!("<urn:s{i}> <urn:p> <urn:t> <urn:g{g}> .\n"));
            }
        }
        let dataset = Graph::load_dataset(&data, "nquads").unwrap();
        DICT_VISITS.set(0);
        let result = crate::query(&dataset, "SELECT (BNODE() AS ?a) (BNODE() AS ?b) WHERE {}").unwrap();
        assert_eq!(result.len(), 1);
        let row = &result.rows[0];
        assert!(row.iter().all(|t| t.as_ref().unwrap().is_blank_node()));
        assert_ne!(row[0], row[1]);
        assert_eq!(DICT_VISITS.get(), 0);
    }

    #[test]
    fn bnode_catalog_visits_are_shared_across_graph_scopes() {
        let data: String = (0..64)
            .map(|i| format!("<urn:s> <urn:p> <urn:v> <urn:g{i}> .\n"))
            .collect();
        let dataset = Graph::load_dataset(&data, "nquads").unwrap();
        for text in [
            "SELECT ?g ?k WHERE { GRAPH ?g { ?s <urn:p> ?o BIND(BNODE() AS ?k) } }",
            "SELECT ?g ?k WHERE { GRAPH ?g { ?s <urn:p> ?o } BIND(BNODE() AS ?k) }",
            "SELECT ?g ?k WHERE {
                GRAPH ?g { ?s <urn:p> ?o BIND(BNODE() AS ?a) }
                BIND(BNODE('x') AS ?k)
             }",
        ] {
            NAMED_VISITS.set(0);
            DICT_VISITS.set(0);
            let result = crate::query(&dataset, text).unwrap();
            assert_eq!(result.len(), 64);
            for row in result.rows {
                assert!(row[1].as_ref().unwrap().is_blank_node());
            }
            // Equal-sized graphs with no collisions. Direct probes cover
            // the entry count, then one index build serves the whole query.
            let entries: usize = dataset.named().iter().map(|(_, g)| g.dict().len()).sum();
            assert_eq!(NAMED_VISITS.get(), entries + dataset.named().len(), "{text}");
            assert_eq!(DICT_VISITS.get(), entries, "{text}");
        }
    }
}
