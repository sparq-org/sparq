---
name: graph-analytics
description: "Graph analytics over a sparq RDF graph with the opt-in sparq-algos crate: project the graph onto a directed NodeGraph and run PageRank, centrality, k-core decomposition, community detection, and feature-gated directed strongly connected components, acyclicity checks, or topological sorting — all read directly from sparq-core's permutation indexes, deterministic, no model, no network. Use when ranking entities, measuring node cohesion, finding communities, classifying directed cycles, or ordering a DAG; topology-only (edges are predicate-erased and unweighted — filter the source graph for a per-predicate sub-graph)."
license: MIT
metadata:
  version: "0.1.0"
  homepage: https://github.com/sparq-org/sparq
---

# sparq-algos — graph analytics

`sparq-algos` is an **opt-in** crate (vendor-parity, epic sq-3183) that runs classic graph
algorithms over a `sparq_core::Graph`: **PageRank**, **degree centrality** (in / out /
total), feature-gated exact **Brandes betweenness**, **harmonic closeness**, and **k-core
decomposition**,
**weakly-connected components**, and a deterministic **label-propagation** community
heuristic, plus feature-gated directed **strongly connected components** and
boolean **acyclicity checks** and **topological sorting**. It consumes only sparq-core's
public read API (the borrowing triple-id iterator + dict lookups), holds no graph state of
its own, and in the workspace only the optional `rank` feature of `sparq-text` uses it — the
default engine build does not even compile it.

These are **topology** algorithms. By default, each triple `(s, p, o)` with an IRI
or blank node as object becomes one directed edge
`s → o`, the predicate is **erased**, parallel edges are collapsed, and edges are
unweighted. To analyse a single relation (e.g. only `foaf:knows`), filter the source graph
first. There is no SPARQL-level integration — call the Rust API directly.

## Quickstart

In an application manifest such as `crates/my-app/Cargo.toml` (optional algorithm groups are explicitly enabled here):

```toml
[dependencies]
sparq-core  = { path = "../sparq-core" }
sparq-algos = { path = "../sparq-algos", features = ["centrality-extended", "topology"] }
oxrdf = "*"   # for oxrdf::{NamedNode, Term} when resolving node indices back to terms
```

Start with a nonempty, acyclic `graph` so the ranking and topological sort both work.
For example, load `<urn:a> <urn:p> <urn:b> .` with `sparq_core::Graph::load_str` and
format `"ntriples"`. Build the view once, then run any algorithm over it:

```rust,ignore
use sparq_algos::{
    NodeGraph, NodeFilter,
    pagerank, PageRankConfig,
    degree_centrality, degree_centrality_normalized, Direction, top_k,
    betweenness_centrality, closeness_centrality, core_number,
    weakly_connected_components, label_propagation, LabelPropConfig, num_communities,
    is_acyclic, num_strongly_connected_components, strongly_connected_components,
    topological_sort,
};

// Project the RDF graph onto a directed node graph.
let g = NodeGraph::build(&graph);                          // IRIs and blank nodes only
let g = NodeGraph::build_with(&graph, NodeFilter::All);    // literals and triple terms too

// --- PageRank: stationary distribution, sums to ~1.0, indexed by node index ---
let ranks = pagerank(&g, PageRankConfig::default());       // d = 0.85, tol 1e-9
// node index -> the original RDF term:
let top_node = (0..g.len()).max_by(|&a, &b| ranks[a].total_cmp(&ranks[b])).unwrap();
let term = g.term(&graph, top_node);                       // oxrdf::Term

// --- Degree centrality (raw counts or normalised), plus the top-k ---
let indeg = degree_centrality(&g, Direction::In);          // Vec<usize>, per node
let norm  = degree_centrality_normalized(&g, Direction::Total); // Vec<f64> in [0,1]
let top10 = top_k(&indeg, 10);                             // Vec<(node_index, score)>, best first

// --- Exact shortest-path centrality over the weak (undirected) topology ---
let between = betweenness_centrality(&g);                  // unnormalised; unordered pairs
let close   = closeness_centrality(&g);                    // normalised harmonic mean, [0, 1]
let cores   = core_number(&g);                             // largest k-core containing each node

// --- Community detection ---
let comp = weakly_connected_components(&g);                // exact, union-find; Vec<usize> labels
let comm = label_propagation(&g, LabelPropConfig::default()); // deterministic heuristic
let k    = num_communities(&comm);                         // distinct community count

// --- Directed topology ---
let scc   = strongly_connected_components(&g);             // dense component id per node
let scc_k = num_strongly_connected_components(&scc);       // number of components
let dag   = is_acyclic(&g);                                 // false for any directed cycle
let order = topological_sort(&g)?;                         // canonical DAG order; Err on cycle
```

## API surface

| Item | What it gives you |
| --- | --- |
| `NodeGraph::build(&graph)` | the directed node view, entities only (literal and triple-term objects dropped) |
| `NodeGraph::build_with(&graph, NodeFilter::All)` | view that also makes literals and triple terms nodes |
| `NodeGraph::{len, edge_count, is_empty}` | node / edge counts |
| `NodeGraph::{out_neighbors, in_neighbors, out_degree, in_degree}(i)` | adjacency by node index |
| `NodeGraph::{dict_id, index_of, term}` | node index ↔ sparq-core dict `Id` ↔ `oxrdf::Term` |
| `pagerank(&g, PageRankConfig)` | `Vec<f64>` stationary distribution (sums to ~1.0) |
| `degree_centrality(&g, Direction)` | `Vec<usize>` raw degree (`In` / `Out` / `Total`) |
| `degree_centrality_normalized(&g, Direction)` | `Vec<f64>` in `[0,1]`: edges to other nodes, divided by `n-1` (`In` / `Out`) or `2(n-1)` (`Total`); self-loops don't count |
| `top_k(&scores, k)` | top-`k` `(node_index, score)`, ties → ascending index |
| `betweenness_centrality(&g)` | exact unnormalised Brandes score over unordered endpoint pairs; requires `centrality-extended` |
| `closeness_centrality(&g)` | normalised harmonic closeness (requires `centrality-extended`) |
| `core_number(&g)` | exact weak-topology k-core number (`Vec<usize>`); requires `centrality-extended` |
| `weakly_connected_components(&g)` | exact component labels (`Vec<usize>`) |
| `label_propagation(&g, LabelPropConfig)` | heuristic community labels (`Vec<usize>`) |
| `num_communities(&labels)` | distinct community count |
| `strongly_connected_components(&g)` | directed SCC id per node; requires `topology` |
| `num_strongly_connected_components(&labels)` | directed SCC count; requires `topology` |
| `is_acyclic(&g)` | whether the directed graph has no cycle; requires `topology` |
| `topological_sort(&g)` | canonical `Result<Vec<usize>, CycleError>`; requires `topology` |

## Honest scope / caveats

- **Topology only.** Predicates are erased and edges are unweighted; parallel edges
  collapse to one. Pre-filter for a single predicate.
- **Literals are not nodes by default** (`NodeFilter::EntitiesOnly`) — analytics run over
  the *entity* graph. Triple terms (the objects of `rdf:reifies`) are left out in the same
  way. Pass `NodeFilter::All` to include both. Subjects remain nodes even when all their
  objects are excluded, so data-only entities are isolated nodes in the default projection.
- **One graph.** The view covers the default graph. For a named graph, build it from
  `graph.named_graph(&name)`.
- **Deterministic.** PageRank uses uniform init + fixed iteration order (no RNG); WCC is
  exact; `top_k` and `label_propagation` use ascending-index/label tie-breaks, so repeated
  runs on the same graph give identical results. Label propagation is still a *heuristic*
  (it does not optimise modularity and a connected component may split into several LP
  communities — or, on dense graphs, collapse into one); WCC is the exact answer to
  "which entities are connected at all". Blank nodes are ordered by label, and Turtle's
  anonymous nodes (`[]`, collections) get new labels on every load, so tie-breaks between
  them can differ from one load to the next.
- **Extended centrality uses weak topology.** Betweenness, closeness, and k-core decomposition
  treat each directed edge as an undirected connection. Betweenness and closeness traverse each
  directed edge in either direction, like WCC and label propagation. A reciprocal edge is
  still one connection, and a self-loop contributes neither a shortest path nor k-core degree.
  Betweenness is
  unnormalised and counts unordered endpoint pairs; closeness is the mean inverse distance
  `sum(1/d)/(V-1)`, with unreachable nodes contributing zero.
- **Extended centrality is exact.** It is not sampled or approximate. Betweenness and
  closeness take `O(V * (V + E))` time, while k-core decomposition takes `O(V + E)`.
  Enable the default-OFF `centrality-extended` feature to compile them.
- **Directed topology preserves direction.** SCC follows out-edges and identifies mutual
  directed reachability. `is_acyclic` reports the same cycle classification as topological
  sorting, which succeeds only for a DAG; self-loops and larger cycles return `CycleError`.
  Both are deterministic, with ascending node indices fixing component ids and ready-node
  ties. Enable the default-OFF `topology` feature to compile them.
- **PageRank** handles dangling (out-degree-0) nodes by redistributing their mass
  uniformly each iteration, so the result is a proper probability distribution. The default
  cap of 200 iterations is enough for the default tolerance at `damping: 0.85`; raise
  `max_iterations` with a higher damping factor.
- **In-memory.** The `NodeGraph` is built from one pass over `Graph::iter_ids` and held in
  RAM (CSR forward + reverse adjacency keyed by dense `u32` node indices); it does not
  reference the source graph after building, except `term()` which needs the dict.
- Opt-in, workspace-versioned, `#![forbid(unsafe_code)]`. pending re-review.
  `sq-awq7n` added the SCC count accessor.
