use super::*;
use crate::tests::{licence, request};
use crate::{Imported, IssuerKey, StatusPolicy};
use sparq_merkle_suite::columns;

// Hold the source fixed while varying one public input at a time. The
// first approval must still be resident during every independent miss.
fn check_shape_misses(cache: &mut HolderCache, first: &Approved, req: &Request) {
    for change in [
        |r: &mut Request| r.max_credentials = 2,
        |r: &mut Request| r.checks.holder_binding = Some(vec![]),
        |r: &mut Request| {
            r.checks.status = Some(StatusPolicy {
                accepted: vec![[1; 32]],
                allow_missing: false,
            });
        },
        |r: &mut Request| {
            r.issuers.truncate(1);
            let key = columns::link::SigningKey::ed25519([7; 32]);
            r.issuers[0].key = IssuerKey::Linkable(key.public_key());
        },
        |r: &mut Request| {
            for issuer in &mut r.issuers {
                issuer.schema = columns::WIDE_SCHEMA;
            }
        },
    ] {
        let mut other = req.clone();
        change(&mut other);
        other.check_fields(other.verification_key).unwrap();
        let setup = Setup::generate_for(&other).unwrap();
        let pin = setup.verifier().unwrap().digest();
        let bytes = setup.encode();
        drop(setup);
        let (approved, sources) = observe_local(|| cache.prefetch(pin, &bytes).unwrap());
        assert_eq!(sources, [Some(req.query.clone())]);
        assert!(!Arc::ptr_eq(&first.template, &approved.template));
        assert_eq!(approved.digest(), pin);
        assert!(cache.evict(pin));
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(
            cache.entries[0].approved.artifact_digest,
            first.artifact_digest
        );
    }
}

#[test]
fn subject_binding_requires_a_separate_template() {
    let mut age = request([1; 32]);
    let subject = age
        .clone()
        .subject_age("2009-05-23", 1_767_225_600_000, vec![[1; 32]])
        .unwrap();
    age.checks = subject.checks.clone();
    let shape = Shape {
        holder: true,
        status: true,
        ..Shape::BASE
    };
    assert_eq!(age.shape_for_generation().unwrap(), shape);
    assert_eq!(
        subject.shape_for_generation().unwrap(),
        Shape {
            subject: true,
            ..shape
        }
    );

    let mut cache = HolderCache::default();
    let mut approve = |req: &Request| {
        req.check_fields(req.verification_key).unwrap();
        let setup = Setup::generate_for(req).unwrap();
        let pin = setup.verifier().unwrap().digest();
        let bytes = setup.encode();
        drop(setup);
        let (approved, sources) = observe_local(|| cache.prefetch(pin, &bytes).unwrap());
        assert_eq!(sources, [None]);
        assert_eq!(approved.digest(), pin);
        approved
    };
    let first = approve(&age);
    let second = approve(&subject);
    assert!(!Arc::ptr_eq(&first.template, &second.template));
    assert_eq!(cache.entries.len(), 2);
    assert_eq!(
        cache.entries[0].approved.artifact_digest,
        first.artifact_digest
    );
}

// max_results caps admission. The canonical header records the compiled
// result width even when the caller allows more rows.
fn check_result_limit() {
    let mut req = request([1; 32]);
    req.query = "SELECT ?v { ?s <urn:payments:amount> ?v }".into();
    req.max_results = 8;
    req.max_bytes = 1 << 18;
    let setup = Setup::generate_for(&req).unwrap();
    let pin = setup.verifier().unwrap().digest();
    let mut bytes = setup.encode();
    drop(setup);
    let mut cache = HolderCache::default();
    let first = cache.prefetch(pin, &bytes).unwrap();
    req.verification_key = pin;
    let comparisons = || first.comparisons.load(std::sync::atomic::Ordering::Relaxed);
    let ((), sources) = observe_local(|| {
        let plan = first.validated(&req).unwrap();
        assert_eq!(comparisons(), 1);
        req.max_results = 7;
        assert_eq!(req.shape_for_generation().unwrap_err(), Error::Capacity);
        assert_eq!(first.validated(&req).unwrap_err(), Error::Refused);
        assert_eq!(comparisons(), 1);
        req.max_results = 9;
        let fresh = first.validated(&req).unwrap();
        assert!(!Arc::ptr_eq(&plan, &fresh));
        assert_eq!(comparisons(), 2);
        assert!(Arc::ptr_eq(&fresh, &first.validated(&req).unwrap()));
        assert_eq!(comparisons(), 2);
    });
    assert!(sources.is_empty());
    let shape = req.shape_for_generation().unwrap();
    assert!(first.verifier.shape.same_template(&shape));

    // Smaller bounds fail admission. Larger noncanonical headers fail decoding.
    for (bound, error) in [(7u16, Error::Capacity), (9, Error::Key)] {
        bytes[5..7].copy_from_slice(&bound.to_be_bytes());
        assert_eq!(cache.prefetch(pin, &bytes).err(), Some(error));
    }
    let rotated = Setup::generate_for(&req).unwrap();
    let new_pin = rotated.verifier().unwrap().digest();
    assert_ne!(new_pin, pin);
    let (second, sources) = observe_local(|| cache.prefetch(new_pin, &rotated.encode()).unwrap());
    assert!(sources.is_empty());
    assert!(Arc::ptr_eq(&first.template, &second.template));
}

#[test]
fn rotated_keys_share_only_identical_local_templates() {
    let mut req = request([1; 32]);
    req.query = "ASK { ?s <https://schema.org/name> ?name }".into();
    let original = Setup::generate_for(&req).unwrap();
    assert!(original.1.program.is_some());
    let old_owner = original.verifier().unwrap();
    let old_pin = old_owner.digest();
    let mut cache = HolderCache::default();
    let original_bytes = original.encode();
    let first = cache.prefetch(old_pin, &original_bytes).unwrap();
    let one = cache.retained_bytes();
    check_shape_misses(&mut cache, &first, &req);

    // A different spelling has the same structure, key and matrix digest.
    // It must still be compiled independently, including its source.
    let mut other = req.clone();
    other.query.push(' ');
    let alternate = Setup(original.0, other.shape_for_generation().unwrap());
    assert_eq!(alternate.1, original.1);
    let (separate, sources) =
        observe_local(|| cache.prefetch(old_pin, &alternate.encode()).unwrap());
    assert_eq!(sources, [Some(other.query)]);
    assert_eq!(separate.matrix_digest, first.matrix_digest);
    assert!(!Arc::ptr_eq(&separate.template, &first.template));

    let mut rotated = Setup::generate_for(&req).unwrap();
    let owner = rotated.verifier().unwrap();
    let pin = owner.digest();
    assert_ne!(pin, old_pin);
    let bytes = rotated.encode();
    let before = cache.retained_bytes();
    let (second, sources) = observe_local(|| cache.prefetch(pin, &bytes).unwrap());
    assert!(sources.is_empty());
    assert!(Arc::ptr_eq(&first.template, &second.template));
    assert!(!Arc::ptr_eq(&first.pk, &second.pk));
    assert!(!Arc::ptr_eq(&first.last, &second.last));
    assert_eq!(second.digest(), pin);
    assert_eq!(
        cache.retained_bytes(),
        before + cache.entries[2].key_bytes + second.prover.bytes(false)
    );

    // Sharing the template must not refresh the older artifact.
    let order = |c: &HolderCache| {
        c.entries
            .iter()
            .map(|e| e.approved.artifact_digest)
            .collect::<Vec<_>>()
    };
    let saved = order(&cache);
    assert_eq!(
        saved,
        [
            first.artifact_digest,
            separate.artifact_digest,
            second.artifact_digest
        ]
    );

    // Neither a wrong pin, a dimension mismatch nor incorrect prover
    // queries under the right pin may refresh or insert an approval.
    let small = Setup(fixture().0, rotated.1.clone());
    let small_pin = small.verifier().unwrap().digest();
    rotated.0.pk.l_query[0] = (rotated.0.pk.l_query[0] + G1Affine::generator()).into();
    assert_eq!(rotated.verifier().unwrap().digest(), pin);
    let (_, sources) = observe_local(|| {
        assert_eq!(cache.prefetch(pin, &original_bytes).err(), Some(Error::Key));
        assert_eq!(
            cache.prefetch(small_pin, &small.encode()).err(),
            Some(Error::Plan)
        );
        assert_eq!(
            cache.prefetch(pin, &rotated.encode()).err(),
            Some(Error::Key)
        );
    });
    assert!(sources.is_empty());
    assert_eq!(order(&cache), saved);
    assert!(cache.evict(old_pin));
    assert_eq!(order(&cache), [second.artifact_digest]);
    assert_eq!(cache.retained_bytes(), one);
    assert!(cache.evict(pin));
    assert_eq!(cache.retained_bytes(), 0);

    // Outstanding approvals must still prove with their own keys.
    let doc = licence(1, &[], false);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let plain = sparq_engine::ask(&graph, &req.query).unwrap();
    let wallet = [Imported::import(&doc).unwrap()];
    for (key, verifier, wrong) in [(&first, &old_owner, &owner), (&second, &owner, &old_owner)] {
        req.verification_key = verifier.digest();
        let response = key
            .prove(&req, &req.domain, &wallet, |_| Some(0), |_, _| true)
            .unwrap();
        assert_eq!(response.answer, plain);
        verifier.verify(&req, &response).unwrap();
        assert_eq!(wrong.verify(&req, &response), Err(Error::Key));

        // Keep the statement and matching pin fixed so verification reaches the proof.
        let mut mismatched = verifier.clone();
        mismatched.prepared = wrong.prepared.clone();
        assert_eq!(mismatched.verify(&req, &response), Err(Error::Proof));
    }
    check_result_limit();
}
