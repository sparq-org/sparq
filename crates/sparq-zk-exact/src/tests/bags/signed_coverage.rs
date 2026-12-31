use super::*;
use crate::coverage::{tests::fixture, AssertionV1};
use ed25519_dalek::Signer;
use service::StoredRequest;

#[test]
fn count_unreturned_payments() {
    let (issuer, policy) = fixture();
    let wallet = [Imported::import(&payments(1, 3)).unwrap()];
    let agreement = Agreement::create(&[&wallet[0]]).unwrap();
    let mut r = req(
        "SELECT (COUNT(*) AS ?n) { ?s :amount ?v FILTER NOT EXISTS { ?s :returned true } }",
        1,
    );
    r.input_commitment = Some(agreement.commitment);
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    let stored = StoredRequest::create(r.clone(), &owner, [9; 32]).unwrap();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let local = StoredRequest::read(stored.bytes(), r.issuers.clone(), &key).unwrap();

    let message = policy.signing_bytes(&local, r.from, r.until).unwrap();
    let assertion = AssertionV1 {
        valid_from: r.from,
        valid_until: r.until,
        signature: issuer.sign(&message).to_bytes(),
    };
    let inputs = Inputs {
        agreement: Some(&agreement),
        ..Inputs::default()
    };
    let wire = local
        .present_many(
            &key,
            &r.domain,
            &wallet,
            &inputs,
            Clock::new(4).slot(),
            |_| Some(vec![0]),
        )
        .unwrap();
    let once = Once(Default::default());
    let result = policy
        .verify(&stored, &assertion, &owner, &wire, &r.domain, &once)
        .unwrap();
    assert_eq!(result.scope, policy.scope);
    assert_eq!(result.commitment, agreement.commitment);
    assert_eq!(result.request_digest, stored.request().digest);
    let select = result.acceptance.select.unwrap();
    assert_eq!(select.variables, ["n"]);
    // Two payments, only s0 returned. Check the typed answer, including multiplicity.
    assert_eq!(
        select.rows,
        vec![vec![Some(Term::Literal(oxrdf::Literal::from(1_i64)))]]
    );
}
