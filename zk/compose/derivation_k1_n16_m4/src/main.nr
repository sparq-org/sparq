// Proves that a public triple follows by the RDFS rules from facts of a committed graph,
// without showing the facts or the rules. K=1 graph, N=16 facts, M=4 nodes.
// The statement is in sparq_zk_compose_core::derivation.
// Do not reorder the parameters of `main`: their order is the order of the public inputs.
use sparq_zk_compose_core::derivation::derivation_check;

fn main(
    // -- public --
    challenge: pub Field, // the verifier's nonce
    commitments: pub [Field; 1], // the flat Poseidon2 commitment of each graph
    schema: pub [Field; 5], // rdf:type, rdfs:subClassOf, subPropertyOf, domain, range
    root: pub [Field; 3], // the derived triple
    // -- private --
    counts: [u32; 1], // facts per graph
    enc: [[[Field; 3]; 16]; 1], // the facts
    node_count: u32,
    rule: [u32; 4], // per node: 0 for a fact of a graph, else the rule
    prem: [[[Field; 3]; 2]; 4], // per node: the two premises of the rule
    concl: [[Field; 3]; 4], // per node: the fact or the conclusion
) {
    let _ = challenge;
    derivation_check::<1, 16, 4>(
        commitments,
        schema,
        root,
        counts,
        enc,
        node_count,
        rule,
        prem,
        concl,
    );
}
