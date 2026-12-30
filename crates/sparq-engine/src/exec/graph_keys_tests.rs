use super::graph_keys::{KEYED, LISTED, VISITED};
use super::restrict::ALWAYS;
use super::restrict_tests::{check, Random, PREFIX};
use super::*;
use crate::QueryBudget;
use oxrdf::NamedNode;
use std::fmt::Write;

const GRAPHS: usize = 7;

/// Graphs over the same few nodes, and triples about the graphs. One graph has
/// a blank node as its name, and two have the same name if one is `repeated`.
pub(super) fn graphs(seed: u64, repeated: bool) -> Graph {
    let mut random = Random::new(seed);
    let mut trig = PREFIX.to_owned();
    for i in 0..120 {
        let object = match random.below(5) {
            0 => random
                .pick(&["1", "1.0", "\"x\"", "_:b0", ":g1"])
                .to_owned(),
            _ => format!(":n{}", random.below(6)),
        };
        let subject = match random.below(8) {
            0 => format!(":g{}", random.below(GRAPHS)),
            _ => format!(":n{}", random.below(6)),
        };
        let triple = format!("{subject} :p{} {object} .", random.below(3));
        match i % 8 {
            0 | 1 => writeln!(trig, "{triple}"),
            2 => writeln!(trig, "GRAPH _:b0 {{ {triple} }}"),
            _ => writeln!(trig, "GRAPH :g{} {{ {triple} }}", random.below(GRAPHS - 1)),
        }
        .unwrap();
    }
    let mut dataset = Graph::load_dataset(&trig, "trig").unwrap();
    if !repeated {
        return dataset;
    }
    let again = "<http://ex/n1> <http://ex/p1> <http://ex/n2>, <http://ex/n9> .";
    let name = NamedNode::new_unchecked("http://ex/g1");
    let again = Graph::load_str(again, "turtle").unwrap();
    dataset.add_named(name.into(), again).unwrap();
    dataset
}

/// The solutions that a GRAPH pattern can start from.
const KNOWN: &[&str] = &[
    "VALUES ?g { :g0 :g1 :none }",
    "VALUES (?g ?a) { (:g0 :n1) (:g1 :n2) (:g1 :n1) (:g3 :n1) }",
    "VALUES (?g ?a) { (:g0 :n1) (UNDEF :n2) }",
    "VALUES (?a ?b) { (:n1 UNDEF) (:n2 :n3) (:g1 1) }",
    "BIND(:g1 AS ?g)",
    "BIND(\"no graph\" AS ?g)",
    "BIND(:none AS ?a)",
    "?g :p0 ?x .",
    "?x :p1 ?g .",
    "?g :p0 ?a .",
    "?a :p2 ?c .",
    "GRAPH :g2 { ?g ?p ?x }",
    "GRAPH ?x { ?a :p0 :n1 }",
];

const NAMES: &[&str] = &["?g", "?g", "?g", "?a", ":g1", ":none"];

const INNER: &[&str] = &[
    "?a :p1 ?b",
    "?a :p1 ?b ; :p2 ?c",
    "?g :p0 ?b",
    "?a ?p ?g",
    "{ ?a :p1 ?b } UNION { ?b :p2 ?a }",
    "?a :p1 ?b OPTIONAL { ?b :p2 ?c }",
    "?a :p1 ?b MINUS { ?a :p2 ?b }",
    "?a :p1 ?b FILTER(?b != :n1)",
    "?a :p1 ?b FILTER(?b IN (:n1, :n2))",
    "?a :p1 ?b BIND(:none AS ?c)",
    "BIND(:none AS ?a)",
    "VALUES ?a { :n1 :none } ?b ?p ?a",
    "SELECT ?a (COUNT(*) AS ?n) { ?a :p1 ?b } GROUP BY ?a",
    "SELECT ?a { ?a :p1 ?b }",
    "SELECT ?b { ?a :p1 ?b } LIMIT 100",
    "?a :p1/:p2 ?b",
    "?a :p1+ ?b",
    "GRAPH ?h { ?a :p1 ?b }",
    "",
];

const SHAPES: &[&str] = &[
    "K G",
    "G { K }",
    "K OPTIONAL { G }",
    "K MINUS { G }",
    "K { G } UNION { ?a :p0 ?b }",
    "K FILTER EXISTS { G }",
    "K FILTER NOT EXISTS { G }",
    "G FILTER(?g IN (:g1, :g3, :none))",
    "G FILTER(?g = :g1 || :g0 = ?g)",
    "G FILTER(?a IN (:n1, :n3))",
    "K G FILTER(?a = :n1)",
];

/// The shape with its known part `K` and its GRAPH pattern `G`.
fn fill(shape: &str, known: &str, operand: &str) -> String {
    let words = shape.split(' ').map(|word| match word {
        "K" => known,
        "G" => operand,
        _ => word,
    });
    words.collect::<Vec<_>>().join(" ")
}

#[test]
fn known_keys_do_not_change_the_answer() {
    let var = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let (seed, count) = (var("GRAPHS_SEED", 1), var("GRAPHS", 3000));
    let mut random = Random::new(seed);
    let (mut listed, mut keyed) = (0, 0);
    let mut data = graphs(seed, true);
    for i in 0..count {
        if i % 50 == 0 {
            data = graphs(seed + i, true);
        }
        let operand = format!("GRAPH {} {{ {} }}", random.pick(NAMES), random.pick(INNER));
        let q = fill(random.pick(SHAPES), random.pick(KNOWN), &operand);
        let from = match random.below(5) {
            0 => "FROM :none FROM NAMED :g1 FROM NAMED :g2",
            _ => "",
        };
        ALWAYS.set(random.below(4) > 0);
        LISTED.set(0);
        KEYED.set(0);
        check(&data, &format!("SELECT * {from} {{ {q} }}"));
        listed += usize::from(LISTED.get() > 0);
        keyed += usize::from(KEYED.get() > 0);
        ALWAYS.set(false);
    }
    println!("{listed} queries with known graphs, {keyed} with keys in a graph, of {count}");
    assert!(listed as u64 * 4 > count && keyed as u64 * 6 > count);
}

#[test]
fn a_view_hides_known_graphs() {
    let visible =
        [":g1", ":g3"].map(|g| Term::from(NamedNode::new_unchecked(g.replace(':', "http://ex/"))));
    ALWAYS.set(true);
    LISTED.set(0);
    KEYED.set(0);
    for seed in 0..4 {
        let data = graphs(seed, true);
        let mut rest = data.fork();
        rest.retain_named(|name, _| visible.contains(name)).unwrap();
        let view = crate::DatasetView {
            base: &data,
            named: std::sync::Arc::new(visible.iter().cloned().collect()),
            default: crate::DefaultGraphMode::StoreDefault,
        };
        for known in KNOWN {
            for name in ["?g", ":g0", ":g1"] {
                for shape in ["K G", "G { K }", "K FILTER EXISTS { G }"] {
                    let q = fill(shape, known, &format!("GRAPH {name} {{ ?a ?p ?b }}"));
                    let q = format!("SELECT * {{ {q} }}");
                    let hidden = crate::with_view(&view, || check(&data, &q));
                    assert_eq!(hidden.0, check(&rest, &q).0, "{q}");
                }
            }
        }
    }
    ALWAYS.set(false);
    assert!(LISTED.get() > 100 && KEYED.get() > 100);
}

/// 60 graphs with 50 subjects each, or 3 with 1000 each, and a description of
/// every graph and subject.
fn described(count: usize) -> Graph {
    let mut trig = PREFIX.to_owned();
    for g in 0..count {
        writeln!(trig, ":g{g} :label \"graph {g}\" ; :kind :k{} .", g % 20).unwrap();
        writeln!(trig, "GRAPH :g{g} {{").unwrap();
        for i in (g..3000).step_by(count) {
            writeln!(trig, ":s{i} :p :s{} ; :q \"q{i}\" .", i * 7 % 3000).unwrap();
        }
        writeln!(trig, "}}").unwrap();
    }
    for i in 0..3000 {
        writeln!(trig, ":s{i} :name \"name {i}\" .").unwrap();
    }
    Graph::load_dataset(&trig, "trig").unwrap()
}

#[test]
fn only_the_known_graphs_are_visited() {
    let data = described(60);
    for (q, visited) in [
        ("VALUES ?g { :g1 :g5 :none } GRAPH ?g { ?s :p ?o }", 2),
        ("GRAPH ?g { ?s :p ?o } VALUES ?g { :g1 :g5 :none }", 2),
        ("GRAPH ?g { ?s :p ?o } FILTER(?g IN (:g1, :g5, :none))", 2),
        ("GRAPH ?g { ?s :p ?o } FILTER(?g = :g1)", 1),
        ("GRAPH ?g { ?s :p ?o } FILTER(?g = :none)", 0),
        ("?g :label \"graph 7\" GRAPH ?g { ?s :p ?o }", 1),
        (
            "?g :label \"graph 7\" OPTIONAL { GRAPH ?g { ?s :p ?o } }",
            1,
        ),
        ("?g :label \"graph 7\" MINUS { GRAPH ?g { ?s :p ?o } }", 1),
        ("?g :kind :k7 FILTER EXISTS { GRAPH ?g { ?s :p ?o } }", 3),
        // The description comes last, but reads less.
        ("GRAPH ?g { ?s :p ?o } ?g :label \"graph 7\"", 1),
        ("GRAPH ?g { ?s :p ?o } ?g :kind :k7", 3),
        // All of these need every graph.
        ("GRAPH ?g { ?s :p ?o }", 60),
        ("?g :kind ?k GRAPH ?g { ?s :p ?o }", 60),
        ("GRAPH ?g { ?s :p ?o } FILTER(?g != :g1)", 60),
        (
            "VALUES (?g ?s) { (:g1 :s1) (UNDEF :s2) } GRAPH ?g { ?s :p ?o }",
            60,
        ),
    ] {
        check(&data, &format!("SELECT * {{ {q} }}"));
        VISITED.set(0);
        crate::query(&data, &format!("{PREFIX}SELECT * {{ {q} }}")).unwrap();
        assert_eq!(VISITED.get(), visited, "{q}");
    }
}

/// Limits on the evaluation, and answers in a fixed order, keep the plan.
#[test]
fn a_fixed_plan_visits_every_graph() {
    let data = described(60);
    let run = |q: &str, budget: QueryBudget| {
        VISITED.set(0);
        crate::query_with_budget(&data, &format!("{PREFIX}SELECT * {{ {q} }}"), &budget).unwrap();
        VISITED.get()
    };
    for q in [
        "?g :label \"graph 7\" GRAPH ?g { ?s :p ?o }",
        "GRAPH ?g { ?s :p ?o } ?g :label \"graph 7\"",
    ] {
        assert_eq!(run(q, QueryBudget::unlimited()), 1, "{q}");
        let strict_numeric_capacity = true;
        let strict = QueryBudget {
            strict_numeric_capacity,
            ..QueryBudget::unlimited()
        };
        assert_eq!(run(q, strict), 60, "{q}");
    }
}

/// A key has another ID in each graph, and is looked up only in large graphs.
#[test]
fn patterns_in_large_graphs_start_from_the_keys() {
    let (large, small) = (described(3), described(60));
    for (q, keyed) in [
        ("?s :name \"name 77\" GRAPH ?g { ?s :p ?o }", 3),
        ("GRAPH ?g { ?s :p ?o } ?s :name \"name 77\"", 3),
        ("?s :name \"name 77\" GRAPH ?g { ?s :p ?o ; :q ?q }", 3),
        ("VALUES ?s { :s1 :none } GRAPH ?g { ?s :p ?o }", 3),
        ("VALUES ?s { :s1 :none } GRAPH :g1 { ?s :p ?o }", 1),
        (
            "VALUES (?g ?s) { (:g1 :s1) (:g2 :s2) (:g1 :s3) } GRAPH ?g { ?s :p ?o }",
            2,
        ),
        (
            "{ GRAPH ?g { ?s :p ?o } FILTER(?s IN (:s1, :s2)) } UNION {}",
            3,
        ),
        ("?s :name \"name 77\" OPTIONAL { GRAPH ?g { ?s :p ?o } }", 3),
        ("?s :name ?n GRAPH ?g { ?s :p ?o }", 0),
        ("?g :label \"graph 1\" GRAPH ?g { ?s :p ?o }", 0),
    ] {
        for (data, keyed) in [(&large, keyed), (&small, 0)] {
            check(data, &format!("SELECT * {{ {q} }}"));
            KEYED.set(0);
            crate::query(data, &format!("{PREFIX}SELECT * {{ {q} }}")).unwrap();
            assert_eq!(KEYED.get(), keyed, "{q}");
        }
    }
}
