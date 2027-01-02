//! A real proof of `unlinkable_delegated_n16_c4_i4_d10_a4`: a program shows a claim for the
//! hidden holder of a credential, who has allowed it.
//!
//! The inputs come from `sparq_zk_unlinkable::delegated`. The tests of the single constraints
//! are beside the circuit, in `zk/compose/compose_core/src/delegated.nr`. Not externally
//! audited (sq-qhy4).

use oxrdf::{Literal, NamedNode, Triple};
use sparq_zk::commit::commit_triples;
use sparq_zk::field::{field_to_be_bytes_32, Fr};
use sparq_zk::sig::SecretKey;
use sparq_zk_compose::driver::{DriverError, ProgramProver};
use sparq_zk_compose::manifest::StatusListSnapshot;
use sparq_zk_compose::verifier::InMemorySeenNonces;
use sparq_zk_unlinkable::delegated::{admit, inputs, Delegation, Request, Terms, PROGRAM};
use sparq_zk_unlinkable::{Credential, Place, Policy, Refusal};
use std::path::Path;

mod support;

const SHOP: &str = "https://wine.example";

fn iri(name: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("https://city.example/ns#{name}"))
}

/// The line of `Prover.toml` for one number of the first table.
fn line<'a>(toml: &'a str, name: &str) -> &'a str {
    let start = format!("{name} = ");
    toml.lines().find(|line| line.starts_with(&start)).unwrap()
}

#[test]
fn a_program_shows_a_claim_for_a_hidden_holder() {
    let Some(live) = support::gate(
        "a_program_shows_a_claim_for_a_hidden_holder",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let [city, alice, program, other] = [1, 20, 30, 31].map(SecretKey::from_seed);
    let list = StatusListSnapshot {
        status_list: "https://city.example/status/7".into(),
        version: 3,
        bits: vec![0; 128],
    };
    let place = Place {
        list: list.status_list.clone(),
        version: 3,
        index: 5,
        list_blinding: Fr::from(1000u64),
        index_blinding: Fr::from(2000u64),
    };
    let facts = [
        Triple::new(iri("alice"), iri("ageOver"), Literal::from(18)),
        Triple::new(iri("alice"), iri("name"), Literal::from("Alice")),
    ];
    let graph = commit_triples(&facts, Fr::from(3000u64)).unwrap();
    let card = Credential::issue(&city, graph, &alice.public_key(), place).unwrap();
    let policy = Policy::new(&[city.public_key()], &[list], 3).unwrap();
    let allow = |key: &SecretKey| {
        let terms = Terms {
            verifier: Some(SHOP.into()),
            until: 1_800_000_000,
            predicates: Some(vec![iri("ageOver")]),
        };
        Delegation::sign(&card, &alice, &key.public_key(), terms).unwrap()
    };
    let request = |challenge: u64| Request {
        challenge: Fr::from(challenge),
        verifier: SHOP.into(),
        period: "2027-01-14".into(),
        now: 1_799_900_000,
        claims: vec![(iri("ageOver"), Literal::from(18).into())],
    };

    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let workspace = crates.parent().unwrap().join("zk").join("compose");
    let dir = std::env::temp_dir().join(format!("sparq_{PROGRAM}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let prover = ProgramProver::new(workspace, PROGRAM).unwrap();
    let key = prover.canonical_vk(&dir).unwrap();
    let bytes =
        |fields: &[Fr]| -> Vec<u8> { fields.iter().flat_map(field_to_be_bytes_32).collect() };
    let (challenges, visits) = (InMemorySeenNonces::new(), InMemorySeenNonces::new());

    let made = inputs(&card, &allow(&program), &program, &policy, &request(1)).unwrap();
    let proof = prover.prove(&made.prover_toml, &dir, "first").unwrap();
    assert_eq!(
        proof.public_inputs,
        bytes(&made.public_inputs),
        "nothing else is public"
    );
    let visit = |request: &Request| {
        let holds = |public: &[Fr]| {
            prover
                .verify_with(&proof.proof, &bytes(public), &key, &dir)
                .unwrap()
        };
        admit(
            &policy,
            request,
            made.nullifier,
            &challenges,
            &visits,
            holds,
        )
    };
    // The proof is for this moment and this question, and has one chance.
    let mut later = request(2);
    later.now += 1;
    assert_eq!(visit(&later), Err(Refusal::Proof));
    assert_eq!(visit(&request(1)), Ok(()));
    assert_eq!(visit(&request(1)), Err(Refusal::Challenge));

    // Without the checks of the crate, the circuit still makes no proof for another program
    // with the same delegation, or for a second delegation as if it were another person's.
    let second = inputs(&card, &allow(&other), &other, &policy, &request(3)).unwrap();
    assert_eq!(second.nullifier, made.nullifier);
    let refused = |changed: String, reason: &str| match prover.execute(&changed, "refused") {
        Err(DriverError::Tool { stderr, .. }) => assert!(stderr.contains(reason), "{stderr}"),
        other => panic!("{other:?}"),
    };
    let toml = &made.prover_toml;
    let secret = line(&second.prover_toml, "dsk");
    refused(
        toml.replace(line(toml, "dsk"), secret),
        "holder key mismatch",
    );
    refused(
        toml.replace(line(toml, "nullifier"), "nullifier = \"7\""),
        "nullifier is not that of the credential in this period",
    );

    let _ = std::fs::remove_dir_all(&dir);
    support::complete(live);
}
