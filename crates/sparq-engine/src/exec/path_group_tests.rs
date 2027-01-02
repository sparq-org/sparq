//! Differential checks use the same parsed query with the path planner
//! disabled, with its normal estimates, and with the cost gate open.

use super::path_group::{ABANDONED, COMPLETED, DISABLED, FORCE};
use super::path_walk::{READS, TURNS};
use super::*;
use crate::{PreparedQuery, QueryBudget, QueryFailure};
use std::fmt::Write;

const PREFIX: &str = "PREFIX : <urn:> ";

type Bag = (Vec<Variable>, FxHashMap<Vec<Option<Term>>, usize>);

fn bag(result: QueryResult) -> Bag {
    let mut rows = FxHashMap::default();
    for row in result.rows {
        *rows.entry(row).or_default() += 1;
    }
    (result.vars, rows)
}

fn prepare(text: &str) -> PreparedQuery {
    PreparedQuery::parse(&format!("{PREFIX}{text}")).unwrap_or_else(|e| panic!("{text}: {e}"))
}

fn ordinary<T>(f: impl FnOnce() -> T) -> T {
    DISABLED.set(true);
    let result = f();
    DISABLED.set(false);
    result
}

fn reset() {
    COMPLETED.set(0);
    ABANDONED.set(0);
    TURNS.take();
    READS.set(0);
}

/// Check the complete variable list and every occurrence of every RDF term.
fn compare(graph: &Graph, text: &str, force: bool) -> usize {
    let query = prepare(text);
    let run = || bag(crate::query_prepared(graph, &query).unwrap());
    let expected = ordinary(run);
    reset();
    FORCE.set(force);
    let actual = run();
    FORCE.set(false);
    assert_eq!(actual, expected, "{text}");
    actual.1.values().sum()
}

fn load(ttl: &str) -> Graph {
    Graph::load_str(&format!("@prefix : <urn:> .\n{ttl}"), "turtle").unwrap()
}

struct Random(u64);

impl Random {
    fn next(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn dataset(&mut self) -> Graph {
        let mut quads = String::new();
        for graph in ["", "<urn:g1>", "<urn:g2>"] {
            for (s, o) in [(0, 0), (0, 1), (1, 2), (2, 0)] {
                writeln!(quads, "<urn:n{s}> <urn:p0> <urn:n{o}> {graph} .").unwrap();
            }
            for _ in 0..55 {
                let s = format!("<urn:n{}>", self.next(8));
                let p = self.next(4);
                let o = match self.next(9) {
                    0 => format!("\"{}\"", self.next(3)),
                    1 => format!("_:b{}", self.next(2)),
                    _ => format!("<urn:n{}>", self.next(8)),
                };
                writeln!(quads, "{s} <urn:p{p}> {o} {graph} .").unwrap();
            }
        }
        Graph::load_dataset(&quads, "nquads").unwrap()
    }

    fn path(&mut self, depth: usize) -> String {
        if depth == 0 {
            return format!(":p{}", self.next(4));
        }
        let child = self.path(depth - 1);
        match self.next(8) {
            0 => format!("^({child})"),
            1 => format!("({child})/({})", self.path(depth - 1)),
            2 => format!("({child})|({})", self.path(depth - 1)),
            3 => format!("({child})+"),
            4 => format!("({child})?"),
            5 => format!("({child})*"),
            6 => format!("!({}|^:p2)", self.path(0)),
            _ => format!("!{}", self.path(0)),
        }
    }
}

#[test]
fn nested_paths_match_the_written_algebra() {
    let shapes = [
        "?a :p1 ?x . ?x PATH ?y",
        "?x PATH ?y . ?y :p2 ?z",
        "?x PATH ?x . ?x :p0 ?a",
        "?x PATH ?y . ?a :p1 ?x . ?b :p2 ?y",
        "?x PATH ?y . ?a :p1 ?x ; :p2 ?y",
        "?a :p1 ?x . ?x PATH :n2",
        "?a :p1 ?x . :n2 PATH ?x",
        "?a :p1 ?x . ?x PATH :absent",
        ":absent PATH ?x . ?x :p0* ?y",
        "?a :p1 ?x . ?x PATH \"1\"",
        "VALUES ?x { :n0 :n0 :n2 :absent } ?x PATH ?y",
        "VALUES (?x ?y) { (:n1 UNDEF) (:n0 :n2) (:n3 :n4) } ?x PATH ?y",
        "VALUES (?x ?y) { (:n1 :n0) (:n0 :n1) (:absent :absent) } ?x PATH ?y",
        "BIND(:n1 AS ?y) ?x PATH ?y",
        "?a :p1 ?v BIND(?v AS ?x) ?x PATH ?y",
        "{ ?a :p1 ?x } UNION { ?a :p2 ?x } ?x PATH ?y",
        "?a :p1 ?x OPTIONAL { ?x :p2 ?y } ?y PATH ?z",
        "{ SELECT DISTINCT ?x { ?x :p0 ?v } } ?x PATH ?y",
        "[] :p1 [ PATH ?y ] . ?y :p0 _:z",
        "?x PATH ?y . ?y :p1* ?z . VALUES ?z { :n0 :n2 }",
        "?a :p1 ?x FILTER EXISTS { ?x PATH ?y . ?y :p2 ?z }",
        "?a :p1 ?x FILTER NOT EXISTS { ?x PATH ?y }",
        "GRAPH :g1 { VALUES ?x { :n0 :absent } ?x PATH ?y }",
        "GRAPH ?g { ?x PATH ?y . ?y :p2 ?z }",
        "GRAPH ?g { ?a :p1 ?x } ?x PATH ?y",
    ];
    let mut reached = vec![false; shapes.len()];
    for seed in [5, 27, 301] {
        let mut random = Random(seed);
        let graph = random.dataset();
        let mut paths: Vec<String> = [
            ":p0?",
            ":p0*",
            ":p0+",
            ":p0|:p0",
            "!(:p0|^:p1)",
            "!^:p2",
            "(:p0/:p1)?",
            "(:p0|^:p1)*",
            "(:p0/:p1?)+",
            "(:p0*/^:p1*)?",
            "(:p0|:p1)/(:p2|:p3)",
            "(:p0?/:p1*)|:p2",
            "(!:p0/:p1)*",
            "(:p0+|:p1)+",
            ":absent*",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        paths.extend((0..8).map(|_| random.path(3)));
        for (index, shape) in shapes.iter().enumerate() {
            for path in &paths {
                let text = format!(
                    "SELECT * {{ {} }}",
                    shape.replace("PATH", &format!("({path})"))
                );
                compare(&graph, &text, false);
                compare(&graph, &text, true);
                reached[index] |= COMPLETED.get() > 0 && !TURNS.with_borrow(Vec::is_empty);
            }
        }
        // Exercise deeper paths on both driving ends without multiplying every
        // combination of graph scope and surrounding algebra by the depth.
        for path in [
            "(((:p0?)+)*)?".to_owned(),
            "((:p0+/:p1)+|:p2)+".to_owned(),
            "(:p0/:p1/:p2/:p0/:p1)?".to_owned(),
            "(:p0/:p0/:p0/:p0/:p0)+".to_owned(),
            format!("({})?", random.path(4)),
            format!("({})+", random.path(4)),
        ] {
            for shape in [
                "?x PATH ?y . VALUES ?x { :n0 :n1 :n0 }",
                "GRAPH ?g { ?x PATH ?y . VALUES ?y { :n0 :n2 } }",
            ] {
                let text = format!(
                    "SELECT * {{ {} }}",
                    shape.replace("PATH", &format!("({path})"))
                );
                compare(&graph, &text, true);
                assert!(
                    COMPLETED.get() > 0 && !TURNS.with_borrow(Vec::is_empty),
                    "{text}"
                );
            }
        }
    }
    for (shape, used) in shapes.iter().zip(reached) {
        assert!(used, "no completed walk for {shape}");
    }
}

#[test]
fn nested_repetitions_keep_the_written_endpoint_domain() {
    let graph = load(":a :p :b . :b :p :c . :c :p \"lit\" . :a :only :a .");
    let mut paths = vec![":p".to_owned()];
    for depth in 1..=3 {
        paths = paths
            .iter()
            .flat_map(|p| ["?", "*", "+"].map(|op| format!("({p}){op}")))
            .collect();
        if depth == 1 {
            continue;
        }
        for path in &paths {
            for term in [":a", "\"lit\"", ":only", ":absent"] {
                // A binding restricts a variable. A concrete endpoint can
                // supply an identity even outside the graph's node domain.
                for (s, o, key) in [
                    ("?x", "?y", "?x"),
                    ("?x", "?y", "?y"),
                    (term, "?y", "?y"),
                    ("?x", term, "?x"),
                ] {
                    let q = format!("SELECT * {{ {s} {path} {o} . VALUES {key} {{ {term} }} }}");
                    compare(&graph, &q, true);
                    if s == "?x" && o == "?y" {
                        assert_eq!(COMPLETED.get(), 1, "{q}");
                    }
                }
            }
        }
    }
}

#[test]
fn duplicate_keys_and_routes_multiply_but_reachability_is_a_set() {
    let graph = load(":x :p :a, :b ; :q :a . :a :r :z . :b :r :z .");
    for (path, expected) in [
        ("(:p|:q)/(:r|:r)", 12),
        ("((:p|:q)/:r)+", 2),
        ("((:p|:q)/:r)?", 2),
        ("((:p|:q)/:r)*", 2),
        ("(!:r/:r)|:absent", 4),
    ] {
        let q = format!("SELECT ?x ?z {{ VALUES (?x ?z) {{ (:x :z) (:x :z) }} ?x {path} ?z }}");
        assert_eq!(compare(&graph, &q, true), expected, "{q}");
        assert!(!TURNS.with_borrow(Vec::is_empty), "{q}");
    }
}

#[test]
fn nullable_steps_distinguish_terms_from_keys_and_midpoints() {
    let graph = load(":a :p :b . :b :only :c .");
    for (body, count) in [
        ("VALUES ?x { :absent :a } ?x :p* ?y", 2),
        ("VALUES ?x { :only :a } ?x :p? ?y", 2),
        ("VALUES ?x { :absent } ?x :p* :absent", 1),
        ("VALUES ?x { :absent } :absent (:p*|:p*) ?x", 2),
        ("VALUES ?x { :absent } ?x (:p?/:p?)|:p ?y", 0),
        ("BIND(:absent AS ?x) ?x :p* ?y", 0),
        ("VALUES ?x { :only } ?x (:p?)+ ?y", 0),
    ] {
        assert_eq!(
            compare(&graph, &format!("SELECT * {{ {body} }}"), true),
            count,
            "{body}"
        );
    }
}

#[test]
fn unbound_columns_cannot_restrict_a_path() {
    let graph = load(":n0 :p :n1 . :n2 :p :n3 .");
    let q = "SELECT * { VALUES (?x ?y) { (:n0 UNDEF) (UNDEF :n3) } ?x :p* ?y }";
    assert_eq!(compare(&graph, q, true), 4);
    assert_eq!(ABANDONED.get(), 1);
    assert!(TURNS.with_borrow(Vec::is_empty));
}

#[test]
fn pending_edges_and_named_graphs_use_their_own_dictionary() {
    let mut graph = Graph::load_dataset(
        "PREFIX : <urn:> :a :p :old . :g { :u :p :x . :a :p :old } :h { :a :p :other }",
        "trig",
    )
    .unwrap();
    graph
        .apply_delta_nquads(
            "<urn:a> <urn:p> <urn:new> .\n<urn:a> <urn:p> <urn:added> <urn:g> .",
            "<urn:a> <urn:p> <urn:old> .\n<urn:a> <urn:p> <urn:old> <urn:g> .",
        )
        .unwrap();
    assert!(graph.store().has_overlay());
    let named = Term::NamedNode(oxrdf::NamedNode::new_unchecked("urn:g"));
    assert!(graph.named_graph(&named).unwrap().store().has_overlay());
    for (scope, names) in [
        ("", vec!["urn:new"]),
        ("GRAPH :g", vec!["urn:added"]),
        ("GRAPH ?g", vec!["urn:added", "urn:other"]),
    ] {
        let text =
            format!("SELECT ?y {{ {scope} {{ VALUES ?x {{ :a }} ?x :p+ ?y }} }} ORDER BY ?y");
        compare(&graph, &text, true);
        assert!(!TURNS.with_borrow(Vec::is_empty), "{scope}");
        let rows = crate::query_prepared(&graph, &prepare(&text)).unwrap().rows;
        let terms: Vec<_> = names
            .into_iter()
            .map(|n| vec![Some(Term::NamedNode(oxrdf::NamedNode::new_unchecked(n)))])
            .collect();
        assert_eq!(rows, terms);
    }
}

/// The marked endpoints select one edge of an otherwise uniform relation.
fn lines(n: usize) -> Graph {
    let mut ttl = String::from(":a :start :x7 . :b :end :y7 .\n");
    for i in 0..n {
        writeln!(ttl, ":x{i} :p :y{i} ; :name {i} . :y{i} :label {i} .").unwrap();
    }
    load(&ttl)
}

#[test]
fn a_selective_operand_drives_either_end_and_keeps_the_output_columns() {
    let g = lines(1200);
    for (anchor, forward) in [(":a :start ?x", true), (":b :end ?y", false)] {
        let q = format!("SELECT ?y ?x {{ ?x :p* ?y . {anchor} }}");
        assert_eq!(compare(&g, &q, false), 2);
        assert_eq!((COMPLETED.get(), ABANDONED.get()), (1, 0));
        assert_eq!(TURNS.take(), [(forward, usize::MAX)]);
        assert_eq!(READS.get(), 1);
    }
}

#[test]
fn a_path_connects_separate_triple_blocks_without_a_product() {
    let g = lines(1200);
    let q = "SELECT * { ?x :p+ ?y . :a :start ?x . :b :end ?y }";
    assert_eq!(compare(&g, q, false), 1);
    assert_eq!(TURNS.take(), [(true, 256)]);
    let plan = crate::explain_analyze(&g, &format!("{PREFIX}{q}")).unwrap();
    let (dry, actual) = plan.split_once("Execution trace").unwrap();
    for part in [dry, actual] {
        assert!(part.contains("input order 2, 3, 1"), "{part}");
        assert!(
            part.rfind("BGP").unwrap() < part.find("PropertyPath").unwrap(),
            "{part}"
        );
    }
}

#[test]
fn the_order_uses_matches_per_key() {
    // The smaller predicate has many more matches per key.
    let mut ttl = String::new();
    for i in 0..2048 {
        writeln!(ttl, ":x{i} :wide :t{i} .").unwrap();
        if i < 512 {
            writeln!(ttl, ":x{} :dense :t{i} .", i % 8).unwrap();
        }
    }
    let graph = load(&ttl);
    let q = "SELECT * { ?x :dense|:missing ?d . ?x :wide|:missing ?w . VALUES ?x { :x1 } }";
    assert_eq!(compare(&graph, q, false), 64);
    assert_eq!(READS.get(), 65);
    let plan = crate::explain_analyze(&graph, &format!("{PREFIX}{q}")).unwrap();
    let (dry, actual) = plan.split_once("Execution trace").unwrap();
    for part in [dry, actual] {
        assert!(part.contains("input order 3, 2, 1"), "{part}");
        assert!(
            part.find("<urn:wide>").unwrap() < part.find("<urn:dense>").unwrap(),
            "{part}"
        );
    }
}

#[test]
fn a_broad_join_keeps_the_written_order() {
    let graph = lines(512);
    let q = "SELECT * { ?x :name ?n . ?x (:p|:p) ?y }";
    assert_eq!(compare(&graph, q, false), 1024);
    assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 0));
    assert!(TURNS.with_borrow(Vec::is_empty));
    let dry = crate::explain(&graph, &format!("{PREFIX}{q}")).unwrap();
    assert!(!dry.contains("path group"));
}

#[test]
fn a_hub_exhausts_the_group_allowance_and_discards_partial_work() {
    let mut ttl = String::new();
    for i in 0..4096 {
        writeln!(ttl, ":hub :p :y{i} . :x{i} :p :y{i} .").unwrap();
    }
    let graph = load(&ttl);
    let q = "SELECT * { ?x (:p|:missing) ?y . VALUES ?x { :hub } }";
    assert_eq!(compare(&graph, q, false), 4096);
    assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 1));
    assert!((1..4096).contains(&READS.get()));
    let plan = crate::explain_analyze(&graph, &format!("{PREFIX}{q}")).unwrap();
    let (predicted, actual) = plan.split_once("Execution trace").unwrap();
    assert!(predicted.contains("input order 2, 1"), "{predicted}");
    assert!(!actual.contains("path group"), "{actual}");
    assert_eq!(actual.matches("PropertyPath").count(), 1, "{actual}");
    // The ordinary join evaluates inline data first.
    assert_eq!(actual.matches("Values").count(), 1, "{actual}");
    assert!(
        actual.find("Values").unwrap() < actual.find("PropertyPath").unwrap(),
        "{actual}"
    );
}

#[cfg(feature = "explain-json")]
#[test]
fn structured_plans_show_the_input_order_and_traversal() {
    let graph = lines(1024);
    let q = "PREFIX : <urn:> SELECT * { ?x :p+ ?y . :b :end ?y }";
    let dry = crate::explain_plan(&graph, q).unwrap();
    let actual = crate::explain_plan_analyze(&graph, q).unwrap();
    for plan in [&dry.children[0], &actual] {
        assert!(plan.operator.contains("input order 2, 1"), "{plan:?}");
        assert_eq!(plan.children.len(), 2);
        assert!(plan.children[0].operator.starts_with("BGP"));
        assert!(plan.children[1].operator.starts_with("PropertyPath"));
    }
    assert!(dry.children[0].children[1].operator.contains("(bound)"));
    assert!(actual.children[1].operator.contains("from ?y"));
    assert_eq!(actual.children[1].actual, Some(1));
}

#[test]
fn graph_results_explain_the_join_used_by_each_projection() {
    use spargebra::Query;
    let graph = lines(1024);
    let body = "WHERE { ?x :p+ ?y . :b :end ?y }";
    for form in ["CONSTRUCT { ?x :found ?y }", "DESCRIBE ?x", "DESCRIBE *"] {
        let text = format!("{PREFIX}{form} {body}");
        // The parser supplies a projection. A caller can also construct the
        // same graph query directly with only the WHERE clause as its root.
        reset();
        assert!(!crate::construct_or_describe(&graph, &text)
            .unwrap()
            .is_empty());
        assert_eq!((COMPLETED.get(), ABANDONED.get()), (1, 0), "{text}");
        let dry = crate::explain(&graph, &text).unwrap();
        assert!(dry.contains("input order 2, 1"), "{dry}");
        assert!(
            dry.find("BGP").unwrap() < dry.find("PropertyPath").unwrap(),
            "{dry}"
        );
        #[cfg(feature = "explain-json")]
        {
            let plan = crate::explain_plan(&graph, &text).unwrap();
            let join = &plan.children[0];
            assert!(join.operator.contains("input order 2, 1"), "{join:?}");
            assert!(join.children[0].operator.starts_with("BGP"));
            assert!(join.children[1].operator.contains("(bound)"));
        }

        let parsed = PreparedQuery::parse(&text).unwrap();
        let mut q = parsed.query().clone();
        let (Query::Construct { pattern, .. } | Query::Describe { pattern, .. }) = &mut q else {
            unreachable!()
        };
        let GraphPattern::Project { inner, .. } = pattern else {
            unreachable!()
        };
        *pattern = *inner.clone();
        let raw = parsed.with_query(q);
        reset();
        let triples = match raw.query() {
            Query::Construct { .. } => crate::construct_prepared(&graph, &raw),
            Query::Describe { .. } => crate::describe_prepared(&graph, &raw),
            _ => unreachable!(),
        };
        assert!(!triples.unwrap().is_empty());
        assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 0), "{form}");
        let dry = crate::explain::explain_query(&graph, raw.query()).unwrap();
        assert!(
            dry.find("PropertyPath").unwrap() < dry.find("BGP").unwrap(),
            "{dry}"
        );
        assert!(
            !dry.contains("path group") && !dry.contains("(bound)"),
            "{dry}"
        );
        #[cfg(feature = "explain-json")]
        {
            let plan = crate::explain_json::plan_for_query(&graph, raw.query()).unwrap();
            assert_eq!(plan.operator, "Join", "{plan:?}");
            assert_eq!(plan.children.len(), 2);
            assert_eq!(plan.children[0].operator, "PropertyPath");
            assert!(plan.children[1].operator.starts_with("BGP"));
        }
    }
    // ASK can plan the same bare WHERE clause because it has no result header.
    let GraphPattern::Project { inner, .. } = algebra(&format!("SELECT * {body}")) else {
        unreachable!()
    };
    reset();
    assert!(eval_ask(&graph, &inner).unwrap());
    assert_eq!(COMPLETED.get(), 1);
    let ask = Query::Ask {
        dataset: None,
        pattern: *inner,
        base_iri: None,
    };
    let dry = crate::explain::explain_query(&graph, &ask).unwrap();
    assert!(dry.contains("input order 2, 1"), "{dry}");
    #[cfg(feature = "explain-json")]
    {
        let plan = crate::explain_json::plan_for_query(&graph, &ask).unwrap();
        assert!(plan.operator.contains("input order 2, 1"), "{plan:?}");
    }
}

#[test]
fn directions_take_equal_turns_before_doubling() {
    let mut ttl = String::from(":s :p :m . :m :p :t . :u :p :t .\n");
    for i in 0..512 {
        writeln!(ttl, ":m :p :leaf{i} .").unwrap();
    }
    for i in 0..60 {
        writeln!(ttl, ":a{i} :p :a{} .", i + 1).unwrap();
    }
    let graph = load(&ttl);
    let check = |s: &str, path: &str, o: &str| {
        let q = format!("SELECT * {{ VALUES (?x ?y) {{ ({s} {o}) }} ?x {path} ?y }}");
        assert_eq!(compare(&graph, &q, true), 1, "{q}");
        TURNS.take()
    };
    // The first hop favors :s even though the next node is a hub.
    assert_eq!(check(":s", ":p+", ":t"), [(true, 256), (false, 256)]);
    assert_eq!(check(":t", "(^:p)+", ":s"), [(false, 256), (true, 256)]);
    assert_eq!(
        check(":a0", ":p+", ":a60"),
        [
            (true, 256),
            (false, 256),
            (true, 512),
            (false, 512),
            (true, 1024)
        ]
    );
}

#[test]
fn restricted_exists_uses_the_outer_keys_without_repeating_them() {
    let graph = lines(2048);
    for body in ["?x :p* ?y", "?x :p* ?y . ?y :label ?n"] {
        let q = format!("SELECT ?x {{ VALUES ?x {{ :x7 :x7 :x9 }} FILTER EXISTS {{ {body} }} }}");
        assert_eq!(compare(&graph, &q, false), 3);
        assert_eq!(TURNS.take(), [(true, usize::MAX)], "{q}");
        assert_eq!(READS.get(), 2, "{q}");
    }
}

#[test]
fn the_ordinary_capped_block_is_the_only_prefix() {
    let graph = lines(2048);
    let body = "{ ?x :name ?n . ?x :p? ?y }";
    for text in [
        format!("ASK {body}"),
        format!("ASK {{ FILTER EXISTS {body} }}"),
    ] {
        reset();
        assert!(crate::ask_prepared(&graph, &prepare(&text)).unwrap());
        assert_eq!(READS.get(), 1, "{text}");
        assert_eq!(COMPLETED.get(), 1, "{text}");
    }
    let q = format!("SELECT ?x ?y ?n {body}");
    let all = ordinary(|| bag(crate::query_prepared(&graph, &prepare(&q)).unwrap()));
    for (offset, length) in [(0, 1), (3, 12), (4000, 200)] {
        let text = format!("{q} OFFSET {offset} LIMIT {length}");
        let limited = crate::query_prepared(&graph, &prepare(&text)).unwrap();
        assert_eq!(limited.rows.len(), (4096 - offset).min(length));
        let mut rest = all.1.clone();
        for row in limited.rows {
            let n = rest.get_mut(&row).expect("a genuine solution");
            assert!(*n > 0);
            *n -= 1;
        }
    }
    // A miss on the capped block is not a verdict on the complete group.
    let q = "SELECT * { ?x :name ?n . ?x (:start|:absent)* ?y . :a :start ?x } LIMIT 1";
    assert_eq!(compare(&graph, q, false), 1);
    let q = "SELECT ?n { ?x :name ?n . ?x :p? ?y } ORDER BY DESC(?n) LIMIT 1";
    assert_eq!(compare(&graph, q, false), 1);
}

fn node(graph: &Graph, name: &str) -> Id {
    graph
        .id_of(&Term::NamedNode(oxrdf::NamedNode::new_unchecked(format!(
            "urn:{name}"
        ))))
        .unwrap()
}

fn walk(
    graph: &Graph,
    work: &mut path_walk::Work,
    keys: &[Id],
    path: &PropertyPathExpression,
) -> Result<Bindings, path_walk::Stop> {
    let var = Variable::new("s").unwrap();
    let input = Bindings::unsorted(
        vec![var.clone()],
        keys.iter().map(|&id| Row::from_slice(&[id])).collect(),
    );
    let s = TermPattern::Variable(var);
    let o = TermPattern::Variable(Variable::new("o").unwrap());
    path_walk::evaluate(graph, work, &s, path, &o, &[&input]).map(|(b, _)| b)
}

fn plus(p: &str) -> PropertyPathExpression {
    use PropertyPathExpression as P;
    P::OneOrMore(Box::new(P::NamedNode(oxrdf::NamedNode::new_unchecked(
        format!("urn:{p}"),
    ))))
}

// Advancing by one or two positions gives each node two predecessors and
// two successors. Distinct routes meet both within and across frontiers.
const RING: usize = 31;

fn ring() -> Graph {
    let mut ttl = String::new();
    for i in 0..RING {
        let a = (i + 1) % RING;
        let b = (i + 2) % RING;
        writeln!(ttl, ":n{i} :p :n{a}, :n{b} ; :q :n{a} ; :r :n{b} .").unwrap();
    }
    load(&ttl)
}

fn ring_work(graph: &Graph, path: &str, forward: bool) -> (usize, usize) {
    let GraphPattern::Project { inner, .. } = algebra(&format!("SELECT * {{ ?s {path} ?o }}"))
    else {
        unreachable!()
    };
    let GraphPattern::Path {
        subject,
        path,
        object,
    } = *inner
    else {
        panic!("expected a single path")
    };
    let key = node(graph, "n0");
    let input = Bindings::unsorted(
        vec![Variable::new(if forward { "s" } else { "o" }).unwrap()],
        vec![Row::from_slice(&[key])],
    );
    reset();
    let mut work = path_walk::Work::new(usize::MAX);
    let (b, dir) = path_walk::evaluate(graph, &mut work, &subject, &path, &object, &[&input])
        .ok()
        .unwrap();
    assert_eq!(dir == Dir::Fwd, forward);
    let expected: FxHashSet<_> = (0..RING)
        .map(|i| {
            let n = node(graph, &format!("n{i}"));
            if forward {
                [key, n]
            } else {
                [n, key]
            }
        })
        .collect();
    assert_eq!(b.rows.len(), expected.len());
    assert_eq!(
        b.rows
            .iter()
            .map(|row| [row[0], row[1]])
            .collect::<FxHashSet<_>>(),
        expected
    );
    (READS.get(), usize::MAX - work.left)
}

#[test]
fn a_sequence_in_a_closure_visits_each_position_once_per_node() {
    let graph = ring();
    for forward in [true, false] {
        let (reads, spent) = ring_work(&graph, ":p+", forward);
        assert_eq!(reads, RING * 2);
        for length in [2, 4, 8, 16] {
            let path = format!("({})+", vec![":p"; length].join("/"));
            let (actual, work) = ring_work(&graph, &path, forward);
            assert_eq!(actual, reads * length, "{path}, forward={forward}");
            assert!(
                work <= spent * length,
                "{path}, forward={forward}, {work} vs {spent}"
            );
        }
        // After this many hops the optional sequence also covers the ring.
        // Each successive position takes one more distinct input than the last.
        let path = format!("({})?", [":p"; RING - 1].join("/"));
        let (actual, work) = ring_work(&graph, &path, forward);
        assert_eq!(actual, RING * (RING - 1));
        assert!(work <= spent * (RING - 1));
    }
}

#[test]
fn an_optional_sequence_filters_targets_at_the_last_step() {
    use PropertyPathExpression as P;
    let graph = load(
        ":s :p :m, :n .
         :m :q :t, :u, :v, :w ; :r :t, :u, :v, :w .
         :n :q :t ; :r :t .",
    );
    let s = node(&graph, "s");
    let t = node(&graph, "t");
    let x = Variable::new("x").unwrap();
    let y = Variable::new("y").unwrap();
    let subject = TermPattern::Variable(x.clone());
    let object = TermPattern::Variable(y.clone());
    let pred = |name| oxrdf::NamedNode::new_unchecked(format!("urn:{name}"));
    let edge = |name| Box::new(P::NamedNode(pred(name)));
    for last in [
        P::NegatedPropertySet(vec![pred("p")]),
        P::Alternative(edge("q"), edge("r")),
    ] {
        let step = P::Sequence(edge("p"), Box::new(last));
        for forward in [true, false] {
            let (path, pair) = if forward {
                (step.clone(), [s, t])
            } else {
                (P::Reverse(Box::new(step.clone())), [t, s])
            };
            let path = P::ZeroOrOne(Box::new(path));
            let input =
                Bindings::unsorted(vec![x.clone(), y.clone()], vec![Row::from_slice(&pair)]);
            // Both midpoints must fit. Materializing the unrestricted last
            // range before testing the target would exceed either limit.
            for (limit, _) in caps(2) {
                reset();
                budget::with_budget(&limit, || {
                    let mut work = path_walk::Work::new(usize::MAX);
                    let result =
                        path_walk::evaluate(&graph, &mut work, &subject, &path, &object, &[&input]);
                    assert_eq!(budget::failure(), None);
                    let (rows, dir) = result.ok().unwrap();
                    assert_eq!(dir == Dir::Fwd, forward);
                    assert_eq!(rows.rows, input.rows);
                    assert_eq!(TURNS.take(), [(forward, 256)]);
                });
            }
        }
    }
}

#[test]
fn adjacent_closures_charge_only_one_traversal() {
    let graph = ring();
    for forward in [true, false] {
        let mut path = ":p+".to_owned();
        let (reads, spent) = ring_work(&graph, &path, forward);
        assert_eq!(reads, RING * 2);
        for depth in 1..=12 {
            path = format!("({path})+");
            // Building the expression still pays for each written operator.
            assert_eq!(
                ring_work(&graph, &path, forward),
                (reads, spent + depth),
                "{path}"
            );
        }
    }
}

#[test]
fn separated_closures_share_progress_between_frontiers() {
    let graph = ring();
    for forward in [true, false] {
        let mut path = ":p+".to_owned();
        let (reads, spent) = ring_work(&graph, &path, forward);
        // Only q advances the outer frontier, one node at a time. Each of
        // those nodes was already expanded by the first scan of p+.
        let singleton = if forward {
            "(:p+/:missing|:q)+"
        } else {
            "(:missing/:p+|:q)+"
        };
        assert_eq!(ring_work(&graph, singleton, forward).0, reads + RING);
        for depth in 1..=5 {
            path = format!("(({path}/:q)+|:r)+");
            let (actual, work) = ring_work(&graph, &path, forward);
            // Each layer adds one scan of each of the two single-edge predicates.
            assert_eq!(
                actual,
                reads + 2 * RING * depth,
                "{path}, forward={forward}"
            );
            assert!(
                work <= spent * (1 + 3 * depth),
                "{path}, forward={forward}, {work} vs {spent}"
            );
        }
    }
}

#[test]
fn a_chain_and_a_star_poll_inside_the_walk_before_emitting_pairs() {
    use crate::BudgetExceeded::{Cancelled, Deadline};
    use path_walk::{Stop, Work};
    let mut ttl = String::new();
    let n = 16_384;
    for i in 0..n {
        writeln!(ttl, ":n{i} :p :n{} . :hub :q :n{} .", i + 1, i + 1).unwrap();
    }
    let graph = load(&ttl);
    let expected: FxHashSet<_> = (1..=n).map(|i| node(&graph, &format!("n{i}"))).collect();
    for (key, path) in [("n0", plus("p")), ("hub", plus("q"))] {
        let start = node(&graph, key);
        let run = |work: &mut Work| walk(&graph, work, &[start], &path);
        let answers = run(&mut Work::new(usize::MAX)).ok().unwrap();
        assert_eq!(answers.rows.len(), n);
        assert!(answers.rows.iter().all(|r| r[0] == start));
        assert_eq!(
            answers.rows.iter().map(|r| r[1]).collect::<FxHashSet<_>>(),
            expected
        );

        let stop = |b: &QueryBudget, cause| {
            reset();
            let mut work = Work::new(usize::MAX);
            // Pass the entry poll before expiring the deadline.
            assert!(work.spend(1).is_ok());
            budget::with_budget(b, || {
                assert!(matches!(run(&mut work), Err(Stop::Error(_))));
                assert_eq!(budget::failure(), Some(QueryFailure::Budget(cause)));
            });
            assert!(READS.get() < n);
        };
        stop(
            &QueryBudget {
                deadline: Some(std::time::Instant::now()),
                ..Default::default()
            },
            Deadline,
        );
        bind_join_run_grouping::cancel_at(0..1, 3, |b| stop(b, Cancelled));
        assert!(READS.get() > 0);
    }
}

fn caps(rows: usize) -> [(QueryBudget, crate::BudgetExceeded); 2] {
    [
        (
            QueryBudget {
                max_rows: Some(rows),
                ..Default::default()
            },
            crate::BudgetExceeded::Rows,
        ),
        (
            QueryBudget {
                max_bytes: Some(2 * rows * budget::BYTES_PER_ID),
                ..Default::default()
            },
            crate::BudgetExceeded::Bytes,
        ),
    ]
}

#[test]
fn visits_and_materialized_pairs_each_count_against_both_limits() {
    let mut ttl = String::new();
    for i in 0..64 {
        writeln!(ttl, ":n{i} :p :n{} .", i + 1).unwrap();
    }
    let graph = load(&ttl);
    let keys: Vec<_> = (0..32).map(|i| node(&graph, &format!("n{i}"))).collect();
    let edge = PropertyPathExpression::NamedNode(oxrdf::NamedNode::new_unchecked("urn:p"));
    for (b, reason) in caps(7) {
        // Only the last node is an allowed answer. Each frontier adds a
        // single node, and earlier visits must still count against the cap.
        let endpoint = |iri| TermPattern::NamedNode(oxrdf::NamedNode::new_unchecked(iri));
        reset();
        budget::with_budget(&b, || {
            let result = path_walk::evaluate(
                &graph,
                &mut path_walk::Work::new(usize::MAX),
                &endpoint("urn:n0"),
                &plus("p"),
                &endpoint("urn:n64"),
                &[],
            );
            assert!(matches!(result, Err(path_walk::Stop::Error(_))));
            assert_eq!(budget::failure(), Some(QueryFailure::Budget(reason)));
            assert_eq!(READS.get(), 8);
        });

        // A closure must stop while visiting the chain, before it emits any row.
        // Single edges instead exceed the cap across distinct driving keys.
        for (path, starts) in [(&plus("p"), &keys[..1]), (&edge, &keys[..])] {
            reset();
            budget::with_budget(&b, || {
                let result = walk(&graph, &mut path_walk::Work::new(usize::MAX), starts, path);
                assert!(matches!(result, Err(path_walk::Stop::Error(_))));
                assert_eq!(budget::failure(), Some(QueryFailure::Budget(reason)));
                assert_eq!(READS.get(), 8);
            });
        }
    }
}

#[test]
fn a_smaller_plan_preserves_failures_and_only_an_accepted_plan_registers_for_retry() {
    let g = lines(1024);
    let body = "{ ?x (:p|:missing) ?y . :a :start ?x }";
    let q = prepare(&format!("SELECT * {body}"));
    let later = prepare(&format!("SELECT * {{ {body} UNION {{ ?s ?p ?o }} }}"));
    let cold = prepare("SELECT * { ?x :name ?n . ?x (:p|:p) ?y }");
    let run = |query: &PreparedQuery, limits: &QueryBudget| {
        crate::query_prepared_with_budget_detailed(&g, query, limits).map(bag)
    };
    for (limit, reason) in caps(1023) {
        let error = Err(QueryFailure::Budget(reason));
        assert_eq!(ordinary(|| run(&q, &limit)), error);
        reset();
        assert_eq!(run(&q, &limit), error);
        assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 0));
    }
    for (limit, reason) in caps(1024) {
        let expected = ordinary(|| run(&q, &limit)).unwrap();
        reset();
        assert_eq!(run(&q, &limit), Ok(expected.clone()));
        assert_eq!(COMPLETED.get(), 1);
        reset();
        assert_eq!(crate::with_ordinary_plans(|| run(&q, &limit)), Ok(expected));
        assert_eq!(COMPLETED.get(), 0);

        let error = Err(QueryFailure::Budget(reason));
        for (query, attempts) in [(&later, 1), (&cold, 0)] {
            assert_eq!(ordinary(|| run(query, &limit)), error);
            reset();
            budget::RESTARTS.set(0);
            assert_eq!(run(query, &limit), error);
            assert_eq!(budget::RESTARTS.take(), attempts);
            assert_eq!(COMPLETED.get(), attempts);
        }
    }
}

fn algebra(text: &str) -> GraphPattern {
    let query = spargebra::SparqlParser::new()
        .parse_query(&format!("{PREFIX}{text}"))
        .unwrap();
    let spargebra::Query::Select { pattern, .. } = query else {
        unreachable!()
    };
    pattern
}

#[test]
fn eligibility_includes_enclosing_calls_and_nested_patterns() {
    let body = "?x :p* ?y . :a :start ?x";
    for text in [
        format!("SELECT (COUNT(?x) AS ?n) {{ {body} }}"),
        format!("SELECT (COUNT(*) AS ?n) {{ {body} }}"),
        format!("SELECT * {{ {body} FILTER(isIRI(?x)) }}"),
    ] {
        assert!(path_group::enabled(&algebra(&text)), "{text}");
    }
    // Inspect the parsed algebra without dispatching any service or callback.
    for text in [
        format!("SELECT * {{ {body} SERVICE <urn:remote> {{ ?x :q ?z }} }}"),
        format!(
            "SELECT * {{ {body} FILTER EXISTS {{ SERVICE SILENT <urn:remote> {{ ?x :q ?z }} }} }}"
        ),
        format!("SELECT * {{ {body} BIND(RAND() AS ?r) }}"),
        format!("SELECT * {{ {body} FILTER EXISTS {{ ?x :r ?z FILTER(:f(?z)) }} }}"),
        format!("SELECT * {{ {body} }} ORDER BY UUID()"),
        format!("SELECT (SAMPLE(?y) AS ?z) {{ {body} }}"),
        format!("SELECT * {{ {body} . ?x :q <<( ?a :p ?b )>> }}"),
        "SELECT * { ?x :p* <<( ?a :p ?b )>> . :a :start ?x }".to_owned(),
        "SELECT * { ?x :q ?y }".to_owned(),
    ] {
        assert!(!path_group::enabled(&algebra(&text)), "{text}");
    }
    let pattern = algebra(&format!("SELECT * {{ {body} }}"));
    assert!(!path_group::enabled(&GraphPattern::Lateral {
        left: Box::new(pattern.clone()),
        right: Box::new(pattern),
    }));
}

#[test]
fn volatile_calls_and_errors_keep_the_ordinary_evaluation() {
    let graph = lines(1024);
    let body = "?x :p* ?y . :a :start ?x";
    for text in [
        format!("SELECT ?x {{ {body} FILTER(RAND() >= 0) }}"),
        format!("SELECT (SAMPLE(?y) AS ?z) {{ {body} }}"),
    ] {
        compare(&graph, &text, false);
        assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 0), "{text}");
    }
    for text in [
        format!("SELECT * {{ {body} BIND(:unregistered(?x) AS ?z) }}"),
        "SELECT * { ?x :p* <<( ?a :p ?b )>> . :a :start ?x }".to_owned(),
    ] {
        let q = prepare(&text);
        let run = || crate::query_prepared(&graph, &q).map(bag);
        let expected = ordinary(run).unwrap_err();
        reset();
        assert_eq!(run(), Err(expected));
        assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 0), "{text}");
    }
}

#[test]
fn capacity_and_canonical_settings_keep_the_written_order() {
    let graph = lines(1024);
    let q = prepare("SELECT * { ?x :p* ?y . :a :start ?x }");
    for b in [
        QueryBudget {
            strict_numeric_capacity: true,
            ..Default::default()
        },
        QueryBudget {
            temporal_year_range: Some((1900, 2100)),
            ..Default::default()
        },
        #[cfg(feature = "canonical-answers")]
        QueryBudget {
            canonical_answers: true,
            ..Default::default()
        },
    ] {
        let run = || crate::query_prepared_with_budget_detailed(&graph, &q, &b).map(bag);
        reset();
        assert_eq!(run(), ordinary(run));
        assert_eq!(COMPLETED.get(), 0);
    }
}

#[test]
fn substitution_sees_the_outer_constant_inside_an_optional_operand() {
    let graph = load(":a :p :b . :a :q :c .");
    let q = "SELECT * { VALUES ?x { :absent :a } FILTER EXISTS {
                ?s :p ?t . ?x :p* ?y OPTIONAL { ?y :q ?z } } }";
    assert_eq!(compare(&graph, q, true), 2);
    assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 0));
}

#[test]
fn the_empty_default_view_does_not_restrict_a_visible_named_graph() {
    let graph = Graph::load_dataset(
        "PREFIX : <urn:> :a :p :b . :g { :a :p :c } :h { :a :p :d }",
        "trig",
    )
    .unwrap();
    let view = crate::DatasetView {
        base: &graph,
        named: std::sync::Arc::new(FxHashSet::from_iter([Term::NamedNode(
            oxrdf::NamedNode::new_unchecked("urn:g"),
        )])),
        default: crate::DefaultGraphMode::Empty,
    };
    crate::with_view(&view, || {
        let body = "{ VALUES ?x { :a } ?x :p* ?y }";
        assert_eq!(compare(&graph, &format!("SELECT * {body}"), true), 0);
        assert_eq!(COMPLETED.get(), 0);
        assert_eq!(
            compare(&graph, &format!("SELECT * {{ GRAPH ?g {body} }}"), true),
            2
        );
        assert_eq!(COMPLETED.get(), 1);
    });
}

#[cfg(feature = "zk")]
#[test]
fn a_proof_trace_keeps_the_ordinary_path_operator() {
    let graph = lines(1024);
    let q = prepare("SELECT * { ?x :p+ ?y . :a :start ?x }");
    let run = || bag(crate::query_prepared(&graph, &q).unwrap());
    reset();
    let expected = run();
    assert_eq!(COMPLETED.take(), 1);
    {
        let _guard = crate::zk::install();
        assert_eq!(run(), expected);
        assert_eq!(
            crate::zk::take().first_uncaptured(),
            Some(crate::zk::Op::Path)
        );
        assert_eq!(COMPLETED.take(), 0);
    }
    assert_eq!(run(), expected);
    assert_eq!(COMPLETED.take(), 1);
}

#[test]
fn an_unprojected_group_keeps_the_ordinary_variable_order() {
    let mut graph = lines(1024);
    graph
        .apply_delta_nquads("<urn:b> <urn:end> <urn:orphan> .", "")
        .unwrap();
    let GraphPattern::Project { inner, .. } = algebra("SELECT * { ?x :p+ ?y . :b :end ?y }") else {
        unreachable!()
    };
    let run = || bag(eval_select(&graph, &inner).unwrap());
    reset();
    assert_eq!(run(), ordinary(run));
    assert_eq!(COMPLETED.get(), 0);
}

#[test]
fn an_ordered_cut_or_an_inner_slice_keeps_the_input_order() {
    let graph = lines(1024);
    for text in [
        "SELECT ?y { ?x :p* ?y . :a :start ?x } ORDER BY ?x LIMIT 1",
        "SELECT ?y { ?x :p* ?y . :a :start ?x } ORDER BY ?x OFFSET 1",
        "SELECT * { { SELECT ?y { ?x :p* ?y . :a :start ?x } LIMIT 1 } ?y :label ?n }",
    ] {
        compare(&graph, text, false);
        assert_eq!(COMPLETED.get(), 0, "{text}");
    }
}

#[test]
fn a_repeated_endpoint_can_use_the_shorter_reverse_range() {
    let mut ttl = String::from(":hub :p :a . :a :p :hub .\n");
    for i in 0..512 {
        writeln!(ttl, ":hub :p :n{i} .").unwrap();
    }
    let q = "SELECT * { VALUES ?x { :hub } ?x :p+ ?x }";
    assert_eq!(compare(&load(&ttl), q, true), 1);
    assert_eq!(TURNS.take(), [(false, 256)]);
    assert_eq!(READS.get(), 2);
}

#[test]
fn one_key_with_half_the_matches_does_not_justify_a_probe() {
    let mut ttl = String::new();
    for i in 0..1024 {
        writeln!(ttl, ":a :p :n{i} . :b :p :n{i} .").unwrap();
    }
    let q = "SELECT * { ?x (:p|:missing) ?y . VALUES ?x { :a } }";
    assert_eq!(compare(&load(&ttl), q, false), 1024);
    assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 0));
    assert!(TURNS.with_borrow(Vec::is_empty));
}

#[test]
fn a_capped_path_reports_which_keys_it_used_once() {
    let graph = lines(2048);
    let q = "PREFIX : <urn:> ASK { ?x :name ?n . ?x :p? ?y }";
    let plan = crate::explain_analyze(&graph, q).unwrap();
    let (dry, actual) = plan.split_once("Execution trace").unwrap();
    assert!(dry.contains("capped left first"), "{dry}");
    assert_eq!(actual.matches("PropertyPath").count(), 1, "{actual}");
    assert!(actual.contains("from ?x after outer keys"), "{actual}");
    #[cfg(feature = "explain-json")]
    {
        let dry = crate::explain_plan(&graph, q).unwrap();
        assert!(
            dry.children[0].operator.contains("capped left first"),
            "{dry:?}"
        );
        let actual = crate::explain_plan_analyze(&graph, q).unwrap();
        assert!(
            actual.operator.contains("from ?x after outer keys"),
            "{actual:?}"
        );
    }
}

#[test]
fn a_capped_group_without_a_first_block_explains_the_whole_group() {
    let graph = lines(1024);
    // The leftmost operand offers no first rows, so the cap has no effect.
    for body in [
        "?x :p+ ?y . ?y :label* ?z . :b :end ?y",
        "VALUES ?x { :x7 :x8 } ?x :p+ ?y . ?y :label ?z",
    ] {
        for q in [
            format!("{PREFIX}SELECT * {{ {body} }} LIMIT 5"),
            format!("{PREFIX}ASK {{ {body} }}"),
        ] {
            reset();
            let plan = crate::explain_analyze(&graph, &q).unwrap();
            assert_eq!((COMPLETED.get(), ABANDONED.get()), (1, 0), "{plan}");
            let (dry, actual) = plan.split_once("Execution trace").unwrap();
            let label = |text: &str| {
                let at = text.find("Join (path group, input order").unwrap();
                text[at..].split(')').next().unwrap().to_owned()
            };
            assert_eq!(label(dry), label(actual), "{plan}");
            #[cfg(feature = "explain-json")]
            {
                let plan = format!("{:?}", crate::explain_plan(&graph, &q).unwrap());
                assert_eq!(label(&plan), label(actual), "{plan}");
            }
        }
    }
}

#[test]
fn an_ordinary_plan_can_intern_an_absent_or_predicate_only_constant() {
    let graph = load(":x :p :y . :y :q :z .");
    for value in [":absent", ":q"] {
        let q = format!("SELECT * {{ VALUES ?x {{ {value} }} ?x :p* {value} }}");
        assert_eq!(compare(&graph, &q, true), 1);
        assert_eq!(ABANDONED.get(), 1);
        assert!(TURNS.with_borrow(Vec::is_empty));
    }
}

#[test]
fn only_known_values_prove_a_bound_for_the_ordinary_intermediates() {
    let graph = lines(1024);
    for (input, completed) in [
        ("VALUES ?x { :x7 }", 1),
        ("VALUES ?x { :x7 :absent }", 0),
        ("{ BIND(:x7 AS ?x) }", 0),
        (":a :start ?x . ?y :label ?v", 0),
    ] {
        let query = prepare(&format!("SELECT * {{ ?x (:p|:missing) ?y . {input} }}"));
        for (limit, _) in caps(1024) {
            let run =
                || crate::query_prepared_with_budget_detailed(&graph, &query, &limit).map(bag);
            let expected = ordinary(run);
            reset();
            assert_eq!(run(), expected, "{input}");
            assert_eq!(COMPLETED.get(), completed, "{input}");
            assert_eq!(ABANDONED.get(), 0);
        }
    }
}

#[test]
fn a_cancelled_scan_with_no_matches_propagates_the_error() {
    let mut ttl = String::new();
    for i in 0..8192 {
        writeln!(ttl, ":hub :p :n{i} .").unwrap();
    }
    let graph = load(&ttl);
    let q = prepare("SELECT * { ?s !:p ?o . VALUES ?s { :hub } }");
    // Find a poll after the first rejected batch, independent of the number
    // of checks made while setting up the query.
    for skip in 0..40 {
        reset();
        budget::RESTARTS.set(0);
        let result = bind_join_run_grouping::cancel_at(0..1, skip, |b| {
            crate::query_prepared_with_budget_detailed(&graph, &q, b).map(bag)
        });
        if READS.get() > 0 && ABANDONED.get() == 0 {
            assert_eq!(
                result,
                Err(QueryFailure::Budget(crate::BudgetExceeded::Cancelled))
            );
            assert_eq!(COMPLETED.get(), 0);
            assert_eq!(budget::RESTARTS.take(), 0);
            return;
        }
    }
    panic!("no cancellation poll within the rejected scan");
}

#[test]
fn a_wide_range_is_charged_before_emitting_its_rows() {
    use path_walk::{Stop, Work};
    let mut ttl = String::new();
    for i in 0..1024 {
        writeln!(ttl, ":hub :p :n{i} .").unwrap();
    }
    let graph = load(&ttl);
    let hub = node(&graph, "hub");
    for (limit, reason) in caps(31) {
        reset();
        budget::with_budget(&limit, || {
            let result = walk(&graph, &mut Work::new(usize::MAX), &[hub], &plus("p"));
            assert!(matches!(result, Err(Stop::Error(_))));
            assert_eq!(budget::failure(), Some(QueryFailure::Budget(reason)));
            assert!(READS.get() < 1024);
        });
    }
}

#[test]
fn filters_remain_scoped_and_graph_estimates_follow_the_active_graph() {
    let mut graph = Graph::new();
    let named = Term::NamedNode(oxrdf::NamedNode::new_unchecked("urn:g"));
    graph
        .add_named(named, lines(1024).into_compressed())
        .unwrap();
    for name in [":g", "?g"] {
        let q = format!(
            "SELECT * {{ GRAPH {name} {{ ?x :p+ ?y . {{ :a :start ?x FILTER(isIRI(?x)) }} }} }}"
        );
        assert_eq!(compare(&graph, &q, false), 1);
        assert_eq!(COMPLETED.get(), 1);
        let plan = crate::explain_analyze(&graph, &format!("{PREFIX}{q}")).unwrap();
        let (dry, actual) = plan.split_once("Execution trace").unwrap();
        assert_eq!(dry.contains("input order 2, 1"), name == ":g", "{dry}");
        let deferred = "Join (graph-specific plan deferred until execution)";
        assert_eq!(dry.contains(deferred), name == "?g", "{dry}");
        assert!(!dry.contains("hash/merge"), "{dry}");
        #[cfg(feature = "explain-json")]
        {
            let plan = crate::explain_plan(&graph, &format!("{PREFIX}{q}")).unwrap();
            let join = &plan.children[0].children[0].operator;
            assert_eq!(join == deferred, name == "?g", "{plan:?}");
        }
        assert!(actual.contains("input order 2, 1"), "{actual}");
    }
    let text =
        "PREFIX : <urn:> SELECT * { GRAPH :g { ?x :p+ ?y . :a :start ?x } BIND(RAND() AS ?r) }";
    assert!(!crate::explain(&graph, text).unwrap().contains("path group"));
}

#[test]
fn abandoning_a_group_removes_speculatively_interned_terms() {
    let g = load(":x :p :y .");
    let q = algebra(
        "SELECT * { VALUES ?s { :first :second } ?x :p* ?y . VALUES (?x ?v) { (UNDEF :last) } }",
    );
    // Keep byte accounting active without excluding operands with local terms.
    let limits = QueryBudget {
        max_bytes: Some(usize::MAX),
        ..Default::default()
    };
    let run = |optimize| {
        budget::with_budget(&limits, || {
            let mut local = LocalVocab::for_dataset(&g);
            local.intern(Term::NamedNode(oxrdf::NamedNode::new_unchecked(
                "urn:prior",
            )));
            local.path_groups = optimize;
            let prior = budget::byte_savepoint();
            let result = eval_query_root(&g, &mut local, &q).unwrap();
            let charged = budget::byte_savepoint();
            assert_ne!(charged, prior);
            (local.terms, local.ids, result.rows.len(), charged)
        })
    };
    let expected = run(false);
    reset();
    FORCE.set(true);
    let actual = run(true);
    FORCE.set(false);
    assert_eq!(ABANDONED.get(), 1);
    assert_eq!(actual, expected);
}

#[test]
fn a_failed_capped_walk_replays_one_ordinary_path() {
    let mut ttl = String::from(":a :start :hub .\n");
    for i in 0..2048 {
        writeln!(ttl, ":hub :p :n{i} .").unwrap();
    }
    let graph = load(&ttl);
    let q = "PREFIX : <urn:> ASK { :a :start ?x . ?x :p? ?y }";
    reset();
    let plan = crate::explain_analyze(&graph, q).unwrap();
    assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 1));
    let (_, actual) = plan.split_once("Execution trace").unwrap();
    assert_eq!(actual.matches("PropertyPath").count(), 1, "{actual}");
    assert!(!actual.contains("from ?x"), "{actual}");
}

#[test]
fn row_and_byte_boundaries_match_across_nested_path_operators() {
    let graph = load(":a :p :b, :c ; :q :a . :b :p :c . :c :p :a . :x :start :a . :y :end :c .");
    for path in [":p?", ":p+", "(:p|:p)", "(:p/:q)|:p", "(:p|^:q)*", "!:q"] {
        for body in [
            format!("?x {path} ?y . :x :start ?x"),
            format!("?x {path} ?y . :x :start ?x . :y :end ?y"),
            format!("?x {path} ?x . VALUES ?x {{ :a :b :b }}"),
        ] {
            let q = prepare(&format!("SELECT * {{ {body} }}"));
            let mut used = false;
            for limit in [1, 2, 3, 4, 5, 8, 12, 16, 32, 64, 128, 512] {
                for (b, reason) in caps(limit) {
                    let run =
                        || crate::query_prepared_with_budget_detailed(&graph, &q, &b).map(bag);
                    let expected = ordinary(run);
                    reset();
                    FORCE.set(true);
                    let actual = run();
                    FORCE.set(false);
                    assert_eq!(actual, expected, "{body} at {limit} ({reason})");
                    used |= COMPLETED.get() > 0;
                }
            }
            assert!(used, "no bounded plan for {body}");
        }
    }
}

#[test]
fn the_written_order_gets_credit_for_small_iri_substitutions() {
    let graph = lines(1024);
    let q = "SELECT * { VALUES ?x { :x7 :x7 :x8 } ?x :p+ ?y }";
    let prepared = prepare(q);
    let expected = ordinary(|| bag(crate::query_prepared(&graph, &prepared).unwrap()));
    reset();
    sip::reset_stats();
    assert_eq!(
        bag(crate::query_prepared(&graph, &prepared).unwrap()),
        expected
    );
    assert!(sip::stats().0);
    assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 0));
    for text in [
        "SELECT * { VALUES ?x { :x7 :x7 :x8 } ?x :p? ?y }",
        "SELECT * { VALUES ?n { 7 7 8 } ?x :name+ ?n }",
    ] {
        assert!(compare(&graph, text, false) >= 3);
        assert_eq!(COMPLETED.get(), 1, "{text}");
    }
}

#[test]
fn a_pair_charge_restarts_the_query_at_the_ordinary_column_width() {
    let g = load(":a :p :a . :b :p :b . :c :p :c .");
    let q = prepare("SELECT * { VALUES ?x { :a :b :c } ?x (:p|:missing) ?x }");
    let limit = QueryBudget {
        max_bytes: Some(3 * budget::BYTES_PER_ID),
        ..Default::default()
    };
    let run = || crate::query_prepared_with_budget_detailed(&g, &q, &limit).map(bag);
    let expected = ordinary(run).unwrap();
    reset();
    budget::RESTARTS.set(0);
    FORCE.set(true);
    let actual = run();
    FORCE.set(false);
    assert_eq!(actual, Ok(expected));
    assert!(!TURNS.with_borrow(Vec::is_empty));
    assert_eq!((COMPLETED.get(), ABANDONED.get()), (0, 0));
    assert_eq!(budget::RESTARTS.take(), 1);
}

#[test]
fn a_subquery_path_does_not_qualify_a_join_outside_the_projection() {
    let graph = load(":a :p :b . :b :p :c .");
    let q = "SELECT * { ?a :p ?x . { SELECT ?x ?y { VALUES ?x { :b } ?x :p* ?y } } }";
    assert_eq!(compare(&graph, q, true), 2);
    assert_eq!(COMPLETED.get(), 1);
    assert_eq!(TURNS.take(), [(true, usize::MAX)]);
}

#[test]
fn an_existing_failure_cannot_be_reclassified_as_a_fast_plan_failure() {
    let g = lines(1024);
    let GraphPattern::Project { inner, .. } =
        algebra("SELECT * { ?x (:p|:missing) ?y . :a :start ?x }")
    else {
        unreachable!()
    };
    let mut local = LocalVocab::for_dataset(&g);
    local.path_groups = true;
    let (limit, reason) = &caps(1024)[0];
    budget::RESTARTS.set(0);
    budget::with_query_budget(limit, crate::EbvSemantics::Rec2013, true, || {
        assert!(budget::check(1025).is_err());
        let first = budget::check(0).unwrap_err();
        let error = path_group::try_group(&g, &mut local, &inner, None).err();
        assert_eq!(error, Some(first));
        assert_eq!(budget::failure(), Some(QueryFailure::Budget(*reason)));
    });
    assert_eq!(budget::RESTARTS.take(), 0);
}
