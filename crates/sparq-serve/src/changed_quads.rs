//! What a commit changed, as N-Quads lines.

use std::io;

use oxrdf::Term;
use sparq_core::Graph;

/// The quads that only `to` holds and those that only `from` holds, each as a sorted list of
/// N-Quads lines. Both have to be generations of the same lineage: blank nodes are compared by
/// label.
pub(crate) fn changed_quads(from: &Graph, to: &Graph) -> io::Result<(Vec<String>, Vec<String>)> {
    let (mut inserts, mut deletes) = (Vec::new(), Vec::new());
    for change in to.changes_since(from)? {
        let graph = change.name.map_or(String::new(), |name| format!("{name} "));
        let line = |[s, p, o]: &[Term; 3]| format!("{s} {p} {o} {graph}.");
        inserts.extend(change.inserts.iter().map(line));
        deletes.extend(change.deletes.iter().map(line));
    }
    inserts.sort_unstable();
    deletes.sort_unstable();
    Ok((inserts, deletes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_engine::serialize::graph_to_nquads;
    use std::collections::BTreeSet;

    /// The approach this replaces: the quad-set difference of two whole N-Quads dumps.
    fn by_dump(from: &Graph, to: &Graph) -> (Vec<String>, Vec<String>) {
        let lines = |g: &Graph| -> BTreeSet<String> {
            graph_to_nquads(g).lines().filter(|l| !l.trim().is_empty()).map(String::from).collect()
        };
        let (from, to) = (lines(from), lines(to));
        (to.difference(&from).cloned().collect(), from.difference(&to).cloned().collect())
    }

    fn check(from: &Graph, to: &Graph) {
        assert_eq!(changed_quads(from, to).unwrap(), by_dump(from, to));
    }

    fn load(nq: &str) -> Graph {
        Graph::load_dataset(nq, "nquads").unwrap()
    }

    #[test]
    fn identical_generations_have_no_changes() {
        let g = load("<urn:a> <urn:p> <urn:b> .\n<urn:a> <urn:p> <urn:b> <urn:g> .\n");
        assert_eq!(changed_quads(&g, &g.fork()).unwrap(), (vec![], vec![]));
    }

    #[test]
    fn inserts_deletes_and_named_graphs_match_the_dump_diff() {
        let before = load(
            "<urn:a> <urn:p> <urn:1> .\n<urn:a> <urn:p> <urn:2> .\n\
             <urn:a> <urn:p> <urn:b> <urn:g1> .\n<urn:a> <urn:p> <urn:b> <urn:g2> .\n",
        );
        let mut after = before.fork();
        after.apply_delta(&[["urn:c", "urn:p", "urn:d"].map(term)], &[["urn:a", "urn:p", "urn:1"].map(term)]).unwrap();
        after.remove_named(&term("urn:g1")).unwrap();
        after.apply_delta_to_named(0, &[["urn:x", "urn:p", "urn:y"].map(term)], &[]).unwrap();
        check(&before, &after);
        check(&after, &before);
    }

    fn term(iri: &str) -> oxrdf::Term {
        oxrdf::Term::NamedNode(oxrdf::NamedNode::new_unchecked(iri))
    }

    #[test]
    fn blank_nodes_and_literals_round_trip_through_the_line_form() {
        let before = load("_:b0 <urn:p> \"hello\"@en <urn:g> .\n");
        let mut after = before.fork();
        after
            .apply_delta(
                &[[
                    oxrdf::Term::BlankNode(oxrdf::BlankNode::new_unchecked("b1")),
                    term("urn:p"),
                    oxrdf::Term::Literal(oxrdf::Literal::from(42)),
                ]],
                &[],
            )
            .unwrap();
        check(&before, &after);
    }
}
