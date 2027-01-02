#![cfg(feature = "paths")]

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_engine::{enumerate_paths, Endpoint, PathMode, PathSolution, PathSpec, Via};
use std::collections::{BTreeMap, BTreeSet};

const EX: &str = "http://example/";

fn iri(local: &str) -> Term {
    Term::NamedNode(NamedNode::new(format!("{EX}{local}")).unwrap())
}

fn via() -> NamedNode {
    NamedNode::new(format!("{EX}p")).unwrap()
}

fn graph(edges: &[(&str, &str)]) -> Graph {
    let nt = edges
        .iter()
        .map(|(from, to)| format!("<{EX}{from}> <{EX}p> <{EX}{to}> .\n"))
        .collect::<String>();
    Graph::load_str(&nt, "ntriples").unwrap()
}

fn spec(mode: PathMode, start: &str, end: Option<&str>, max_length: Option<usize>) -> PathSpec {
    PathSpec {
        mode,
        cyclic: end.is_none(),
        start: Some(Endpoint::Node(iri(start))),
        end: end.map(|term| Endpoint::Node(iri(term))),
        via: Via::Predicate(via()),
        max_length,
    }
}

fn node_names(solution: &PathSolution) -> Vec<String> {
    solution
        .nodes
        .iter()
        .map(|term| {
            term.to_string()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .trim_start_matches(EX)
                .to_owned()
        })
        .collect()
}

#[test]
fn shortest_returns_both_diamond_paths() {
    let g = graph(&[("a", "b"), ("b", "d"), ("a", "c"), ("c", "d")]);
    let got = enumerate_paths(&g, &spec(PathMode::Shortest, "a", Some("d"), None)).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(
        got.iter().map(node_names).collect::<Vec<_>>(),
        vec![vec!["a", "b", "d"], vec!["a", "c", "d"]]
    );
    assert!(got
        .iter()
        .all(|path| path.nodes.len() == path.edges.len() + 1));
}

#[test]
fn shortest_cuts_long_route_but_all_includes_it() {
    let g = graph(&[
        ("a", "b"),
        ("b", "d"),
        ("a", "c"),
        ("c", "d"),
        ("a", "x"),
        ("x", "y"),
        ("y", "d"),
    ]);
    let shortest = enumerate_paths(&g, &spec(PathMode::Shortest, "a", Some("d"), None)).unwrap();
    assert_eq!(shortest.len(), 2);
    let all = enumerate_paths(&g, &spec(PathMode::All, "a", Some("d"), Some(3))).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(node_names(&all[2]), vec!["a", "x", "y", "d"]);
}

#[test]
fn cyclic_triangle_returns_to_start() {
    let g = graph(&[("a", "b"), ("b", "c"), ("c", "a")]);
    let got = enumerate_paths(&g, &spec(PathMode::Shortest, "a", None, None)).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(node_names(&got[0]), vec!["a", "b", "c", "a"]);
}

#[test]
fn all_without_max_length_errs() {
    let g = graph(&[("a", "b")]);
    let error = enumerate_paths(&g, &spec(PathMode::All, "a", Some("b"), None)).unwrap_err();
    assert_eq!(error, "PATHS ALL requires MAX LENGTH");
}

fn reference_paths(
    edges: &[(usize, usize)],
    mode: PathMode,
    maximum: usize,
) -> BTreeSet<Vec<usize>> {
    let mut adjacency: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let starts: BTreeSet<_> = edges.iter().map(|&(from, _)| from).collect();
    let ends: BTreeSet<_> = edges.iter().map(|&(_, to)| to).collect();
    for &(from, to) in edges {
        adjacency.entry(from).or_default().push(to);
    }
    for next in adjacency.values_mut() {
        next.sort_unstable();
        next.dedup();
    }

    fn visit(
        adjacency: &BTreeMap<usize, Vec<usize>>,
        end: usize,
        maximum: usize,
        path: &mut Vec<usize>,
        found: &mut Vec<Vec<usize>>,
    ) {
        if path.len() - 1 == maximum {
            return;
        }
        if let Some(nexts) = adjacency.get(path.last().unwrap()) {
            for &next in nexts {
                if next == end {
                    path.push(next);
                    found.push(path.clone());
                    path.pop();
                } else if !path.contains(&next) {
                    path.push(next);
                    visit(adjacency, end, maximum, path, found);
                    path.pop();
                }
            }
        }
    }

    let mut answer = BTreeSet::new();
    for &start in &starts {
        for &end in &ends {
            if start == end {
                continue;
            }
            let mut candidates = Vec::new();
            visit(&adjacency, end, maximum, &mut vec![start], &mut candidates);
            if mode == PathMode::Shortest {
                if let Some(minimum) = candidates.iter().map(Vec::len).min() {
                    candidates.retain(|path| path.len() == minimum);
                }
            }
            answer.extend(candidates);
        }
    }
    answer
}

#[test]
fn seeded_random_graph_agrees_with_recursive_reference() {
    let mut state = 0x5eed_cafe_u32;
    let mut edges = BTreeSet::new();
    while edges.len() < 40 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let from = (state as usize) % 20;
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let to = (state as usize) % 20;
        if from != to {
            edges.insert((from, to));
        }
    }
    let edges: Vec<_> = edges.into_iter().collect();
    let labels: Vec<_> = edges
        .iter()
        .map(|(from, to)| (format!("n{from}"), format!("n{to}")))
        .collect();
    let borrowed: Vec<_> = labels
        .iter()
        .map(|(from, to)| (from.as_str(), to.as_str()))
        .collect();
    let g = graph(&borrowed);

    for mode in [PathMode::Shortest, PathMode::All] {
        let request = PathSpec {
            mode,
            cyclic: false,
            start: None,
            end: None,
            via: Via::Predicate(via()),
            max_length: (mode == PathMode::All).then_some(4),
        };
        let got: BTreeSet<Vec<usize>> = enumerate_paths(&g, &request)
            .unwrap()
            .iter()
            .map(node_names)
            .map(|nodes| {
                nodes
                    .into_iter()
                    .map(|node| node.trim_start_matches('n').parse().unwrap())
                    .collect()
            })
            .collect();
        let expected = reference_paths(&edges, mode, if mode == PathMode::All { 4 } else { 20 });
        assert!(
            !expected.is_empty(),
            "seeded fixture must exercise successful paths"
        );
        assert_eq!(got, expected, "differential mismatch in {mode:?} mode");
    }
}

/// Every walk of 1 to `most` edges from `from`.
fn walks(edges: &[(usize, usize)], from: usize, most: usize) -> Vec<Vec<usize>> {
    let mut all = Vec::new();
    let mut last = vec![vec![from]];
    for _ in 0..most {
        last = last
            .iter()
            .flat_map(|walk| {
                let next = edges.iter().filter(|edge| edge.0 == walk[walk.len() - 1]);
                next.map(|edge| [&walk[..], &[edge.1]].concat())
            })
            .collect();
        all.extend(last.clone());
    }
    all
}

/// Paths are the walks that visit no node twice, but for the end of a cycle.
#[test]
fn paths_are_the_simple_walks_for_every_restriction() {
    let mut state = 7_u64;
    let mut below = |n: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % n
    };
    for _ in 0..150 {
        let size = 2 + below(4);
        let edges: BTreeSet<_> = (0..=below(8)).map(|_| (below(size), below(size))).collect();
        let edges: Vec<_> = edges.into_iter().collect();
        let names: Vec<_> = edges
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        let g = graph(
            &names
                .iter()
                .map(|(a, b)| (&a[..], &b[..]))
                .collect::<Vec<_>>(),
        );
        let mut endpoint = || (below(2) == 0).then(|| below(size));
        let (start, end) = (endpoint(), endpoint());
        for (mode, cyclic, most) in [
            (PathMode::Shortest, false, None),
            (PathMode::Shortest, true, None),
            (PathMode::Shortest, false, Some(2)),
            (PathMode::Shortest, true, Some(1)),
            (PathMode::All, false, Some(3)),
            (PathMode::All, true, Some(4)),
            (PathMode::All, false, Some(0)),
        ] {
            let mut expected = Vec::new();
            for from in (0..size).filter(|n| start.is_none_or(|start| start == *n)) {
                for to in
                    (0..size).filter(|n| end.is_none_or(|end| end == *n) && (*n == from) == cyclic)
                {
                    let mut simple = walks(&edges, from, most.unwrap_or(size));
                    simple.retain(|walk| {
                        let (last, before) = walk.split_last().unwrap();
                        let nodes: BTreeSet<_> = before.iter().collect();
                        *last == to
                            && nodes.len() == before.len()
                            && (cyclic || !nodes.contains(last))
                    });
                    let least = simple.iter().map(Vec::len).min();
                    simple.retain(|walk| mode == PathMode::All || Some(walk.len()) == least);
                    expected.extend(simple);
                }
            }
            expected.sort();
            let request = PathSpec {
                mode,
                cyclic,
                start: start.map(|n| Endpoint::Node(iri(&n.to_string()))),
                end: end.map(|n| Endpoint::Node(iri(&n.to_string()))),
                via: Via::Predicate(via()),
                max_length: most,
            };
            let found = enumerate_paths(&g, &request).unwrap();
            assert!(found
                .windows(2)
                .all(|pair| pair[0].nodes.len() <= pair[1].nodes.len()));
            let mut found: Vec<Vec<usize>> = found
                .iter()
                .map(|path| {
                    node_names(path)
                        .iter()
                        .map(|n| n.parse().unwrap())
                        .collect()
                })
                .collect();
            found.sort();
            assert_eq!(found, expected, "{edges:?} {request:?}");
        }
    }
}

#[test]
fn a_shortest_search_visits_each_node_once() {
    let names: Vec<_> = (0..24).map(|n| n.to_string()).collect();
    let mut edges = vec![("apart", "end")];
    for from in &names {
        edges.extend(
            names
                .iter()
                .filter(|to| *to != from)
                .map(|to| (&from[..], &to[..])),
        );
    }
    let g = graph(&edges);
    assert!(
        enumerate_paths(&g, &spec(PathMode::Shortest, "0", Some("end"), None))
            .unwrap()
            .is_empty()
    );
}

/// Between 20 nodes that are all connected there are far too many paths to look at each.
#[test]
fn an_end_that_no_edge_reaches_ends_the_search_at_once() {
    let names: Vec<_> = (0..20).map(|n| n.to_string()).collect();
    let pairs = names
        .iter()
        .flat_map(|a| names.iter().map(move |b| (&a[..], &b[..])));
    let mut edges: Vec<_> = pairs.filter(|(a, b)| a != b).collect();
    edges.push(("source", "0"));
    let g = graph(&edges);
    for end in ["missing", "source"] {
        let paths = enumerate_paths(&g, &spec(PathMode::All, "1", Some(end), Some(19))).unwrap();
        assert!(paths.is_empty(), "{end}");
    }
}
