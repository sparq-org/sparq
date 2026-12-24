//! Queries and updates over a store whose named graphs open on first use: which graphs a query
//! opens, that opening them obeys the query budget, and that a graph the store cannot open is an
//! error for the request that needs it, never a panic, and leaves the rest of the store working.

#![cfg(feature = "parallel")] // engine default; mmap comes from sparq-core dev-dep

use sparq_core::Graph;
use sparq_engine::{QueryBudget, UpdateEffect};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

struct Store(PathBuf);

impl Store {
    /// Named graphs `http://ex/a/0`, `/a/1`, `/b/2`, `/b/3`, each holding one triple.
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sparq-unopened-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let data: String = (0..4)
            .map(|i| format!("<http://ex/s{i}> <http://ex/p> \"{i}\" <{}> .\n", name(i)))
            .collect();
        Graph::load_dataset(&data, "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        Self(dir)
    }

    fn open(&self) -> Graph {
        Graph::open(&self.0).unwrap()
    }

    fn slot(&self, i: usize) -> PathBuf {
        self.0.join("named").join(i.to_string())
    }

    /// Takes the files of graph `i` away: it cannot be opened until [`Self::repair`].
    fn damage(&self, i: usize) {
        std::fs::rename(self.slot(i), self.0.join("aside")).unwrap();
    }

    fn repair(&self, i: usize) {
        std::fs::rename(self.0.join("aside"), self.slot(i)).unwrap();
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn name(i: usize) -> String {
    format!("http://ex/{}/{i}", if i < 2 { "a" } else { "b" })
}

fn open_graphs(g: &Graph) -> Vec<usize> {
    let named = g.named().iter().enumerate();
    named
        .filter(|(_, (_, g))| g.is_open())
        .map(|(i, _)| i)
        .collect()
}

#[test]
fn a_query_opens_only_the_graphs_it_visits() {
    let store = Store::new("visits");
    for (query, rows, opened) in [
        ("SELECT * { ?s ?p ?o }", 0, vec![]),
        (
            "SELECT * { GRAPH <http://ex/a/1> { ?s ?p ?o } }",
            1,
            vec![1],
        ),
        (
            "SELECT * { GRAPH <http://ex/none> { ?s ?p ?o } }",
            0,
            vec![],
        ),
        (
            "SELECT * { GRAPH ?g { ?s ?p ?o } FILTER(STRSTARTS(STR(?g), \"http://ex/b/\")) }",
            2,
            vec![2, 3],
        ),
        (
            "SELECT * FROM NAMED <http://ex/a/0> { GRAPH ?g { ?s ?p ?o } }",
            1,
            vec![0],
        ),
        ("SELECT * { GRAPH ?g { ?s ?p ?o } }", 4, vec![0, 1, 2, 3]),
    ] {
        let g = store.open();
        assert_eq!(
            sparq_engine::query(&g, query).unwrap().len(),
            rows,
            "{query}"
        );
        assert_eq!(open_graphs(&g), opened, "{query}");
    }
}

#[test]
fn opening_graphs_obeys_the_query_budget() {
    let store = Store::new("budget");
    for query in [
        "SELECT * { GRAPH ?g { ?s ?p ?o } }",
        "SELECT * { GRAPH ?g { ?s ?p ?o } FILTER(STRSTARTS(STR(?g), \"http://ex/b/\")) }",
        "SELECT * { GRAPH <http://ex/a/1> { ?s ?p ?o } }",
    ] {
        let g = store.open();
        let stop = Arc::new(AtomicBool::new(true));
        let budget = QueryBudget::cancelled_by(stop.clone());
        assert!(
            sparq_engine::query_with_budget(&g, query, &budget).is_err(),
            "{query}"
        );
        assert_eq!(open_graphs(&g), Vec::<usize>::new(), "{query}");
        stop.store(false, Ordering::SeqCst);
        assert!(
            sparq_engine::query_with_budget(&g, query, &budget).is_ok(),
            "{query}"
        );
    }
}

#[test]
fn a_query_that_needs_an_unopenable_graph_fails_and_the_others_run() {
    let store = Store::new("queries");
    let g = store.open();
    store.damage(1);
    let needs = |what: &str, result: Result<(), String>| {
        let err = result.expect_err(what);
        assert!(err.contains("could not be opened"), "{what}: {err}");
    };
    for query in [
        "SELECT * { GRAPH ?g { ?s ?p ?o } }",
        "SELECT * { GRAPH <http://ex/a/1> { ?s ?p ?o } }",
        "SELECT * { GRAPH ?g { ?s ?p ?o } FILTER(STRSTARTS(STR(?g), \"http://ex/a/\")) }",
        "SELECT * { VALUES ?g { <http://ex/a/1> } FILTER EXISTS { GRAPH ?g { ?s ?p ?o } } }",
        "SELECT * { GRAPH <http://ex/a/1> { ?s <http://ex/p>+ ?o } }",
        "SELECT * FROM <http://ex/a/1> { ?s ?p ?o }",
        "SELECT * FROM NAMED <http://ex/a/1> { GRAPH ?g { ?s ?p ?o } }",
        // A fresh blank node must not be one the dataset already holds.
        "SELECT (BNODE() AS ?b) {}",
        "SELECT (BNODE(\"x\") AS ?b) {}",
    ] {
        needs(query, sparq_engine::query(&g, query).map(drop));
        needs(query, sparq_engine::query_json(&g, query).map(drop));
        needs(query, sparq_engine::count(&g, query).map(drop));
    }
    needs(
        "ask",
        sparq_engine::ask(&g, "ASK { GRAPH <http://ex/a/1> { ?s ?p ?o } }").map(drop),
    );
    needs(
        "construct",
        sparq_engine::construct(&g, "CONSTRUCT { ?s ?p ?o } { GRAPH ?g { ?s ?p ?o } }").map(drop),
    );
    let fixed = "SELECT * { GRAPH <http://ex/a/1> { ?s ?p ?o } }";
    needs("explain", sparq_engine::explain(&g, fixed).map(drop));
    #[cfg(feature = "explain-json")]
    needs(
        "explain plan",
        sparq_engine::explain_plan(&g, fixed).map(drop),
    );
    needs(
        "rebuilding update",
        sparq_engine::update(&g, "INSERT DATA { <http://ex/x> <http://ex/p> 1 }").map(drop),
    );

    let others = "SELECT * { GRAPH ?g { ?s ?p ?o } FILTER(STRSTARTS(STR(?g), \"http://ex/b/\")) }";
    assert_eq!(sparq_engine::query(&g, others).unwrap().len(), 2);
    // Nothing is remembered against the graph: once its files are back, it opens.
    store.repair(1);
    assert_eq!(
        sparq_engine::query(&g, "SELECT * { GRAPH ?g { ?s ?p ?o } }")
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn an_update_that_needs_an_unopenable_graph_changes_nothing() {
    let store = Store::new("updates");
    let mut g = store.open();
    store.damage(1);
    let atomic = "INSERT DATA { GRAPH <http://ex/a/0> { <http://ex/x> <http://ex/p> 1 } }";
    let err = sparq_engine::update_in_place_atomic(&mut g, atomic).unwrap_err();
    assert!(err.contains("could not be opened"), "{err}");
    let term = |s: &str| oxrdf::Term::from(oxrdf::NamedNode::new(s).unwrap());
    let into = |i: usize| UpdateEffect::Delta {
        slot: Some(term(&name(i))),
        inserts: vec![[
            term("http://ex/x"),
            term("http://ex/p"),
            term("http://ex/y"),
        ]],
        deletes: vec![],
    };
    let drop_it =
        spargebra::algebra::GraphTarget::NamedNode(oxrdf::NamedNode::new(name(1)).unwrap());
    for effects in [
        vec![into(0), into(1)],
        vec![into(0), UpdateEffect::Clear(drop_it.clone())],
        vec![into(0), UpdateEffect::Drop(drop_it)],
    ] {
        let failed = sparq_engine::apply_effects_checked(&mut g, &effects).unwrap_err();
        assert!(!failed.applied, "{failed:?}");
        assert_eq!(g.named()[0].1.len(), 1);
    }
    // The store still takes writes to its other graphs, and keeps them.
    sparq_engine::apply_effects(&mut g, &[into(0)]).unwrap();
    drop(g);
    store.repair(1);
    let g = store.open();
    let count = |i: usize| g.named()[i].1.len();
    assert_eq!([count(0), count(1), count(2), count(3)], [2, 1, 1, 1]);
}
