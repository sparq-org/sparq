//! A graph that opens with a log is the graph that wrote it: the same triples, the same ids and
//! the same pending changes, whatever the order of the changes was.

use super::journal_tests::TempDir;
use super::*;

/// The terms by their ids, the triples and the pending changes.
fn state(graph: &Graph) -> (Vec<Term>, Vec<[Id; 3]>, usize) {
    let terms = (1..=graph.dict.len() as Id).map(|id| graph.dict.term(id)).collect();
    let scan = graph.store.scan(&[None; 3]);
    (terms, scan.rows.iter().map(|row| scan.to_spo(row)).collect(), graph.pending_delta_len())
}

#[test]
fn an_opened_graph_is_the_graph_that_wrote_the_log() {
    let mut random = {
        // xorshift64: fixed seed, so a failure repeats.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        move |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below
        }
    };
    let iri = |i: u64| Term::NamedNode(oxrdf::NamedNode::new_unchecked(format!("http://e/{i}")));
    let tmp = TempDir::new();
    for round in 0..20 {
        let dir = tmp.0.join(round.to_string());
        let mut triples = |most: u64| -> Vec<[Term; 3]> {
            let count = random(most + 1);
            (0..count)
                .map(|_| {
                    let object = random(8);
                    let object = if object < 4 { iri(object) } else { Term::Literal(oxrdf::Literal::from(object as f64 / 4.0)) };
                    [iri(random(4)), iri(random(3)), object]
                })
                .collect()
        };
        let mut graph = Graph::new();
        graph.apply_delta(&triples(12), &[]).unwrap();
        graph.save(&dir).unwrap();
        let mut graph = Graph::open(&dir).unwrap();
        for _ in 0..12 {
            // A deletion of a triple with a term that the graph gets later or never is no change.
            graph.apply_delta(&triples(3), &triples(3)).unwrap();
        }
        let written = state(&graph);
        graph.close().unwrap();
        assert_eq!(state(&Graph::open_read_only(&dir).unwrap()), written);
        let graph = Graph::open(&dir).unwrap();
        assert_eq!(state(&graph), written);
        for (id, term) in (1..).zip(&written.0) {
            assert_eq!(graph.id_of(term), Some(id));
            let value = |term: &Term| match term {
                Term::Literal(literal) => literal.value().parse::<f64>().ok(),
                _ => None,
            };
            assert_eq!(graph.numeric_value(id), value(term), "{term}");
        }
    }
}
