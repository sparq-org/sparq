use sparq_core::Graph;

/// A small, deterministic synthetic corpus: `entities` subjects, four triples each
/// (`rdf:type`, a name literal, an integer age, a `knows` edge to the next subject). So a
/// bound-subject point query returns exactly four rows and the full scan returns every
/// triple. `triples` is rounded down to a whole number of subjects.
pub fn build_corpus(triples: usize) -> (Graph, usize) {
    let entities = (triples / 4).max(1);
    let mut nt = String::with_capacity(entities * 200);
    for i in 0..entities {
        let s = format!("http://sparq.example/s{}", i);
        nt.push_str(&format!(
            "<{}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://sparq.example/Person> .\n",
            s
        ));
        nt.push_str(&format!(
            "<{}> <http://xmlns.com/foaf/0.1/name> \"Person {}\" .\n",
            s, i
        ));
        nt.push_str(&format!(
            "<{}> <http://sparq.example/age> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            s,
            20 + (i % 60)
        ));
        nt.push_str(&format!(
            "<{}> <http://sparq.example/knows> <http://sparq.example/s{}> .\n",
            s,
            (i + 1) % entities
        ));
    }
    let graph = Graph::load_str(&nt, "ntriples").expect("load synthetic corpus");
    (graph, entities * 4)
}
