//! The exact centralities against their definitions, computed the slow way on small random graphs
//! with edges in both directions and self-loops.
#![cfg(feature = "centrality-extended")]

use sparq_algos::{betweenness_centrality, closeness_centrality, core_number, NodeGraph};
use sparq_core::Graph;

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

/// Up to `nodes` nodes with `edges` random edges. The first nodes have more edges than the rest.
fn random_graph(random: &mut Random, nodes: usize, edges: usize) -> NodeGraph {
    let mut triples = String::new();
    for _ in 0..edges {
        let source = random.below(nodes);
        let target = random.below(nodes) * random.below(nodes) / nodes;
        triples += &format!("<http://e/{source}> <http://e/p> <http://e/{target}> .\n");
    }
    NodeGraph::build(&Graph::load_str(&triples, "nt").unwrap())
}

/// Which nodes are connected, in either direction. No node is connected to itself.
fn connections(graph: &NodeGraph) -> Vec<Vec<bool>> {
    let mut connected = vec![vec![false; graph.len()]; graph.len()];
    let edges = |source| {
        graph
            .out_neighbors(source)
            .iter()
            .map(move |&target| (source, target))
    };
    for (source, target) in (0..graph.len()).flat_map(edges) {
        let target = target as usize;
        connected[source][target] = source != target;
        connected[target][source] = source != target;
    }
    connected
}

/// The length of the shortest path between any two nodes, and how many there are of it.
fn shortest_paths(connected: &[Vec<bool>]) -> Vec<Vec<Option<(usize, f64)>>> {
    let nodes = connected.len();
    let mut paths = vec![vec![None; nodes]; nodes];
    for (source, paths) in paths.iter_mut().enumerate() {
        // The number of walks of each length. The first ones to reach a node are its paths.
        let mut walks = vec![0.0; nodes];
        walks[source] = 1.0;
        for length in 0..nodes {
            for (path, &count) in paths.iter_mut().zip(&walks) {
                if path.is_none() && count > 0.0 {
                    *path = Some((length, count));
                }
            }
            walks = (0..nodes)
                .map(|to| {
                    (0..nodes)
                        .filter(|&from| connected[from][to])
                        .map(|from| walks[from])
                        .sum()
                })
                .collect();
        }
    }
    paths
}

fn assert_close(actual: &[f64], expected: &[f64], graph: &[Vec<bool>]) {
    let close = |(a, e): (&f64, &f64)| (a - e).abs() < 1e-9;
    assert!(
        actual.len() == expected.len() && actual.iter().zip(expected).all(close),
        "{actual:?} instead of {expected:?} for {graph:?}"
    );
}

#[test]
fn betweenness_is_the_share_of_the_shortest_paths_through_a_node() {
    let mut random = Random(0xBE7);
    for _ in 0..500 {
        let (nodes, edges) = (2 + random.below(9), random.below(24));
        let graph = random_graph(&mut random, nodes, edges);
        let connected = connections(&graph);
        let paths = shortest_paths(&connected);
        let mut expected = vec![0.0; graph.len()];
        for from in 0..graph.len() {
            for to in 0..from {
                let Some((length, count)) = paths[from][to] else {
                    continue;
                };
                for (node, score) in expected.iter_mut().enumerate() {
                    if let (Some((before, a)), Some((after, b))) =
                        (paths[from][node], paths[node][to])
                    {
                        if node != from && node != to && before + after == length {
                            *score += a * b / count;
                        }
                    }
                }
            }
        }
        assert_close(&betweenness_centrality(&graph), &expected, &connected);
    }
}

#[test]
fn closeness_is_the_mean_inverse_distance() {
    let mut random = Random(0xC105E);
    for _ in 0..500 {
        let (nodes, edges) = (2 + random.below(9), random.below(24));
        let graph = random_graph(&mut random, nodes, edges);
        let connected = connections(&graph);
        let others = graph.len().saturating_sub(1).max(1) as f64;
        let expected: Vec<f64> = shortest_paths(&connected)
            .iter()
            .map(|paths| {
                let distances = paths.iter().flatten().map(|&(length, _)| length);
                distances
                    .filter(|&length| length > 0)
                    .map(|length| 1.0 / length as f64)
                    .sum::<f64>()
                    / others
            })
            .collect();
        assert_close(&closeness_centrality(&graph), &expected, &connected);
    }
}

#[test]
fn a_core_number_is_the_last_k_whose_core_holds_the_node() {
    let mut random = Random(0xC04E);
    let mut highest = 0;
    for _ in 0..500 {
        let (nodes, edges) = (2 + random.below(14), random.below(60));
        let graph = random_graph(&mut random, nodes, edges);
        let connected = connections(&graph);
        let mut expected = vec![0; graph.len()];
        let mut left = vec![true; graph.len()];
        for k in 1..=graph.len() {
            // Take away every node with fewer than `k` connections until none is left.
            while let Some(node) = (0..graph.len()).find(|&node| {
                left[node]
                    && (0..graph.len())
                        .filter(|&n| left[n] && connected[node][n])
                        .count()
                        < k
            }) {
                left[node] = false;
            }
            for node in (0..graph.len()).filter(|&node| left[node]) {
                expected[node] = k;
                highest = highest.max(k);
            }
        }
        assert_eq!(core_number(&graph), expected, "{connected:?}");
    }
    assert!(highest >= 4, "the densest core has only {highest}");
}
