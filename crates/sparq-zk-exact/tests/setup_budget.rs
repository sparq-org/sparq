//! An oversized request still reports the measured setup size to clients.
use sparq_merkle_suite::{columns, poseidon::keypair_from_seed};
use sparq_zk_exact::{Checks, Error, Issuer, Request, Setup, StatusPolicy};

#[test]
fn oversized_setup_reports_the_size_before_refusing_admission_and_generation() {
    // A new thread starts with an empty thread-local setup size cache.
    std::thread::spawn(|| {
        let request = Request {
            query: "PREFIX : <urn:payments:> CONSTRUCT { ?s :q ?v } WHERE {
                ?s <https://schema.org/name> ?v
                FILTER(?v NOT IN (0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23)
                    && ?v NOT IN (24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47))
            }"
            .into(),
            digest: [8; 32],
            domain: "https://shop.example".into(),
            challenge: [4; 32],
            from: 1,
            until: 90,
            max_bytes: 1 << 20,
            max_results: 256,
            min_credentials: 1,
            max_credentials: 4,
            verification_key: [1; 32],
            allowed_types: vec![columns::LICENCE.into()],
            issuers: vec![Issuer {
                schema: columns::WIDE_SCHEMA,
                iri: "urn:authority:1".into(),
                method: "urn:key:1".into(),
                key: keypair_from_seed(&[1; 32]).public_key().into(),
            }],
            checks: Checks {
                holder_binding: Some(vec![]),
                status: Some(StatusPolicy {
                    accepted: vec![[1; 32]],
                    allow_missing: false,
                }),
                ..Default::default()
            },
            trust_list: None,
            input_commitment: None,
        };
        let report = request.explain();
        let size = report.setup_bytes;
        let limit = 128 * 1024 * 1024;
        assert!(size > limit);
        assert_eq!(
            report.first_failure,
            Some(format!("setup bytes {size} > {limit}"))
        );
        assert_eq!(
            request.admit(request.verification_key).err(),
            Some(Error::Capacity)
        );
        assert_eq!(Setup::generate_for(&request).err(), Some(Error::Capacity));
    })
    .join()
    .unwrap();
}
