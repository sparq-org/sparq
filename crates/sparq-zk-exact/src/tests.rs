use super::*;
use crate::{artifacts::TEMPLATE, relation::Relation};
use ark_bn254::Fr;
use sparq_merkle_suite::{
    columns::{self, Credential},
    poseidon::keypair_from_seed,
};

const QUERY: &str = r#"PREFIX schema: <https://schema.org/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }"#;
fn issuer(i: u8) -> Issuer {
    Issuer {
        iri: format!("urn:authority:{i}"),
        method: format!("urn:key:{i}"),
        key: keypair_from_seed(&[i; 32]).public_key(),
    }
}
fn request(key: Digest) -> Request {
    Request {
        digest: [8; 32],
        domain: "https://shop.example".into(),
        challenge: [4; 32],
        from: 1,
        until: 90,
        max_bytes: 4096,
        max_results: 1,
        verification_key: key,
        issuers: vec![issuer(1), issuer(2)],
        checks: vec![],
        query: QUERY.into(),
    }
}
fn licence(i: u8, dates: &[&str], flag: bool) -> Credential {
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

fn satisfied(r: Relation) -> bool {
    let a = r.assignment().unwrap();
    let m = &TEMPLATE.matrices;
    let eval = |j: usize, i: usize| m[j][i].iter().map(|(x, k)| *x * a[*k]).sum::<Fr>();
    (0..m[0].len()).all(|i| eval(0, i) * eval(1, i) == eval(2, i))
}

#[test]
fn exact_bit() {
    let req = request([1; 32]);
    let mut r = Relation::prepare(
        &req,
        req.admit([1; 32]).unwrap(),
        &licence(2, &["2009-05-23"], true),
    )
    .unwrap();
    assert!(r.statement.answer);
    assert!(satisfied(r.clone()));
    r.statement.answer = false;
    assert!(!satisfied(r));
}
#[test]
#[ignore = "local template setup and proofs, run with --release"]
fn e2e() {
    use crate::witness::encode;
    use ark_bn254::{Bn254, Fq2, G2Affine};
    use ark_groth16::{Groth16, Proof};
    use ark_serialize::CanonicalDeserialize;
    let setup = Setup::generate().unwrap();
    let verifier = setup.verifier();
    let mut malformed = setup.clone();
    malformed.pk.delta_g1 = Default::default();
    assert!(matches!(malformed.validate(), Err(Error::Key)));
    let mut mismatch = setup.clone();
    mismatch.pk.a_query[0] = -mismatch.pk.a_query[0];
    assert!(matches!(mismatch.validate(), Err(Error::Plan)));
    let mut wrong = setup.clone();
    wrong.pk.vk.gamma_abc_g1[1] = Default::default();
    assert!(matches!(wrong.validate(), Err(Error::Key)));
    let bytes = setup.encode();
    assert!(Approved::import(&bytes[..bytes.len() - 1]).is_err());
    let approved = Approved::import(&bytes).unwrap();
    let mut req = request(verifier.digest());
    let c = licence(1, &["1990-04-12"], false);
    let e = approved.prove(&req, &c).unwrap();
    assert!(e.answer);
    verifier.verify(&req, &e).unwrap();
    for (i, dates, flag, expected) in [
        (1, vec!["1990-04-12"], true, true),
        (2, vec!["2009-05-23"], false, true),
        (2, vec!["2009-05-24"], true, false),
        (2, vec![], true, false),
        (1, vec!["2010-01-01", "2012-02-29"], false, false),
        (2, vec!["2010-01-01", "2000-02-29"], true, true),
    ] {
        let other = approved.prove(&req, &licence(i, &dates, flag)).unwrap();
        assert_eq!(other.answer, expected);
        assert_ne!(other.proof, e.proof);
        assert_ne!(other.commitment, e.commitment);
        assert_eq!(other.proof.len(), e.proof.len());
        verifier.verify(&req, &other).unwrap();
    }
    for change in [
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
        |r: &mut Request| r.checks.push("holderBinding".into()),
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
    let u =
        statement::Statement::new(&req, req.admit(verifier.digest()).unwrap(), true, k).public();
    assert!(
        !Groth16::<Bn254>::verify_proof(&verifier.prepared, &proof, &[u + Fr::from(1)]).unwrap()
    );
    for change in [
        |e: &mut Evidence| e.answer = !e.answer,
        |e: &mut Evidence| e.commitment[1] ^= 4,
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
    let other = Setup::generate().unwrap().verifier();
    assert_eq!(other.verify(&req, &e), Err(Error::Key));
    req.verification_key = other.digest();
    assert_eq!(other.verify(&req, &e), Err(Error::Proof));
    req.verification_key = verifier.digest();
    req.query = QUERY.replace("2009-05-23", "1990-04-11");
    req.issuers.truncate(1);
    assert!(!approved.prove(&req, &c).unwrap().answer);
    req.issuers[0] = issuer(3);
    assert!(matches!(approved.prove(&req, &c), Err(Error::Issuer)));
    draft(&approved, &verifier, &c);
}

fn draft(approved: &Approved, v: &VerifierKey, c: &Credential) {
    use service::StoredRequest;
    let req = request(v.digest());
    let stored = StoredRequest::create(req.clone(), v).unwrap();
    let holder = StoredRequest::read(stored.bytes(), req.issuers.clone(), v).unwrap();
    let present = |c: &Credential| holder.present(approved, c, || req.from, |_, a| a).unwrap();
    let first = present(c);
    for other in [
        present(c),
        present(&licence(2, &["2009-05-23", "2011-04-18"], true)),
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
    assert_eq!(
        holder.present(approved, c, || req.until, |_, _| false),
        Err(Error::Consent)
    );
    assert_eq!(
        holder.present(approved, c, || req.until + 1, |_, _| true),
        Err(Error::Window)
    );
    let mut doc: serde_json::Value = serde_json::from_slice(stored.bytes()).unwrap();
    doc["holderBinding"] = serde_json::json!({});
    assert!(matches!(
        StoredRequest::read(doc.to_string().as_bytes(), req.issuers.clone(), v),
        Err(Error::UnsupportedChecks)
    ));
    doc.as_object_mut().unwrap().remove("holderBinding");
    doc["proofMethod"][0]["parameters"]["profile"] = "other".into();
    assert!(StoredRequest::read(doc.to_string().as_bytes(), req.issuers.clone(), v).is_err());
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
        assert_eq!(check(&first), Ok(true));
        assert_eq!(check(&first), Err(Error::Replay));
        let other = StoredRequest::create(req.clone(), v).unwrap();
        let false_bytes = other
            .present(approved, &licence(1, &[], false), || req.from, |_, a| !a)
            .unwrap();
        assert_eq!(check(&false_bytes), Err(Error::Encoding));
        assert_eq!(
            other.verify(v, &false_bytes, &req.domain, &store),
            Ok(false)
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
            matches!(Plan::lower(&text), Err(Error::UnsupportedQuery)),
            "{text}"
        );
    }
    req.checks.push("validityTime".into());
    assert!(matches!(req.admit([1; 32]), Err(Error::UnsupportedChecks)));
    let c = licence(1, &["2000-02-29"], false);
    for change in [
        |c: &mut Credential| c.document = c.document.replace("Alex", "Alec"),
        |c: &mut Credential| c.document = c.document.replace("2000-02-29", "2000-02-28"),
        |c: &mut Credential| c.salt[0] ^= 1,
        |c: &mut Credential| c.method.push('x'),
        |c: &mut Credential| c.key = issuer(2).key,
        |c: &mut Credential| c.signature.s += ark_ed_on_bn254::Fr::from(1),
        |c: &mut Credential| c.signature.r = -c.signature.r,
        |c: &mut Credential| c.signature.r.x += Fr::from(1),
        |c: &mut Credential| c.signature.r.y += Fr::from(1),
    ] {
        let mut changed = c.clone();
        change(&mut changed);
        assert!(columns::open(&changed).is_err());
    }
}

#[test]
fn complete_columns_and_signature_wires() {
    let req = request([1; 32]);
    let plan = req.admit([1; 32]).unwrap();
    let c = licence(2, &["2009-05-24", "2000-02-29"], true);
    let r = Relation::prepare(&req, plan, &c).unwrap();
    assert!(satisfied(r.clone()));
    for change in [
        |r: &mut Relation| r.dates.fill(0),
        |r: &mut Relation| r.count += 1,
        |r: &mut Relation| r.header[1] += Fr::from(1),
        |r: &mut Relation| r.salt[0] += Fr::from(1),
        |r: &mut Relation| r.nonce = -r.nonce,
        |r: &mut Relation| r.response += ark_ed_on_bn254::Fr::from(1),
        |r: &mut Relation| r.second = false,
        |r: &mut Relation| r.blinder += ark_ed_on_bn254::Fr::from(1),
    ] {
        let mut changed = r.clone();
        change(&mut changed);
        assert!(!satisfied(changed));
    }
    let false_case = Relation::prepare(&req, plan, &licence(1, &[], true)).unwrap();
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
        let expected = sparq_engine::ask(&graph, QUERY).unwrap();
        let r = Relation::prepare(&req, plan, &c).unwrap();
        assert_eq!(r.statement.answer, expected);
        assert!(satisfied(r));
    }
}
