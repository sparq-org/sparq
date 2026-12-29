//! Census scoring and graph oracle for the rules suites.
#![allow(dead_code)]
use crate::support::manifest::{
    entry_id, iri, load, term_path as path, walk_manifest, Entry, Scoreboard, MF, SHT,
};
use crate::support::Outcome;
use oxrdf::graph::CanonicalizationAlgorithm;
use oxrdf::{Term, Triple};
use sparq_core::Graph;
use sparq_shacl::view::GraphView;
use std::collections::HashSet;
use std::path::Path;

pub const SRLT: &str = "http://www.w3.org/ns/sparql-rl-tests#";

/// A complete census: an unusable manifest or a repeated entry stops the run.
pub struct Score {
    pub board: Scoreboard,
    seen: HashSet<String>,
}
impl Score {
    pub fn new(root: &Path) -> Self {
        Score {
            board: Scoreboard::new(root),
            seen: HashSet::new(),
        }
    }

    pub fn walk(&mut self, manifest: &Path, run: fn(&GraphView, &Term) -> Result<Outcome, String>) {
        walk_manifest(manifest, load, &mut |file, entry| {
            let Entry { view, node, .. } =
                entry.unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            assert!(node.is_named_node(), "Entry must have an IRI");
            let id = entry_id(node);
            assert!(self.seen.insert(id.clone()), "Duplicate entry {id}");
            // Only withdrawn entries are inapplicable to this report.
            if view
                .objects(node, &format!("{MF}status"))
                .contains(&iri(&format!("{SHT}withdrawn")))
            {
                return;
            }
            self.board
                .record(file, &id, run(view, node).unwrap_or_else(Outcome::Fail));
        });
    }

    /// CI supplies the expected total, pass floor, failure ceiling and skip ceiling.
    /// EARL mode reports the census of the selected manifest.
    pub fn finish(&self, title: &str, ratchet: Option<[usize; 4]>) {
        let count = Self::check_census(self.board.report(title), ratchet);
        if ratchet.is_none() {
            println!("CENSUS_COMPLETE {count}");
        }
    }

    pub fn check_census(total: [usize; 3], ratchet: Option<[usize; 4]>) -> usize {
        let count = total.iter().sum::<usize>();
        if let Some([expected_total, pass_floor, fail_ceiling, skip_ceiling]) = ratchet {
            assert_eq!(count, expected_total, "Manifest census changed");
            assert!(total[0] >= pass_floor, "Pass count below floor {pass_floor}");
            assert!(total[1] <= fail_ceiling, "Failure count above ceiling {fail_ceiling}");
            assert!(total[2] <= skip_ceiling, "Skip count above ceiling {skip_ceiling}");
        } else {
            assert!(count > 0, "Empty report census");
        }
        count
    }
}
pub fn triples(graph: &Graph) -> Vec<Triple> {
    GraphView::new(graph)
        .triples(None, None, None)
        .into_iter()
        .map(|[s, p, o]| {
            let Term::NamedNode(p) = p else {
                panic!("predicate")
            };
            Triple::new(oxrdf::NamedOrBlankNode::try_from(s).expect("subject"), p, o)
        })
        .collect()
}
pub fn isomorphic(actual: Vec<Triple>, expected: Vec<Triple>) -> bool {
    let canon = |triples: Vec<Triple>| {
        let mut graph: oxrdf::Graph = triples.into_iter().collect();
        graph.canonicalize(CanonicalizationAlgorithm::Unstable);
        graph
    };
    canon(actual) == canon(expected)
}
pub fn expected_graph(view: &GraphView, result: &Term) -> Result<Vec<Triple>, String> {
    if let Term::NamedNode(n) = result {
        if n.as_str() != "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil" {
            return Ok(triples(&load(&path(result)?)?));
        }
    }
    view.list_strict(result)
        .ok_or("Expected triple list")?
        .into_iter()
        .map(|row| {
            let terms = view.list_strict(&row).ok_or("Malformed expected triple")?;
            let [s, p, o]: [Term; 3] = terms
                .try_into()
                .map_err(|_| "Expected three triple terms")?;
            let Term::NamedNode(p) = p else {
                return Err("Expected IRI predicate".into());
            };
            Ok(Triple::new(
                oxrdf::NamedOrBlankNode::try_from(s).map_err(|_| "Invalid expected subject")?,
                p,
                o,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn graph_oracle_preserves_blank_identity_and_triple_terms() {
        let parse = |s| triples(&Graph::load_str(s, "turtle").unwrap());
        let a = parse("_:a <urn:p> _:b . _:b <urn:q> <<( _:a <urn:p> _:b )>> .");
        let b = parse("_:x <urn:p> _:y . _:y <urn:q> <<( _:x <urn:p> _:y )>> .");
        assert!(isomorphic(a.clone(), b));
        assert!(!isomorphic(
            a,
            parse("_:x <urn:p> _:y . _:z <urn:q> <<( _:x <urn:p> _:y )>> .")
        ));
        assert!(!isomorphic(
            parse("<urn:a> <urn:p> 1 ."),
            parse("<urn:a> <urn:p> 2 .")
        ));
    }
}
