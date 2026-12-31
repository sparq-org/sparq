//! (sq-lsp7k.2.3) The query budget a validation runs under. Validation checks it
//! for each focus node, shape and constraint, and passes it to every SPARQL query
//! it starts. The row cap also counts the results of nested checks, such as those
//! under `sh:not`, which no report shows.
//! Without `query-budget` the handle is empty and each check compiles away.

use crate::report::ValidationResult;
use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::{PreparedQuery, QueryResult};

#[cfg(feature = "query-budget")]
use {
    crate::path::Path,
    sparq_engine::QueryBudget,
    std::cell::RefCell,
    std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, OnceLock,
    },
};

#[cfg(feature = "query-budget")]
struct Active {
    budget: QueryBudget,
    /// Why validation stopped. Once set, its results are incomplete.
    stopped: OnceLock<&'static str>,
    /// The bytes of long texts in results so far.
    texts: AtomicUsize,
}

#[cfg(feature = "query-budget")]
thread_local! {
    static CURRENT: RefCell<Limits> = const { RefCell::new(Limits { active: None }) };
}

#[derive(Clone, Default)]
pub(crate) struct Limits {
    #[cfg(feature = "query-budget")]
    active: Option<Arc<Active>>,
}

/// Bounds validation and nested SPARQL queries. The closure receives the
/// effective budget for previews. Inner scopes inherit cancellation and can
/// tighten the row and byte caps and native deadline. Rows include validation
/// results, even those of nested checks.
///
/// # Errors
/// A limit hit fails scopes that share that limit, even if validation skips the query.
#[cfg(feature = "query-budget")]
pub fn with_query_budget<T>(
    budget: QueryBudget,
    run: impl FnOnce(&QueryBudget) -> T,
) -> Result<T, String> {
    with_budget(budget, |effective| Ok(run(effective)))
}

#[cfg(feature = "query-budget")]
pub(crate) fn with_budget<T>(
    mut budget: QueryBudget,
    run: impl FnOnce(&QueryBudget) -> Result<T, String>,
) -> Result<T, String> {
    let outer = Limits::current().active;
    if let Some(outer) = &outer {
        if let Some(reason) = outer.stopped.get() {
            return Err((*reason).into());
        }
        let parent = &outer.budget;
        budget.max_rows = budget.max_rows.into_iter().chain(parent.max_rows).min();
        budget.max_bytes = budget.max_bytes.into_iter().chain(parent.max_bytes).min();
        #[cfg(not(target_arch = "wasm32"))]
        {
            budget.deadline = budget.deadline.into_iter().chain(parent.deadline).min();
        }
        if parent.cancel.is_some() {
            budget.cancel.clone_from(&parent.cancel);
        }
    }
    let active = Arc::new(Active {
        budget,
        stopped: OnceLock::new(),
        texts: AtomicUsize::new(0),
    });
    let limits = Limits {
        active: Some(active.clone()),
    };
    let result = limits.scope(|| active.run(run));
    if let Some(parent) = &outer {
        parent.add_bytes(active.texts.load(Ordering::Relaxed));
    }
    if let (Some(parent), Some(reason)) = (outer, active.stopped.get()) {
        // A tighter local cap can fail a preview without failing validation.
        // Each scope polls its own clock and cancellation flag on return.
        let shared = match *reason {
            Active::ROWS => active.budget.max_rows == parent.budget.max_rows,
            Active::BYTES => active.budget.max_bytes == parent.budget.max_bytes,
            _ => false,
        };
        if shared {
            let _ = parent.stopped.set(reason);
        } else {
            parent.poll(0);
        }
    }
    result
}

impl Limits {
    /// Install the captured limits for a validation or a function on a worker.
    pub(crate) fn scope<T>(&self, f: impl FnOnce() -> T) -> T {
        #[cfg(feature = "query-budget")]
        let _restore = {
            struct Restore(Limits);
            impl Drop for Restore {
                fn drop(&mut self) {
                    CURRENT.with(|c| c.replace(std::mem::take(&mut self.0)));
                }
            }
            Restore(CURRENT.with(|c| c.replace(self.clone())))
        };
        f()
    }

    pub(crate) fn current() -> Self {
        #[cfg(feature = "query-budget")]
        return CURRENT.with(|c| c.borrow().clone());
        #[cfg(not(feature = "query-budget"))]
        Limits::default()
    }

    /// How many items a tight loop may process between two checks.
    pub(crate) fn stride(&self, len: usize) -> usize {
        #[cfg(feature = "query-budget")]
        if self.active.is_some() {
            return 1024;
        }
        len.max(1)
    }

    /// `true` once validation must stop, with `results` produced so far.
    #[inline]
    pub(crate) fn stopped(&self, results: usize) -> bool {
        #[cfg(feature = "query-budget")]
        if let Some(active) = &self.active {
            return active.poll(results);
        }
        let _ = results;
        false
    }

    /// Counts the long texts of a new result against the byte cap: each result has a copy of
    /// its messages, path and value.
    pub(crate) fn counted(&self, result: ValidationResult) -> ValidationResult {
        #[cfg(feature = "query-budget")]
        if let Some(active) = &self.active {
            let terms = [&result.focus_node, &result.source_shape].into_iter();
            let terms = terms.chain(&result.value).chain(&result.messages);
            let path = result.path.as_ref().map_or(0, Path::text_len);
            active.add_text(terms, path + result.default_message.len());
        }
        result
    }

    /// Counts the long ones of `terms`, and `other` bytes if they are many, like
    /// [`Self::counted`]. `false` once validation stopped.
    pub(crate) fn count<'t>(&self, terms: impl IntoIterator<Item = &'t Term>, other: usize) -> bool {
        #[cfg(feature = "query-budget")]
        if let Some(active) = &self.active {
            active.add_text(terms, other);
            return active.stopped.get().is_none();
        }
        let _ = (terms, other);
        true
    }

    /// Whether one text of a result may have `bytes`. If not, validation stops.
    pub(crate) fn fits(&self, bytes: usize) -> bool {
        #[cfg(feature = "query-budget")]
        if let Some(active) = &self.active {
            return active.fits(bytes);
        }
        let _ = bytes;
        true
    }

    pub(crate) fn query(&self, data: &Graph, query: &PreparedQuery) -> Result<QueryResult, String> {
        #[cfg(feature = "query-budget")]
        if let Some(active) = &self.active {
            return active.run(|b| sparq_engine::query_prepared_with_budget(data, query, b));
        }
        sparq_engine::query_prepared(data, query)
    }

    pub(crate) fn ask(&self, data: &Graph, query: &PreparedQuery) -> Result<bool, String> {
        #[cfg(feature = "query-budget")]
        if let Some(active) = &self.active {
            return active.run(|b| sparq_engine::ask_prepared_with_budget(data, query, b));
        }
        sparq_engine::ask_prepared(data, query)
    }

    #[cfg(feature = "shacl-af")]
    pub(crate) fn construct(
        &self,
        data: &Graph,
        query: &PreparedQuery,
    ) -> Result<Vec<oxrdf::Triple>, String> {
        #[cfg(feature = "query-budget")]
        if let Some(active) = &self.active {
            return active.run(|b| sparq_engine::construct_prepared_with_budget(data, query, b));
        }
        sparq_engine::construct_prepared(data, query)
    }
}

#[cfg(feature = "query-budget")]
impl Active {
    const ROWS: &'static str = "query budget exceeded (max-rows)";
    const BYTES: &'static str = "query budget exceeded (max-bytes)";
    const TIMEOUT: &'static str = "query budget exceeded (timeout)";
    const CANCELLED: &'static str = "query budget exceeded (cancelled)";

    fn fits(&self, bytes: usize) -> bool {
        let fits = self.budget.max_bytes.is_none_or(|max| bytes <= max);
        if !fits {
            let _ = self.stopped.set(Self::BYTES);
        }
        fits
    }

    fn add_text<'t>(&self, terms: impl IntoIterator<Item = &'t Term>, other: usize) {
        let terms = terms.into_iter().map(crate::expansion::long_text).sum::<usize>();
        self.add_bytes(terms + if other > crate::expansion::LONG_TEXT { other } else { 0 });
    }

    fn add_bytes(&self, bytes: usize) {
        let before = self.texts.fetch_add(bytes, Ordering::Relaxed);
        self.fits(before.saturating_add(bytes));
    }

    fn poll(&self, results: usize) -> bool {
        if self.stopped.get().is_some() {
            return true;
        }
        let budget = &self.budget;
        let cancelled = |c: &Arc<std::sync::atomic::AtomicBool>| c.load(Ordering::Relaxed);
        let why = if budget.cancel.as_ref().is_some_and(cancelled) {
            Self::CANCELLED
        } else if budget.max_rows.is_some_and(|max| results > max) {
            Self::ROWS
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            if budget
                .deadline
                .is_some_and(|d| std::time::Instant::now() >= d)
            {
                let _ = self.stopped.set(Self::TIMEOUT);
                return true;
            }
            return false;
        };
        let _ = self.stopped.set(why);
        true
    }

    /// Validation skips a constraint whose query fails, so record a budget failure.
    fn run<T>(&self, f: impl FnOnce(&QueryBudget) -> Result<T, String>) -> Result<T, String> {
        if self.poll(0) {
            return Err(self.stopped.get().copied().unwrap_or_default().into());
        }
        let result = f(&self.budget).inspect_err(|e| {
            for reason in [Self::ROWS, Self::BYTES, Self::TIMEOUT, Self::CANCELLED] {
                if e == reason {
                    let _ = self.stopped.set(reason);
                    break;
                }
            }
        });
        // A nested query may have failed even when its caller returned success.
        if self.poll(0) {
            return Err(self.stopped.get().copied().unwrap_or_default().into());
        }
        result
    }
}

#[cfg(all(test, feature = "query-budget"))]
mod tests {
    use super::*;
    use crate::model::ShapesModel;

    const TTL: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <http://ex.org/> . ";
    const NODES: usize = 3000;

    #[test]
    fn a_stopped_parent_cannot_run_another_preview() {
        let outer = QueryBudget {
            max_rows: Some(1),
            ..QueryBudget::default()
        };
        let result = with_query_budget(outer, |_| {
            assert!(Limits::current().stopped(2));
            let mut ran = false;
            let nested = with_query_budget(QueryBudget::default(), |_| ran = true);
            assert!(!ran);
            assert!(nested.is_err());
        });
        assert!(result.is_err());
    }

    /// A text may be as long as the cap, and short texts are not counted at all.
    #[test]
    fn texts_are_counted_up_to_the_byte_cap() {
        const SHORT: usize = crate::expansion::LONG_TEXT;
        let long = |n: usize| Term::from(oxrdf::NamedNode::new_unchecked("x".repeat(n)));
        let budget = QueryBudget {
            max_bytes: Some(SHORT + 100),
            ..QueryBudget::default()
        };
        let run = |f: &dyn Fn(&Limits)| {
            with_query_budget(budget.clone(), |_| f(&Limits::current())).is_ok()
        };
        assert!(run(&|limits| {
            assert!(limits.fits(SHORT + 100));
            for _ in 0..10 {
                assert!(limits.count([&long(SHORT)], SHORT));
            }
            assert!(limits.count([&long(SHORT + 100)], 0));
            assert!(limits.count([], SHORT));
        }));
        assert!(!run(&|limits| assert!(!limits.fits(SHORT + 101))));
        assert!(!run(&|limits| assert!(
            !limits.count([&long(SHORT + 101)], 0)
        )));
        assert!(!run(&|limits| {
            assert!(limits.count([], SHORT + 100));
            assert!(!limits.count([], SHORT + 1));
        }));
        // Without a budget there is no cap.
        assert!(Limits::current().fits(usize::MAX));
        assert!(Limits::current().count([&long(SHORT + 101)], usize::MAX));
    }

    #[test]
    fn only_exhausted_scopes_stop() {
        for reason in ["max-rows", "max-bytes"] {
            for cap in [1, 2] {
                let budget = |n| QueryBudget {
                    max_rows: Some(n),
                    max_bytes: Some(n),
                    ..QueryBudget::default()
                };
                let outer = with_query_budget(budget(cap), |_| {
                    let inner = with_budget(budget(1), |_| {
                        Err::<(), _>(format!("query budget exceeded ({reason})"))
                    });
                    assert!(inner.is_err());
                    assert_eq!(Limits::current().stopped(0), cap == 1);
                });
                assert_eq!(outer.is_err(), cap == 1);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        with_query_budget(QueryBudget::default(), |_| {
            let expired = QueryBudget {
                deadline: Some(std::time::Instant::now()),
                ..QueryBudget::default()
            };
            assert!(with_query_budget(expired, |_| ()).is_err());
        })
        .unwrap();
    }

    #[test]
    fn nested_limits_tighten_and_share_cancellation() {
        use std::sync::atomic::AtomicBool;
        let flag = Arc::new(AtomicBool::new(false));
        let outer = QueryBudget {
            max_rows: Some(3),
            max_bytes: Some(4096),
            #[cfg(not(target_arch = "wasm32"))]
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
            ..QueryBudget::cancelled_by(flag.clone())
        };
        let inner = QueryBudget {
            max_rows: Some(5),
            max_bytes: Some(2048),
            ..QueryBudget::default()
        };
        let result = with_query_budget(outer, |parent| {
            let nested = with_query_budget(inner, |effective| {
                assert_eq!(effective.max_rows, Some(3));
                assert_eq!(effective.max_bytes, Some(2048));
                #[cfg(not(target_arch = "wasm32"))]
                assert_eq!(effective.deadline, parent.deadline);
                assert!(Arc::ptr_eq(effective.cancel.as_ref().unwrap(), &flag));
                flag.store(true, Ordering::Relaxed);
            });
            assert_eq!(nested.unwrap_err(), "query budget exceeded (cancelled)");
        });
        assert_eq!(result.unwrap_err(), "query budget exceeded (cancelled)");
    }

    #[test]
    fn last_focus_over_the_inner_cap_stops_the_outer_review() {
        let data = Graph::load_str(" <urn:a> <urn:p> 1, 2 .", "turtle").unwrap();
        let shapes = Graph::load_str(
            &format!("{TTL}<urn:S> sh:targetNode <urn:a> ; sh:path <urn:p> ; sh:class ex:T ."),
            "turtle",
        )
        .unwrap();
        let model = ShapesModel::parse(&shapes);
        let focus = oxrdf::NamedNode::new_unchecked("urn:a").into();
        let inner = QueryBudget {
            max_rows: Some(1),
            ..QueryBudget::default()
        };
        let result = with_query_budget(inner.clone(), |_| {
            let nested = with_query_budget(inner, |_| {
                crate::validate_focus_nodes(&data, &model, &[focus], &[])
            });
            assert_eq!(nested.unwrap_err(), "query budget exceeded (max-rows)");
            assert!(Limits::current().stopped(0));
        });
        assert_eq!(result.unwrap_err(), "query budget exceeded (max-rows)");
    }

    #[test]
    fn long_texts_in_results_count_against_the_byte_cap() {
        let long = "x".repeat(10_000);
        let mut data = String::from("@prefix ex: <http://ex.org/> . ");
        for i in 0..100 {
            data += &format!("ex:n{i} a ex:T ; ex:p ex:v{i} . ");
        }
        let data = Graph::load_str(&data, "turtle").unwrap();
        let select = "sh:select 'SELECT $this ?value WHERE { $this <http://ex.org/p> ?value }'";
        let slots = "{?value}".repeat(1_000);
        for (constraint, bytes) in [
            (format!("sh:class ex:U ; sh:message '{long}'"), 1_000_000),
            (format!("sh:sparql [ sh:message '{long}' ; {select} ]"), 1_000_000),
            (format!("sh:sparql [ {select} ] ; sh:message '{long}'"), 1_000_000),
            (format!("sh:sparql [ sh:message '{slots}' ; {select} ]"), 1_600_000),
            (format!("sh:property [ sh:path ex:{long} ; sh:minCount 1 ]"), 1_000_000),
            (format!("sh:hasValue '{long}'"), 1_000_000),
        ] {
            let shapes = format!("{TTL} ex:S sh:targetClass ex:T ; {constraint} .");
            let shapes = Graph::load_str(&shapes, "turtle").unwrap();
            let run = |max_bytes| {
                let budget = QueryBudget { max_bytes: Some(max_bytes), ..QueryBudget::default() };
                with_query_budget(budget, |_| crate::validate(&data, &shapes).results.len())
            };
            assert_eq!(run(bytes * 5), Ok(100), "{constraint}");
            let stopped = run(bytes / 2);
            assert_eq!(stopped, Err("query budget exceeded (max-bytes)".into()), "{constraint}");
        }
        // One result with a text that the cap doesn't allow.
        let shapes = format!("{TTL} ex:S sh:targetNode ex:n1 ; sh:sparql [ sh:message '{slots}' ; {select} ] .");
        let shapes = Graph::load_str(&shapes, "turtle").unwrap();
        let budget = QueryBudget { max_bytes: Some(9_000), ..QueryBudget::default() };
        assert!(with_query_budget(budget, |_| crate::validate(&data, &shapes)).is_err());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn parsing_shapes_stops_at_the_deadline() {
        let shapes = format!("{TTL} ex:S sh:targetNode ex:n1 ; sh:class ex:U .");
        let shapes = Graph::load_str(&shapes, "turtle").unwrap();
        let budget = QueryBudget {
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_millis(20)),
            ..QueryBudget::default()
        };
        let mut parsed = 1;
        let result = with_query_budget(budget, |_| {
            std::thread::sleep(std::time::Duration::from_millis(30));
            parsed = ShapesModel::parse(&shapes).shapes[0].components.len();
        });
        assert!(result.is_err());
        assert_eq!(parsed, 0);
    }

    /// Runs `f` with a cap of ten results over many focus nodes that each give one.
    /// Returns what the work had produced when it ended.
    fn capped(
        shapes: &str,
        max_rows: usize,
        f: impl FnOnce(&Graph, &Graph, &ShapesModel) -> usize,
    ) -> usize {
        let nodes: String = (0..NODES)
            .map(|i| format!("ex:n{i} a ex:T ; ex:p {i} . "))
            .collect();
        capped_on(&nodes, shapes, max_rows, f)
    }

    /// [`capped`] over the graph `nodes`.
    fn capped_on(
        nodes: &str,
        shapes: &str,
        max_rows: usize,
        f: impl FnOnce(&Graph, &Graph, &ShapesModel) -> usize,
    ) -> usize {
        let load = |body: &str| Graph::load_str(&format!("{TTL}{body}"), "turtle").unwrap();
        let (data, shapes) = (load(nodes), load(shapes));
        let budget = QueryBudget {
            max_rows: Some(max_rows),
            ..QueryBudget::unlimited()
        };
        let mut produced = 0;
        let ended = with_query_budget(budget, |_| {
            produced = f(&data, &shapes, &ShapesModel::parse(&shapes));
        });
        assert_eq!(ended.unwrap_err(), "query budget exceeded (max-rows)");
        produced
    }

    /// Every walk over focus nodes stops early, and a cap that only the last focus
    /// node exceeds is seen.
    #[test]
    fn each_validation_walk_stops_at_a_limit() {
        for shapes in [
            "ex:S sh:targetClass ex:T ; sh:property [ sh:path ex:p ; sh:maxCount 0 ] .",
            "ex:S sh:targetClass ex:T ; sh:not [ sh:class ex:T ] .",
            "ex:S sh:targetClass ex:T ; sh:sparql [ sh:select \"SELECT $this ?value { $this <http://ex.org/p> ?value }\" ] .",
            "ex:S sh:targetClass ex:T ; sh:sparql [ sh:select \"SELECT $this { $this <http://ex.org/p> ?x . ?y <http://ex.org/p> ?x }\" ] .",
            "ex:S sh:targetClass ex:T ; sh:sparql [ sh:select \"SELECT $this { FILTER NOT EXISTS { $this <http://ex.org/q> ?x } }\" ] .",
        ] {
            let validate = |data: &Graph, _: &Graph, model: &ShapesModel| {
                crate::validate_with_model(data, model).results.len()
            };
            let produced = capped(shapes, 10, validate);
            assert!(produced <= 10 + 1024, "{shapes}: {produced}");
            capped(shapes, NODES - 1, validate);
        }
    }

    /// The cap counts the results of all shapes that are open, whether these are on
    /// the call stack or on the heap.
    #[test]
    fn nested_shapes_stop_at_the_row_cap() {
        let results = |data: &Graph, _: &Graph, model: &ShapesModel| {
            crate::validate_with_model(data, model).results.len()
        };
        const ITEMS: usize = 100;
        let items = (0..ITEMS).map(|i| format!("ex:n{i} ex:hub ex:h . ex:h ex:item ex:n{i} . "));
        let data = format!("ex:a ex:p ex:a . {}", items.collect::<String>());
        for depth in [1, 7, 8, 9, 10, 12, 40] {
            // The last shape gives ITEMS results for each value of the one above it.
            let mut chain = String::from("ex:S0 sh:targetNode ex:a ; sh:property ex:S1 . ");
            for level in 1..depth {
                chain += &format!(
                    "ex:S{level} sh:path ex:p ; sh:property ex:S{} . ",
                    level + 1
                );
            }
            chain += &format!(
                "ex:S{depth} sh:path ( ex:p [ sh:inversePath ex:start ] ) ; sh:property ex:End .
                 ex:End sh:path ( ex:hub ex:item ) ; sh:class ex:None . "
            );
            let starts = (0..ITEMS).map(|i| format!("ex:n{i} ex:start ex:a . "));
            let data = format!("{data}{}", starts.collect::<String>());
            let produced = capped_on(&data, &chain, 10, results);
            assert_eq!(produced, ITEMS, "depth {depth}");
        }
        // Constraints on both sides of the nested shape, whichever is evaluated first.
        let own = "sh:nodeKind sh:Literal ; sh:in ( ex:b ) ; sh:hasValue ex:b ; sh:class ex:None";
        let mut chain = String::from("ex:S0 sh:targetNode ex:a ; sh:property ex:S1 . ");
        for level in 1..400 {
            let child = level + 1;
            chain += &format!("ex:S{level} sh:path ex:p ; sh:property ex:S{child} ; {own} . ");
        }
        let produced = capped_on(&data, &chain, 10, results);
        assert_eq!(produced, 11);
    }

    #[test]
    fn a_comparison_of_pairs_stops_at_the_row_cap() {
        const VALUES: usize = 300;
        let data = (0..VALUES).map(|i| format!("ex:a ex:p {i} ; ex:q -{i} . "));
        let data = data.collect::<String>();
        for constraint in ["sh:lessThan", "sh:lessThanOrEquals"] {
            let shapes = format!("ex:S sh:targetNode ex:a ; sh:path ex:p ; {constraint} ex:q .");
            let produced = capped_on(&data, &shapes, 10, |data, _, model| {
                crate::validate_with_model(data, model).results.len()
            });
            assert!(produced <= VALUES, "{constraint}: {produced}");
        }
    }

    #[cfg(feature = "shacl-af")]
    #[test]
    fn a_walk_to_the_focus_nodes_of_a_rule_stops_at_a_limit() {
        let load = |body: &str| Graph::load_str(&format!("{TTL}{body}"), "turtle").unwrap();
        // Each focus node starts a walk along the rest of the chain.
        const LINKS: usize = 20_000;
        let links = (0..LINKS).map(|i| format!("ex:n{i} a ex:T ; ex:p ex:n{} . ", i + 1));
        let data = load(&links.collect::<String>());
        let shapes = load(
            "ex:G sh:entailment sh:RulesEntailment .
             ex:S sh:targetClass ex:T ; sh:property [ sh:path [ sh:zeroOrMorePath ex:p ] ;
                 sh:property [ sh:path ex:q ; sh:values ex:o ] ] .
             ex:R sh:targetNode ex:n0 ; sh:rule [ a sh:TripleRule ; sh:expectedPredicate ex:q ;
                 sh:subject sh:this ; sh:predicate ex:r ; sh:object ex:o ] .",
        );
        let model = ShapesModel::parse(&shapes);
        let start = std::time::Instant::now();
        let deadline = QueryBudget {
            deadline: Some(start + std::time::Duration::from_millis(300)),
            ..QueryBudget::unlimited()
        };
        let rows = QueryBudget {
            max_rows: Some(10),
            ..QueryBudget::unlimited()
        };
        for (budget, why) in [(deadline, "timeout"), (rows, "max-rows")] {
            let ended = with_query_budget(budget, |_| {
                crate::validate_strict_with_model(&data, &model).is_err()
            });
            assert_eq!(ended.unwrap_err(), format!("query budget exceeded ({why})"));
        }
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    }

    #[cfg(feature = "shacl-af")]
    #[test]
    fn each_rule_walk_stops_at_a_limit() {
        let rule = "sh:targetClass ex:T ; sh:rule [ a sh:TripleRule ; sh:subject sh:this ;
            sh:predicate ex:q ; sh:object ex:o ] .";
        let produced = capped(&format!("ex:S {rule}"), 10, |data, shapes, model| {
            crate::rules::apply_rules_with_model(data, shapes, model)
                .triples
                .len()
        });
        assert!(produced <= 11, "{produced}");
        // A rule, and property values that a rule expects.
        for shapes in [
            format!("ex:S {rule}"),
            "ex:S sh:targetClass ex:T ; sh:property [ sh:path ex:q ; sh:values ex:o ] .
             ex:R sh:targetNode ex:n0 ; sh:rule [ a sh:TripleRule ; sh:expectedPredicate ex:q ;
                 sh:subject sh:this ; sh:predicate ex:r ; sh:object ex:o ] ."
                .to_string(),
        ] {
            let shapes = format!("ex:G sh:entailment sh:RulesEntailment . {shapes}");
            capped(&shapes, 10, |data, _, model| {
                let failure = crate::validate_strict_with_model(data, model).unwrap_err();
                let failure = failure.to_string();
                assert!(failure.contains("Rule evaluation stopped"), "{failure}");
                0
            });
        }
    }
}
