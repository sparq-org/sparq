//! Real proofs of `unlinkable_claims_n16_c4_i4_d10_a4`: a holder shows claims from a
//! credential in two shops, and the shops find nothing in common but the claims.
//!
//! The inputs come from `sparq-zk-unlinkable`. The tests of the single constraints are beside
//! the circuit, in `zk/compose/compose_core/src/unlinkable.nr`. Not externally audited
//! (sq-qhy4).

use oxrdf::{Literal, NamedNode, Triple};
use sparq_zk::commit::commit_triples;
use sparq_zk::field::{field_to_be_bytes_32, field_to_hex, Fr};
use sparq_zk::nullifier::epoch;
use sparq_zk::sig::{PublicKey, SecretKey};
use sparq_zk_compose::driver::{DriverError, ProgramProver};
use sparq_zk_compose::manifest::StatusListSnapshot;
use sparq_zk_compose::verifier::InMemorySeenNonces;
use sparq_zk_unlinkable::{
    admit, inputs, Credential, Place, Policy, Presentation, Refusal, Request, PROGRAM,
};
use std::path::{Path, PathBuf};

mod support;

const LIST: &str = "https://city.example/status/7";

fn iri(name: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("https://city.example/ns#{name}"))
}

/// A residence card with a blank node, so that the salt matters too, and `more` facts besides
/// the usual five.
fn card(issuer: &SecretKey, holder: &PublicKey, name: &str, index: u64, more: i64) -> Credential {
    let person = iri(name);
    let address = oxrdf::BlankNode::new_unchecked("address");
    let mut facts = vec![
        Triple::new(person.clone(), iri("ageOver"), Literal::from(18)),
        Triple::new(person.clone(), iri("residentOf"), iri("Oxford")),
        Triple::new(person.clone(), iri("address"), address.clone()),
        Triple::new(address, iri("street"), Literal::from("High Street")),
        Triple::new(person.clone(), iri("name"), Literal::from(name)),
    ];
    facts.extend((0..more).map(|year| {
        Triple::new(
            person.clone(),
            iri("paidFeeFor"),
            Literal::from(2010 + year),
        )
    }));
    let place = Place {
        list: LIST.into(),
        version: 3,
        index,
        list_blinding: Fr::from(1000 + index),
        index_blinding: Fr::from(2000 + index),
    };
    let graph = commit_triples(&facts, Fr::from(3000 + index)).unwrap();
    Credential::issue(issuer, graph, holder, place).unwrap()
}

struct Shop {
    prover: ProgramProver,
    dir: PathBuf,
    key: Vec<u8>,
    policy: Policy,
    challenges: InMemorySeenNonces,
    visits: InMemorySeenNonces,
}

impl Shop {
    fn new(policy: Policy) -> Self {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let workspace = crates.parent().unwrap().join("zk").join("compose");
        let dir = std::env::temp_dir().join(format!("sparq_{PROGRAM}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prover = ProgramProver::new(workspace, PROGRAM).unwrap();
        Shop {
            key: prover.canonical_vk(&dir).unwrap(),
            prover,
            dir,
            policy,
            challenges: InMemorySeenNonces::new(),
            visits: InMemorySeenNonces::new(),
        }
    }

    fn request(&self, shop: &str, day: &str, challenge: u64) -> Request {
        Request {
            challenge: Fr::from(challenge),
            epoch: epoch(shop, day),
            claims: vec![
                (iri("ageOver"), Literal::from(18).into()),
                (iri("residentOf"), iri("Oxford").into()),
            ],
        }
    }

    fn prove(&self, made: &Presentation) -> Vec<u8> {
        let tag = format!("visit_{}", &field_to_hex(&made.nullifier)[2..12]);
        let proof = self
            .prover
            .prove(&made.prover_toml, &self.dir, &tag)
            .unwrap();
        assert_eq!(
            proof.public_inputs,
            bytes(&made.public_inputs),
            "nothing else is public"
        );
        proof.proof
    }

    fn admit(&self, request: &Request, nullifier: Fr, proof: &[u8]) -> Result<(), Refusal> {
        admit(
            &self.policy,
            request,
            nullifier,
            &self.challenges,
            &self.visits,
            |public| {
                self.prover
                    .verify_with(proof, &bytes(public), &self.key, &self.dir)
                    .unwrap()
            },
        )
    }
}

impl Drop for Shop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn bytes(fields: &[Fr]) -> Vec<u8> {
    fields.iter().flat_map(field_to_be_bytes_32).collect()
}

#[test]
fn two_presentations_have_only_the_claims_in_common() {
    let Some(live) = support::gate(
        "two_presentations_have_only_the_claims_in_common",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let cities: Vec<SecretKey> = (1..=3).map(SecretKey::from_seed).collect();
    let (alice, bob) = (SecretKey::from_seed(20), SecretKey::from_seed(21));
    let mut list = StatusListSnapshot {
        status_list: LIST.into(),
        version: 3,
        bits: vec![0; 128],
    };
    list.bits[1] = 0b0100; // place 10 is revoked
    let keys: Vec<PublicKey> = cities.iter().map(SecretKey::public_key).collect();
    let shop = Shop::new(Policy::new(&keys, &[list], 2).unwrap());

    let card_of_alice = card(&cities[1], &alice.public_key(), "Alice", 5, 0);
    let monday = shop.request("https://pub.example", "2027-02-01", 1);
    let first = inputs(&card_of_alice, &alice, &shop.policy, &monday).unwrap();
    let proof = shop.prove(&first);

    // A proof has one chance, also when somebody else takes it first.
    assert_eq!(
        shop.admit(&monday, first.nullifier + Fr::from(1u64), &proof),
        Err(Refusal::Proof)
    );
    assert_eq!(
        shop.admit(&monday, first.nullifier, &proof),
        Err(Refusal::Challenge)
    );

    // The same evening in the same place, twice.
    let request = shop.request("https://pub.example", "2027-02-01", 2);
    let second = inputs(&card_of_alice, &alice, &shop.policy, &request).unwrap();
    assert_eq!(second.nullifier, first.nullifier);
    let proof = shop.prove(&second);
    assert_eq!(shop.admit(&request, second.nullifier, &proof), Ok(()));
    let request = shop.request("https://pub.example", "2027-02-01", 3);
    let third = inputs(&card_of_alice, &alice, &shop.policy, &request).unwrap();
    let proof = shop.prove(&third);
    assert_eq!(
        shop.admit(&request, third.nullifier, &proof),
        Err(Refusal::SecondVisit)
    );

    // Somebody else, with a card of another city that has no room left, and Alice in another shop: what the shops
    // see differs in the challenge, the epoch and the number, and in nothing else.
    let card_of_bob = card(&cities[2], &bob.public_key(), "Bob", 6, 11);
    let request = shop.request("https://pub.example", "2027-02-01", 4);
    let other = inputs(&card_of_bob, &bob, &shop.policy, &request).unwrap();
    let proof = shop.prove(&other);
    assert_eq!(shop.admit(&request, other.nullifier, &proof), Ok(()));
    let request = shop.request("https://club.example", "2027-02-01", 5);
    let elsewhere = inputs(&card_of_alice, &alice, &shop.policy, &request).unwrap();
    for (seen, changed) in [(&other, vec![0, 5]), (&elsewhere, vec![0, 4, 5])] {
        let differs: Vec<usize> = (0..second.public_inputs.len())
            .filter(|&i| second.public_inputs[i] != seen.public_inputs[i])
            .collect();
        assert_eq!(differs, changed);
    }

    // Without the checks of the crate, the circuit still makes no proof for a revoked card or
    // with the secret of somebody else.
    let revoked = card(&cities[0], &alice.public_key(), "Alice", 10, 0);
    assert_eq!(
        inputs(&revoked, &alice, &shop.policy, &request).unwrap_err(),
        sparq_zk_unlinkable::Error::Revoked
    );
    let honest = inputs(&card_of_alice, &alice, &shop.policy, &request).unwrap();
    let secret = |toml: &str| {
        let line = toml.lines().find(|line| line.starts_with("hsk = "));
        line.unwrap().to_owned()
    };
    let stolen = honest
        .prover_toml
        .replace(&secret(&honest.prover_toml), &secret(&other.prover_toml));
    match shop.prover.execute(&stolen, "stolen") {
        Err(DriverError::Tool { stderr, .. }) => {
            assert!(stderr.contains("holder key mismatch"), "{stderr}")
        }
        other => panic!("{other:?}"),
    }
    support::complete(live);
}
