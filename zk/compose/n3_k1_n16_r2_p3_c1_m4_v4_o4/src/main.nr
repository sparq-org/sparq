// Proves that a public triple follows by committed N3 rules from facts of a committed graph,
// without showing the facts or the rules. K=1 graph, N=16 facts, R=2 rules with up to P=3
// premises, C=1 conclusion and V=4 variables, M=4 nodes. Rules may calculate and compare
// (`math:`) with 64-bit integers, with up to O=4 different numbers in all calculations
// together. n3_k1_n16_r2_p2_c1_m4_v4 is the smaller program without calculations.
// The statement is in sparq_zk_compose_core::n3.
// Do not reorder the parameters of `main`: their order is the order of the public inputs.
use sparq_zk_compose_core::n3::n3_derivation_check;

fn main(
    // -- public --
    challenge: pub Field, // the verifier's nonce
    commitments: pub [Field; 1], // the flat Poseidon2 commitment of each graph
    rules_root: pub Field, // the commitment of the rules, which says whose rules they are
    root: pub [Field; 3], // the derived triple
    // -- private --
    counts: [u32; 1], // facts per graph
    enc: [[[Field; 3]; 16]; 1], // the facts
    rule_count: u32,
    prem_len: [u32; 2], // per rule: number of premises and of conclusions
    concl_len: [u32; 2],
    prem_builtin: [[u32; 3]; 2], // per premise: 0 to match a fact, else the calculation
    prem_kind: [[[u32; 3]; 3]; 2], // per slot: 0 for a constant, 1 for a variable
    prem_konst: [[[Field; 3]; 3]; 2],
    prem_var: [[[u32; 3]; 3]; 2],
    concl_kind: [[[u32; 3]; 1]; 2],
    concl_konst: [[[Field; 3]; 1]; 2],
    concl_var: [[[u32; 3]; 1]; 2],
    node_count: u32,
    node_is_leaf: [bool; 4], // per node: a fact of a graph, or a rule
    node_rule: [u32; 4],
    node_concl: [u32; 4], // per node: which conclusion of the rule
    node_subst: [[Field; 4]; 4], // per node: the values of the variables
    node_out: [[Field; 3]; 4], // per node: the fact or the conclusion
    num_neg: [bool; 4], // sign and magnitude of each number in a calculation, any order
    num_mag: [u64; 4],
) {
    let _ = challenge;
    n3_derivation_check::<1, 16, 2, 3, 1, 4, 4, 4>(
        commitments,
        rules_root,
        root,
        counts,
        enc,
        rule_count,
        prem_len,
        concl_len,
        prem_builtin,
        prem_kind,
        prem_konst,
        prem_var,
        concl_kind,
        concl_konst,
        concl_var,
        node_count,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        num_neg,
        num_mag,
    );
}
