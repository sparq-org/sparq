use super::*;
use crate::{
    artifacts::dimensions,
    pseudonym::Opening,
    r1cs::{each_witness_is_bound, Wire},
    service::{AcceptOnce, StoredRequest},
};
use ark_ed_on_bn254::Fr as Scalar;
use ark_ff::{BigInteger, PrimeField};
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::ConstraintSystem;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use sparq_merkle_suite::poseidon::field_bytes;
use sparq_zk::sig::SecretKey;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn scoped() -> Request {
    let mut r = request([1; 32]);
    r.checks.pseudonym = Some(Pseudonym {
        label: "vote-2027-03".into(),
        uses: 2,
    });
    r
}

fn credential(i: u8, key: &SecretKey, salt: u8, date: &str) -> Credential {
    let mut doc = licence(i, &[date], false).document;
    doc += &binding(9).replace(
        &multikey(&keypair_from_seed(&[9; 32]).public_key()).unwrap(),
        &multikey(&key.public_key()).unwrap(),
    );
    columns::issue(
        &doc,
        &issuer(i).method,
        &keypair_from_seed(&[i; 32]),
        [salt; 32],
    )
    .unwrap()
}

fn other_issuer_query() -> String {
    QUERY.replace("?driver schema:birthDate ?dob .","GRAPH ?g { ?driver schema:birthDate ?dob . } GRAPH <https://w3id.org/sparq/vcq#verifiedIssuers> { ?g <https://w3id.org/sparq/vcq#verifiedIssuer> <urn:authority:1> }")
}

#[test]
fn policy_limits_and_scope_framing() {
    let r = scoped();
    let policy = r.checks.pseudonym.as_ref().unwrap();
    assert_eq!(
        policy.scope(&r.domain, false),
        [
            Fr::from(0xd243f6a5e8b6906b4800103f32c367dc_u128),
            Fr::from(0xf62f87807b15445185b7eae8ac64b6a0_u128),
        ]
    );
    // Another tag or word order would reset every pseudonym.
    let opening = Opening {
        secret: Fr::from(7),
        index: Fr::from(1),
    };
    assert_eq!(
        hex(&field_bytes(
            opening.value(policy.scope(&r.domain, false), false)
        )),
        "2ede99029e33e488518c663fbbcef3d313059fd73d5b2c8432a137a3b087a379"
    );
    let mut changed = policy.clone();
    changed.label = policy.label[1..].into();
    assert_ne!(
        changed.scope(&format!("{}v", r.domain), false),
        policy.scope(&r.domain, false)
    );
    for label in ["", "bad\n", "a\t", "\x7f", "é", &"a".repeat(129)] {
        changed.label = label.into();
        assert!(changed.check(&r).is_err());
    }
    changed.label = " ~".repeat(64);
    changed.uses = 255;
    changed.check(&r).unwrap();
    for edit in [
        |r: &mut Request| r.checks.pseudonym.as_mut().unwrap().uses = 0,
        |r: &mut Request| r.checks.holder_binding = Some(vec![]),
        |r: &mut Request| r.checks.holder_binding = Some(vec![issuer(1).iri]),
        |r: &mut Request| r.min_credentials = 0,
        |r: &mut Request| {
            r.issuers.truncate(1);
            r.issuers[0].key =
                IssuerKey::Linkable(columns::link::SigningKey::ed25519([7; 32]).public_key());
        },
    ] {
        let mut bad = r.clone();
        edit(&mut bad);
        assert_eq!(
            bad.admit(bad.verification_key).err(),
            Some(Error::UnsupportedChecks)
        );
        assert_eq!(
            bad.shape_for_generation().err(),
            Some(Error::UnsupportedChecks)
        );
    }
    let mut small = r.clone();
    small.max_bytes = crate::service::envelope_bytes(&small) as u32;
    small.admit(small.verification_key).unwrap();
    small.max_bytes -= 1;
    assert_eq!(
        small.admit(small.verification_key).err(),
        Some(Error::Capacity)
    );
}

#[test]
fn scalar_and_use_ranges_are_constraints() {
    let l = Fr::from_bigint(Scalar::MODULUS).unwrap();
    let one = Fr::from(1);
    // Recompute the hash even for out-of-range witnesses. No wallet checks,
    // signed key or claimed output can account for these refusals.
    for (secret, index, allowed, ok) in [
        (one, Fr::from(0), 1, true),
        (l - one, Fr::from(254), 255, true),
        (Fr::from(0), one, 2, false),
        (l, one, 2, false),
        (l + one, one, 2, false),
        (one, -one, 2, false),
        (one, Fr::from(2), 2, false),
        (one, Fr::from(255), 255, false),
    ] {
        let cs = ConstraintSystem::new_ref();
        let w = Opening { secret, index };
        let scope = [Fr::from(11), Fr::from(13)];
        let words = [scope[0], scope[1], Fr::from(allowed), w.value(scope, false)]
            .map(|v| Wire::new_input(cs.clone(), || Ok(v)).unwrap());
        let point = w.enforce(&cs, &words);
        if ok {
            let key = SecretKey(Scalar::from_bigint(secret.into_bigint()).unwrap());
            assert_eq!(point.unwrap().value().unwrap(), key.public_key().0);
            each_witness_is_bound(&cs, 0);
        } else {
            assert!(point.is_err() || !cs.is_satisfied().unwrap());
        }
    }
}

#[test]
fn every_live_slot_binds_the_same_canonical_scalar() {
    let keys = [SecretKey(Scalar::from(1)), SecretKey(Scalar::from(2))];
    let issue = |i, key| Imported::import(&credential(i, key, i, "1990-01-01")).unwrap();
    let a = issue(1, &keys[0]);
    let b = issue(2, &keys[0]);
    let c = issue(2, &keys[1]);
    let bearer = imported(2, &["1990-01-01"], false);
    let inputs = Inputs {
        keys: &keys,
        choose_use: Some(&|_, _| Some(1)),
        ..Default::default()
    };
    let mut r = scoped();
    r.max_credentials = 2;
    r.query = other_issuer_query();
    let plan = r.admit(r.verification_key).unwrap();
    let t = local(r.shape().unwrap());
    let good = relation(&r, &[&a, &b], &inputs);
    assert!(valid(&t, good.clone()));
    assert!(valid(&t, relation(&r, &[&a], &inputs)));
    for wrong in [&c, &bearer] {
        assert!(Relation::select(&r, &plan, &[&a, wrong], &inputs).is_err());
        // Construct an otherwise valid assignment for both signed credentials,
        // including the correct dataset commitment, bypassing wallet selection.
        let mut plain = r.clone();
        plain.checks.pseudonym = None;
        let mut mixed = relation(&plain, &[&a, wrong], &Inputs::default());
        mixed.statement = crate::statement::Statement::new(
            &r,
            &plan,
            mixed.statement.answer,
            mixed.statement.commitment,
            mixed.statement.release,
        );
        mixed.statement.pseudonym = good.statement.pseudonym;
        mixed.pseudonym = good.pseudonym.clone();
        assert!(!valid(&t, mixed));
    }
    for secret in [
        Fr::from(2),
        Fr::from_bigint(Scalar::MODULUS).unwrap() + Fr::from(1),
    ] {
        let mut changed = good.clone();
        changed.pseudonym.secret = secret;
        let [hi, lo, _, n] = changed.statement.pseudonym.as_mut().unwrap();
        *n = changed.pseudonym.value([*hi, *lo], false);
        assert_ne!(changed.statement.pseudonym, good.statement.pseudonym);
        assert!(!valid(&t, changed));
    }
    for i in 0..4 {
        let mut changed = good.clone();
        let words = changed.statement.pseudonym.as_mut().unwrap();
        if i == 2 {
            words[i] = Fr::from(1);
        } else {
            words[i] += Fr::from(1);
        }
        assert_ne!(changed.statement.digest(), good.statement.digest());
        assert!(!valid(&t, changed));
    }
    let mut changed = good.clone();
    changed.pseudonym.index = Fr::from(0);
    assert!(!valid(&t, changed));
}

#[test]
fn compare_holder_modes_and_checked_age() {
    let mut multi = scoped();
    multi.query = other_issuer_query();
    multi.min_credentials = 2;
    multi.max_credentials = 2;
    let tree = snapshot();
    let mut checked_age = scoped()
        .subject_age("2009-05-23", INSTANT, vec![tree.digest()])
        .unwrap();
    checked_age.checks.earliest_created = Some(INSTANT - 1);
    let inputs = Inputs {
        keys: &[keypair_from_seed(&[9; 32])],
        snapshots: &[tree],
        choose_use: Some(&|_, _| Some(0)),
        ..Default::default()
    };
    let doc = checked(1, Some(9), 8);
    let c = Imported::import(&doc).unwrap();
    let proof = relation(&checked_age, &[&c], &inputs);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    assert_eq!(
        proof.statement.answer,
        sparq_engine::ask(&graph, &checked_age.query).unwrap()
    );
    assert!(valid(&local(checked_age.shape().unwrap()), proof));
    let mut listing = policy(&inputs.snapshots[0]);
    listing.checks.holder_binding = None;
    listing.checks.pseudonym = scoped().checks.pseudonym;
    for r in [scoped(), listing, checked_age, multi] {
        let mut signature = r.clone();
        signature.checks.pseudonym = None;
        signature.checks.holder_binding = Some(vec![]);
        let with_signature = dimensions(signature.shape().unwrap());
        let with_pseudonym = dimensions(r.shape().unwrap());
        assert!(with_pseudonym.0 <= with_signature.0);
        if r.checks.status.is_none() {
            signature.checks.holder_binding = None;
            let base = dimensions(signature.shape().unwrap());
            assert_eq!(with_pseudonym.2, base.2);
        }
    }
}

struct ChallengeOnly;
impl AcceptOnce for ChallengeOnly {
    fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<()> {
        panic!("must not consume the challenge alone")
    }
}

#[test]
fn proof_binds_the_scope_limit_and_canonical_pseudonym() {
    use ark_bn254::Bn254;
    use ark_groth16::Proof;
    use ark_serialize::CanonicalDeserialize;

    let mut r = scoped();
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    let mut cache = HolderCache::default();
    let mut bytes = setup.encode();
    let h = cache.prefetch(owner.digest(), &bytes).unwrap();
    for mode in [0, 1, 3] {
        bytes[1] = mode;
        assert!(cache.prefetch(owner.digest(), &bytes).is_err());
    }
    r.verification_key = owner.digest();
    let keys = [keypair_from_seed(&[9; 32]), keypair_from_seed(&[10; 32])];
    let wallet = [Imported::import(&credential(1, &keys[0], 1, "1990-01-01")).unwrap()];
    let prove = |r: &Request, keys: &[SecretKey], choose: Option<&ChooseUse<'_>>| {
        h.prove_many(
            r,
            &r.domain,
            &wallet,
            &Inputs {
                keys,
                choose_use: choose,
                ..Default::default()
            },
            |_| Some(vec![0]),
            |_, e| e.pseudonym.is_some(),
        )
    };
    assert!(prove(&r, &keys, None).is_err());
    assert!(prove(&r, &keys, Some(&|_, _| None)).is_err());
    assert!(prove(&r, &keys, Some(&|_, _| Some(2))).is_err());
    assert!(prove(&r, &keys[1..], Some(&|_, _| Some(0))).is_err());
    let choose = |domain: &str, policy: &Pseudonym| {
        assert_eq!(domain, r.domain);
        assert_eq!(Some(policy), r.checks.pseudonym.as_ref());
        Some(0)
    };
    assert!(h
        .prove_many(
            &r,
            "https://wrong.example",
            &wallet,
            &Inputs {
                keys: &keys,
                choose_use: Some(&|_, _| panic!("wrong origin")),
                ..Default::default()
            },
            |_| panic!("wrong origin"),
            |_, _| true
        )
        .is_err());
    let e = prove(&r, &keys, Some(&choose)).unwrap();
    owner.verify(&r, &e).unwrap();
    let n = e.pseudonym.unwrap();
    let mut tampered = e.clone();
    let mut alias = crate::status::field(&n).unwrap().into_bigint();
    assert!(!alias.add_with_carry(&Fr::MODULUS));
    tampered.pseudonym = Some(alias.to_bytes_be().try_into().unwrap());
    assert_eq!(owner.verify(&r, &tampered), Err(Error::Encoding));
    for value in [
        None,
        Some([255; 32]),
        Some(field_bytes(crate::status::field(&n).unwrap() + Fr::from(1))),
    ] {
        tampered.pseudonym = value;
        assert!(owner.verify(&r, &tampered).is_err());
    }
    for i in [0, 32, 96] {
        let mut bad = e.clone();
        bad.proof[i] ^= 1;
        assert!(owner.verify(&r, &bad).is_err());
    }
    for edit in [
        |r: &mut Request| r.domain.push('x'),
        |r: &mut Request| r.checks.pseudonym.as_mut().unwrap().label.push('x'),
        |r: &mut Request| r.checks.pseudonym.as_mut().unwrap().uses += 1,
        |r: &mut Request| r.challenge[0] ^= 1,
        |r: &mut Request| r.digest[0] ^= 1,
        |r: &mut Request| r.checks.pseudonym = None,
    ] {
        let mut bad = r.clone();
        edit(&mut bad);
        assert!(owner.verify(&bad, &e).is_err());
    }
    let proof = Proof::<Bn254>::deserialize_compressed(e.proof.as_slice()).unwrap();
    let mut statement = crate::statement::Statement::new(
        &r,
        &r.admit(owner.digest()).unwrap(),
        e.answer,
        crate::witness::decode(&e.commitment).unwrap(),
        Default::default(),
    );
    statement.pseudonym.as_mut().unwrap()[3] = crate::status::field(&n).unwrap();
    let public = statement.public();
    assert!(owner.accepts(&proof, &public).unwrap());
    for i in 0..=4 {
        let mut changed = public.clone();
        changed[i] += Fr::from(1);
        assert!(!owner.accepts(&proof, &changed).unwrap());
    }
    let mut values = vec![n];
    for (domain, label, uses, index) in [
        ("https://other.example", "vote-2027-03", 2, 0),
        (&r.domain, "vote-2027-04", 2, 0),
        (&r.domain, "vote-2027-03", 2, 1),
        (&r.domain, "vote-2027-03", 255, 254),
    ] {
        let mut other = r.clone();
        other.domain = domain.into();
        other.checks.pseudonym = Some(Pseudonym {
            label: label.into(),
            uses,
        });
        let ev = prove(&other, &keys, Some(&|_, _| Some(index))).unwrap();
        assert_ne!(e.commitment, ev.commitment);
        let value = ev.pseudonym.unwrap();
        assert!(!values.contains(&value));
        values.push(value);
    }
    r.checks.pseudonym.as_mut().unwrap().uses = 1;
    let other = prove(&r, &keys, Some(&|_, _| Some(0))).unwrap();
    assert_eq!(other.pseudonym, Some(n));
}

#[cfg(unix)]
#[test]
fn exchange_disclosure_and_differential() {
    use crate::service::DirectoryStore;
    let mut r = scoped();
    r.max_credentials = 2;
    let setup = Setup::generate_for(&r).unwrap();
    let v = setup.verifier().unwrap();
    let h = HolderCache::default()
        .prefetch(v.digest(), &setup.encode())
        .unwrap();
    let keys = [keypair_from_seed(&[9; 32]), keypair_from_seed(&[10; 32])];
    let docs = [
        credential(1, &keys[0], 1, "1990-01-01"),
        credential(1, &keys[0], 2, "1990-01-01"),
        credential(2, &keys[0], 3, "1990-05-01"),
        credential(2, &keys[1], 4, "1990-03-01"),
        credential(2, &keys[0], 5, "2010-01-01"),
    ];
    let wallet = docs.each_ref().map(|c| Imported::import(c).unwrap());
    let stored = StoredRequest::create(r.clone(), &v, [4; 32]).unwrap();
    let read = |b: &[u8]| StoredRequest::read(b, r.issuers.clone(), &h);
    let incoming = read(stored.bytes()).unwrap();
    assert_eq!(incoming.request(), stored.request());
    let mut request_doc: Value = serde_json::from_slice(stored.bytes()).unwrap();
    for invalid in [
        json!({"label":"vote","uses":256}),
        json!({"label":"vote","uses":0}),
        json!({"label":"vote","uses":1,"domain":r.domain}),
        json!({"label":"vote"}),
        Value::Null,
    ] {
        request_doc["proofMethod"][0]["parameters"]["pseudonym"] = invalid;
        assert!(read(crate::compact_json(&request_doc).as_bytes()).is_err());
    }
    let show = |s: &StoredRequest, indices: &[usize], index: u8| {
        let inputs = Inputs {
            keys: &keys,
            choose_use: Some(&|_, _| Some(index)),
            ..Default::default()
        };
        s.present_many(
            &h,
            &r.domain,
            &wallet,
            &inputs,
            Clock::new(5).slot(),
            |_| Some(indices.to_vec()),
        )
    };
    assert!(show(&incoming, &[0, 3], 0).is_err());
    let mut reference: Option<(usize, Value, Digest)> = None;
    for indices in [
        vec![0],
        vec![1],
        vec![2],
        vec![0, 2],
        vec![0],
        vec![3],
        vec![4],
    ] {
        let selected = indices.iter().map(|&i| &docs[i]).collect::<Vec<_>>();
        let ds = columns::dataset(&selected, &incoming.request().digest, METHOD).unwrap();
        let nq = ds.iter().map(|q| format!("{q} .\n")).collect::<String>();
        let graph = sparq_core::Graph::load_dataset(&nq, "nquads").unwrap();
        let expected = sparq_engine::ask(&graph, &r.query).unwrap();
        let bytes = show(&incoming, &indices, 0).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let store = DirectoryStore {
            path: temp.path(),
            clock: &|| 50,
        };
        let accepted = stored.verify(&v, &bytes, &r.domain, &store).unwrap();
        assert_eq!(accepted.answer, expected);
        let n = accepted.pseudonym.unwrap();
        let mut doc: Value = serde_json::from_slice(&bytes).unwrap();
        if let Some((len, prior, first)) = &reference {
            assert_eq!(n == *first, indices != [3]);
            if expected {
                assert_eq!(bytes.len(), *len);
                assert_ne!(doc["proof"]["proofValue"], prior["proof"]["proofValue"]);
                assert_ne!(doc["inputCommitment"], prior["inputCommitment"]);
                doc["proof"]["proofValue"] = prior["proof"]["proofValue"].clone();
                doc["inputCommitment"] = prior["inputCommitment"].clone();
                assert_eq!(&doc, prior);
            }
        } else {
            reference = Some((bytes.len(), doc, n));
        }
    }
    let bytes = show(&incoming, &[0], 0).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let store = DirectoryStore {
        path: temp.path(),
        clock: &|| 50,
    };
    assert_eq!(
        stored.verify(&v, &bytes, &r.domain, &ChallengeOnly),
        Err(Error::UnsupportedChecks)
    );
    let original: Value = serde_json::from_slice(&bytes).unwrap();
    // The value leads the proof value, and no other member carries it.
    assert!(original.get("pseudonym").is_none());
    let value = URL_SAFE_NO_PAD
        .decode(&original["proof"]["proofValue"].as_str().unwrap()[1..])
        .unwrap();
    assert_eq!(value.len(), 32 + 128);
    let check = |doc: &Value| {
        let bytes = crate::compact_json(doc);
        stored.verify(&v, bytes.as_bytes(), &r.domain, &store)
    };
    for (value, error) in [
        ([&[0; 32], &value[32..]].concat(), Error::Proof),
        ([&[255; 32], &value[32..]].concat(), Error::Encoding),
        (value[32..].to_vec(), Error::Encoding),
        (value[..20].to_vec(), Error::Encoding),
        ([&value[..], &[0]].concat(), Error::Encoding),
    ] {
        let mut bad = original.clone();
        bad["proof"]["proofValue"] = json!(format!("u{}", URL_SAFE_NO_PAD.encode(value)));
        assert_eq!(check(&bad), Err(error));
    }
    let mut bad = original.clone();
    bad["pseudonym"] = json!(format!("u{}", URL_SAFE_NO_PAD.encode(&value[..32])));
    assert_eq!(check(&bad), Err(Error::Encoding));
    let first = stored.verify(&v, &bytes, &r.domain, &store).unwrap();
    assert_eq!(
        stored.verify(&v, &bytes, &r.domain, &store),
        Err(Error::Replay)
    );
    let next = StoredRequest::create(r.clone(), &v, [5; 32]).unwrap();
    assert_ne!(next.request().challenge, incoming.request().challenge);
    let another = show(&next, &[2], 0).unwrap();
    assert_eq!(
        next.verify(&v, &another, &r.domain, &store),
        Err(Error::Replay)
    );
    let last = show(&next, &[2], 1).unwrap();
    let second = next.verify(&v, &last, &r.domain, &store).unwrap();
    assert_ne!(first.pseudonym, second.pseudonym);
    assert_eq!(second.session, [5; 32]);
    // A false answer spends its pseudonym as well.
    let temp = tempfile::tempdir().unwrap();
    let store = DirectoryStore {
        path: temp.path(),
        clock: &|| 50,
    };
    let young = show(&incoming, &[4], 0).unwrap();
    let refused = stored.verify(&v, &young, &r.domain, &store).unwrap();
    assert!(!refused.answer && refused.pseudonym == first.pseudonym);
    let retry = show(&next, &[0], 0).unwrap();
    assert_eq!(
        next.verify(&v, &retry, &r.domain, &store),
        Err(Error::Replay)
    );
}

#[test]
#[cfg(unix)]
fn atomic_pair_and_ordinary_challenges_share_one_store() {
    let temp = tempfile::tempdir().unwrap();
    let store = service::DirectoryStore {
        path: temp.path(),
        clock: &|| 50,
    };
    let pair = |c, n| store.accept_once_with_pseudonym([c; 32], 1, 90, [n; 32]);
    assert_eq!(
        store.accept_once_with_pseudonym([1; 32], 1, 49, [2; 32]),
        Err(Error::Window)
    );
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    // Simulate interruption between preparing the reservation and linking.
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let name = format!("nym-u{}", URL_SAFE_NO_PAD.encode([2u8; 32]));
    std::fs::File::create_new(temp.path().join(name)).unwrap();
    pair(1, 2).unwrap();
    assert_eq!(pair(1, 3), Err(Error::Replay));
    assert_eq!(pair(4, 2), Err(Error::Replay));
    assert_eq!(store.accept_once([1; 32], 1, 90), Err(Error::Replay));
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 2);
    pair(4, 3).unwrap();
    store.accept_once([5; 32], 1, 90).unwrap();
    assert_eq!(pair(5, 4), Err(Error::Replay));
    pair(6, 4).unwrap();
    let results = std::thread::scope(|s| {
        let a = s.spawn(|| pair(7, 5));
        let b = s.spawn(|| pair(8, 5));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert!(results.contains(&Ok(())) && results.contains(&Err(Error::Replay)));
    pair(if results[0].is_err() { 7 } else { 8 }, 6).unwrap();
    // A pseudonym stays spent if the name of its challenge is lost, and a
    // challenge if the name of its pseudonym is.
    let file = |prefix: &str, b: u8| {
        let name = URL_SAFE_NO_PAD.encode([b; 32]);
        temp.path().join(format!("{prefix}u{name}"))
    };
    std::fs::remove_file(file("", 1)).unwrap();
    assert_eq!(pair(9, 2), Err(Error::Replay));
    std::fs::remove_file(file("nym-", 3)).unwrap();
    assert_eq!(pair(4, 10), Err(Error::Replay));
    // The same holds after a crash before the last write, once it is retried.
    // The likely retry shows the same presentation again.
    for (n, retry) in [(20, 21), (30, 22)] {
        std::fs::write(file("nym-", n), []).unwrap();
        std::fs::hard_link(file("nym-", n), file("", 21)).unwrap();
        assert_eq!(pair(retry, n), Err(Error::Replay));
        std::fs::remove_file(file("", 21)).unwrap();
        assert_eq!(pair(23, n), Err(Error::Replay));
    }
    // A used challenge doesn't reserve the pseudonym.
    assert_eq!(pair(5, 40), Err(Error::Replay));
    assert!(!file("nym-", 40).exists());
}
