use super::*;
use crate::tests::{licence, request};
use crate::Imported;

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
}
