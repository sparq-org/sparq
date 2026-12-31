//! Datasets with named graphs, for the queries that read them (#8161).

use sparq_core::Graph;

use super::Rng;

/// The graph names of the queries. The data has no graph `ex:g3`.
pub(super) const NAMES: &[&str] = &[
    "ex:g0", "ex:g1", "ex:g2", "ex:g0", "ex:g1", "ex:g2", "ex:g3",
];

/// Divides the statements of a Turtle document over the default graph and three named graphs, if
/// the query reads named graphs. The document has one statement a line.
pub(super) fn dataset(turtle: String, query: &str, rng: &mut Rng) -> String {
    if !query.contains("GRAPH ") && !query.contains("FROM ") {
        return turtle;
    }
    let (prefixes, statements): (Vec<_>, Vec<_>) =
        turtle.lines().partition(|line| line.starts_with("@prefix"));
    let mut trig = String::new();
    for line in prefixes {
        trig.push_str(line);
        trig.push('\n');
    }
    trig + &divide(&statements.join("\n"), rng)
}

/// Statements outside of `GRAPH` and three `GRAPH` blocks, as in TriG and in `INSERT DATA`.
pub(super) fn divide(statements: &str, rng: &mut Rng) -> String {
    let mut graphs = [const { String::new() }; 4];
    // Graph names are nodes of the data as well, so a query can join them.
    let mut links = String::new();
    for _ in 0..6 + rng.below(7) {
        let node = if rng.chance(2, 3) { "n" } else { "g" };
        let (subject, graph) = (rng.below(4), rng.below(4));
        links.push_str(&format!("ex:{node}{subject} ex:in ex:g{graph} .\n"));
    }
    for line in statements.lines().chain(links.lines()) {
        // Most statements are in several graphs, so a merge has duplicates to remove.
        let certain = rng.below(4) as usize;
        for (i, graph) in graphs.iter_mut().enumerate() {
            if i == certain || rng.chance(3, 4) {
                graph.push_str(line);
                graph.push('\n');
            }
        }
    }
    let [mut divided, named @ ..] = graphs;
    for (name, statements) in NAMES.iter().zip(named) {
        divided.push_str(&format!("GRAPH {name} {{\n{statements}}}\n"));
    }
    divided
}

/// Whether `dataset` divided the document. A line break inside a string is written `\n`.
fn is_dataset(data: &str) -> bool {
    data.contains("\nGRAPH ")
}

/// Loads the data of a case into sparq.
pub(super) fn load(data: &str) -> Result<Graph, String> {
    if is_dataset(data) {
        Graph::load_dataset(data, "trig")
    } else {
        Graph::load_str(data, "turtle")
    }
}

#[cfg(test)]
mod tests {
    use super::super::{case, turtle_case};
    use super::*;
    use std::collections::BTreeSet;

    fn statements(graph: &Graph) -> BTreeSet<String> {
        let scan = graph.store().scan(&[None, None, None]);
        let term = |id| graph.dict().term(id).to_string();
        scan.rows
            .iter()
            .map(|row| scan.to_spo(row).map(term).join(" "))
            .collect()
    }

    #[test]
    fn every_statement_is_kept_and_some_are_in_two_graphs() {
        let (mut datasets, mut repeated) = (0, 0);
        for seed in 0..200 {
            let (turtle, query) = turtle_case(seed, "graph");
            let data = case(seed, "graph").0;
            assert!(is_dataset(&data), "{query}");
            let graph = load(&data).unwrap();
            datasets += usize::from(graph.named().len() == 3);
            let mut all = statements(&graph);
            for (_, named) in graph.named() {
                let named = statements(named);
                repeated += all.intersection(&named).count();
                all.extend(named);
            }
            let links = all.iter().filter(|s| s.contains("<http://ex/in>")).count();
            let before = statements(&load(&turtle).unwrap());
            assert!(all.is_superset(&before), "{data}");
            assert_eq!(all.len(), before.len() + links, "{data}");
        }
        assert!(datasets == 200 && repeated > 1000, "{datasets} {repeated}");
    }

    #[test]
    fn other_queries_keep_a_turtle_document() {
        assert!(!is_dataset(&case(0, "bgp").0));
    }
}
