//! The issuer, the holder, their credential and the policy in the tests of both programs.

use oxrdf::{Literal, NamedNode, Term, Triple};
use sparq_zk::commit::commit_triples;
use sparq_zk::field::Fr;
use sparq_zk::sig::SecretKey;
use sparq_zk_compose::manifest::StatusListSnapshot;
use sparq_zk_unlinkable::{Credential, Place, Policy};

pub fn iri(name: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("https://example.org/{name}"))
}

pub fn n(number: u64) -> Fr {
    Fr::from(number)
}

pub fn issuer() -> SecretKey {
    SecretKey::from_seed(1)
}

pub fn holder() -> SecretKey {
    SecretKey::from_seed(2)
}

pub fn list(name: &str, version: u64) -> StatusListSnapshot {
    let mut bits = vec![0; 128];
    bits[0] = 0b1000; // place 3 is revoked
    StatusListSnapshot {
        status_list: format!("https://example.org/lists/{name}"),
        version,
        bits,
    }
}

pub fn place(name: &str, version: u64, index: u64) -> Place {
    Place {
        list: list(name, version).status_list,
        version,
        index,
        list_blinding: n(8),
        index_blinding: n(9),
    }
}

/// Two people, so that a claim can be true of one and not of the other.
pub fn facts() -> Vec<Triple> {
    vec![
        Triple::new(iri("alice"), iri("ageOver"), Literal::from(18)),
        Triple::new(iri("alice"), iri("livesIn"), iri("Oxford")),
        Triple::new(iri("bob"), iri("ageOver"), Literal::from(65)),
        Triple::new(iri("bob"), iri("livesIn"), iri("Leeds")),
    ]
}

pub fn credential_at(place: Place) -> Credential {
    let graph = commit_triples(&facts(), n(7)).unwrap();
    Credential::issue(&issuer(), graph, &holder().public_key(), place).unwrap()
}

pub fn credential() -> Credential {
    credential_at(place("a", 3, 5))
}

pub fn policy() -> Policy {
    let issuers = [SecretKey::from_seed(4).public_key(), issuer().public_key()];
    Policy::new(&issuers, &[list("b", 3), list("a", 3), list("a", 1)], 2).unwrap()
}

pub fn adult() -> (NamedNode, Term) {
    (iri("ageOver"), Literal::from(18).into())
}
