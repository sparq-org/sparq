use super::super::bounded_tests::{plaintext_bounded, predicated_edges};
use super::super::eval_bounded_path_hidden;
use super::*;
use crate::randomness::test_sources::RecordingSource;
use crate::shared_table::{CircuitStep, MAX_TABLE_ROWS};
use std::collections::BTreeSet;

const P: &str = "http://ex/p";
const Q: &str = "http://ex/q";
const NODES: [&str; 5] = [
    "http://ex/a",
    "http://ex/bb",
    "http://ex/ccc",
    "http://ex/d",
    "http://ex/e",
];

type Triple = (&'static str, &'static str, &'static str);

fn as_set(result: &PartialResult) -> BTreeSet<(String, String)> {
    let name = |term: &Option<Term>| match term {
        Some(Term::NamedNode(n)) => n.as_str().to_string(),
        other => panic!("not an IRI: {other:?}"),
    };
    let set: BTreeSet<_> = result
        .rows
        .iter()
        .map(|row| (name(&row[0]), name(&row[1])))
        .collect();
    assert_eq!(set.len(), result.rows.len(), "a pair appears twice");
    set
}

/// Small random graphs, with parallel edges, loops and edges of an unused predicate, against a
/// plaintext evaluation and against the existing operator.
#[test]
fn random_graphs_match_a_plaintext_evaluation() {
    let mut state = 0xC0FFEE_u64;
    let mut next = |m: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % m
    };
    let ranges = [
        (1, 1),
        (0, 1),
        (2, 2),
        (1, 2),
        (0, 2),
        (1, 3),
        (2, 4),
        (3, 3),
        (0, 4),
        (0, 0),
    ];
    for round in 0..30 {
        let (min, max) = ranges[round % ranges.len()];
        let alternatives: &[&str] = if next(2) == 0 { &[P] } else { &[P, Q] };
        let nodes = 2 + next(4);
        let triples: Vec<Triple> = (0..next(6))
            .map(|_| ([P, P, Q][next(3)], NODES[next(nodes)], NODES[next(nodes)]))
            .collect();
        let edges = predicated_edges(&triples);
        let form = HiddenBoundedPath::alternation(alternatives.iter().copied(), min, max);
        let backend = ShamirBackend::new_seeded([3, 5][round % 2], round as u64).unwrap();

        let expected = plaintext_bounded(&triples, alternatives, min, max);
        let hidden = expected.iter().filter(|(a, b)| min > 0 || a != b).count();
        // The smallest bound that fits, or one with room.
        let bound = hidden + next(2) * 3;
        let what = format!("round {round}: {triples:?} {alternatives:?} {{{min},{max}}}");
        let got = eval_bounded_path_fixed_schedule(&backend, &edges, &form, 20, bound)
            .unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(as_set(&got), expected, "{what}");
        let existing = eval_bounded_path_hidden(&backend, &edges, &form, 64).unwrap();
        assert_eq!(got.vars, existing.vars);
        assert_eq!(as_set(&existing), expected, "{what}");

        if hidden > 0 {
            let short = eval_bounded_path_fixed_schedule(&backend, &edges, &form, 20, hidden - 1);
            assert!(
                matches!(&short, Err(MpcError::Protocol(m)) if m.contains("public bound")),
                "{what}: a bound one too small gave {short:?}"
            );
        }
    }
}

/// Every length range on a line of four edges, where each length gives different pairs, and on
/// the line with a branch and a way back.
#[test]
fn every_length_range_matches_on_a_line_and_on_a_cycle() {
    let [a, b, c, d, e] = NODES;
    let line = vec![(P, a, b), (P, b, c), (P, c, d), (P, d, e)];
    let cycle = vec![(P, a, b), (P, b, c), (P, c, a), (P, b, d)];
    let backend = ShamirBackend::new_seeded(3, 0xF18).unwrap();
    for triples in [line, cycle] {
        let edges = predicated_edges(&triples);
        for max in 1..=5 {
            for min in 0..=max {
                let form = HiddenBoundedPath::range(P, min, max);
                let got = eval_bounded_path_fixed_schedule(&backend, &edges, &form, 20, 16);
                assert_eq!(
                    as_set(&got.unwrap()),
                    plaintext_bounded(&triples, &[P], min, max),
                    "{triples:?} {{{min},{max}}}"
                );
            }
        }
    }
}

/// Graphs of one public size run the same operations, whatever the number of distinct endpoint
/// pairs, of connected pairs and of chains. The existing operator does not have this property:
/// see `the_draw_method_count_projection_tracks_the_fold_count`.
#[test]
fn the_operations_do_not_depend_on_the_graph() {
    let [a, b, c, d, e] = NODES;
    let graphs: [[Triple; 4]; 5] = [
        [(P, a, b), (P, b, c), (P, c, d), (P, d, e)], // a line
        [(P, a, b), (P, c, d), (P, a, d), (P, c, b)], // no two edges join
        [(P, a, b), (P, a, b), (P, a, b), (P, a, b)], // one endpoint pair
        [(P, a, b), (P, b, a), (P, a, a), (P, b, b)], // everything joins
        [(P, a, a), (P, a, a), (P, a, a), (P, a, a)], // only a loop
    ];
    for (min, max) in [(0, 1), (1, 1), (2, 2), (1, 3), (0, 3), (3, 3)] {
        let form = HiddenBoundedPath::range(P, min, max);
        let mut results = BTreeSet::new();
        let mut trace = |triples: &[Triple; 4]| {
            let edges = predicated_edges(triples);
            let backend = ShamirBackend::new_seeded(3, 0xF17).unwrap();
            let mut source = RecordingSource::new(backend.dealer());
            let (steps, opened) = {
                let mut circuit = TableCircuit::through(&mut source).unwrap();
                results.insert(
                    connected_pairs(&mut circuit, &edges, &form, 20, 10)
                        .unwrap()
                        .len(),
                );
                (circuit.steps().to_vec(), circuit.opened.len())
            };
            let calls: Vec<(&str, usize)> = source.log.iter().map(|(m, v)| (*m, v.len())).collect();
            (steps, opened, calls)
        };
        let first = trace(&graphs[0]);
        // The slots are opened in one step at the end. Before that, only the overflow bit is.
        let opens = |s: &&CircuitStep| matches!(s, CircuitStep::Open(_));
        let pairs = if max == 1 { 4 } else { 16 };
        let limbs = 2 * pack_term(&predicated_edges(&graphs[0]).edges[0].subject.term, 20)
            .unwrap()
            .len();
        let mut expected = vec![CircuitStep::Open(10 * (1 + limbs))];
        if pairs > 10 {
            expected.insert(0, CircuitStep::Open(1));
        }
        assert_eq!(
            first.0.iter().filter(opens).copied().collect::<Vec<_>>(),
            expected
        );
        for graph in &graphs[1..] {
            assert_eq!(trace(graph), first, "{{{min},{max}}} {graph:?}");
        }
        // One shuffle, right before the slots are opened.
        let shuffled = |s: &CircuitStep| matches!(s, CircuitStep::Shuffle { .. });
        let steps = &first.0;
        assert_eq!(steps.iter().filter(|s| shuffled(s)).count(), 1);
        assert!(shuffled(&steps[steps.len() - 2]), "{steps:?}");
        assert!(
            results.len() > 1,
            "the graphs should differ in their results"
        );
    }
}

/// A reflexive pair of the declared domain is in the result once, also when the graph connects
/// that node to itself, and its term may be a literal.
#[test]
fn the_reflexive_pairs_come_from_the_declared_domain() {
    let [a, b, ..] = NODES;
    let literal = Term::Literal(oxrdf::Literal::new_simple_literal("x"));
    let edges = predicated_edges(&[(P, a, b), (P, b, a)]);
    let mut domain = edges.node_domain().unwrap().to_vec();
    domain.push(literal.clone());
    let edges = PredicatedEdges::new(edges.edges)
        .with_node_domain(domain)
        .unwrap();
    let backend = ShamirBackend::new_seeded(3, 5).unwrap();
    let form = HiddenBoundedPath::range(P, 0, 2);
    let got = eval_bounded_path_fixed_schedule(&backend, &edges, &form, 20, 2).unwrap();
    // (a,a), (b,b), ("x","x"), (a,b), (b,a)
    assert_eq!(got.rows.len(), 5);
    assert!(got
        .rows
        .contains(&vec![Some(literal.clone()), Some(literal)]));
}

#[test]
fn unsuitable_calls_are_refused_before_any_draw() {
    let [a, b, ..] = NODES;
    let edges = predicated_edges(&[(P, a, b)]);
    let without_domain = PredicatedEdges::new(edges.edges.clone());
    let side = MAX_TABLE_ROWS.isqrt();
    let many = |n: usize| predicated_edges(&vec![(P, a, b); n]);
    let range = |min, max| HiddenBoundedPath::range(P, min, max);
    let none: [&str; 0] = [];
    let cases = [
        (
            "no predicate",
            &edges,
            HiddenBoundedPath::alternation(none, 1, 1),
            20,
            4,
        ),
        ("min above max", &edges, range(2, 1), 20, 4),
        (
            "too many hops",
            &edges,
            range(1, super::super::MAX_HOP_COUNT + 1),
            20,
            4,
        ),
        ("no domain", &without_domain, range(0, 1), 20, 4),
        ("term too wide", &edges, range(1, 1), a.len(), 4),
        ("width over the cell cap", &edges, range(1, 1), 1000, 4),
        (
            "bound over the cap",
            &edges,
            range(1, 1),
            20,
            MAX_TABLE_ROWS + 1,
        ),
        ("too many pairs", &many(side + 1), range(1, 2), 20, 4),
        (
            "too many edges",
            &many(MAX_TABLE_ROWS + 1),
            range(1, 1),
            20,
            4,
        ),
        ("too much sorting", &many(side), range(1, 2), 400, 4),
    ];
    let many_parties = ShamirBackend::new_seeded(61, 1).unwrap();
    let backend = ShamirBackend::new_seeded(9, 1).unwrap();
    let cases = cases.iter().map(|case| (&backend, case));
    let too_much_output = (
        "output over the memory budget",
        &edges,
        range(1, 1),
        20,
        8192,
    );
    let cases = cases.chain([(&many_parties, &too_much_output)]);
    for (backend, (what, edges, form, term_bytes, bound)) in cases {
        let mut source = RecordingSource::new(backend.dealer());
        let mut circuit = TableCircuit::through(&mut source).unwrap();
        let result = connected_pairs(&mut circuit, edges, form, *term_bytes, *bound);
        assert!(
            matches!(result, Err(MpcError::Protocol(_))),
            "{what}: {result:?}"
        );
        assert!(source.log.is_empty(), "{what}: drew before refusing");
    }
    // The longest term of the edge.
    let exact = b.len() + "<>".len();
    assert!(eval_bounded_path_fixed_schedule(&backend, &edges, &range(1, 1), exact, 1).is_ok());
    assert!(
        eval_bounded_path_fixed_schedule(&backend, &edges, &range(1, 1), exact - 1, 1).is_err()
    );
}
