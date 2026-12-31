use super::*;
use crate::artifacts::{local, Template};
use columns::{ProofTimes, Purpose};
use sparq_merkle_suite::metadata::multikey;

pub(super) const URL: &str = "https://list.example/license";
const INSTANT: i64 = 1767225600000;
pub(super) fn status(index: u32, name: &str, purpose: &str) -> String {
    format!(
        r#"<urn:vc> <https://www.w3.org/2018/credentials#credentialStatus> _:{name} .
_:{name} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/ns/credentials/status#BitstringStatusListEntry> .
_:{name} <https://www.w3.org/ns/credentials/status#statusListCredential> <{URL}> .
_:{name} <https://www.w3.org/ns/credentials/status#statusListIndex> "{index}" .
_:{name} <https://www.w3.org/ns/credentials/status#statusPurpose> "{purpose}" .
_:{name} <https://www.w3.org/ns/credentials/status#statusSize> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .
"#
    )
}
pub(super) fn binding(seed: u8) -> String {
    let pk = multikey(&keypair_from_seed(&[seed; 32]).public_key()).unwrap();
    format!(
        r#"<urn:driver> <https://www.w3.org/2018/credentials#confidenceMethod> _:method .
_:method <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#Multikey> .
_:method <https://w3id.org/security#publicKeyMultibase> "{pk}"^^<https://w3id.org/security#multibase> .
"#
    )
}
pub(super) fn times() -> ProofTimes {
    ProofTimes {
        created: Some(INSTANT - 1),
        expires: Some(INSTANT + 1),
    }
}
fn issue(i: u8, doc: &str, t: ProofTimes) -> Credential {
    columns::issue_with_times(
        doc,
        &issuer(i).method,
        &keypair_from_seed(&[i; 32]),
        [i; 32],
        t,
    )
    .unwrap()
}
pub(super) fn checked(i: u8, key: Option<u8>, index: u32) -> Credential {
    let mut doc = licence(
        i,
        &[if i == 1 { "1990-01-01" } else { "2010-01-01" }],
        false,
    )
    .document;
    doc += &status(index, "a", "revocation");
    doc += &status(1, "b", "suspension");
    if let Some(seed) = key {
        doc += &binding(seed);
    }
    issue(i, &doc, times())
}
pub(super) fn snapshot() -> Snapshot {
    Snapshot::new(
        URL,
        &[Purpose::Revocation, Purpose::Suspension],
        &[0b1000_0001, 0],
        9,
    )
    .unwrap()
}
pub(super) fn policy(s: &Snapshot) -> Request {
    let mut r = request([1; 32]);
    r.checks = Checks {
        conditions: vec![],
        pseudonym: None,
        signed_status: None,
        validity_time: Some(INSTANT),
        earliest_created: Some(INSTANT - 1),
        holder_binding: Some(vec![issuer(1).iri]),
        status: Some(StatusPolicy {
            accepted: vec![s.digest()],
            allow_missing: false,
        }),
    };
    r.trust_list =
        Some(TrustList::pin("https://registry.example/issuers".into(), &r.issuers).unwrap());
    r
}
fn relation(r: &Request, w: &[&Imported], inputs: &Inputs<'_>) -> Relation {
    Relation::select(r, &r.admit(r.verification_key).unwrap(), w, inputs).unwrap()
}
pub(super) fn valid(t: &Template, r: Relation) -> bool {
    let Ok(a) = r.assign(t.variables) else {
        return false;
    };
    let eval = |j: usize, i: usize| t.matrices[j][i].iter().map(|(v, k)| *v * a[*k]).sum::<Fr>();
    (0..t.matrices[0].len()).all(|i| eval(0, i) * eval(1, i) == eval(2, i))
}

#[test]
fn policy_pins_and_issuer_projection() {
    let r = policy(&snapshot());
    let list = r.trust_list.as_ref().unwrap();
    assert_eq!(list.resolve().unwrap(), r.issuers);
    for change in [
        |t: &mut TrustList| t.digest[0] ^= 1,
        |t: &mut TrustList| t.content.push(b' '),
        |t: &mut TrustList| t.url = "urn:list".into(),
    ] {
        let mut bad = list.clone();
        change(&mut bad);
        assert!(bad.resolve().is_err());
    }
    let mut keys = r.issuers.clone();
    keys[0].method = keys[1].method.clone();
    assert!(TrustList::pin(list.url.clone(), &keys).is_err());
    let mut bad = r.clone();
    bad.issuers.swap(0, 1);
    assert!(bad.admit(r.verification_key).is_err());
    let mut many = request([1; 32]);
    many.issuers = (1..=16).map(issuer).collect();
    assert!(satisfied(relation(
        &many,
        &[&imported(16, &[], false)],
        &Inputs::default()
    )));
    many.issuers.push(issuer(17));
    assert!(many.admit(many.verification_key).is_err());
    let c = checked(1, Some(9), 8);
    let mut changed = c.clone();
    changed.times.created = None;
    assert!(columns::open(&changed).is_err());
    let doc = &c.document;
    for invalid in [
        doc.replace("BitstringStatusListEntry", "Other"),
        doc.replace("#statusListCredential", "#other"),
        doc.replace("\"8\"", "\"-1\""),
        doc.replace("\"8\"", "\"4294967296\""),
        doc.replace("revocation", "other"),
        doc.replace("\"1\"^^", "\"2\"^^"),
        doc.replace("00:00:00Z", "00:00:00.0001Z"),
        doc.replace("00:00:00Z", "00:00:00.001+14:01"),
        format!("{doc}<urn:vc> <https://www.w3.org/2018/credentials#validFrom> \"other\" .\n"),
    ] {
        assert!(
            columns::issue(
                &invalid,
                &issuer(1).method,
                &keypair_from_seed(&[1; 32]),
                [1; 32]
            )
            .is_err(),
            "{invalid}"
        );
    }
    for invalid in [
        doc.replace("#multibase", "#string"),
        doc.replace("f8180", "f8181"),
    ] {
        assert!(columns::issue(
            &invalid,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [1; 32]
        )
        .is_err());
    }
    for invalid in [
        doc.replace("#Multikey", "#Other"),
        doc.replace("#confidenceMethod", "#unknown"),
        format!(
            "{doc}<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:other> .\n"
        ),
    ] {
        let bearer = issue(1, &invalid, times());
        assert!(columns::open(&bearer).unwrap().holder.is_none());
    }
}

#[test]
fn signed_millisecond_boundaries() {
    let mut r = request([1; 32]);
    let base = licence(1, &[], false).document;
    let end=format!("{base}<urn:vc> <https://www.w3.org/2018/credentials#validUntil> \"2026-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n");
    let fallback = base.replace("#validFrom", "#ignored");
    for (doc, t, instant, minimum, ok) in [
        (&end, times(), INSTANT, None, true),
        (&end, times(), INSTANT + 1, None, false),
        (&base, times(), INSTANT + 1, None, false),
        (&base, times(), INSTANT - 1, None, false),
        (&base, times(), INSTANT, Some(INSTANT), false),
        (&base, times(), INSTANT, Some(INSTANT - 1), true),
        (&base, ProofTimes::default(), INSTANT, None, true),
        (&base, ProofTimes::default(), INSTANT, Some(0), false),
        (&fallback, ProofTimes::default(), INSTANT, None, false),
        (&fallback, times(), INSTANT - 1, None, true),
        (&fallback, times(), INSTANT - 2, None, false),
        (
            &fallback,
            ProofTimes {
                created: Some(-10),
                expires: Some(0),
            },
            -1,
            Some(-10),
            true,
        ),
        (
            &fallback,
            ProofTimes {
                created: Some(i64::MIN),
                expires: None,
            },
            i64::MAX,
            Some(i64::MIN),
            true,
        ),
    ] {
        r.checks.validity_time = Some(instant);
        r.checks.earliest_created = minimum;
        let c = Imported::import(&issue(1, doc, t)).unwrap();
        assert_eq!(
            satisfied(relation(&r, &[&c], &Inputs::default())),
            ok,
            "{instant} {minimum:?}"
        );
    }
}

#[test]
fn status_bits_and_holder_signature() {
    let s = snapshot();
    let r = policy(&s);
    let keys = [keypair_from_seed(&[9; 32])];
    let inputs = Inputs {
        allow_conditions: false,
        allow_linkable: false,
        keys: &keys,
        snapshots: std::slice::from_ref(&s),
        choose_use: None,
        agreement: None,
        ..Default::default()
    };
    let c = Imported::import(&checked(1, Some(9), 8)).unwrap();
    let proof = relation(&r, &[&c], &inputs);
    let graph = sparq_core::Graph::load_str(&checked(1, Some(9), 8).document, "ntriples").unwrap();
    assert_eq!(
        proof.statement.answer,
        sparq_engine::ask(&graph, &r.query).unwrap()
    );
    let t = local(r.shape().unwrap());
    assert!(valid(&t, proof.clone()));
    for change in [
        |p: &mut Relation| p.slots[0].entries.swap(0, 1),
        |p: &mut Relation| p.slots[0].entries[0] = None,
        |p: &mut Relation| p.slots[0].entries[1] = None,
        |p: &mut Relation| p.slots[0].entries[0].as_mut().unwrap().index += 1,
        |p: &mut Relation| p.slots[0].entries[0].as_mut().unwrap().url[0] += Fr::from(1),
        |p: &mut Relation| p.slots[0].paths[0].nodes[0][0] += Fr::from(1),
        |p: &mut Relation| p.slots[0].paths[0].nodes[0][1] += Fr::from(1),
        |p: &mut Relation| p.slots[0].paths[0].nodes[4][0] += Fr::from(1),
        |p: &mut Relation| p.slots[0].paths[0].nodes[8][0] += Fr::from(1),
        |p: &mut Relation| p.slots[0].paths[0].nodes[8][2] += Fr::from(1),
        |p: &mut Relation| p.slots[0].paths[2].nodes[0][1] += Fr::from(1),
        |p: &mut Relation| p.slots[0].paths[0].purposes = 2,
        |p: &mut Relation| p.slots[0].paths[1].purposes = 1,
        |p: &mut Relation| p.statement.snapshots[0] = None,
        |p: &mut Relation| p.statement.digest[1] += Fr::from(1),
        |p: &mut Relation| p.slots[0].binding.response += ark_ed_on_bn254::Fr::from(1),
        |p: &mut Relation| p.slots[0].binding.nonce = -p.slots[0].binding.nonce,
        |p: &mut Relation| p.slots[0].binding.quotient += Fr::from(1),
        |p: &mut Relation| p.slots[0].binding.e += Fr::from(1),
        |p: &mut Relation| p.slots[0].holder[0] += Fr::from(1),
        |p: &mut Relation| p.slots[0].times[2] += Fr::from(1),
        |p: &mut Relation| p.slots[0].graph[0] += Fr::from(1),
    ] {
        let mut changed = proof.clone();
        change(&mut changed);
        assert!(!valid(&t, changed));
    }
    // Even with authentic paths, a different bit, URL, purpose set or
    // length changes the accepted digest. Exercise the matrix directly.
    let both = &[Purpose::Revocation, Purpose::Suspension];
    for changed in [
        Snapshot::new(URL, both, &[0x81, 0x80], 9),
        Snapshot::new("https://other.example/list", both, &[0x81, 0], 9),
        Snapshot::new(URL, &[Purpose::Revocation], &[0x81, 0], 9),
        Snapshot::new(URL, both, &[0x81, 0], 10),
    ] {
        let mut bad = proof.clone();
        bad.statement.snapshots[0] = crate::status::field(&changed.unwrap().digest());
        assert!(!valid(&t, bad));
    }
    // Sign the higher index and supply its authentic opening against
    // a larger list, then try the shorter list's matching low bits.
    let high = Imported::import(&checked(1, Some(9), 24)).unwrap();
    let big = Snapshot::new(URL, both, &[0x81, 0, 0, 0], 25).unwrap();
    let mut alias = relation(
        &policy(&big),
        &[&high],
        &Inputs {
            snapshots: std::slice::from_ref(&big),
            ..inputs
        },
    );
    assert!(valid(&t, alias.clone()));
    alias.statement.snapshots = proof.statement.snapshots;
    alias.slots[0].paths = proof.slots[0].paths.clone();
    assert!(!valid(&t, alias));
    let mut alternate = proof.clone();
    alternate.statement.snapshots.swap(0, 15);
    alternate.statement.snapshots[0] = Some(Fr::from(0));
    assert!(valid(&t, alternate));
    for i in [0, 7, 9, u32::MAX] {
        let bad = Imported::import(&checked(1, Some(9), i)).unwrap();
        assert!(
            Relation::select(&r, &r.admit(r.verification_key).unwrap(), &[&bad], &inputs).is_err()
        );
    }
    let bad = Imported::import(&checked(1, None, 8)).unwrap();
    assert!(Relation::select(&r, &r.admit(r.verification_key).unwrap(), &[&bad], &inputs).is_err());
    let mut missing = r.clone();
    missing.checks.earliest_created = None;
    let other = imported(2, &[], false);
    assert!(!valid(&t, relation(&missing, &[&other], &inputs)));
    missing.checks.status.as_mut().unwrap().allow_missing = true;
    assert!(valid(&t, relation(&missing, &[&other], &inputs)));
}

#[test]
fn all_pairs_selection_and_graph_views() {
    let mut r = request([1; 32]);
    r.min_credentials = 0;
    r.max_credentials = 4;
    let t = local(r.shape().unwrap());
    let docs = [
        licence(1, &["2010-04-01"], false),
        licence(2, &["1999-04-01"], false),
        licence(1, &[], true),
        licence(2, &[], true),
    ];
    let w = docs.each_ref().map(|c| Imported::import(c).unwrap());
    let inputs = Inputs::default();
    for n in 0..=4 {
        let refs = w[..n].iter().collect::<Vec<_>>();
        let a = relation(&r, &refs, &inputs);
        assert_eq!(a.statement.answer, n >= 2);
        assert!(valid(&t, a.clone()));
        if n < 4 {
            let mut short = a.clone();
            short.statement.minimum = n as u8 + 1;
            assert!(!valid(&t, short));
            let mut padded = a;
            padded.slots[n].header[0] = 1u64.into();
            assert!(!valid(&t, padded));
        }
        for i in 0..n {
            for j in 0..i {
                let mut dup = refs.clone();
                dup[i] = dup[j];
                assert!(!valid(&t, relation(&r, &dup, &inputs)));
            }
        }
    }
    assert!(Agreement::create(&[&w[0], &w[0]]).is_err());
    let mut gap = relation(&r, &[&w[0], &w[1]], &inputs);
    gap.slots.swap(1, 3);
    assert!(!valid(&t, gap));
    let mut reissued = issue(1, &docs[0].document, times());
    reissued = columns::issue_with_times(
        &reissued.document,
        "urn:rotated",
        &keypair_from_seed(&[3; 32]),
        [7; 32],
        times(),
    )
    .unwrap();
    r.issuers.push(Issuer {
        method: "urn:rotated".into(),
        iri: issuer(1).iri,
        ..issuer(3)
    });
    let rotated = Imported::import(&reissued).unwrap();
    assert!(!valid(&t, relation(&r, &[&w[0], &w[1], &rotated], &inputs)));
    let ds = columns::dataset(&[&docs[0], &docs[1]], &r.digest, METHOD).unwrap();
    let nq = ds.iter().map(|q| format!("{q} .\n")).collect::<String>();
    let graph = sparq_core::Graph::load_dataset(&nq, "nquads").unwrap();
    let named = QUERY.replace(
        "?driver schema:birthDate ?dob .",
        "GRAPH ?g { ?driver schema:birthDate ?dob . }",
    );
    let nested = named
        .replace("GRAPH ?g", "GRAPH ?outer { GRAPH ?g")
        .replace(" FILTER", " } FILTER");
    assert!(Plan::age(&nested.replace("?outer", "?driver")).is_err());
    let by_issuer = |i| {
        let g = crate::admission::ISSUERS;
        let pred = crate::admission::VERIFIED;
        named.replace(
            "FILTER",
            &format!("GRAPH <{g}> {{ ?g <{pred}> <urn:authority:{i}> }} FILTER"),
        )
    };
    let any_issuer = "ASK {GRAPH ?g { ?s <https://w3id.org/sparq/vcq#verifiedIssuer> ?o }}";
    for (query, expected) in [
        (nested.clone(), true),
        (nested.replace("?outer", "<urn:unknown>"), false),
        (
            nested.replace("?outer", "<https://w3id.org/sparq/vcq#verifiedIssuers>"),
            true,
        ),
        (QUERY.to_string(), true),
        (named.clone(), true),
        (named.replace("?g", "<urn:unknown>"), false),
        (by_issuer(1), false),
        (by_issuer(2), true),
        (any_issuer.into(), true),
    ] {
        r.query = query;
        assert_eq!(
            sparq_engine::ask(&graph, &r.query).unwrap(),
            expected,
            "{}",
            r.query
        );
        let a = relation(&r, &[&w[0], &w[1]], &inputs);
        assert_eq!(a.statement.answer, expected);
        assert!(valid(&t, a));
    }
}

#[test]
fn scoped_shared_keys_and_complete_entries() {
    let s = snapshot();
    let mut r = policy(&s);
    r.max_credentials = 4;
    r.min_credentials = 2;
    let keys = [keypair_from_seed(&[9; 32]), keypair_from_seed(&[10; 32])];
    let inputs = Inputs {
        allow_conditions: false,
        allow_linkable: false,
        keys: &keys,
        snapshots: std::slice::from_ref(&s),
        choose_use: None,
        agreement: None,
        ..Default::default()
    };
    let mut full = checked(1, Some(9), 8).document;
    full += &status(3, "c", "revocation");
    full += &status(4, "d", "revocation");
    let a = Imported::import(&issue(1, &full, times())).unwrap();
    let b = Imported::import(&checked(1, Some(9), 2)).unwrap();
    let c = Imported::import(&checked(2, None, 3)).unwrap();
    let d = Imported::import(&checked(1, Some(10), 4)).unwrap();
    let t = local(r.shape().unwrap());
    let shared = Imported::import(&checked(2, Some(9), 3)).unwrap();
    let mut mixed = relation(&r, &[&shared, &a], &inputs);
    assert!(valid(&t, mixed.clone()));
    mixed.slots[1].binding = Default::default();
    mixed.slots[1].signer = mixed.slots[0].signer;
    assert!(!valid(&t, mixed));
    let proof = relation(&r, &[&c, &a, &b, &d], &inputs);
    assert!(valid(&t, proof.clone()));
    for i in [0, 2] {
        let mut extra = proof.clone();
        extra.slots[i].binding = proof.slots[1].binding.clone();
        extra.slots[i].signer = proof.slots[1].signer;
        assert!(!valid(&t, extra));
    }
    for i in [1, 3] {
        let mut omitted = proof.clone();
        omitted.slots[i].binding = Default::default();
        omitted.slots[i].signer = proof.slots[0].signer;
        assert!(!valid(&t, omitted));
    }
    let mut skip = proof.clone();
    skip.slots[1].entries[3] = None;
    skip.slots[1].paths[3] = Default::default();
    assert!(!valid(&t, skip));
    let mut enforce = proof.clone();
    enforce.statement.keys[1][6] = Fr::from(1);
    assert!(!valid(&t, enforce));
    let mut wrong = proof;
    wrong.slots[3].binding = wrong.slots[1].binding.clone();
    assert!(!valid(&t, wrong));
    assert!(valid(&t, relation(&r, &[&c, &d], &inputs)));
    r.checks.holder_binding = Some(vec![]);
    assert!(Relation::select(
        &r,
        &r.admit(r.verification_key).unwrap(),
        &[&c, &d],
        &inputs
    )
    .is_err());
    let fifth = full + &status(5, "e", "revocation");
    assert!(columns::issue(&fifth, &issuer(1).method, &keys[0], [3; 32]).is_err());
}

#[test]
fn definition_one_scoping() {
    let doc = licence(1, &["2000-01-01"], false).document;
    let a = issue(
        1,
        &(doc.clone() + "_:local <urn:p> <urn:common> .\n"),
        times(),
    );
    let b = issue(
        1,
        &(doc + "_:local <urn:p> <urn:common> .\n<urn:x> <urn:extra> <urn:y> .\n"),
        times(),
    );
    let d = columns::dataset(&[&a, &b], &[1; 32], METHOD).unwrap();
    let mut named = std::collections::BTreeSet::new();
    let mut locals = std::collections::BTreeSet::new();
    let mut names = std::collections::BTreeSet::new();
    let mut links = std::collections::BTreeSet::new();
    let mut birth = 0;
    for q in d.iter() {
        match q.predicate.as_str() {
            "urn:p" => {
                assert!(q.subject.is_blank_node());
                if q.graph_name.is_default_graph() {
                    locals.insert(q.subject.to_string());
                } else {
                    named.insert(q.subject.to_string());
                    names.insert(q.graph_name.to_string());
                }
            }
            crate::admission::VERIFIED => {
                assert_eq!(
                    q.graph_name.to_string(),
                    format!("<{}>", crate::admission::ISSUERS)
                );
                assert_eq!(q.object.to_string(), "<urn:authority:1>");
                links.insert(q.subject.to_string());
            }
            columns::DATE => birth += 1,
            _ => {}
        }
    }
    assert_eq!(birth, 3);
    assert_eq!(locals.len(), 2);
    assert_eq!(names.len(), 2);
    assert_eq!(locals, named);
    assert_eq!(names, links);
    assert!(locals.is_disjoint(&names));
    assert!(columns::dataset(&[&a, &a], &[1; 32], METHOD).is_err());
    assert!(columns::dataset(&[], &[1; 32], METHOD).unwrap().is_empty());
}

#[test]
fn checked_exchange() {
    use crate::service::{AcceptOnce, StoredRequest};
    use serde_json::Value;
    struct Once(std::sync::Mutex<bool>);
    impl AcceptOnce for Once {
        fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<()> {
            if std::mem::replace(&mut *self.0.lock().unwrap(), true) {
                Err(Error::Replay)
            } else {
                Ok(())
            }
        }
    }
    let s = snapshot();
    let mut r = policy(&s);
    r.max_credentials = 4;
    let setup = Setup::generate_for(&r).unwrap();
    let v = setup.verifier().unwrap();
    let bytes = setup.encode();
    let stored = StoredRequest::create(r.clone(), &v, [3; 32]).unwrap();
    StoredRequest::check_profile(stored.bytes()).unwrap();
    let holder = HolderCache::default().prefetch(v.digest(), &bytes).unwrap();
    drop((bytes, setup));
    let keys = [keypair_from_seed(&[9; 32]), keypair_from_seed(&[10; 32])];
    let mut inputs = Inputs {
        allow_conditions: false,
        allow_linkable: false,
        keys: &keys,
        snapshots: std::slice::from_ref(&s),
        choose_use: None,
        agreement: None,
        ..Default::default()
    };
    let w = [
        (1, Some(9), 8),
        (2, None, 6),
        (1, Some(9), 2),
        (1, Some(10), 4),
    ]
    .map(|(i, k, j)| Imported::import(&checked(i, k, j)).unwrap());
    let list = r.trust_list.as_ref().unwrap().content.clone();
    let local = StoredRequest::read_pinned(stored.bytes(), list.clone(), &holder).unwrap();
    assert_eq!(stored.request().digest, local.request().digest);
    let mut corrupt = list.clone();
    corrupt.push(0);
    assert!(StoredRequest::read_pinned(stored.bytes(), corrupt, &holder).is_err());
    assert!(StoredRequest::read(stored.bytes(), r.issuers.clone(), &holder).is_err());
    let present = |req: &StoredRequest, selection: Vec<usize>, ins: &Inputs<'_>| {
        req.present_many(
            &holder,
            &r.domain,
            &w,
            ins,
            crate::tests::Clock::new(r.until - 1).slot(),
            |_| Some(selection),
        )
    };
    let first = present(&local, vec![0], &inputs).unwrap();
    let decode = |b: &[u8]| serde_json::from_slice::<Value>(b).unwrap();
    for selection in [vec![0, 1, 2, 3], vec![1, 2], vec![3], vec![0]] {
        let next = present(&local, selection, &inputs).unwrap();
        assert_eq!(first.len(), next.len());
        let (mut a, b) = (decode(&first), decode(&next));
        assert_ne!(a["inputCommitment"], b["inputCommitment"]);
        assert_ne!(a["proof"]["proofValue"], b["proof"]["proofValue"]);
        a["inputCommitment"] = b["inputCommitment"].clone();
        a["proof"]["proofValue"] = b["proof"]["proofValue"].clone();
        assert_eq!(a, b);
    }
    for bad in [vec![], vec![0, 0], vec![1, 0, 1], vec![0; 5]] {
        assert!(present(&local, bad, &inputs).is_err());
    }
    let store = Once(std::sync::Mutex::new(false));
    for key in [
        "trustListContent",
        "inputCommitment",
        "requestDigest",
        "result",
        "proof",
    ] {
        let mut bad = decode(&first);
        bad[key] = Value::Null;
        assert!(stored
            .verify(&v, bad.to_string().as_bytes(), &r.domain, &store)
            .is_err());
    }
    assert!(stored.verify(&v, &first, &r.domain, &store).unwrap().answer);
    assert!(stored.verify(&v, &first, &r.domain, &store).is_err());
    let req = stored.request();
    let e = holder
        .prove_many(
            req,
            &req.domain,
            &w,
            &inputs,
            |_| Some(vec![1]),
            |_, _| true,
        )
        .unwrap();
    assert!(!e.answer);
    for change in [
        |q: &mut Request| q.checks.validity_time = Some(INSTANT - 1),
        |q: &mut Request| q.checks.earliest_created = None,
        |q: &mut Request| q.checks.status.as_mut().unwrap().allow_missing = true,
        |q: &mut Request| q.checks.status.as_mut().unwrap().accepted[0] = [0; 32],
        |q: &mut Request| q.checks.holder_binding = Some(vec![]),
        |q: &mut Request| q.max_credentials = 3,
        |q: &mut Request| q.min_credentials = 2,
        |q: &mut Request| q.trust_list = None,
        |q: &mut Request| q.trust_list.as_mut().unwrap().url.push('x'),
    ] {
        let mut bad = req.clone();
        change(&mut bad);
        assert!(v.verify(&bad, &e).is_err());
    }
    for i in [0, 32, 96] {
        let mut bad = e.clone();
        bad.proof[i] ^= 1;
        assert!(v.verify(req, &bad).is_err());
    }
    let agreement = Agreement::create(&[&w[1], &w[0]]).unwrap();
    assert!(Agreement::restore(agreement.commitment, [255; 32]).is_err());
    let restored = Agreement::restore(agreement.commitment, *agreement.opening()).unwrap();
    inputs.agreement = Some(&restored);
    let mut agreed = r.clone();
    agreed.input_commitment = Some(agreement.commitment);
    let mut previous = None;
    for _ in 0..2 {
        let request = StoredRequest::create(agreed.clone(), &v, [5; 32]).unwrap();
        let read = StoredRequest::read_pinned(request.bytes(), list.clone(), &holder).unwrap();
        assert!(present(&read, vec![0, 1], &inputs).is_err());
        assert!(present(&read, vec![1], &inputs).is_err());
        assert!(present(&read, vec![1, 0], &Inputs::default()).is_err());
        let wire = present(&read, vec![1, 0], &inputs).unwrap();
        assert!(
            request
                .verify(&v, &wire, &r.domain, &Once(std::sync::Mutex::new(false)))
                .unwrap()
                .answer
        );
        let doc = decode(&wire);
        if let Some(last) = previous.replace(doc.clone()) {
            assert_eq!(last["inputCommitment"], doc["inputCommitment"]);
            assert_ne!(last["proof"]["proofValue"], doc["proof"]["proofValue"]);
        }
    }
}

#[test]
fn differential_checked_age() {
    // Independent RDF checks on the same plain fixtures. The fixed snapshot
    // below has zeroes at 1 through 6 and 8. The engine sees no proof data.
    let s = snapshot();
    let mut req = policy(&s);
    req.checks.holder_binding = Some(vec![]);
    let keys = [keypair_from_seed(&[9; 32])];
    let key = multikey(&keys[0].public_key()).unwrap();
    let inputs = Inputs {
        allow_conditions: false,
        allow_linkable: false,
        keys: &keys,
        snapshots: std::slice::from_ref(&s),
        choose_use: None,
        agreement: None,
        ..Default::default()
    };
    let matrix = local(req.shape().unwrap());
    let policy_query = format!(
        r#"
        PREFIX vc: <https://www.w3.org/2018/credentials#>
        PREFIX sec: <https://w3id.org/security#>
        PREFIX status: <https://www.w3.org/ns/credentials/status#>
        PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        ASK {{
            ?vc vc:issuer ?issuer ; vc:validFrom ?start ;
                vc:credentialSubject ?subject ; vc:credentialStatus ?entry .
            FILTER (?issuer IN (<urn:authority:1>, <urn:authority:2>))
            FILTER (?start <= "2026-01-01T00:00:00Z"^^xsd:dateTime)
            ?subject vc:confidenceMethod ?method .
            ?method a sec:Multikey ; sec:publicKeyMultibase "{key}"^^sec:multibase .
            FILTER NOT EXISTS {{
                ?vc vc:credentialStatus ?bad .
                ?bad status:statusListIndex ?idx .
                FILTER (?idx NOT IN ("1","2","3","4","5","6","8"))
            }}
        }}"#
    );
    for (i, seed, index, late) in [
        (1, Some(9), 8, false),
        (2, Some(9), 6, false),
        (1, Some(9), 0, false),
        (1, None, 8, false),
        (1, Some(10), 8, false),
        (1, Some(9), 8, true),
        (3, Some(9), 8, false),
    ] {
        let mut doc = checked(i, seed, index);
        if late {
            doc = issue(i, &doc.document.replace("00:00:00Z", "00:00:01Z"), times());
        }
        let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
        let allowed = sparq_engine::ask(&graph, &policy_query).unwrap();
        let expected = sparq_engine::ask(&graph, &req.query).unwrap();
        let wallet = Imported::import(&doc).unwrap();
        let proof = Relation::select(
            &req,
            &req.admit(req.verification_key).unwrap(),
            &[&wallet],
            &inputs,
        );
        let actual = proof.ok().is_some_and(|p| {
            assert_eq!(p.statement.answer, expected);
            valid(&matrix, p)
        });
        assert_eq!(actual, allowed, "{i} {seed:?} {index} {late}");
    }
}

#[test]
fn snapshot_limit_and_separate_signature_roles() {
    let n = Snapshot::MAX_BITS + 1;
    assert!(Snapshot::new(
        URL,
        &[Purpose::Revocation],
        &vec![0; n.div_ceil(8) as usize],
        n
    )
    .is_err());
    use sparq_zk::sig::{columns as issuer, columns_holder as holder};
    let key = keypair_from_seed(&[9; 32]);
    let pk = key.public_key();
    let m = Fr::from(1);
    let issued = issuer::sign(&key, &m);
    let bound = holder::sign(&key, &m);
    assert_ne!(issued.r, bound.r);
    assert!(holder::witness(&pk, &m, &bound).is_some());
    assert!(!holder::verify(&pk, &m, &issued));
    assert!(!issuer::verify(&pk, &m, &bound));
}

#[test]
fn a_snapshot_has_paths_only_for_its_own_clear_entries() {
    use sparq_merkle_suite::columns::{url_id, Entry};
    let list = Snapshot::new(URL, &[Purpose::Revocation], &[0b1000_0001, 0], 9).unwrap();
    let path = |url, purpose, index| {
        let url = url_id(url).unwrap();
        list.path(&Entry {
            url,
            purpose,
            index,
        })
        .is_some()
    };
    for index in 0..12 {
        let clear = (1..7).contains(&index) || index == 8;
        assert_eq!(path(URL, Purpose::Revocation, index), clear, "{index}");
        assert!(!path(URL, Purpose::Suspension, index));
        assert!(!path(
            "https://status.example/other",
            Purpose::Revocation,
            index
        ));
    }
}

#[test]
fn one_subject_one_date() {
    let s = snapshot();
    let r = request([1; 32])
        .subject_age("2009-05-23", INSTANT, vec![s.digest()])
        .unwrap();
    let t = local(r.shape().unwrap());
    let keys = [keypair_from_seed(&[9; 32])];
    let inputs = Inputs {
        keys: &keys,
        snapshots: std::slice::from_ref(&s),
        ..Default::default()
    };
    let document=checked(1,Some(9),8).document+
        "<urn:other> <https://schema.org/birthDate> \"1980-01-01\"^^<http://www.w3.org/2001/XMLSchema#date> .\n";
    let driver = |d: &str| document.replace("1990-01-01", d);
    for (dob, expected) in [
        ("2015-12-31", false),
        ("2009-05-23", true),
        ("1988-01-02", true),
    ] {
        let doc = driver(dob);
        let graph = sparq_core::Graph::load_str(&doc, "ntriples").unwrap();
        assert!(sparq_engine::ask(&graph, QUERY).unwrap());
        assert_eq!(sparq_engine::ask(&graph, &r.query).unwrap(), expected);
        let c = Imported::import(&issue(1, &doc, times())).unwrap();
        let p = relation(&r, &[&c], &inputs);
        assert_eq!(p.statement.answer, expected);
        assert!(valid(&t, p.clone()));
        for change in [
            |p: &mut Relation| p.slots[0].subject_date = 19800101,
            |p: &mut Relation| p.slots[0].subject_date = 0,
            |p: &mut Relation| p.statement.answer = !p.statement.answer,
            |p: &mut Relation| p.slots[0].binding = Default::default(),
            |p: &mut Relation| p.slots[0].date_digest = Fr::from(1),
        ] {
            let mut bad = p.clone();
            change(&mut bad);
            assert!(!valid(&t, bad));
        }
    }
    for doc in [
        format!("{document}<urn:driver> <https://schema.org/birthDate> \"2001-01-01\"^^<http://www.w3.org/2001/XMLSchema#date> .\n"),
        format!("{document}<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:other> .\n"),
        document.replace("<urn:driver> <https://schema.org/birthDate>", "<urn:stranger> <https://schema.org/birthDate>"),
    ] {
        let c=Imported::import(&issue(1,&doc,times())).unwrap();
        assert!(Relation::select(&r,&r.admit(r.verification_key).unwrap(),&[&c],&inputs).is_err());
    }
    for change in [
        |r: &mut Request| r.max_credentials = 2,
        |r: &mut Request| r.min_credentials = 0,
        |r: &mut Request| r.checks.holder_binding = None,
        |r: &mut Request| r.checks.validity_time = None,
        |r: &mut Request| r.checks.status = None,
        |r: &mut Request| r.checks.status.as_mut().unwrap().allow_missing = true,
    ] {
        let mut bad = r.clone();
        change(&mut bad);
        assert!(bad.admit(bad.verification_key).is_err());
    }
}

#[test]
fn shortcut_witnesses_include_all_schemas_without_private_rows() {
    for schema in [
        columns::SCHEMA,
        columns::WIDE_SCHEMA,
        columns::INDEXED_SCHEMA,
        columns::NUMERIC_SCHEMA,
        columns::TEXT_SCHEMA,
        columns::REFERENCE_SCHEMA,
    ] {
        let doc = licence(1, &["1990-01-01"], false).document;
        let credential = columns::issue_for(
            schema,
            &doc,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [5; 32],
            Default::default(),
        )
        .unwrap();
        let table = columns::open(&credential).unwrap().table;
        let roots = table.roots_only();
        assert!(roots.signed_roots(schema).eq(table.signed_roots(schema)));
        assert!(roots.dictionary.is_empty());
        assert!(roots.pages.iter().all(Vec::is_empty));
        assert!(roots.text.data.iter().all(Vec::is_empty));
        assert!(roots.references.data.iter().all(Vec::is_empty));
        let mut r = request([1; 32]);
        for k in &mut r.issuers {
            k.schema = schema;
        }
        let imported = Imported::import(&credential).unwrap();
        let p = relation(&r, &[&imported], &Default::default());
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()));
        let mut wrong = p;
        match schema {
            columns::TEXT_SCHEMA => wrong.slots[0].table.text.roots[0] = Fr::from(0),
            columns::REFERENCE_SCHEMA => wrong.slots[0].table.references.roots[0] = Fr::from(0),
            columns::INDEXED_SCHEMA => wrong.slots[0].table.directories[0].root = Fr::from(0),
            _ => wrong.slots[0].table.roots[0] = Fr::from(0),
        }
        assert!(!valid(&t, wrong));
    }
}

#[test]
fn age_and_issuer_proofs_cover_empty_and_populated_name_views() {
    let s = snapshot();
    let keys = [keypair_from_seed(&[9; 32])];
    let inputs = Inputs {
        keys: &keys,
        snapshots: std::slice::from_ref(&s),
        ..Default::default()
    };
    let doc = checked(1, Some(9), 8).document;
    let verified = format!(
        "ASK {{ GRAPH <{}> {{ ?g <{}> <urn:authority:1> }} }}",
        crate::admission::ISSUERS,
        crate::admission::VERIFIED
    );
    for schema in [columns::TEXT_SCHEMA, columns::REFERENCE_SCHEMA] {
        let mut listing = request([1; 32]);
        for k in &mut listing.issuers {
            k.schema = schema;
        }
        let subject = listing
            .clone()
            .subject_age("2009-05-23", INSTANT, vec![s.digest()])
            .unwrap();
        for (mut r, subject_bound) in [(listing, false), (subject, true)] {
            let setup = Setup::generate_for(&r).unwrap();
            let owner = setup.verifier().unwrap();
            r.verification_key = owner.digest();
            let approved = HolderCache::default()
                .prefetch(owner.digest(), &setup.encode())
                .unwrap();
            let mut queries = vec![(r.query.clone(), None)];
            if !subject_bound {
                queries.extend([
                    ("ASK { ?s ?p ?o }".into(), Some(true)),
                    (verified.clone(), Some(true)),
                    (verified.replace("authority:1", "authority:2"), Some(false)),
                ]);
            }
            for (query, fixed) in queries {
                r.query = query;
                assert!(r.admit(r.verification_key).unwrap().is_age_profile());
                let mut layout = None;
                for names in [true, false] {
                    for (dob, age) in [("2000-01-01", true), ("2015-01-01", false)] {
                        if fixed.is_some() && !age {
                            continue;
                        }
                        let document = doc
                            .lines()
                            .filter(|line| names || !line.contains(columns::table::NAME))
                            .collect::<Vec<_>>()
                            .join("\n")
                            .replace("1990-01-01", dob)
                            + "\n";
                        let credential = columns::issue_for(
                            schema,
                            &document,
                            &issuer(1).method,
                            &keypair_from_seed(&[1; 32]),
                            [5; 32],
                            times(),
                        )
                        .unwrap();
                        let ds = columns::dataset(&[&credential], &r.digest, METHOD).unwrap();
                        let nq = ds.iter().map(|q| format!("{q} .\n")).collect::<String>();
                        let graph = sparq_core::Graph::load_dataset(&nq, "nquads").unwrap();
                        let expected = fixed.unwrap_or(age);
                        assert_eq!(sparq_engine::ask(&graph, &r.query).unwrap(), expected);
                        let wallet = [Imported::import(&credential).unwrap()];
                        if subject_bound && names && age && schema == columns::TEXT_SCHEMA {
                            // Includes both issuer and holder signatures and live status paths.
                            crate::prover::cross_verify(&approved, &r, &[&wallet[0]], &inputs);
                        }
                        let ev = approved
                            .prove_many(
                                &r,
                                &r.domain,
                                &wallet,
                                &inputs,
                                |_| Some(vec![0]),
                                |_, _| true,
                            )
                            .unwrap();
                        owner.verify(&r, &ev).unwrap();
                        assert_eq!(ev.answer, expected);
                        assert_eq!(*layout.get_or_insert(ev.proof.len()), ev.proof.len());
                        let mut wrong = ev;
                        wrong.answer = !expected;
                        assert!(owner.verify(&r, &wrong).is_err());
                    }
                }
            }
        }
    }
}

#[test]
fn holder_scope_names_listed_issuers() {
    let mut r = policy(&snapshot());
    for scope in [vec![], vec![r.issuers[0].iri.clone()]] {
        r.checks.holder_binding = Some(scope);
        assert!(r.admit(r.verification_key).is_ok());
    }
    for scope in [
        vec!["https://unlisted.example/".into()],
        vec![r.issuers[0].iri.clone(), "https://unlisted.example/".into()],
        vec![format!("{}/", r.issuers[0].iri)],
    ] {
        r.checks.holder_binding = Some(scope);
        assert_eq!(
            r.admit(r.verification_key).err(),
            Some(Error::UnsupportedChecks)
        );
    }
}

mod pseudonyms;
mod signed;
