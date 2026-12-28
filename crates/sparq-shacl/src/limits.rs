//! (sq-lsp7k.2.3) The query budget a validation runs under. Validation checks it
//! for each focus node, shape and constraint, and passes it to every SPARQL query
//! it starts. The row cap also counts the results of nested checks, such as those
//! under `sh:not`, which no report shows.
//! Without `validate-service` the handle is empty and each check compiles away.

use sparq_core::Graph;
use sparq_engine::{PreparedQuery, QueryResult};

#[cfg(feature = "validate-service")]
use {
    sparq_engine::QueryBudget,
    std::cell::RefCell,
    std::sync::{atomic::Ordering, Arc, OnceLock},
};

#[cfg(feature = "validate-service")]
struct Active {
    budget: QueryBudget,
    /// Why validation stopped. Once set, its results are incomplete.
    stopped: OnceLock<String>,
}

#[cfg(feature = "validate-service")]
thread_local! {
    static CURRENT: RefCell<Limits> = const { RefCell::new(Limits { active: None }) };
}

#[derive(Clone, Default)]
pub(crate) struct Limits {
    #[cfg(feature = "validate-service")]
    active: Option<Arc<Active>>,
}

/// Runs a validation under the deadline, cancellation flag and row and byte caps
/// of `budget`. A validation that a limit stopped is an error, never a short report.
#[cfg(feature = "validate-service")]
pub(crate) fn with_budget<T>(budget: &QueryBudget, f: impl FnOnce() -> T) -> Result<T, String> {
    struct Restore(Limits);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.with(|c| c.replace(std::mem::take(&mut self.0)));
        }
    }
    let active = Arc::new(Active {
        budget: QueryBudget {
            #[cfg(not(target_arch = "wasm32"))]
            deadline: budget.deadline,
            max_rows: budget.max_rows,
            max_bytes: budget.max_bytes,
            cancel: budget.cancel.clone(),
            ..QueryBudget::unlimited()
        },
        stopped: OnceLock::new(),
    });
    let installed = Limits {
        active: Some(active.clone()),
    };
    let _restore = Restore(CURRENT.with(|c| c.replace(installed)));
    let result = f();
    match active.stopped.get() {
        Some(why) => Err(why.clone()),
        None => Ok(result),
    }
}

impl Limits {
    /// The limits installed on this thread. Engine worker threads take them from
    /// the validation context instead ([`crate::functions::limits`]).
    pub(crate) fn current() -> Self {
        #[cfg(feature = "validate-service")]
        return CURRENT.with(|c| c.borrow().clone());
        #[cfg(not(feature = "validate-service"))]
        Limits::default()
    }

    /// How many items a tight loop may process between two checks.
    pub(crate) fn stride(&self, len: usize) -> usize {
        #[cfg(feature = "validate-service")]
        if self.active.is_some() {
            return 1024;
        }
        len.max(1)
    }

    /// `true` once validation must stop, with `results` produced so far.
    #[inline]
    pub(crate) fn stopped(&self, results: usize) -> bool {
        #[cfg(feature = "validate-service")]
        if let Some(active) = &self.active {
            return active.poll(results);
        }
        let _ = results;
        false
    }

    pub(crate) fn query(&self, data: &Graph, query: &PreparedQuery) -> Result<QueryResult, String> {
        #[cfg(feature = "validate-service")]
        if let Some(active) = &self.active {
            return active.run(|b| sparq_engine::query_prepared_with_budget(data, query, b));
        }
        sparq_engine::query_prepared(data, query)
    }

    pub(crate) fn ask(&self, data: &Graph, query: &PreparedQuery) -> Result<bool, String> {
        #[cfg(feature = "validate-service")]
        if let Some(active) = &self.active {
            return active.run(|b| sparq_engine::ask_prepared_with_budget(data, query, b));
        }
        sparq_engine::ask_prepared(data, query)
    }

    #[cfg(feature = "shacl-af")]
    pub(crate) fn construct(
        &self,
        data: &Graph,
        query: &str,
    ) -> Result<Vec<oxrdf::Triple>, String> {
        #[cfg(feature = "validate-service")]
        if let Some(active) = &self.active {
            return active.run(|b| sparq_engine::construct_with_budget(data, query, b));
        }
        sparq_engine::construct(data, query)
    }
}

#[cfg(feature = "validate-service")]
impl Active {
    fn poll(&self, results: usize) -> bool {
        if self.stopped.get().is_some() {
            return true;
        }
        let budget = &self.budget;
        let cancelled = |c: &Arc<std::sync::atomic::AtomicBool>| c.load(Ordering::Relaxed);
        let why = if budget.cancel.as_ref().is_some_and(cancelled) {
            "cancelled"
        } else if budget.max_rows.is_some_and(|max| results > max) {
            "max-rows"
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            if budget
                .deadline
                .is_some_and(|d| std::time::Instant::now() >= d)
            {
                let _ = self.stopped.set("query budget exceeded (timeout)".into());
                return true;
            }
            return false;
        };
        let _ = self.stopped.set(format!("query budget exceeded ({why})"));
        true
    }

    /// Validation skips a constraint whose query fails, so record a budget failure.
    fn run<T>(&self, f: impl FnOnce(&QueryBudget) -> Result<T, String>) -> Result<T, String> {
        if self.poll(0) {
            return Err(self.stopped.get().cloned().unwrap_or_default());
        }
        f(&self.budget).inspect_err(|e| {
            if e.starts_with("query budget exceeded") {
                let _ = self.stopped.set(e.clone());
            }
        })
    }
}

#[cfg(all(test, feature = "validate-service"))]
mod tests {
    use super::*;
    use crate::model::ShapesModel;

    const TTL: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <http://ex.org/> . ";
    const NODES: usize = 3000;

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
        let ended = with_budget(&budget, || {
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
            let ended = with_budget(&budget, || {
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
