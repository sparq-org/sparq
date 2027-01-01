//! The ranges, tolerances and node kinds that the documentation of the default-feature
//! algorithms promises.

use oxrdf::Term;
use sparq_algos::{
    degree_centrality, degree_centrality_normalized, pagerank, Direction, NodeFilter, NodeGraph,
    PageRankConfig,
};
use sparq_core::Graph;

fn load(nt: &str) -> Graph {
    Graph::load_str(nt, "nt").expect("valid N-Triples fixture")
}

/// Every directed edge between `n` nodes, with or without the self-loops.
fn complete_graph(n: usize, self_loops: bool) -> NodeGraph {
    let mut nt = String::new();
    for a in 0..n {
        for b in 0..n {
            if a != b || self_loops {
                nt += &format!("<http://e/{a}> <http://p/k> <http://e/{b}> .\n");
            }
        }
    }
    NodeGraph::build(&load(&nt))
}

#[test]
fn normalized_degree_is_one_where_every_other_node_is_a_neighbour() {
    for self_loops in [false, true] {
        let graph = complete_graph(4, self_loops);
        for direction in [Direction::In, Direction::Out, Direction::Total] {
            assert_eq!(
                degree_centrality_normalized(&graph, direction),
                [1.0; 4],
                "{direction:?}, self-loops: {self_loops}"
            );
        }
        // The raw count keeps the self-loop, once per direction.
        let raw = 6 + 2 * usize::from(self_loops);
        assert_eq!(degree_centrality(&graph, Direction::Total), [raw; 4]);
    }
}

#[test]
fn normalized_total_degree_is_the_mean_of_both_directions() {
    // b points at itself and at c; a points at b and c.
    let graph = NodeGraph::build(&load(
        "<http://e/a> <http://p/k> <http://e/b> .\n\
         <http://e/a> <http://p/k> <http://e/c> .\n\
         <http://e/b> <http://p/k> <http://e/b> .\n\
         <http://e/b> <http://p/k> <http://e/c> .\n",
    ));
    let score = |direction| degree_centrality_normalized(&graph, direction);
    assert_eq!(score(Direction::In), [0.0, 0.5, 1.0]);
    assert_eq!(score(Direction::Out), [1.0, 0.5, 0.0]);
    assert_eq!(score(Direction::Total), [0.5, 0.5, 0.5]);
}

/// Rank flows back and forth between a and b, which is the slowest case for the power method:
/// each iteration takes away only the damping factor's share of the error.
#[test]
fn default_pagerank_reaches_its_tolerance_on_a_two_node_cycle() {
    let mut nt = String::from(
        "<http://e/a> <http://p/k> <http://e/b> .\n\
         <http://e/b> <http://p/k> <http://e/a> .\n",
    );
    for i in 0..50 {
        nt += &format!("<http://e/x{i}> <http://p/k> <http://e/a> .\n");
    }
    let graph = NodeGraph::build(&load(&nt));
    let config = PageRankConfig::default();
    let ranks = pagerank(&graph, config);
    let next = pagerank(
        &graph,
        PageRankConfig {
            max_iterations: 1_000,
            tolerance: 0.0,
            ..config
        },
    );
    // A change below the tolerance bounds the distance to the limit by d / (1 - d) times it.
    let bound = config.tolerance * config.damping / (1.0 - config.damping);
    let distance: f64 = ranks.iter().zip(&next).map(|(a, b)| (a - b).abs()).sum();
    assert!(distance <= bound, "{distance:e} is more than {bound:e}");
}

#[test]
fn a_triple_term_is_a_node_only_when_all_terms_are() {
    let graph = load(
        "<http://e/r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> \
         <<( <http://e/a> <http://p/k> <http://e/b> )>> .\n\
         <http://e/r> <http://p/source> <http://e/s> .\n",
    );
    let terms = |filter| -> Vec<Term> {
        let nodes = NodeGraph::build_with(&graph, filter);
        (0..nodes.len()).map(|i| nodes.term(&graph, i)).collect()
    };

    let entities = terms(NodeFilter::EntitiesOnly);
    assert_eq!(entities.len(), 2, "{entities:?}");
    assert!(entities
        .iter()
        .all(|term| matches!(term, Term::NamedNode(_))));

    let all = terms(NodeFilter::All);
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all.iter().any(|term| matches!(term, Term::Triple(_))));
}
