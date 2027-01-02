//! Importance scores that order completion candidates (opt-in `rank` feature).

use sparq_algos::{pagerank, NodeGraph, PageRankConfig};
use sparq_core::Graph;

/// Scores by dictionary id, as [`CompletionIndex::complete`](crate::CompletionIndex::complete)
/// takes them. A term without an entry scores zero.
pub type Scores = crate::CompletionScores;

/// PageRank for default-graph subjects and non-literal objects, including triple terms.
///
/// A predicate-only IRI scores zero. Edit distance takes priority over this score.
/// Recompute scores after updates. The cost includes a pass over the triples, sorting
/// the entities and the PageRank iterations.
pub fn importance(graph: &Graph) -> Scores {
    let nodes = NodeGraph::build(graph);
    pagerank(&nodes, PageRankConfig::default())
        .into_iter()
        .enumerate()
        .map(|(node, rank)| (nodes.dict_id(node), rank))
        .collect()
}
