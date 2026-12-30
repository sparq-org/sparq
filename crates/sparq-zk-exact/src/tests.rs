use super::*;
use crate::{artifacts::TEMPLATE, relation::Relation};
use ark_bn254::Fr;
use sparq_merkle_suite::{
    columns::{self, Credential},
    poseidon::keypair_from_seed,
};

pub(crate) const QUERY: &str = r#"PREFIX schema: <https://schema.org/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }"#;
struct Clock(std::cell::Cell<u64>);
impl service::ReleaseClock for Clock {
    fn now(&self) -> u64 {
        self.0.get()
    }
    fn wait_until(&self, second: u64) {
        self.0.set(second);
    }
}
impl Clock {
    fn new(time: u64) -> Self {
        Self(std::cell::Cell::new(time))
    }
    fn slot(&self) -> service::ReleaseSlot<'_> {
        service::ReleaseSlot {
            at: self.0.get() + 1,
            clock: self,
            consent: &|_, _| true,
        }
    }
}
pub(crate) fn issuer(i: u8) -> Issuer {
    Issuer {
        schema: columns::SCHEMA,
        iri: format!("urn:authority:{i}"),
        method: format!("urn:key:{i}"),
        key: keypair_from_seed(&[i; 32]).public_key().into(),
    }
}
pub(super) fn request(key: Digest) -> Request {
    Request {
        digest: [8; 32],
        domain: "https://shop.example".into(),
        challenge: [4; 32],
        from: 1,
        until: 90,
        max_bytes: 4096,
        max_results: 1,
        min_credentials: 1,
        max_credentials: 1,
        verification_key: key,
        allowed_types: vec![columns::LICENCE.into()],
        issuers: vec![issuer(1), issuer(2)],
        checks: Checks::default(),
        trust_list: None,
        input_commitment: None,
        query: QUERY.into(),
    }
}
pub(super) fn licence(i: u8, dates: &[&str], flag: bool) -> Credential {
    let mut text = format!(
        r#"<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:authority:{i}> .
<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:driver> .
<urn:vc> <https://www.w3.org/2018/credentials#validFrom> "2026-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTime> .
<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://licensing.example/vocab#DrivingLicence> .
<urn:driver> <https://licensing.example/vocab#licenceNumber> "EXAMP904120AB9" .
<urn:driver> <https://schema.org/name> "Alex Example" .
"#
    );
    if flag {
        text.push_str("<urn:driver> <https://licensing.example/vocab#ageOver18> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n")
    }
    for date in dates {
        text.push_str(&format!("<urn:driver> <https://schema.org/birthDate> \"{date}\"^^<http://www.w3.org/2001/XMLSchema#date> .\n"))
    }
    columns::issue(
        &text,
        &issuer(i).method,
        &keypair_from_seed(&[i; 32]),
        [5; 32],
    )
    .unwrap()
}

pub(super) fn imported(i: u8, dates: &[&str], flag: bool) -> Imported {
    Imported::import(&licence(i, dates, flag)).unwrap()
}

// A witness the prover cannot even compute (for example a nonce that
// disagrees with the recovered R, or a key with no prime-order half)
// counts as unsatisfied.
fn satisfied(r: Relation) -> bool {
    let Ok(a) = r.assignment() else {
        return false;
    };
    let m = &TEMPLATE.matrices;
    let eval = |j: usize, i: usize| m[j][i].iter().map(|(x, k)| *x * a[*k]).sum::<Fr>();
    (0..m[0].len()).all(|i| eval(0, i) * eval(1, i) == eval(2, i))
}

#[test]
fn exact_bit() {
    let req = request([1; 32]);
    let mut r = Relation::prepare(
        &req,
        &req.admit([1; 32]).unwrap(),
        &imported(2, &["2009-05-23"], true),
    )
    .unwrap();
    assert!(r.statement.answer);
    assert!(satisfied(r.clone()));
    r.statement.answer = false;
    assert!(!satisfied(r));
}

fn assert_expected_prover() {
    if let Some(expected) = std::env::var_os("SPARQ_EXPECT_EXACT_PROVER") {
        assert_eq!(expected, crate::PROVER, "unexpected native prover");
    }
}

#[test]
fn e2e() {
    use crate::witness::encode;
    use ark_bn254::{Bn254, Fq2, G2Affine};
    use ark_groth16::Proof;
    use ark_serialize::CanonicalDeserialize;
    assert_expected_prover();
    let setup = Setup::generate().unwrap();
    let verifier = setup.verifier().unwrap();
    let bytes = setup.encode();
    let mut cache = HolderCache::default();
    let pin = verifier.digest();
    assert!(cache.prefetch(pin, &bytes[..bytes.len() - 1]).is_err());
    let approved = cache.prefetch(pin, &bytes).unwrap();
    assert!(std::sync::Arc::ptr_eq(
        &approved.pk,
        &cache.prefetch(pin, &bytes).unwrap().pk
    ));
    assert!(matches!(cache.prefetch([0; 32], &bytes), Err(Error::Key)));
    let mut req = request(verifier.digest());
    let mut wrong_template = approved.clone();
    wrong_template.matrix_digest[0] ^= 1;
    assert!(matches!(
        wrong_template.prove(
            &req,
            &req.domain,
            &[],
            |_| panic!("matrix before selection"),
            |_, _| panic!("unexpected release")
        ),
        Err(Error::Refused)
    ));
    // Reuse the checked plan only for the complete public request.
    let plan = approved.validated(&req).unwrap();
    let hit = cache.prefetch(pin, &bytes).unwrap();
    assert!(std::sync::Arc::ptr_eq(&plan, &hit.validated(&req).unwrap()));
    assert!(wrong_template.validated(&req).is_err());
    let comparisons = || {
        approved
            .comparisons
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    let before = comparisons();
    let mut changed = req.clone();
    changed.query.push_str(" # same digest and shape");
    let other = approved.validated(&changed).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&plan, &other));
    assert_eq!(comparisons(), before + 1);
    changed.challenge[0] ^= 1;
    let fresh = hit.validated(&changed).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&fresh, &other));
    assert_eq!(comparisons(), before + 1);
    changed.max_bytes = 0;
    assert!(hit.validated(&changed).is_err());
    assert!(!std::sync::Arc::ptr_eq(
        &plan,
        &approved.validated(&req).unwrap()
    ));
    let mut unpinned = req.clone();
    unpinned.verification_key = [0; 32];
    assert!(matches!(
        approved.prove(
            &unpinned,
            &req.domain,
            &[],
            |_| panic!("before consent"),
            |_, _| true
        ),
        Err(Error::Refused)
    ));
    let mut source = licence(1, &["1990-04-12"], false);
    let c = Imported::import(&source).unwrap();
    source.document.clear();
    assert!(Imported::import(&source).is_err());
    let prove = |r: &Request, c: &Imported| {
        approved.prove(
            r,
            &r.domain,
            std::slice::from_ref(c),
            |_| Some(0),
            |_, _| true,
        )
    };
    crate::prover::cross_verify(&approved, &req, &[&c], &Inputs::default());
    let e = prove(&req, &c).unwrap();
    assert!(e.answer);
    verifier.verify(&req, &e).unwrap();
    let before = comparisons();
    for i in [1, 2] {
        let mut fresh = req.clone();
        fresh.challenge[0] = i;
        let evidence = prove(&fresh, &c).unwrap();
        verifier.verify(&fresh, &evidence).unwrap();
        assert!(verifier.verify(&req, &evidence).is_err());
    }
    let mut policy = req.clone();
    policy.issuers = vec![issuer(2)];
    assert!(matches!(prove(&policy, &c), Err(Error::Refused)));
    assert_eq!(comparisons(), before);
    let mut damaged = approved.clone();
    std::sync::Arc::make_mut(&mut damaged.pk).delta_g1 = Default::default();
    assert!(matches!(
        damaged.prove(
            &req,
            &req.domain,
            std::slice::from_ref(&c),
            |_| Some(0),
            |_, _| true
        ),
        Err(Error::Refused)
    ));
    for (i, dates, flag, expected) in [
        (1, vec!["1990-04-12"], true, true),
        (2, vec!["2009-05-23"], false, true),
        (2, vec!["2009-05-24"], true, false),
        (2, vec![], true, false),
        (1, vec!["2010-01-01", "2012-02-29"], false, false),
        (2, vec!["2010-01-01", "2000-02-29"], true, true),
    ] {
        let other = prove(&req, &imported(i, &dates, flag)).unwrap();
        assert_eq!(other.answer, expected);
        assert_ne!(other.proof, e.proof);
        assert_ne!(other.commitment, e.commitment);
        assert_eq!(other.proof.len(), e.proof.len());
        verifier.verify(&req, &other).unwrap();
    }
    for change in [
        |r: &mut Request| r.allowed_types[0].push('x'),
        |r: &mut Request| r.allowed_types.clear(),
        |r: &mut Request| r.allowed_types.push(columns::LICENCE.into()),
        |r: &mut Request| r.digest[0] ^= 1,
        |r: &mut Request| r.domain.push('x'),
        |r: &mut Request| r.challenge[0] ^= 1,
        |r: &mut Request| r.from += 1,
        |r: &mut Request| r.until += 1,
        |r: &mut Request| r.max_bytes += 1,
        |r: &mut Request| r.max_results += 1,
        |r: &mut Request| r.verification_key[0] ^= 1,
        |r: &mut Request| r.issuers[0].iri.push('x'),
        |r: &mut Request| r.issuers[0].method.push('x'),
        |r: &mut Request| r.issuers[0].key = issuer(3).key,
        |r: &mut Request| r.issuers[1] = issuer(3),
        |r: &mut Request| r.issuers.truncate(1),
        |r: &mut Request| r.checks.holder_binding = Some(vec![]),
        |r: &mut Request| r.query.push(' '),
        |r: &mut Request| r.query = QUERY.replace("2009", "2008"),
    ] {
        let mut changed = req.clone();
        change(&mut changed);
        assert!(verifier.verify(&changed, &e).is_err());
    }
    let proof = Proof::<Bn254>::deserialize_compressed(e.proof.as_slice()).unwrap();
    let k =
        ark_ed_on_bn254::EdwardsAffine::deserialize_compressed(e.commitment.as_slice()).unwrap();
    let mut inputs = statement::Statement::new(
        &req,
        &req.admit(verifier.digest()).unwrap(),
        true,
        k,
        Default::default(),
    )
    .public();
    assert!(verifier.accepts(&proof, &inputs).unwrap());
    inputs[0] += Fr::from(1);
    assert!(!verifier.accepts(&proof, &inputs).unwrap());
    for change in [
        |e: &mut Evidence| e.answer = !e.answer,
        |e: &mut Evidence| e.commitment[1] ^= 4,
        |e: &mut Evidence| e.pseudonym = Some([0; 32]),
        |e: &mut Evidence| e.proof.push(0),
        |e: &mut Evidence| e.proof.truncate(127),
        |e: &mut Evidence| e.proof.fill(255),
    ] {
        let mut changed = e.clone();
        change(&mut changed);
        assert!(verifier.verify(&req, &changed).is_err());
    }
    let mut changed = e.clone();
    changed.commitment = encode(&(-k)).try_into().unwrap();
    assert_eq!(verifier.verify(&req, &changed), Err(Error::Proof));
    for point in 0..3 {
        let mut p = proof.clone();
        match point {
            0 => p.a = -p.a,
            1 => p.b = -p.b,
            _ => p.c = -p.c,
        }
        changed = e.clone();
        changed.proof = encode(&p);
        assert_eq!(verifier.verify(&req, &changed), Err(Error::Proof));
    }
    let mut p = proof;
    p.b = (1u64..)
        .filter_map(|x| G2Affine::get_point_from_x_unchecked(Fq2::from(x), false))
        .find(|pt| !pt.is_in_correct_subgroup_assuming_on_curve())
        .unwrap();
    changed.proof = encode(&p);
    assert_eq!(verifier.verify(&req, &changed), Err(Error::Encoding));
    let stale = Setup::generate().unwrap();
    let other = stale.verifier().unwrap();
    assert_ne!(other.digest(), verifier.digest());
    assert_eq!(other.verify(&req, &e), Err(Error::Key));
    req.verification_key = other.digest();
    assert_eq!(other.verify(&req, &e), Err(Error::Proof));
    req.verification_key = verifier.digest();
    req.query = QUERY.replace("2009-05-23", "1990-04-11");
    req.issuers.truncate(1);
    assert!(!prove(&req, &c).unwrap().answer);
    req.issuers[0] = issuer(3);
    assert!(matches!(prove(&req, &c), Err(Error::Refused)));
    incoming(&verifier, &bytes, &stale, &c);
    draft(&approved, &verifier, &c);
}

#[test]
fn ordered_profile_statement_context() {
    let req = request([1; 32]);
    let statement = statement::Statement::new(
        &req,
        &req.admit([1; 32]).unwrap(),
        true,
        Default::default(),
        Default::default(),
    );
    // Independent Python hashlib calculation over EXACTX02, the seven
    // length-prefixed v16 ASK strings and the fixed big-endian fields.
    // Split the SHA-256 digest into two big-endian limbs.
    // Both endpoints share the encoder, so a round trip cannot pin this.
    assert_eq!(
        statement.context,
        [
            Fr::from(0x24b5f57d64de6a05ea972f5ca90562fb_u128),
            Fr::from(0xe2a3743869580b3da983d9646ad89945_u128),
        ]
    );
}

fn incoming(v: &VerifierKey, artifact: &[u8], stale: &Setup, c: &Imported) {
    use service::{Incoming, IssuerSource, ReleaseSlot, StoredRequest};
    struct Once(std::cell::Cell<bool>);
    impl service::AcceptOnce for Once {
        fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<()> {
            assert!(!self.0.replace(true));
            Ok(())
        }
    }
    let req = request(v.digest());
    let stored = StoredRequest::create(req.clone(), v, [23; 32]).unwrap();
    // Reuse the approved key only after an unconditional in-slot fetch and
    // full artifact digest comparison. A corrupted artifact under the same
    // pin must fail before selection, even after a successful presentation.
    let mut cache = HolderCache::default();
    let first = cache.prefetch(v.digest(), artifact).unwrap();
    let mut corrupt = artifact.to_vec();
    corrupt.push(0);
    let stale_bytes = stale.encode();
    assert_ne!(stale.verifier().unwrap().digest(), v.digest());
    for download in [artifact, &corrupt, &stale_bytes, artifact] {
        let changed = download != artifact;
        let clock = Clock::new(2);
        let fetches = std::cell::Cell::new(0);
        let selected = std::cell::Cell::new(false);
        let msg = StoredRequest::create(req.clone(), v, [42; 32]).unwrap();
        let consented = std::cell::Cell::new(false);
        let slot = ReleaseSlot {
            consent: &|_, _| {
                consented.set(true);
                true
            },
            ..clock.slot()
        };
        let before = artifacts::body_decodes();
        let outcome = slot.receive_with_cache(
            &mut cache,
            Incoming {
                request: msg.bytes(),
                origin: &req.domain,
                pin: v.digest(),
                issuers: IssuerSource::Resolved(req.issuers.clone()),
            },
            || {
                fetches.set(fetches.get() + 1);
                Ok(download.to_vec())
            },
            std::slice::from_ref(c),
            &Inputs::default(),
            |_| {
                selected.set(true);
                Some(vec![0])
            },
        );
        assert_eq!(fetches.get(), 1);
        assert_eq!(clock.0.get(), 3);
        assert_eq!(selected.get(), !changed);
        assert_eq!(consented.get(), !changed);
        // A stale but otherwise valid setup must fail on its verifier pin
        // before decoding the full key, even with the correct key cached.
        if download == stale_bytes {
            assert_eq!(artifacts::body_decodes(), before);
        }
        if changed {
            assert_eq!(outcome, Err(Error::Refused));
        } else {
            assert!(
                msg.verify(
                    v,
                    &outcome.unwrap(),
                    &req.domain,
                    &Once(std::cell::Cell::new(false))
                )
                .unwrap()
                .answer
            );
        }
        assert!(std::sync::Arc::ptr_eq(
            &first.pk,
            &cache.prefetch(v.digest(), artifact).unwrap().pk
        ));
    }
    assert_eq!(
        first.comparisons.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    let mut expired = req.clone();
    expired.until = 10;
    let expired = StoredRequest::create(expired, v, [23; 32]).unwrap();
    let mut malformed: serde_json::Value = serde_json::from_slice(stored.bytes()).unwrap();
    assert_eq!(
        malformed["proofMethod"][0]["parameters"]["profile"],
        "algebra-bn254-v16"
    );
    malformed["query"] = "invalid query".into();
    let malformed = serde_json::to_vec(&malformed).unwrap();
    // Reject an earlier profile before downloading a key, even if all
    // other request fields and the verifier pin match.
    let current = std::str::from_utf8(stored.bytes()).unwrap();
    let legacy = current.replace(PROFILE, "algebra-bn254-v10");
    let other = current.replace(PROFILE, "algebra-bn254-v15");
    assert_ne!(current, legacy);
    assert_ne!(current, other);
    for case in [
        "late", "fetch", "artifact", "pin", "stale", "request", "expired", "origin", "syntax",
        "decline", "legacy", "other", "ok",
    ] {
        let fetched = std::cell::Cell::new(false);
        let clock = Clock::new(if case == "late" { 66 } else { 2 });
        let called = std::cell::Cell::new(false);
        let consent = std::cell::Cell::new(false);
        let slot = ReleaseSlot {
            at: 66,
            clock: &clock,
            consent: &|_, e| {
                assert!(!consent.replace(true));
                assert!(e.answer);
                assert!(called.get());
                assert_eq!(clock.0.get(), 4);
                case != "decline"
            },
        };
        let incoming = Incoming {
            request: match case {
                "request" => b"{}",
                "expired" => expired.bytes(),
                "syntax" => &malformed,
                "legacy" => legacy.as_bytes(),
                "other" => other.as_bytes(),
                _ => stored.bytes(),
            },
            origin: if case == "origin" {
                "https://different.example"
            } else {
                &req.domain
            },
            pin: if case == "pin" { [0; 32] } else { v.digest() },
            issuers: IssuerSource::Resolved(req.issuers.clone()),
        };
        let before = artifacts::body_decodes();
        let result = slot.receive(
            incoming,
            || {
                assert!(!fetched.replace(true));
                assert_eq!(clock.0.replace(4), 2);
                match case {
                    "fetch" => Err(Error::Store),
                    "artifact" => Ok(artifact[..8].to_vec()),
                    // The request and pin match. Only the download is stale.
                    "stale" => Ok(stale.encode()),
                    _ => Ok(artifact.to_vec()),
                }
            },
            std::slice::from_ref(c),
            &Inputs::default(),
            |_| {
                assert_eq!(clock.0.get(), 4);
                called.set(true);
                Some(vec![0])
            },
        );
        assert_eq!(clock.0.get(), 66);
        assert_eq!(
            fetched.get(),
            matches!(case, "ok" | "decline" | "artifact" | "fetch" | "stale"),
            "{case}"
        );
        let prepared = matches!(case, "ok" | "decline");
        assert_eq!(
            artifacts::body_decodes() - before,
            usize::from(prepared),
            "{case}"
        );
        assert_eq!(called.get(), prepared, "{case}");
        assert_eq!(consent.get(), prepared, "{case}");
        if case == "ok" {
            assert!(
                stored
                    .verify(
                        v,
                        &result.unwrap(),
                        &req.domain,
                        &Once(std::cell::Cell::new(false))
                    )
                    .unwrap()
                    .answer
            );
        } else {
            assert_eq!(result.unwrap_err(), Error::Refused);
        }
    }
}

fn draft(approved: &Approved, v: &VerifierKey, c: &Imported) {
    use service::{Acceptance, StoredRequest};
    let session = [33; 32];
    let req = request(v.digest());
    let stored = StoredRequest::create(req.clone(), v, session).unwrap();
    let holder = StoredRequest::read(stored.bytes(), req.issuers.clone(), approved).unwrap();
    let present = |c: &Imported| {
        holder
            .present(
                approved,
                &req.domain,
                std::slice::from_ref(c),
                crate::tests::Clock::new(req.from).slot(),
                |_| Some(0),
            )
            .unwrap()
    };
    // Enter preparation at different times, but do not expose the
    // candidate or a decline until the same wall-clock second.
    for (start, available, allow) in [
        (2, true, true),
        (44, true, true),
        (3, false, true),
        (4, true, false),
    ] {
        let clock = Clock::new(start);
        let approved_result = std::cell::Cell::new(false);
        let slot = service::ReleaseSlot {
            at: 66,
            clock: &clock,
            consent: &|_, e| {
                assert!(e.answer);
                approved_result.set(true);
                allow
            },
        };
        let wallet = if available {
            std::slice::from_ref(c)
        } else {
            &[]
        };
        let out = holder.present(approved, &req.domain, wallet, slot, |_| Some(0));
        assert_eq!(approved_result.get(), available);
        assert_eq!(out.is_ok(), available && allow);
        assert_eq!(clock.0.get(), 66);
    }
    // Even a valid proof cannot escape through an early wakeup.
    struct Early;
    impl service::ReleaseClock for Early {
        fn now(&self) -> u64 {
            2
        }
        fn wait_until(&self, _: u64) {}
    }
    let slot = service::ReleaseSlot {
        at: 66,
        clock: &Early,
        consent: &|_, _| true,
    };
    assert_eq!(
        holder.present(approved, &req.domain, std::slice::from_ref(c), slot, |_| {
            Some(0)
        }),
        Err(Error::Refused)
    );
    let first = present(c);
    for other in [
        present(c),
        present(&imported(2, &["2009-05-23", "2011-04-18"], true)),
    ] {
        assert_eq!(first.len(), other.len());
        let json = |bytes: &[u8]| serde_json::from_slice::<serde_json::Value>(bytes).unwrap();
        let mut a = json(&first);
        let b = json(&other);
        assert_ne!(a["inputCommitment"], b["inputCommitment"]);
        assert_ne!(a["proof"]["proofValue"], b["proof"]["proofValue"]);
        a["inputCommitment"] = b["inputCommitment"].clone();
        a["proof"]["proofValue"] = b["proof"]["proofValue"].clone();
        assert_eq!(a, b);
    }
    let wallet = std::slice::from_ref(c);
    for (origin, now) in [
        ("https://relay.example", req.from),
        (&*req.domain, req.until + 1),
    ] {
        assert_eq!(
            holder.present(
                approved,
                origin,
                wallet,
                crate::tests::Clock::new(now).slot(),
                |_| panic!("invalid request")
            ),
            Err(Error::Refused)
        );
    }
    for entries in [&[][..], wallet] {
        let called = std::cell::Cell::new(false);
        assert_eq!(
            holder.present(
                approved,
                &req.domain,
                entries,
                crate::tests::Clock::new(req.until - 1).slot(),
                |r| {
                    assert_eq!(r.domain, req.domain);
                    called.set(true);
                    None
                }
            ),
            Err(Error::Refused)
        );
        assert!(called.get());
        assert_eq!(
            holder.present(
                approved,
                &req.domain,
                entries,
                crate::tests::Clock::new(req.until - 1).slot(),
                |_| Some(1)
            ),
            Err(Error::Refused)
        );
    }
    assert_eq!(
        holder.present(
            approved,
            &req.domain,
            &[imported(3, &[], false)],
            crate::tests::Clock::new(req.from).slot(),
            |_| Some(0)
        ),
        Err(Error::Refused)
    );
    let mut doc: serde_json::Value = serde_json::from_slice(stored.bytes()).unwrap();
    doc["holderBinding"] = serde_json::json!({});
    assert!(matches!(
        StoredRequest::read(doc.to_string().as_bytes(), req.issuers.clone(), approved),
        Err(Error::Refused)
    ));
    doc.as_object_mut().unwrap().remove("holderBinding");
    let original = doc.clone();
    let mut optional = original.clone();
    optional["proofMethod"][0]["parameters"]["minCredentials"] = 0.into();
    let optional = StoredRequest::read(
        optional.to_string().as_bytes(),
        req.issuers.clone(),
        approved,
    )
    .unwrap();
    assert_ne!(stored.request().digest, optional.request().digest);
    let empty = approved
        .prove_many(
            optional.request(),
            &req.domain,
            &[],
            &Inputs::default(),
            |_| Some(vec![]),
            |_, _| true,
        )
        .unwrap();
    assert!(!empty.answer);
    v.verify(optional.request(), &empty).unwrap();
    let mut wrong_empty = empty.clone();
    wrong_empty.commitment[0] ^= 1;
    assert!(v.verify(optional.request(), &wrong_empty).is_err());
    assert!(v.verify(stored.request(), &empty).is_err());
    for field in ["minCredentials", "maxCredentials", "schema", "allowedTypes"] {
        let mut changed = original.clone();
        let invalid = if field == "minCredentials" { 2 } else { 0 };
        changed["proofMethod"][0]["parameters"][field] = invalid.into();
        assert!(StoredRequest::read(
            changed.to_string().as_bytes(),
            req.issuers.clone(),
            approved
        )
        .is_err());
    }
    doc["proofMethod"][0]["parameters"]["profile"] = "other".into();
    assert!(
        StoredRequest::read(doc.to_string().as_bytes(), req.issuers.clone(), approved).is_err()
    );
    #[cfg(unix)]
    {
        let dir = tempfile::tempdir().unwrap();
        let store = service::DirectoryStore {
            path: dir.path(),
            clock: &|| req.until,
        };
        let check = |b: &[u8]| stored.verify(v, b, &req.domain, &store);
        let mut bad = first.clone();
        bad.push(b' ');
        assert_eq!(check(&bad), Err(Error::Encoding));
        assert_eq!(
            check(&vec![0; req.max_bytes as usize + 1]),
            Err(Error::Capacity)
        );
        assert_eq!(
            holder.verify(v, &first, &req.domain, &store),
            Err(Error::InvalidRequest)
        );
        assert_eq!(
            check(&first),
            Ok(Acceptance {
                conditions: vec![],
                pseudonym: None,
                graph: None,
                select: None,
                session,
                answer: true
            })
        );
        assert_eq!(check(&first), Err(Error::Replay));
        let other = StoredRequest::create(req.clone(), v, session).unwrap();
        let false_bytes = other
            .present(
                approved,
                &req.domain,
                &[c.clone(), imported(1, &[], false)],
                crate::tests::Clock::new(req.from).slot(),
                |_| Some(1),
            )
            .unwrap();
        assert_eq!(check(&false_bytes), Err(Error::Encoding));
        assert_eq!(
            other.verify(v, &false_bytes, &req.domain, &store),
            Ok(Acceptance {
                conditions: vec![],
                pseudonym: None,
                graph: None,
                select: None,
                session,
                answer: false
            })
        );
    }
}

#[test]
fn issuer_projection_refusals() {
    let c = licence(1, &["2000-02-29"], false);
    let key = keypair_from_seed(&[1; 32]);
    let issue = |s: &str| columns::issue(s, &c.method, &key, [3; 32]);
    for d in [
        "1900-02-29",
        "0000-01-01",
        "2001-04-31",
        "2009-05-23Z",
        "2009-05-23+01:00",
        "-0001-01-01",
        "2000-1-11",
        "2000-02-30",
    ] {
        assert!(issue(&c.document.replace("2000-02-29", d)).is_err(), "{d}");
    }
    for change in [
        "#date>",
        "#issuer>",
        "#credentialSubject>",
        "#VerifiableCredential>",
        "#DrivingLicence>",
    ] {
        assert!(issue(&c.document.replace(change, "#unknown>")).is_err());
    }
    for extra in [
        "<urn:x> <https://w3id.org/sparq/vcq#verifiedIssuer> <urn:a> .",
        "<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:other> .",
        "<urn:x> <urn:p> <urn:v> <urn:g> .",
        "<urn:x> <https://schema.org/birthDate> <urn:v> .",
    ] {
        assert!(issue(&format!("{}{extra}\n", c.document)).is_err());
    }
    let mut full = c.document.clone();
    for j in 0..56 {
        full.push_str(&format!("<urn:x> <urn:p> <urn:{j}> .\n"))
    }
    assert_eq!(columns::open(&issue(&full).unwrap()).unwrap().count, 64);
    assert!(issue(&(full + "<urn:x> <urn:p> <urn:56> .\n")).is_err());
}

#[test]
fn admission_and_import() {
    let mut req = request([1; 32]);
    for text in [
        QUERY.replace("?dob <=", "?driver <="),
        QUERY.replace("?driver", "?dob"),
        QUERY.replace("<=", "<"),
        QUERY.replace("birthDate", "name"),
        QUERY.replace("2009-05-23", "2009-05-32"),
        QUERY.replace("ASK", "ASK FROM <urn:g>"),
        QUERY.replace("ASK", "SELECT *"),
        format!("{QUERY} LIMIT 0"),
    ] {
        assert!(
            matches!(Plan::age(&text), Err(Error::UnsupportedQuery)),
            "{text}"
        );
    }
    req.checks.status = Some(StatusPolicy {
        accepted: vec![],
        allow_missing: false,
    });
    assert!(matches!(req.admit([1; 32]), Err(Error::UnsupportedChecks)));
    let c = licence(1, &["2000-02-29"], false);
    for change in [
        |c: &mut Credential| c.document = c.document.replace("Alex", "Alec"),
        |c: &mut Credential| c.document = c.document.replace("2000-02-29", "2000-02-28"),
        |c: &mut Credential| c.schema ^= 1,
        |c: &mut Credential| c.salt[0] ^= 1,
        |c: &mut Credential| c.method.push('x'),
        |c: &mut Credential| c.key = keypair_from_seed(&[2; 32]).public_key(),
        |c: &mut Credential| c.signature.s += ark_ed_on_bn254::Fr::from(1),
        |c: &mut Credential| c.signature.r = -c.signature.r,
        |c: &mut Credential| c.signature.r.x += Fr::from(1),
        |c: &mut Credential| c.signature.r.y += Fr::from(1),
    ] {
        let mut changed = c.clone();
        change(&mut changed);
        assert!(Imported::import(&changed).is_err());
    }
}

#[test]
fn complete_columns_and_signature_wires() {
    let req = request([1; 32]);
    let plan = req.admit([1; 32]).unwrap();
    let c = imported(2, &["2009-05-24", "2000-02-29"], true);
    let r = Relation::prepare(&req, &plan, &c).unwrap();
    assert!(satisfied(r.clone()));
    for change in [
        |r: &mut Relation| r.slots[0].dates.fill(0),
        |r: &mut Relation| r.slots[0].count += 1,
        |r: &mut Relation| r.slots[0].header[1] += Fr::from(1),
        |r: &mut Relation| r.slots[0].salt[0] += Fr::from(1),
        |r: &mut Relation| r.slots[0].signature.nonce = -r.slots[0].signature.nonce,
        |r: &mut Relation| r.slots[0].signature.response += ark_ed_on_bn254::Fr::from(1),
        |r: &mut Relation| r.slots[0].index = 0,
        |r: &mut Relation| r.blinder += ark_ed_on_bn254::Fr::from(1),
    ] {
        let mut changed = r.clone();
        change(&mut changed);
        assert!(!satisfied(changed));
    }
    let false_case = Relation::prepare(&req, &plan, &imported(1, &[], true)).unwrap();
    assert!(!false_case.statement.answer);
    assert!(satisfied(false_case));
}

#[test]
#[cfg(unix)]
fn atomic_window() {
    use service::{AcceptOnce, DirectoryStore};
    let temp = tempfile::tempdir().unwrap();
    let store = DirectoryStore {
        path: temp.path(),
        clock: &|| 90,
    };
    assert_eq!(store.accept_once([1; 32], 1, 89), Err(Error::Window));
    let results = std::thread::scope(|scope| {
        let a = scope.spawn(|| store.accept_once([1; 32], 1, 90));
        let b = scope.spawn(|| store.accept_once([1; 32], 1, 90));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert!(results.contains(&Ok(())) && results.contains(&Err(Error::Replay)));
    assert_eq!(store.accept_once([2; 32], 90, 91), Ok(()));
}

#[test]
fn differential_date_subsets() {
    let req = request([1; 32]);
    let plan = req.admit([1; 32]).unwrap();
    for mask in 0..8 {
        let dates: Vec<_> = ["2000-02-29", "2009-05-23", "2009-05-24"]
            .into_iter()
            .enumerate()
            .filter_map(|(i, d)| (mask & (1 << i) != 0).then_some(d))
            .collect();
        let c = licence(1, &dates, mask % 2 == 0);
        let graph = sparq_core::Graph::load_str(&c.document, "ntriples").unwrap();
        let c = Imported::import(&c).unwrap();
        let expected = sparq_engine::ask(&graph, QUERY).unwrap();
        let r = Relation::prepare(&req, &plan, &c).unwrap();
        assert_eq!(r.statement.answer, expected);
        assert!(satisfied(r));
    }
}

#[test]
fn differential_cutoff_policy() {
    // Only a plain, valid date with <= uses the packed age specialization.
    // Differentially check general plans chosen for other comparisons too.
    let mut cases = vec![];
    for op in ["<", "<=", "=", ">=", ">", "!="] {
        let query = QUERY.replace("<=", op);
        cases.push((query.clone(), op == "<="));
        cases.push((
            query.replace("FILTER(", "FILTER(!(").replace(") }", ")) }"),
            false,
        ));
    }
    for literal in [
        r#""2009-05-23+14:00"^^xsd:date"#,
        r#""2009-05-23-14:00"^^xsd:date"#,
        r#""2009-05-23Z"^^xsd:date"#,
        r#""2009-05-23T00:00:00Z"^^xsd:dateTime"#,
        r#""2009-05-23"^^xsd:string"#,
        r#""2009-05-23""#,
        r#""2009-02-29"^^xsd:date"#,
        r#""invalid"^^xsd:date"#,
    ] {
        cases.push((QUERY.replace(r#""2009-05-23"^^xsd:date"#, literal), false));
    }
    cases.push((QUERY.replace("https://schema", "http://schema"), false));
    cases.push((
        QUERY.replace("http://www.w3.org", "https://www.w3.org"),
        false,
    ));
    cases.push((QUERY.replace("2009-05-23", "2009-05-22"), true));
    for date in [
        None,
        Some("2009-05-22"),
        Some("2009-05-23"),
        Some("2009-05-24"),
    ] {
        let c = licence(1, &date.into_iter().collect::<Vec<_>>(), false);
        let graph = sparq_core::Graph::load_str(&c.document, "ntriples").unwrap();
        let c = Imported::import(&c).unwrap();
        for (query, packed) in &cases {
            let mut req = request([1; 32]);
            req.query.clone_from(query);
            let expected = sparq_engine::ask(&graph, query).unwrap();
            match req.admit([1; 32]) {
                Ok(plan) => {
                    assert_eq!(plan.is_age_profile(), *packed, "{query}");
                    let r = Relation::prepare(&req, &plan, &c).unwrap();
                    assert_eq!(r.statement.answer, expected, "{query} {date:?}");
                    if *packed {
                        assert!(satisfied(r));
                    }
                }
                Err(Error::UnsupportedQuery) => assert!(!packed, "{query}"),
                other => panic!("unexpected admission {other:?}"),
            }
        }
    }
}

#[test]
fn signed_schema_and_required_slot() {
    let req = request([1; 32]);
    let c = licence(1, &[], false);
    let plan = req.admit([1; 32]).unwrap();
    let r = Relation::prepare(&req, &plan, &Imported::import(&c).unwrap()).unwrap();
    for types in [
        vec![],
        vec!["urn:other".into()],
        vec![columns::LICENCE.into(), "urn:other".into()],
    ] {
        let mut bad = req.clone();
        bad.allowed_types = types;
        assert!(matches!(bad.admit([1; 32]), Err(Error::Issuer)));
    }
    let mut other = req.clone();
    other.allowed_types[0] = "urn:other".into();
    let changed = statement::Statement::new(
        &other,
        &plan,
        r.statement.answer,
        r.statement.commitment,
        Default::default(),
    );
    assert_ne!(changed.public(), r.statement.public());
    let mut opening = columns::open(&c).unwrap();
    let signed = opening.message(&c.method, c.key, &c.salt).unwrap();
    opening.schema ^= 1;
    assert_ne!(signed, opening.message(&c.method, c.key, &c.salt).unwrap());
    for change in [
        |r: &mut Relation| r.slots[0].selected = false,
        |r: &mut Relation| r.slots[0].schema ^= 1,
        |r: &mut Relation| r.statement.keys[0][4] += Fr::from(1),
        |r: &mut Relation| r.slots[0].count = 0,
    ] {
        let mut bad = r.clone();
        change(&mut bad);
        assert!(!satisfied(bad));
    }
    // The relation reads the schema through the authorization digests. The
    // schema words themselves are bound by the first public input alone.
    for i in 0..2 {
        let mut bad = r.statement.clone();
        bad.schema_digest[i] += Fr::from(1);
        let (bad, good) = (bad.public(), r.statement.public());
        assert_ne!(bad[0], good[0]);
        assert_eq!(bad[1..], good[1..]);
    }
    for change in [
        |r: &mut Request| r.min_credentials = 2,
        |r: &mut Request| r.max_credentials = 5,
        |r: &mut Request| r.max_credentials = 0,
    ] {
        let mut bad = req.clone();
        change(&mut bad);
        assert!(matches!(bad.admit([1; 32]), Err(Error::Capacity)));
    }
    for i in 0..2 {
        let mut bad = req.clone();
        bad.issuers[i].schema ^= 1;
        assert!(matches!(bad.admit([1; 32]), Err(Error::Issuer)));
    }
}

#[test]
fn issuer_membership_and_padding() {
    use ark_ed_on_bn254::EdwardsAffine;
    use sparq_zk::sig::PublicKey;
    let mut req = request([1; 32]);
    let c = licence(1, &[], false);
    let key = c.key;
    let c = Imported::import(&c).unwrap();
    let torsion = EdwardsAffine::new_unchecked(Fr::from(0), -Fr::from(1));
    for point in [EdwardsAffine::default(), torsion, (key.0 + torsion).into()] {
        for i in 0..2 {
            let mut bad = req.clone();
            bad.issuers[i].key = PublicKey(point).into();
            assert!(matches!(bad.admit([1; 32]), Err(Error::Issuer)));
        }
        let mut r = Relation::prepare(&req, &req.admit([1; 32]).unwrap(), &c).unwrap();
        r.slots[0].issuer = point;
        r.statement.keys[0][2] = point.x;
        r.statement.keys[0][3] = point.y;
        assert!(!satisfied(r));
    }
    let base = Relation::prepare(&req, &req.admit([1; 32]).unwrap(), &c).unwrap();
    for i in 0..8 {
        let mut changed = base.clone();
        changed.slots[0].authorization[i] += Fr::from(1);
        assert!(!satisfied(changed));
    }
    req.issuers.truncate(1);
    let mut r = Relation::prepare(&req, &req.admit([1; 32]).unwrap(), &c).unwrap();

    assert_eq!(r.statement.keys[1], [Fr::from(0); 8]);
    assert!(satisfied(r.clone()));
    // Even an otherwise usable tuple cannot be selected in an inactive slot.
    r.statement.keys[1] = r.statement.keys[0];
    r.slots[0].index = 1;
    assert!(!satisfied(r));
    let mut off_curve = req;
    let mut invalid = key;
    invalid.0.y += Fr::from(1);
    off_curve.issuers[0].key = invalid.into();
    assert!(matches!(off_curve.admit([1; 32]), Err(Error::Issuer)));
}

#[test]
fn date_column_has_one_opening_and_an_exact_comparison() {
    use crate::{r1cs::Wire, relation::scan};
    use ark_r1cs_std::prelude::*;
    use ark_relations::gr1cs::ConstraintSystem;
    let run = |codes: &[u32], cutoff: u32| {
        let cs = ConstraintSystem::new_ref();
        let cutoff = Wire::new_input(cs.clone(), || Ok(Fr::from(cutoff))).unwrap();
        let (digest, hit) = scan(&cs, codes, &cutoff).unwrap();
        (
            digest.value().unwrap(),
            hit.value().unwrap(),
            cs.is_satisfied().unwrap(),
        )
    };
    let cutoff = 20090523;
    // Every calendar code is comparable at both ends of the cutoff range.
    for cutoff in [10101, cutoff, 99991231] {
        for code in [0, 10101, 20090522, 20090523, 20090524, 99991231] {
            for position in [0, 6, 7, 63] {
                let mut codes = [0; 64];
                codes[position] = code;
                let (_, hit, ok) = run(&codes, cutoff);
                assert!(ok);
                assert_eq!(hit, code != 0 && code <= cutoff, "{code} {cutoff}");
            }
        }
    }
    // The gadget recomputes the issuer's digest, including literal padding.
    let c = licence(1, &["2009-05-23", "2010-01-01"], false);
    let opening = columns::open(&c).unwrap();
    let (digest, hit, ok) = run(&opening.dates[..columns::CAPACITY], cutoff);
    assert!(hit && ok);
    assert_eq!(digest, opening.date_digest());
    // Whatever codes an issuer signs, one column has at most one answer. A
    // passing code cannot hide behind its negation or behind padding.
    use crate::relation::scan_at;
    let claim = |codes: &[Fr], first| {
        let cs = ConstraintSystem::new_ref();
        let through = Wire::new_input(cs.clone(), || Ok(Fr::from(cutoff))).unwrap();
        let _ = scan_at(&cs, codes, first, &through).unwrap();
        cs.is_satisfied().unwrap()
    };
    let code = Fr::from(20090522u32);
    for codes in [[code, -code], [-code, code], [code, Fr::from(0)]] {
        assert!(!claim(&codes, None));
    }
    assert!(claim(&[code, -code], Some((0, 20090522))));
    assert!(claim(&[Fr::from(20090524u32), Fr::from(0)], None));
    // Moving 2^32 between neighbours keeps the packed word. The digits
    // leave the window of the comparison, on either side.
    let word = |a: u64, b: u64| Fr::from(a) * Fr::from(1u64 << 32) + Fr::from(b);
    assert_eq!(
        word(20100101, 20090524),
        word(20100100, 20090524 + (1 << 32))
    );
    for cutoff in [10101u32, 20090523, 99991231] {
        for code in [
            Fr::from(u64::from(cutoff) + (1 << 27) + 1),
            Fr::from(cutoff) - Fr::from(1u64 << 27),
            Fr::from(20090524u64 + (1 << 32)),
            Fr::from(20090524) - Fr::from(1u64 << 32),
        ] {
            let cs = ConstraintSystem::new_ref();
            let [code, cutoff] =
                [code, Fr::from(cutoff)].map(|v| Wire::new_witness(cs.clone(), || Ok(v)).unwrap());
            let _ = crate::r1cs::at_most(&code, &cutoff).unwrap();
            assert!(!cs.is_satisfied().unwrap());
        }
    }
}

#[test]
fn canonical_challenge_bits() {
    // The signature check multiplies the key by the canonical bits of the
    // base-field challenge h = e + kL. Both ends of every quotient decompose
    // to exactly that integer. The modulus itself has no canonical bits.
    use crate::r1cs::Wire;
    use ark_ed_on_bn254::Fr as Scalar;
    use ark_ff::{BigInteger, PrimeField};
    use ark_r1cs_std::prelude::*;
    use ark_relations::gr1cs::ConstraintSystem;
    let order = Fr::from_bigint(Scalar::MODULUS).unwrap();
    let limit = -order * Fr::from(7);
    let mut values = vec![limit - Fr::from(1), -Fr::from(1), Fr::from(0)];
    for k in 0..8u64 {
        values.extend([order * Fr::from(k), order * Fr::from(k + 1) - Fr::from(1)]);
    }
    for h in values {
        let cs = ConstraintSystem::new_ref();
        let bits = Wire::new_witness(cs.clone(), || Ok(h))
            .unwrap()
            .to_bits_le()
            .unwrap();
        let expected = h.into_bigint().to_bits_le();
        assert_eq!(bits.len(), 254);
        for (b, e) in bits.iter().zip(expected) {
            assert_eq!(b.value().unwrap(), e);
        }
        assert!(cs.is_satisfied().unwrap());
    }
}

#[test]
fn canonical_commitment_bases_and_coordinates() {
    use crate::{statement::BASES, witness::encode};
    use ark_ec::{AffineRepr, CurveGroup};
    for (i, base) in BASES.iter().enumerate() {
        let p = base.into_affine();
        assert!(!p.is_zero() && p.is_on_curve() && p.is_in_correct_subgroup_assuming_on_curve());
        assert!(!BASES[..i].contains(base));
    }
    // Opposite points share y. Both coordinates are inputs, and the relation
    // accepts neither the negated point nor one changed coordinate.
    let req = request([1; 32]);
    let c = imported(1, &["2009-05-23"], false);
    let r = Relation::prepare(&req, &req.admit([1; 32]).unwrap(), &c).unwrap();
    assert!(satisfied(r.clone()));
    let k = r.statement.commitment;
    let public = r.statement.public();
    assert_eq!(public[public.len() - 2..], [k.x, k.y]);
    assert_ne!(encode(&k), encode(&-k));
    for change in [
        |r: &mut Relation| r.statement.commitment = -r.statement.commitment,
        |r: &mut Relation| r.statement.commitment.x += Fr::from(1),
        |r: &mut Relation| r.statement.commitment.y += Fr::from(1),
    ] {
        let mut bad = r.clone();
        change(&mut bad);
        assert!(!satisfied(bad));
    }
}

#[test]
fn companion_signature_domains() {
    use sparq_zk::sig;
    let mut c = licence(1, &[], false);
    let o = columns::open(&c).unwrap();
    let m = o.message(&c.method, c.key, &c.salt).unwrap();
    let legacy = sig::sign_deterministic(&keypair_from_seed(&[1; 32]), &m);
    assert!(sig::verify(&c.key, &m, &legacy));
    assert_ne!(legacy.r, c.signature.r);
    assert!(!sig::verify(&c.key, &m, &c.signature));
    assert!(!sig::columns::verify(&c.key, &m, &legacy));
    c.signature = legacy;
    assert!(Imported::import(&c).is_err());
}

#[test]
fn calendar_agreement() {
    use crate::{
        r1cs::{at_most, calendar, Wire},
        relation::scan,
    };
    use ark_r1cs_std::prelude::*;
    use ark_relations::gr1cs::ConstraintSystem;
    use oxrdf::{Literal, NamedNode};
    let datatype = NamedNode::new("http://www.w3.org/2001/XMLSchema#date").unwrap();
    let cutoff = 20090523u32;
    for year in (1..=9999u32).filter(|y| y % 4 == 0 || *y < 30 || *y > 9970 || y % 97 == 1) {
        for (month, day) in [
            (2, 28),
            (2, 29),
            (2, 30),
            (1, 31),
            (4, 30),
            (4, 31),
            (12, 31),
            (13, 1),
            (0, 1),
            (1, 0),
        ] {
            let text = format!("{year:04}-{month:02}-{day:02}");
            let literal = Literal::new_typed_literal(&text, datatype.clone());
            let issuer = columns::date_code(&literal).ok();
            let code = year * 10000 + month * 100 + day;
            let cs = ConstraintSystem::new_ref();
            let derived = calendar(&cs, code).unwrap();
            assert_eq!(cs.is_satisfied().unwrap().then_some(code), issuer, "{text}");
            if let Some(v) = issuer {
                assert_eq!(derived.value().unwrap(), Fr::from(v), "{text}");
                let through = Wire::new_witness(cs.clone(), || Ok(Fr::from(cutoff))).unwrap();
                let hit = at_most(&derived, &through).unwrap();
                assert_eq!(hit.value().unwrap(), v <= cutoff, "{text}");
                assert!(cs.is_satisfied().unwrap());
            }
            // A code outside the calendar never yields a positive answer.
            if issuer.is_none() && (1..=cutoff).contains(&code) {
                let cs = ConstraintSystem::new_ref();
                let through = Wire::new_witness(cs.clone(), || Ok(Fr::from(cutoff))).unwrap();
                let _ = scan(&cs, &[code; 7], &through).unwrap();
                assert!(!cs.is_satisfied().unwrap(), "{text}");
            }
        }
    }
}

pub(crate) mod bags;
mod checks;
#[path = "../tests/differential/mod.rs"]
mod differential;

#[test]
fn generated_assignments() {
    differential::run(20, |req, plan, wallet| {
        let selected = wallet.iter().collect::<Vec<_>>();
        let inputs = Inputs {
            allow_conditions: true,
            ..Default::default()
        };
        let relation = match Relation::select(req, plan, &selected, &inputs) {
            Err(e @ (Error::Capacity | Error::TooManyRows | Error::OutsideConditions(_))) => {
                eprintln!("local refusal {e:?}");
                return None;
            }
            relation => relation.unwrap(),
        };
        let answer = (
            relation.statement.answer,
            relation.statement.release.select.clone(),
        );
        let template = artifacts::local(req.shape_for(plan));
        assert!(checks::valid(&template, relation), "unsatisfied assignment");
        Some(answer)
    });
}

mod linkable;
pub(crate) mod registry;
mod specification;
