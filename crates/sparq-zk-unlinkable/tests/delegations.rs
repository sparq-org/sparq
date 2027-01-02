//! What a holder allows a delegate, and what the crate refuses before a proof is made.

use oxrdf::{Literal, NamedNode, Term};
use sparq_zk::delegation::verifier_name;
use sparq_zk::field::Fr;
use sparq_zk::nullifier::{credential_nullifier, epoch, nullifier};
use sparq_zk::sig::SecretKey;
use sparq_zk_compose::verifier::InMemorySeenNonces;
use sparq_zk_unlinkable::delegated::{admit, inputs, public_inputs, Delegation, Request, Terms};
use sparq_zk_unlinkable::{Error, Presentation, Refusal};

mod people;
use people::*;

const SHOP: &str = "https://shop.example";
const END: u64 = 1_800_000_000;

fn delegate() -> SecretKey {
    SecretKey::from_seed(31)
}

fn terms() -> Terms {
    Terms {
        verifier: Some(SHOP.into()),
        until: END,
        predicates: Some(vec![iri("livesIn"), iri("ageOver")]),
    }
}

fn delegation(terms: Terms) -> Delegation {
    Delegation::sign(&credential(), &holder(), &delegate().public_key(), terms).unwrap()
}

fn request(claims: Vec<(NamedNode, Term)>) -> Request {
    Request {
        challenge: n(42),
        verifier: SHOP.into(),
        period: "2027-01-14".into(),
        now: END,
        claims,
    }
}

fn show(delegation: &Delegation, request: &Request) -> Result<Presentation, Error> {
    inputs(&credential(), delegation, &delegate(), &policy(), request)
}

#[test]
fn the_verifier_computes_the_public_inputs_alone() {
    let request = request(vec![adult(), (iri("livesIn"), iri("Oxford").into())]);
    let made = show(&delegation(terms()), &request).unwrap();
    let expected = public_inputs(&policy(), &request, made.nullifier).unwrap();
    assert_eq!(made.public_inputs, expected);
    let day = epoch(SHOP, "2027-01-14");
    assert_eq!(expected[0], n(42));
    assert_eq!(
        expected[3..8],
        [n(2), verifier_name(SHOP), n(END), day, made.nullifier]
    );
    assert_eq!(expected.len(), 16);
    // Nothing says who the delegate is, or what the holder allowed.
    let open = Terms {
        verifier: None,
        until: END + 5,
        predicates: None,
    };
    let other = SecretKey::from_seed(32);
    let key = other.public_key();
    let delegation = Delegation::sign(&credential(), &holder(), &key, open).unwrap();
    let same = inputs(&credential(), &delegation, &other, &policy(), &request).unwrap();
    assert_eq!(same.public_inputs, expected);
    assert_ne!(same.prover_toml, made.prover_toml);
}

#[test]
fn a_credential_has_one_number_per_verifier_and_period() {
    let open = delegation(Terms {
        verifier: None,
        ..terms()
    });
    let number = |request: &Request| show(&open, request).unwrap().nullifier;
    let monday = request(vec![adult()]);
    let mut tuesday = monday.clone();
    tuesday.period = "2027-01-15".into();
    let mut elsewhere = monday.clone();
    elsewhere.verifier = "https://pub.example".into();
    let numbers = [&monday, &tuesday, &elsewhere].map(number);
    assert_ne!(numbers[0], numbers[1]);
    assert_ne!(numbers[0], numbers[2]);
    assert_ne!(numbers[1], numbers[2]);
    // It is not the number that the holder shows without a delegation.
    let day = epoch(SHOP, "2027-01-14");
    assert_ne!(Some(numbers[0]), nullifier(&holder(), &day));
    assert_ne!(numbers[0], credential_nullifier(&n(1), &day));
    // Another credential of the same holder has another number.
    let second = credential_at(place("a", 3, 6));
    let key = delegate().public_key();
    let allowed = Delegation::sign(&second, &holder(), &key, terms()).unwrap();
    let shown = inputs(&second, &allowed, &delegate(), &policy(), &monday).unwrap();
    assert_ne!(shown.nullifier, numbers[0]);
}

#[test]
fn a_holder_can_allow_their_own_key() {
    let key = holder().public_key();
    let own = Delegation::sign(&credential(), &holder(), &key, terms()).unwrap();
    let request = request(vec![adult()]);
    let shown = inputs(&credential(), &own, &holder(), &policy(), &request).unwrap();
    let by_delegate = show(&delegation(terms()), &request).unwrap();
    assert_eq!(shown.public_inputs, by_delegate.public_inputs);
}

#[test]
fn only_the_holder_can_allow_it_and_only_the_delegate_can_use_it() {
    let thief = SecretKey::from_seed(3);
    let key = thief.public_key();
    let refused = Delegation::sign(&credential(), &thief, &key, terms());
    assert_eq!(refused.unwrap_err(), Error::AnotherHolder);

    let request = request(vec![adult()]);
    let honest = delegation(terms());
    let taken = |delegation: &Delegation| {
        inputs(&credential(), delegation, &thief, &policy(), &request).unwrap_err()
    };
    assert_eq!(taken(&honest), Error::AnotherDelegate);
    let mut changed = honest.clone();
    changed.delegate = sparq_zk::sig::holder_key_digest(&key).unwrap();
    assert_eq!(taken(&changed), Error::Delegation);
    changed.holder = key;
    assert_eq!(taken(&changed), Error::AnotherHolder);
}

#[test]
fn each_part_of_a_delegation_is_signed() {
    let request = request(vec![adult()]);
    let changes: [fn(&mut Delegation); 8] = [
        |d| d.terms.verifier = None,
        |d| d.terms.verifier = Some("https://pub.example".into()),
        |d| d.terms.until += 1,
        |d| d.terms.predicates = None,
        |d| d.terms.predicates = Some(vec![iri("ageOver")]),
        |d| d.terms.predicates.as_mut().unwrap().push(iri("name")),
        |d| d.signature = "00".into(),
        |d| d.signature.replace_range(100..101, "g"),
    ];
    for (i, change) in changes.into_iter().enumerate() {
        let mut changed = delegation(terms());
        change(&mut changed);
        assert_eq!(
            show(&changed, &request).unwrap_err(),
            Error::Delegation,
            "{i}"
        );
    }
    // A delegation is for one credential.
    let second = credential_at(place("a", 3, 6));
    let first = delegation(terms());
    let refused = inputs(&second, &first, &delegate(), &policy(), &request);
    assert_eq!(refused.unwrap_err(), Error::Delegation);
}

#[test]
fn the_terms_of_the_holder_count() {
    let delegation = delegation(terms());
    let honest = request(vec![adult(), (iri("livesIn"), iri("Oxford").into())]);
    assert!(show(&delegation, &honest).is_ok());

    let mut late = honest.clone();
    late.now = END + 1;
    assert_eq!(show(&delegation, &late).unwrap_err(), Error::Ended);
    let mut elsewhere = honest.clone();
    elsewhere.verifier = "https://pub.example".into();
    assert_eq!(
        show(&delegation, &elsewhere).unwrap_err(),
        Error::AnotherVerifier
    );
    let mut curious = honest.clone();
    let name = (iri("name"), Literal::from("Alice").into());
    curious.claims = vec![adult(), name];
    let refused = show(&delegation, &curious).unwrap_err();
    assert_eq!(
        refused,
        Error::NotAllowed("<https://example.org/name>".into())
    );
}

#[test]
fn terms_have_one_to_four_predicates() {
    let sign = |names: &[&str]| {
        let mut terms = terms();
        terms.predicates = Some(names.iter().map(|name| iri(name)).collect());
        Delegation::sign(&credential(), &holder(), &delegate().public_key(), terms)
    };
    assert!(sign(&["a", "b", "c", "ageOver"]).is_ok());
    let many = Error::TooLarge {
        what: "predicates",
        count: 5,
        limit: 4,
    };
    assert_eq!(sign(&["a", "b", "c", "d", "e"]).unwrap_err(), many);
    assert_eq!(sign(&[]).unwrap_err(), Error::NoClaims);
}

#[test]
fn the_checks_of_the_credential_are_the_same() {
    let request = request(vec![adult()]);
    let key = delegate().public_key();
    let refused = |credential: &sparq_zk_unlinkable::Credential| {
        let allowed = Delegation::sign(credential, &holder(), &key, terms()).unwrap();
        inputs(credential, &allowed, &delegate(), &policy(), &request).unwrap_err()
    };
    assert_eq!(refused(&credential_at(place("a", 3, 3))), Error::Revoked);
    assert_eq!(refused(&credential_at(place("a", 1, 5))), Error::Version);
    let mut unsigned = credential();
    unsigned.place.index = 6;
    assert_eq!(refused(&unsigned), Error::Signature);

    let mut other = request.clone();
    other.claims = vec![(iri("ageOver"), Literal::from(21).into())];
    let honest = delegation(terms());
    assert_eq!(show(&honest, &other).unwrap_err(), Error::Claims);
    other.claims.clear();
    assert_eq!(show(&honest, &other).unwrap_err(), Error::NoClaims);
}

#[test]
fn a_visit_is_admitted_once() {
    let first = request(vec![adult()]);
    let made = show(&delegation(terms()), &first).unwrap();
    let (challenges, visits) = (InMemorySeenNonces::new(), InMemorySeenNonces::new());
    let visit = |request: &Request, holds: bool| {
        let expected = public_inputs(&policy(), request, made.nullifier).unwrap();
        let check = |public: &[Fr]| {
            assert_eq!(public, expected);
            holds
        };
        admit(
            &policy(),
            request,
            made.nullifier,
            &challenges,
            &visits,
            check,
        )
    };
    let again = |challenge| Request {
        challenge: n(challenge),
        ..first.clone()
    };
    assert_eq!(visit(&first, false), Err(Refusal::Proof));
    assert_eq!(visit(&first, true), Err(Refusal::Challenge));
    assert_eq!(visit(&again(43), true), Ok(()));
    assert_eq!(visit(&again(44), true), Err(Refusal::SecondVisit));
    let empty = Request {
        claims: vec![],
        ..again(45)
    };
    let refused = admit(&policy(), &empty, n(1), &challenges, &visits, |_| true);
    assert_eq!(refused, Err(Refusal::Request(Error::NoClaims)));
}
