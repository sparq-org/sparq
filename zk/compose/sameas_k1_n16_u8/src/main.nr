// Proves that a public triple is a fact of a committed graph after terms are replaced along
// owl:sameAs, without showing the fact or the sameAs links. K=1 graph, N=16 facts, U=8 terms
// in the table of equal terms. The statement is in sparq_zk_compose_core::sameas.
// Do not reorder the parameters of `main`: their order is the order of the public inputs.
use sparq_zk_compose_core::sameas::sameas_entails_row;

fn main(
    // -- public --
    challenge: pub Field, // the verifier's nonce
    commitments: pub [Field; 1], // the flat Poseidon2 commitment of each graph
    sameas_enc: pub Field, // owl:sameAs
    row: pub [Field; 3], // the derived triple
    // -- private --
    counts: [u32; 1], // facts per graph
    enc: [[[Field; 3]; 16]; 1], // the facts
    entry_count: u32,
    mem: [Field; 8], // per entry: a term
    rep: [Field; 8], // per entry: the term that stands for its class
    parent: [u32; 8], // per entry: the entry that a sameAs fact links it to
    src_graph: u32, // where the fact is that the triple comes from
    src_slot: u32,
) {
    let _ = challenge;
    sameas_entails_row::<1, 16, 8>(
        commitments,
        sameas_enc,
        row,
        counts,
        enc,
        entry_count,
        mem,
        rep,
        parent,
        src_graph,
        src_slot,
    );
}
