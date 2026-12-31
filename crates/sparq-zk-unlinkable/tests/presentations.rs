//! What the crate refuses before a proof is made, and the order of the verifier's checks.

use std::cell::Cell;
use std::collections::BTreeSet;

use oxrdf::{BlankNode, Literal, NamedNode, Term, Triple};
use sparq_zk::commit::commit_triples;
use sparq_zk::field::Fr;
use sparq_zk::nullifier::{epoch, nullifier};
use sparq_zk::sig::{PublicKey, SecretKey};
use sparq_zk_compose::manifest::StatusListSnapshot;
use sparq_zk_compose::verifier::{InMemorySeenNonces, SeenNonces, VerifierNonce};
use sparq_zk_unlinkable::{
    admit, inputs, public_inputs, Credential, Error, Place, Policy, Refusal, Request, FACTS,
};

fn iri(name: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("https://example.org/{name}"))
}

fn n(number: u64) -> Fr {
    Fr::from(number)
}

fn issuer() -> SecretKey {
    SecretKey::from_seed(1)
}

fn holder() -> SecretKey {
    SecretKey::from_seed(2)
}

fn list(name: &str, version: u64) -> StatusListSnapshot {
    let mut bits = vec![0; 128];
    bits[0] = 0b1000; // place 3 is revoked
    StatusListSnapshot {
        status_list: format!("https://example.org/lists/{name}"),
        version,
        bits,
    }
}

fn place(name: &str, version: u64, index: u64) -> Place {
    Place {
        list: list(name, version).status_list,
        version,
        index,
        list_blinding: n(8),
        index_blinding: n(9),
    }
}

/// Two people, so that a claim can be true of one and not of the other.
fn facts() -> Vec<Triple> {
    vec![
        Triple::new(iri("alice"), iri("ageOver"), Literal::from(18)),
        Triple::new(iri("alice"), iri("livesIn"), iri("Oxford")),
        Triple::new(iri("bob"), iri("ageOver"), Literal::from(65)),
        Triple::new(iri("bob"), iri("livesIn"), iri("Leeds")),
    ]
}

fn credential_at(place: Place) -> Credential {
    let graph = commit_triples(&facts(), n(7)).unwrap();
    Credential::issue(&issuer(), graph, &holder().public_key(), place).unwrap()
}

fn credential() -> Credential {
    credential_at(place("a", 3, 5))
}

fn policy() -> Policy {
    let issuers = [SecretKey::from_seed(4).public_key(), issuer().public_key()];
    Policy::new(&issuers, &[list("b", 3), list("a", 3), list("a", 1)], 2).unwrap()
}

fn request(claims: Vec<(NamedNode, Term)>) -> Request {
    Request {
        challenge: n(42),
        epoch: epoch("https://shop.example", "2027-01-31"),
        claims,
    }
}

fn adult() -> (NamedNode, Term) {
    (iri("ageOver"), Literal::from(18).into())
}

fn error(credential: &Credential, holder: &SecretKey, policy: &Policy) -> Error {
    inputs(credential, holder, policy, &request(vec![adult()])).unwrap_err()
}

#[test]
fn the_verifier_computes_the_public_inputs_alone() {
    let request = request(vec![adult(), (iri("livesIn"), iri("Oxford").into())]);
    let made = inputs(&credential(), &holder(), &policy(), &request).unwrap();
    let number = nullifier(&holder(), &request.epoch).unwrap();
    assert_eq!(made.nullifier, number);
    assert_eq!(
        made.public_inputs,
        public_inputs(&policy(), &request, number).unwrap()
    );
    let [challenge, _, _, version, period, shown] = made.public_inputs[..6] else {
        unreachable!()
    };
    assert_eq!(
        (challenge, version, period, shown),
        (n(42), n(2), request.epoch, number)
    );
    // Two claims, and the last one again for the empty places.
    let claims = &made.public_inputs[6..];
    assert_eq!(claims.len(), 8);
    assert_ne!(claims[..2], claims[2..4]);
    assert_eq!(claims[2..4], claims[4..6]);
    assert_eq!(claims[2..4], claims[6..]);
}

#[test]
fn every_part_of_a_policy_and_a_request_changes_the_public_inputs() {
    let keys = [issuer().public_key(), holder().public_key()];
    let lists = [list("a", 3), list("b", 3)];
    let expected =
        |policy: Policy, request: Request| public_inputs(&policy, &request, n(1)).unwrap();
    let base = expected(
        Policy::new(&keys, &lists, 2).unwrap(),
        request(vec![adult()]),
    );
    let mut revoked = lists.clone();
    revoked[1].bits[9] = 1;
    let mut later = request(vec![adult()]);
    later.epoch = epoch("https://shop.example", "2027-02-01");
    let mut fresh = request(vec![adult()]);
    fresh.challenge = n(43);
    let other_claim = request(vec![(iri("ageOver"), Literal::from(21).into())]);
    let same = || request(vec![adult()]);
    for (policy, request, place) in [
        (Policy::new(&keys, &lists, 2), fresh, 0),
        (Policy::new(&keys[..1], &lists, 2), same(), 1),
        (Policy::new(&keys, &revoked, 2), same(), 2),
        (Policy::new(&keys, &lists, 3), same(), 3),
        (Policy::new(&keys, &lists, 2), later, 4),
        (Policy::new(&keys, &lists, 2), other_claim, 7),
    ] {
        let changed = expected(policy.unwrap(), request);
        let first = (0..base.len()).find(|&i| base[i] != changed[i]);
        assert_eq!(first, Some(place));
    }
}

#[test]
fn only_the_holder_of_the_key_can_show_a_credential() {
    let thief = SecretKey::from_seed(3);
    assert_eq!(
        error(&credential(), &thief, &policy()),
        Error::AnotherHolder
    );
}

#[test]
fn each_part_of_the_credential_is_signed() {
    let changes: [fn(&mut Credential); 8] = [
        |c| c.graph = commit_triples(&facts()[1..], n(7)).unwrap(),
        |c| c.graph.salt = n(70),
        |c| c.place.list = "https://example.org/lists/b".into(),
        |c| c.place.version = 4,
        |c| c.place.index = 6,
        |c| c.place.list_blinding = n(80),
        |c| c.place.index_blinding = n(90),
        |c| c.issuer = SecretKey::from_seed(4).public_key(),
    ];
    for (place, change) in changes.into_iter().enumerate() {
        let mut changed = credential();
        change(&mut changed);
        assert_eq!(
            error(&changed, &holder(), &policy()),
            Error::Signature,
            "change {place}"
        );
    }
    // The holder is signed too: a thief who writes their own key into it gets no further.
    let thief = SecretKey::from_seed(3);
    let graph = commit_triples(&facts(), n(7)).unwrap();
    let own = Credential::issue(&issuer(), graph, &thief.public_key(), place("a", 3, 5)).unwrap();
    let mut stolen = credential();
    stolen.holder = own.holder;
    assert_eq!(error(&stolen, &thief, &policy()), Error::Signature);
    stolen.signature = "no signature".into();
    assert_eq!(error(&stolen, &thief, &policy()), Error::Signature);
}

#[test]
fn the_policy_decides_about_issuers_and_lists() {
    let lists = [list("a", 3)];
    let stranger = [SecretKey::from_seed(4).public_key()];
    let known = [issuer().public_key()];
    let policy = |issuers: &[PublicKey], lists: &[StatusListSnapshot], version| {
        Policy::new(issuers, lists, version).unwrap()
    };
    let refused = |policy| error(&credential(), &holder(), &policy);
    assert_eq!(refused(policy(&stranger, &lists, 0)), Error::Issuer);
    assert_eq!(refused(policy(&known, &[list("b", 3)], 0)), Error::List);
    assert_eq!(refused(policy(&known, &[list("a", 2)], 0)), Error::List);
    assert_eq!(refused(policy(&known, &lists, 4)), Error::Version);
    let at_the_limit = policy(&known, &lists, 3);
    let request = request(vec![adult()]);
    assert!(inputs(&credential(), &holder(), &at_the_limit, &request).is_ok());

    let old = credential_at(place("a", 1, 5));
    assert_eq!(error(&old, &holder(), &self::policy()), Error::Version);
    let revoked = credential_at(place("a", 3, 3));
    assert_eq!(error(&revoked, &holder(), &self::policy()), Error::Revoked);
    // A place behind the end of the list has no path in its tree.
    let nowhere = credential_at(place("a", 3, 1024));
    assert_eq!(error(&nowhere, &holder(), &self::policy()), Error::List);
}

#[test]
fn all_claims_have_to_be_about_the_same_thing() {
    let show = |claims| inputs(&credential(), &holder(), &policy(), &request(claims));
    let in_town = |town: &str| (iri("livesIn"), Term::from(iri(town)));
    assert!(show(vec![adult(), in_town("Oxford")]).is_ok());
    assert!(show(vec![in_town("Leeds")]).is_ok(), "the second person");
    // Each is in the graph, but no one has both.
    assert_eq!(show(vec![adult(), in_town("Leeds")]), Err(Error::Claims));
    assert_eq!(show(vec![in_town("Paris")]), Err(Error::Claims));
    assert_eq!(show(vec![]), Err(Error::NoClaims));
    let blank: Term = BlankNode::new_unchecked("b").into();
    assert_eq!(
        show(vec![(iri("livesIn"), blank)]),
        Err(Error::Term("_:b".into()))
    );
    assert!(show(vec![adult(); 4]).is_ok());
    assert_eq!(
        show(vec![adult(); 5]),
        Err(Error::TooLarge {
            what: "claims",
            count: 5,
            limit: 4
        })
    );
}

#[test]
fn what_does_not_fit_is_refused() {
    let many = |count: usize| {
        let fact = |i| Triple::new(iri("alice"), iri("knows"), iri(&format!("p{i}")));
        let graph = commit_triples(&(0..count).map(fact).collect::<Vec<_>>(), n(7)).unwrap();
        Credential::issue(&issuer(), graph, &holder().public_key(), place("a", 3, 5))
    };
    let too_large = |what, count, limit| Error::TooLarge { what, count, limit };
    let full = many(FACTS).unwrap();
    let last = request(vec![(iri("knows"), iri("p15").into())]);
    assert!(inputs(&full, &holder(), &policy(), &last).is_ok());
    assert_eq!(
        many(FACTS + 1).unwrap_err(),
        too_large("facts", FACTS + 1, FACTS)
    );

    let keys = vec![issuer().public_key(); 17];
    let lists = vec![list("a", 3); 17];
    assert!(Policy::new(&keys[..16], &lists[..16], 0).is_ok());
    assert_eq!(
        Policy::new(&keys, &[], 0).unwrap_err(),
        too_large("issuers", 17, 16)
    );
    assert_eq!(
        Policy::new(&[], &lists, 0).unwrap_err(),
        too_large("status lists", 17, 16)
    );
    let mut long = list("a", 3);
    long.bits.push(0);
    assert_eq!(
        Policy::new(&[], &[long], 0).unwrap_err(),
        too_large("places on a status list", 1032, 1024)
    );
}

#[test]
fn a_verifier_checks_in_the_order_that_protects_the_holder() {
    let (challenges, visits) = (InMemorySeenNonces::new(), InMemorySeenNonces::new());
    let checks = Cell::new(0);
    let visit = |challenge, number, holds: bool| {
        let mut request = request(vec![adult()]);
        request.challenge = n(challenge);
        let expected = public_inputs(&policy(), &request, n(number)).unwrap();
        admit(
            &policy(),
            &request,
            n(number),
            &challenges,
            &visits,
            |public| {
                checks.set(checks.get() + 1);
                assert_eq!(public, expected);
                holds
            },
        )
    };
    // A proof that fails uses up its challenge, and not the visit of the number beside it.
    assert_eq!(visit(1, 100, false), Err(Refusal::Proof));
    assert_eq!(visit(1, 100, true), Err(Refusal::Challenge));
    assert_eq!(
        checks.get(),
        1,
        "no second look at a proof for an old challenge"
    );
    assert_eq!(visit(2, 100, true), Ok(()));
    assert_eq!(visit(3, 100, true), Err(Refusal::SecondVisit));
    assert_eq!(visit(4, 101, true), Ok(()));
    assert_eq!(checks.get(), 4);

    // A request that can't be proved uses up nothing.
    let empty = request(vec![]);
    assert_eq!(
        admit(&policy(), &empty, n(1), &challenges, &visits, |_| true),
        Err(Refusal::Request(Error::NoClaims))
    );
    assert!(challenges.record_fresh(&VerifierNonce::from_field(empty.challenge)));
}

/// A server shows or logs why it turned a visitor away.
#[test]
fn every_refusal_says_why() {
    let errors = [
        Error::Term(iri("a").to_string()),
        Error::TooLarge {
            what: "facts",
            count: 17,
            limit: 16,
        },
        Error::NoClaims,
        Error::Claims,
        Error::HolderKey,
        Error::AnotherHolder,
        Error::Signature,
        Error::Issuer,
        Error::List,
        Error::Version,
        Error::Revoked,
    ];
    let refusals = [Refusal::Challenge, Refusal::Proof, Refusal::SecondVisit];
    let texts: BTreeSet<String> = errors.iter().map(ToString::to_string).collect();
    let more: BTreeSet<String> = refusals.iter().map(ToString::to_string).collect();
    assert_eq!(texts.union(&more).count(), errors.len() + refusals.len());
    assert!(texts.contains("17 facts, but the circuit has room for 16"));
    assert!(texts.contains("a commitment can't hold the term <https://example.org/a>"));

    // A refusal because of the request passes the reason on.
    let request = Refusal::Request(Error::Revoked);
    assert_eq!(request.to_string(), Error::Revoked.to_string());
    let source = std::error::Error::source(&request).unwrap();
    assert_eq!(source.to_string(), Error::Revoked.to_string());
    assert!(std::error::Error::source(&Refusal::Proof).is_none());
}
