//! A shop accepts a conclusion that follows from a signed graph by signed rules, with a real
//! proof, and nothing that differs from it. Every single check of the shop is tested in
//! `crates/sparq-zk-inference/tests/answers.rs`. Not externally audited (sq-qhy4).

use oxrdf::{NamedNode, Term, Triple};
use sparq_zk::commit::commit_triples;
use sparq_zk::field::{field_to_be_bytes_32, Fr};
use sparq_zk::sig::SecretKey;
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_compose::manifest::StatusListSnapshot;
use sparq_zk_compose::verifier::InMemorySeenNonces;
use sparq_zk_inference::answer::{
    admit, challenge_for, Answer, Basis, Place, Policy, Refusal, SignedGraph, SignedRules,
};
use sparq_zk_inference::n3;
use std::path::Path;

mod support;

const SHOP: &str = "https://cars.example";
const LIST: &str = "https://acme.example/status/1";
const RULE: &str = "@prefix : <https://example.org/> .
{ ?rental :renter ?person . ?person :employer ?firm } => { ?rental :payer ?firm } .";

fn iri(name: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("https://example.org/{name}"))
}

fn triple(s: &str, p: &str, o: &str) -> [Term; 3] {
    [iri(s).into(), iri(p).into(), iri(o).into()]
}

#[test]
fn a_conclusion_by_signed_rules_is_accepted() {
    let Some(live) = support::gate("a_conclusion_by_signed_rules_is_accepted", &["nargo", "bb"])
    else {
        return;
    };
    let [issuer, holder, author] = [1, 2, 3].map(SecretKey::from_seed);
    let facts = [("rental", "renter", "alice"), ("alice", "employer", "acme")]
        .map(|(s, p, o)| Triple::new(iri(s), iri(p), iri(o)));
    let graph = commit_triples(&facts, Fr::from(7u64)).unwrap();
    let place = Place {
        list: LIST.into(),
        index: 5,
        version: 3,
    };
    let signed = SignedGraph::sign(&issuer, &graph, place, Some(&holder.public_key())).unwrap();

    // The holder of the graph answers the question of the shop.
    let nonce = Fr::from(42u64);
    let question = challenge_for(SHOP, &nonce);
    let rules = n3::Rules::parse(RULE).unwrap();
    let conclusion = triple("rental", "payer", "acme");
    let proof = n3::explain(&graph, &rules, &conclusion).unwrap().unwrap();
    let inputs = n3::inputs(&graph, &rules, &proof, question).unwrap();
    let program = n3::Program::named(inputs.program).unwrap();
    let basis = Basis::Signed(SignedRules::sign(&author, &rules, program).unwrap());
    let answer = signed.answer(&inputs, basis, conclusion, &question, Some(&holder));

    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let workspace = crates.parent().unwrap().join("zk").join("compose");
    let dir = std::env::temp_dir().join(format!("sparq_signed_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let prover = ProgramProver::new(workspace, inputs.program).unwrap();
    let made = prover.prove(&inputs.prover_toml, &dir, "proof").unwrap();
    let key = prover.canonical_vk(&dir).unwrap();

    // The shop has its own list and its own key of the program.
    let policy = Policy {
        issuers: vec![issuer.public_key()],
        authors: vec![author.public_key()],
        lists: vec![StatusListSnapshot {
            status_list: LIST.into(),
            version: 3,
            bits: vec![0; 128],
        }],
    };
    let ask = |answer: &Answer| {
        let seen = InMemorySeenNonces::new();
        admit(&policy, answer, SHOP, &nonce, &seen, |name, public| {
            let public: Vec<u8> = public.iter().flat_map(field_to_be_bytes_32).collect();
            name == program.name
                && prover
                    .verify_with(&made.proof, &public, &key, &dir)
                    .unwrap()
        })
    };
    assert_eq!(ask(&answer), Ok(()));

    // Another conclusion, and other rules of the same author.
    let mut other = answer.clone();
    other.conclusion = triple("rental", "payer", "globex");
    assert_eq!(ask(&other), Err(Refusal::Proof));
    let mut other = answer.clone();
    let rules = n3::Rules::parse(&RULE.replace(":payer", ":owner")).unwrap();
    other.basis = Basis::Signed(SignedRules::sign(&author, &rules, program).unwrap());
    assert_eq!(ask(&other), Err(Refusal::Proof));

    let _ = std::fs::remove_dir_all(&dir);
    support::complete(live);
}
