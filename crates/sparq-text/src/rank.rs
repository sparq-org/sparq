//! Importance scores that order completion candidates (opt-in `rank` feature).

use rustc_hash::FxHashMap;
use sparq_algos::{pagerank, NodeGraph, PageRankConfig};
use sparq_core::{dict::Id, Graph};

/// Scores by dictionary id, as [`CompletionIndex::complete`](crate::CompletionIndex::complete)
/// takes them. A term without an entry scores zero.
pub type Scores = FxHashMap<Id, f64>;

/// The PageRank of every IRI and blank node that is a subject or object in the default graph.
///
/// A term used only as a predicate has no entry, so it ranks after every entity that matches
/// the same prefix. The scores describe `graph` as it is now: compute them again after an
/// update. Cost: a pass over the triples, a sort of the entities and the PageRank iterations.
pub fn importance(graph: &Graph) -> Scores {
    let nodes = NodeGraph::build(graph);
    pagerank(&nodes, PageRankConfig::default())
        .into_iter()
        .enumerate()
        .map(|(node, rank)| (nodes.dict_id(node), rank))
        .collect()
}
