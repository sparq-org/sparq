#![cfg(feature = "authenticated-rdf")]
#[path = "support/issuance.rs"]
mod issuance;

use sparq_proved_evaluator_model::{authenticated_rdf as auth, v3::CanonicalResult};

#[test]
fn compact_es256_and_w3c_base_proofs_authenticate_the_queried_graph() {
    for witness in issuance::cases() {
        let journal = auth::evaluate(&witness).unwrap();
        assert_eq!(journal.result, CanonicalResult::Ask(true));
        assert!(journal.signed_messages.is_empty());
        assert_eq!(
            journal.cryptosuite,
            witness.request.policy.cryptosuite.name()
        );
        for changed in issuance::controls(&witness) {
            assert!(auth::evaluate(&changed).is_err(), "{}", journal.cryptosuite);
        }
        let mut detached = witness;
        detached.request.policy.signature_mode = auth::SignatureMode::Revealed;
        assert!(auth::validate_request(&detached.request).is_err());
    }
}
