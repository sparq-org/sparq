#![cfg(feature = "native-ttl")]

use oxrdf::{BlankNode, Term};
use sparq_core::Graph;

// Keep this test in its own process so the initial generated labels are predictable.
#[test]
fn written_labels_and_generated_blank_nodes_stay_distinct() {
    let base = "https://example.org/dir/doc";
    let doc = format!(
        "#{}\n<s> <p> [] .\n<s> <p> _:__ttl_anon_1_1 .\n<s> <p> [] .\n",
        "x".repeat(530_000)
    );
    let check = || {
        let g = Graph::load_str_with_base(&doc, "ttl", base).unwrap();
        assert_eq!(g.len(), 3);
        let written = Term::BlankNode(BlankNode::new("__ttl_anon_1_1").unwrap());
        assert_ne!(g.dict().lookup(&written), 0);

        // Put every written label in the first statement and [] in the second.
        // Cover successive seeds for both chunked entry points and a small serial load.
        for (count, padding, initial) in [
            (8, 530_000, Some(base)),
            (16, 9000, None),
            (24, 0, Some(base)),
        ] {
            let labels = (0..count)
                .map(|i| format!("_:__ttl_anon_{i}_1"))
                .collect::<Vec<_>>()
                .join(", ");
            let input = format!(
                "#{}\n<urn:s> <urn:p> {labels} .\n<urn:s> <urn:p> [] .",
                "x".repeat(padding)
            );
            let graph = match initial {
                Some(iri) => Graph::load_str_with_base(&input, "ttl", iri),
                None => Graph::load_str(&input, "ttl"),
            }
            .unwrap();
            assert_eq!(graph.len(), count + 1);
        }
    };
    #[cfg(feature = "parallel")]
    rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap()
        .install(check);
    #[cfg(not(feature = "parallel"))]
    check();
}
