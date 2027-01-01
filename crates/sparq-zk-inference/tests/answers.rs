//! What a verifier accepts as an answer, and the one reason to refuse each other one. The
//! proofs themselves are in `crates/sparq-zk-compose/tests/signed_conclusions.rs`; here a
//! stand-in says whether a proof would hold.

use std::cell::RefCell;
use std::collections::BTreeSet;

use oxrdf::{vocab::rdf, BlankNode, NamedNode, Term, Triple};
use sparq_zk::commit::{commit_triples, GraphCommitment};
use sparq_zk::field::Fr;
use sparq_zk::sig::{commitment_message, sign_deterministic, signature_to_hex, SecretKey};
use sparq_zk_compose::manifest::StatusListSnapshot;
use sparq_zk_compose::verifier::InMemorySeenNonces;
use sparq_zk_inference::answer::{
    admit, challenge_for, Answer, Basis, Place, Policy, Refusal, SignedGraph, SignedRules,
};
use sparq_zk_inference::n3::{self, Rules, PROGRAMS};
use sparq_zk_inference::{encode, owl, rdfs, ProgramInputs};

const SHOP: &str = "https://shop.example";
const LIST: &str = "https://city.example/status/1";
const RULE: &str = "@prefix : <https://example.org/> .
{ ?rental :renter ?person . ?person :employer ?firm } => { ?rental :payer ?firm } .";

fn iri(name: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("https://example.org/{name}"))
}

fn triple(s: &str, p: &str, o: &str) -> Triple {
    Triple::new(iri(s), iri(p), iri(o))
}

fn terms(s: &str, p: &str, o: &str) -> [Term; 3] {
    [iri(s).into(), iri(p).into(), iri(o).into()]
}

fn issuer() -> SecretKey {
    SecretKey::from_seed(1)
}

fn holder() -> SecretKey {
    SecretKey::from_seed(2)
}

fn author() -> SecretKey {
    SecretKey::from_seed(3)
}

fn stranger() -> SecretKey {
    SecretKey::from_seed(4)
}

fn nonce() -> Fr {
    Fr::from(42u64)
}

fn place(index: u64) -> Place {
    Place {
        list: LIST.into(),
        index,
        version: 3,
    }
}

fn graph() -> GraphCommitment {
    let sub_class = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
    let facts = [
        triple("rental", "renter", "alice"),
        triple("alice", "employer", "acme"),
        Triple::new(iri("alice"), rdf::TYPE, iri("Engineer")),
        Triple::new(
            iri("Engineer"),
            NamedNode::new_unchecked(sub_class),
            iri("Employee"),
        ),
    ];
    commit_triples(&facts, Fr::from(7u64)).unwrap()
}

/// Trusts the issuer and the author. Place 9 of the list is revoked.
fn policy() -> Policy {
    Policy {
        issuers: vec![stranger().public_key(), issuer().public_key()],
        authors: vec![author().public_key()],
        lists: vec![
            StatusListSnapshot {
                status_list: LIST.into(),
                version: 2,
                bits: vec![0xff, 0xff],
            },
            StatusListSnapshot {
                status_list: LIST.into(),
                version: 3,
                bits: vec![0, 0b10],
            },
        ],
    }
}

/// An honest answer from a graph for one holder, and the inputs of its proof.
fn by_signed_rules(signed: &SignedGraph) -> (Answer, ProgramInputs) {
    let challenge = challenge_for(SHOP, &nonce());
    let rules = Rules::parse(RULE).unwrap();
    let conclusion = terms("rental", "payer", "acme");
    let proof = n3::explain(&graph(), &rules, &conclusion).unwrap().unwrap();
    let inputs = n3::inputs(&graph(), &rules, &proof, challenge).unwrap();
    let program = n3::Program::named(inputs.program).unwrap();
    let basis = Basis::Signed(SignedRules::sign(&author(), &rules, program).unwrap());
    let key = signed.holder.as_ref().map(|_| holder());
    let answer = signed.answer(&inputs, basis, conclusion, &challenge, key.as_ref());
    (answer, inputs)
}

fn signed(holder: Option<&SecretKey>, index: u64) -> SignedGraph {
    let key = holder.map(SecretKey::public_key);
    SignedGraph::sign(&issuer(), &graph(), place(index), key.as_ref()).unwrap()
}

/// What the shop says to an answer whose proof is for these inputs.
fn shop(policy: &Policy, answer: &Answer, proof: &ProgramInputs) -> Result<(), Refusal> {
    let seen = InMemorySeenNonces::new();
    admit(policy, answer, SHOP, &nonce(), &seen, |program, public| {
        program == proof.program && public == proof.public_inputs
    })
}

#[test]
fn an_answer_by_signed_rules_is_accepted() {
    for holder in [None, Some(&holder())] {
        let (answer, proof) = by_signed_rules(&signed(holder, 5));
        assert_eq!(shop(&policy(), &answer, &proof), Ok(()));
    }
}

#[test]
fn the_rules_of_a_standard_need_no_author() {
    let policy = Policy {
        authors: vec![],
        ..policy()
    };
    let conclusion = [
        iri("alice").into(),
        rdf::TYPE.into_owned().into(),
        iri("Employee").into(),
    ];
    let challenge = challenge_for(SHOP, &nonce());
    let signed = signed(None, 5);

    let proof = rdfs::explain(&graph(), &conclusion).unwrap();
    let rdfs = rdfs::inputs(&graph(), &proof, challenge).unwrap();
    let answer = signed.answer(&rdfs, Basis::Rdfs, conclusion.clone(), &challenge, None);
    assert_eq!(shop(&policy, &answer, &rdfs), Ok(()));

    let proof = owl::explain(&graph(), &conclusion).unwrap().unwrap();
    let (owl, names) = owl::inputs(&graph(), &proof, challenge).unwrap();
    let names: Vec<String> = names.into_iter().map(String::from).collect();
    let mut answer = signed.answer(
        &owl,
        Basis::Owl(names.clone()),
        conclusion,
        &challenge,
        None,
    );
    assert_eq!(shop(&policy, &answer, &owl), Ok(()));

    // Another rule is another proof.
    answer.basis = Basis::Owl(vec!["prp-dom".into()]);
    assert_eq!(shop(&policy, &answer, &owl), Err(Refusal::Proof));
    // This one has more premises than the circuit.
    answer.basis = Basis::Owl(vec!["prp-trp".into()]);
    assert_eq!(shop(&policy, &answer, &owl), Err(Refusal::Answer));
    answer.basis = Basis::Owl(vec!["prp-magic".into()]);
    assert_eq!(shop(&policy, &answer, &owl), Err(Refusal::Answer));

    // A circuit for one kind of rules proves nothing for the other.
    answer.basis = Basis::Rdfs;
    assert_eq!(shop(&policy, &answer, &owl), Err(Refusal::Answer));
    answer.basis = Basis::Owl(names);
    answer.program = rdfs.program.into();
    assert_eq!(shop(&policy, &answer, &rdfs), Err(Refusal::Answer));
}

/// Changes one thing in an honest answer from a graph for one holder.
fn refused(change: impl FnOnce(&mut Policy, &mut Answer)) -> Refusal {
    let (mut answer, proof) = by_signed_rules(&signed(Some(&holder()), 5));
    let mut policy = policy();
    change(&mut policy, &mut answer);
    shop(&policy, &answer, &proof).unwrap_err()
}

fn rules_of(answer: &mut Answer) -> &mut SignedRules {
    match &mut answer.basis {
        Basis::Signed(rules) => rules,
        _ => unreachable!(),
    }
}

#[test]
fn an_unknown_issuer_is_refused() {
    let why = refused(|policy, _| policy.issuers.truncate(1));
    assert_eq!(why, Refusal::Issuer);
}

#[test]
fn everything_that_the_issuer_signed_counts() {
    let changes: [fn(&mut SignedGraph); 9] = [
        |graph| graph.commitment += Fr::from(1u64),
        |graph| graph.salt += Fr::from(1u64),
        |graph| graph.place.list.push('0'),
        |graph| graph.place.index = 6,
        |graph| graph.place.version = 2,
        |graph| graph.holder = Some(stranger().public_key()),
        |graph| graph.holder = None,
        |graph| graph.issuer = stranger().public_key(),
        |graph| graph.signature.clear(),
    ];
    for (number, change) in changes.into_iter().enumerate() {
        let why = refused(|_, answer| change(&mut answer.graph));
        assert_eq!(why, Refusal::Graph, "change {number}");
    }
    // A signature over the commitment alone says nothing about a list or a holder.
    let why = refused(|_, answer| {
        let message = commitment_message(&answer.graph.commitment);
        answer.graph.signature = signature_to_hex(&sign_deterministic(&issuer(), &message));
    });
    assert_eq!(why, Refusal::Graph);
}

#[test]
fn a_graph_has_to_be_on_a_known_list_and_not_revoked() {
    let why = refused(|policy, _| policy.lists.truncate(1));
    assert_eq!(why, Refusal::List, "another version");
    let why = refused(|policy, _| policy.lists[1].status_list.push('0'));
    assert_eq!(why, Refusal::List, "another list");
    // The second one is behind the end of the list.
    for index in [9, 16] {
        let (answer, proof) = by_signed_rules(&signed(Some(&holder()), index));
        assert_eq!(shop(&policy(), &answer, &proof), Err(Refusal::Revoked));
    }
}

#[test]
fn only_the_holder_of_the_graph_can_answer() {
    let signature = |key: SecretKey, shop, nonce| key.sign_holder_pop(&challenge_for(shop, &nonce));
    for signature in [
        None,
        Some(String::new()),
        Some(signature(stranger(), SHOP, nonce())),
        Some(signature(holder(), SHOP, nonce() + Fr::from(1u64))),
        Some(signature(holder(), "https://other.example", nonce())),
    ] {
        let why = refused(|_, answer| answer.possession = signature);
        assert_eq!(why, Refusal::Holder);
    }
    // A graph for anybody has no holder who could sign.
    let (mut answer, proof) = by_signed_rules(&signed(None, 5));
    answer.possession = Some(signature(holder(), SHOP, nonce()));
    assert_eq!(shop(&policy(), &answer, &proof), Err(Refusal::Holder));
}

#[test]
fn the_rules_have_to_be_those_of_a_known_author() {
    let why = refused(|policy, _| policy.authors = policy.issuers.clone());
    assert_eq!(why, Refusal::Author);
    let why = refused(|policy, answer| {
        policy.authors.push(stranger().public_key());
        rules_of(answer).author = stranger().public_key();
    });
    assert_eq!(why, Refusal::Rules);
    let why = refused(|_, answer| rules_of(answer).commitment += Fr::from(1u64));
    assert_eq!(why, Refusal::Rules);
    // The signature of the author over the same number as the commitment of a graph.
    let why = refused(|_, answer| {
        let rules = rules_of(answer);
        let message = commitment_message(&rules.commitment);
        rules.signature = signature_to_hex(&sign_deterministic(&author(), &message));
    });
    assert_eq!(why, Refusal::Rules);
}

#[test]
fn other_rules_of_the_same_author_prove_something_else() {
    let other = Rules::parse(&RULE.replace(":payer", ":owner")).unwrap();
    let why = refused(|_, answer| {
        let program = n3::Program::named(&answer.program).unwrap();
        *rules_of(answer) = SignedRules::sign(&author(), &other, program).unwrap();
    });
    assert_eq!(why, Refusal::Proof);
}

#[test]
fn the_conclusion_is_the_one_that_was_proved() {
    let why = refused(|_, answer| answer.conclusion = terms("rental", "payer", "globex"));
    assert_eq!(why, Refusal::Proof);
    // No commitment holds a triple as a term.
    let term = Term::Triple(Box::new(triple("alice", "employer", "acme")));
    let why = refused(|_, answer| answer.conclusion[2] = term);
    assert_eq!(why, Refusal::Answer);
}

#[test]
fn only_the_circuits_of_this_crate_count() {
    let why = refused(|_, answer| answer.program = "scan_k1_n16_r4".into());
    assert_eq!(why, Refusal::Answer);
    // The proof is asked about the circuit that the answer names.
    let why = refused(|_, answer| answer.program = PROGRAMS[2].name.into());
    assert_eq!(why, Refusal::Proof);
}

#[test]
fn an_answer_has_one_chance_with_one_verifier() {
    let (answer, proof) = by_signed_rules(&signed(Some(&holder()), 5));
    let (policy, seen) = (policy(), InMemorySeenNonces::new());
    let asked = RefCell::new(0);
    let visit = |verifier: &str, nonce: Fr, answer: &Answer| {
        admit(&policy, answer, verifier, &nonce, &seen, |_, public| {
            *asked.borrow_mut() += 1;
            public == proof.public_inputs
        })
    };
    assert_eq!(visit(SHOP, nonce(), &answer), Ok(()));
    assert_eq!(visit(SHOP, nonce(), &answer), Err(Refusal::Challenge));
    assert_eq!(*asked.borrow(), 1, "the proof is checked once");

    // A shop that asks with the number of another one can't use the answer there.
    let elsewhere = "https://other.example";
    assert_eq!(visit(elsewhere, nonce(), &answer), Err(Refusal::Holder));
    let (answer, _) = by_signed_rules(&signed(None, 5));
    assert_eq!(
        visit(elsewhere, nonce(), &answer),
        Err(Refusal::Challenge),
        "a refused answer has used up the question too"
    );
    let next = nonce() + Fr::from(1u64);
    assert_eq!(visit(elsewhere, next, &answer), Err(Refusal::Proof));
}

#[test]
fn a_conclusion_about_a_blank_node_has_the_label_and_the_salt_of_the_graph() {
    let node = BlankNode::new_unchecked("somebody");
    let facts = [
        Triple::new(iri("rental"), iri("renter"), node.clone()),
        Triple::new(node, iri("employer"), iri("acme")),
        Triple::new(BlankNode::new_unchecked("other"), iri("renter"), iri("bob")),
        triple("bob", "employer", "acme"),
    ];
    let graph = commit_triples(&facts, Fr::from(8u64)).unwrap();
    let rules = Rules::parse(RULE).unwrap();
    let label = graph
        .canonical
        .triples
        .iter()
        .find(|t| t.object == iri("bob").into())
        .unwrap();
    let conclusion = [
        label.subject.clone().into(),
        iri("payer").into(),
        iri("acme").into(),
    ];
    let challenge = challenge_for(SHOP, &nonce());
    let proof = n3::explain(&graph, &rules, &conclusion).unwrap().unwrap();
    let inputs = n3::inputs(&graph, &rules, &proof, challenge).unwrap();
    let program = n3::Program::named(inputs.program).unwrap();
    let basis = Basis::Signed(SignedRules::sign(&author(), &rules, program).unwrap());
    let signed = SignedGraph::sign(&issuer(), &graph, place(5), None).unwrap();
    let answer = signed.answer(&inputs, basis, conclusion.clone(), &challenge, None);
    assert_eq!(shop(&policy(), &answer, &inputs), Ok(()));
    assert_ne!(
        encode(&conclusion, &graph.salt).unwrap(),
        encode(&conclusion, &Fr::from(0u64)).unwrap()
    );
}

#[test]
fn every_refusal_says_why() {
    let refusals = [
        Refusal::Challenge,
        Refusal::Issuer,
        Refusal::Graph,
        Refusal::List,
        Refusal::Revoked,
        Refusal::Holder,
        Refusal::Author,
        Refusal::Rules,
        Refusal::Answer,
        Refusal::Proof,
    ];
    let texts: BTreeSet<String> = refusals.iter().map(ToString::to_string).collect();
    assert_eq!(texts.len(), refusals.len());
    assert!(texts.contains("the author of the rules is not trusted"));
}
