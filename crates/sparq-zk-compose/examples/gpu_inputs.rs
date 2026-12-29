//! Write synthetic compose inputs for the external hardware comparison.
use oxrdf::{Literal, NamedNode, Term, Triple};
use sparq_zk::{commit::commit_triples, encode::salt_from_bytes};
use sparq_zk_compose::{
    build::{build_filter_int, build_scan, encode_int_literal, Pattern, Slot},
    manifest::{FieldHex, FilterOp},
    toml::prover_toml_for,
};

fn main() {
    let nonce = FieldHex("0x2a".into());
    let (filter, digits) =
        build_filter_int(encode_int_literal(5), 5, FilterOp::Lt, 10, true).unwrap();
    let predicate = NamedNode::new("urn:p").unwrap();
    let graphs = [1, 2].map(|id| {
        let subject = NamedNode::new(format!("urn:s{id}")).unwrap();
        let triples: Vec<_> = (0i64..32)
            .map(|i| {
                let p = if i < 3 {
                    predicate.clone()
                } else {
                    NamedNode::new("urn:q").unwrap()
                };
                Triple::new(subject.clone(), p, Literal::from(i))
            })
            .collect();
        commit_triples(&triples, salt_from_bytes(&[id; 32])).unwrap()
    });
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(predicate)),
        o: Slot::Var,
    };
    let scan = build_scan(&graphs, &pattern).unwrap();
    for (id, input) in [
        prover_toml_for(&filter, &nonce, &[], &[], &digits, None, None).unwrap(),
        prover_toml_for(
            &scan.inputs,
            &nonce,
            &scan.witness.counts,
            &scan.witness.enc,
            &[],
            None,
            None,
        )
        .unwrap(),
    ] {
        std::fs::write(format!("{}.toml", id.package().unwrap()), input).unwrap();
    }
}
