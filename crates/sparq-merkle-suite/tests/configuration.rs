//! Proof configuration and code-point checks of every member at issuance and at
//! verification. Verification cases carry a valid signature over their inputs.
use ed25519_dalek::{Signer, SigningKey};
use oxrdf::{NamedNode, Quad, Term};
use sha2::{Digest, Sha256};
use sparq_merkle_suite::{
    configuration, hbs, metadata, mldsa, poseidon as p, sha256, Fr, SignedCredential,
};
use sparq_zk::sig;

const DOC: &str = "<urn:a> <urn:p> \"text\" .\n";
const CREATED: &str = "2026-01-01T00:00:00Z";
const SALT: [u8; 32] = [7; 32];

fn config(suite: &str, created: Option<&str>) -> String {
    let method = NamedNode::new_unchecked("https://issuer.example/é#key");
    configuration(suite, &method, created)
}

fn quad(document: &str) -> Quad {
    let mut quads = oxttl::NQuadsParser::new().for_slice(document.as_bytes());
    quads.next().unwrap().unwrap()
}

/// Root and message inputs of a one-quad field-native credential, without the
/// checks of the suite entry points.
fn field_parts(document: &str, config: &str, key: p::TermCell) -> (Fr, [u8; 32], Fr) {
    let root = p::root(&[p::quad_hash(&quad(document)).unwrap()], salt()).unwrap();
    let quads: Vec<_> = oxttl::NQuadsParser::new()
        .for_slice(config.as_bytes())
        .map(Result::unwrap)
        .collect();
    let object = |name: &str| {
        quads
            .iter()
            .find(|q| q.predicate.as_str() == name)
            .map(|q| q.object.clone())
    };
    let method = object("https://w3id.org/security#verificationMethod")
        .unwrap_or_else(|| NamedNode::new_unchecked("urn:absent").into());
    let created: Option<Term> = object("http://purl.org/dc/terms/created");
    let meta = metadata::digest(created.as_ref(), &key, &method).unwrap();
    (root, Sha256::digest(config.as_bytes()).into(), meta)
}

fn salt() -> Fr {
    Fr::from(7u64)
}

/// Outcome for one document and configuration.
type Check = Box<dyn FnMut(&str, &str) -> bool>;

/// One member: whether issuance accepts the inputs, and whether verification
/// accepts a credential signed over exactly these inputs.
struct Member {
    suite: &'static str,
    issues: Check,
    verifies: Check,
}

fn sha_credential(document: &str, config: &str, message: [u8; 32]) -> SignedCredential {
    let signature = ed_key().sign(&message).to_bytes();
    SignedCredential {
        document: document.into(),
        proof_config: config.into(),
        signature: [&signature[..], &SALT].concat(),
    }
}

fn ed_key() -> SigningKey {
    SigningKey::from_bytes(&[19; 32])
}

fn hbs_key() -> sparq_zk::hbs::SecretKey {
    let params = sparq_zk::hbs::Params::SUITE;
    sparq_zk::hbs::SecretKey::generate(params, Fr::from(9u64), 0xabcd, 5, |_, _, _| Ok(())).unwrap()
}

fn members() -> Vec<Member> {
    let schnorr = sig::SecretKey::from_seed(19);
    let schnorr_issuer = sig::SecretKey::from_seed(19);
    let mut hash_issuer = hbs_key();
    let mut hash = hbs_key();
    let lattice = mldsa::signing_key([3; 32]);
    let lattice_issuer = mldsa::signing_key([3; 32]);
    vec![
        Member {
            suite: sha256::EDDSA_SHA256_MERKLE_2026,
            issues: Box::new(|d, c| sha256::issue(d, c, &ed_key(), SALT).is_ok()),
            verifies: Box::new(|d, c| {
                let digest = Sha256::digest(c.as_bytes()).into();
                let leaf = sha256::leaf(&quad(d)).unwrap();
                let message = sha256::signed_message(&SALT, 1, &leaf, &digest);
                sha256::verify(&sha_credential(d, c, message), &ed_key().verifying_key())
            }),
        },
        #[cfg(feature = "sha256-salted")]
        {
            use sparq_merkle_suite::sha256_salted as salted;
            Member {
                suite: salted::EDDSA_SHA256_MERKLE_SALTED_2026,
                issues: Box::new(|d, c| salted::issue(d, c, &ed_key(), SALT).is_ok()),
                verifies: Box::new(|d, c| {
                    let digest = Sha256::digest(c.as_bytes()).into();
                    let root = salted::root(&[salted::quad_hash(&quad(d)).unwrap()], &SALT);
                    let message = salted::signed_message(&SALT, 1, &root.unwrap(), &digest);
                    salted::verify(&sha_credential(d, c, message), &ed_key().verifying_key())
                }),
            }
        },
        Member {
            suite: p::SCHNORR_POSEIDON2_MERKLE_2026,
            issues: Box::new(move |d, c| p::issue(d, c, &schnorr_issuer, salt()).is_ok()),
            verifies: Box::new(move |d, c| {
                let public = schnorr.public_key();
                let key = metadata::key_cell(&public).unwrap();
                let (root, digest, meta) = field_parts(d, c, key);
                let message = p::signed_message(salt(), 1, root, &digest, meta);
                let credential = p::Credential {
                    document: d.into(),
                    proof_config: c.into(),
                    salt: salt(),
                    count: 1,
                    root,
                    signature: sig::sign_deterministic(&schnorr, &message),
                };
                p::verify(&credential, &public)
            }),
        },
        Member {
            suite: hbs::LMS_POSEIDON2_MERKLE_2026,
            issues: Box::new(move |d, c| hbs::issue(d, c, &mut hash_issuer, salt()).is_ok()),
            verifies: Box::new(move |d, c| {
                let public = hash.public_key();
                let (root, digest, meta) = field_parts(d, c, hbs::key_cell(&public).unwrap());
                let message = hbs::signed_message(salt(), 1, root, &digest, meta);
                let credential = hbs::Credential {
                    document: d.into(),
                    proof_config: c.into(),
                    salt: salt(),
                    count: 1,
                    root,
                    signature: hash.sign(&message).unwrap(),
                };
                hbs::verify(&credential, &public)
            }),
        },
        Member {
            suite: mldsa::MLDSA44_POSEIDON2_MERKLE_2026,
            issues: Box::new(move |d, c| mldsa::issue(d, c, &lattice_issuer, salt()).is_ok()),
            verifies: Box::new(move |d, c| {
                let public = mldsa::public_key(&lattice);
                let (root, digest, meta) = field_parts(d, c, mldsa::key_cell(&public).unwrap());
                let message = mldsa::signed_message(salt(), 1, root, &digest, meta);
                let signature: ml_dsa::Signature<ml_dsa::MlDsa44> =
                    ml_dsa::signature::Signer::sign(&lattice, &mldsa::signing_input(message));
                let credential = mldsa::Credential {
                    document: d.into(),
                    proof_config: c.into(),
                    salt: salt(),
                    count: 1,
                    root,
                    signature: signature.encode().to_vec(),
                };
                mldsa::verify(&credential, &public)
            }),
        },
    ]
}

/// Canonical text of `config` with one replacement or one added statement.
fn canonical(config: &str) -> String {
    sparq_canon::canonicalize_nquads(config).unwrap()
}

#[test]
fn configurations_are_canonical_and_accepted() {
    for mut m in members() {
        for created in [
            None,
            Some(CREATED),
            Some("2026-01-01T00:00:00-00:00"),
            Some("2026-01-01T05:30:00.1234567+05:30"),
            Some("12026-02-28T24:00:00-14:00"),
        ] {
            let config = config(m.suite, created);
            assert_eq!(canonical(&config), config);
            assert!((m.issues)(DOC, &config), "{} {created:?}", m.suite);
            assert!((m.verifies)(DOC, &config), "{} {created:?}", m.suite);
        }
        // Issuance canonicalizes an equivalent configuration.
        let relabelled = config(m.suite, None).replace("_:c14n0", "_:proof");
        assert!((m.issues)(DOC, &relabelled), "{}", m.suite);
        assert!(!(m.verifies)(DOC, &relabelled), "{}", m.suite);
    }
}

#[test]
fn configurations_with_other_members_are_refused() {
    const DT: &str = "^^<http://www.w3.org/2001/XMLSchema#dateTime>";
    for mut m in members() {
        let base = config(m.suite, Some(CREATED));
        let without = |predicate: &str| -> String {
            base.lines()
                .filter(|line| !line.contains(predicate))
                .map(|line| format!("{line}\n"))
                .collect()
        };
        let swap = |from: &str, to: &str| {
            assert!(base.contains(from), "{from}");
            base.replace(from, to)
        };
        let add = |statement: &str| format!("{base}{statement} .\n");
        let created = format!("\"{CREATED}\"{DT}");
        let sec = "https://w3id.org/security#";
        for (name, config) in [
            ("no type", without("#type")),
            ("no cryptosuite", without("#cryptosuite>")),
            ("no purpose", without("#proofPurpose")),
            ("no method", without("#verificationMethod")),
            ("IRI subject", swap("_:c14n0", "<urn:proof>")),
            ("named graph", base.replace(" .\n", " <urn:g> .\n")),
            (
                "other type",
                swap("#DataIntegrityProof", "#Ed25519Signature2020"),
            ),
            ("other suite", swap(m.suite, "eddsa-rdfc-2022")),
            (
                "untyped suite",
                swap(&format!("^^<{sec}cryptosuiteString>"), ""),
            ),
            (
                "language-tagged suite",
                swap(&format!("^^<{sec}cryptosuiteString>"), "@en"),
            ),
            (
                "second suite",
                add(&format!("_:c14n0 <{sec}cryptosuite> \"other\"")),
            ),
            ("empty", String::new()),
            ("other purpose", swap("#assertionMethod", "#authentication")),
            (
                "literal method",
                swap("<https://issuer.example/é#key>", "\"urn:key\""),
            ),
            (
                "expires",
                add(&format!("_:c14n0 <{sec}expiration> {created}")),
            ),
            (
                "proof value",
                add(&format!("_:c14n0 <{sec}proofValue> \"z1\"")),
            ),
            ("domain", add(&format!("_:c14n0 <{sec}domain> \"a\""))),
            (
                "second method",
                add(&format!("_:c14n0 <{sec}verificationMethod> <urn:k>")),
            ),
            ("second subject", add("_:other <urn:p> <urn:o>")),
            (
                "second creation",
                add(&format!(
                    "_:c14n0 <http://purl.org/dc/terms/created> \"2026-01-02T00:00:00Z\"{DT}"
                )),
            ),
        ] {
            let config = canonical(&config);
            assert!(!(m.issues)(DOC, &config), "{} {name}", m.suite);
            assert!(!(m.verifies)(DOC, &config), "{} {name}", m.suite);
        }
    }
}

#[test]
fn creation_times_outside_date_time_stamp_are_refused() {
    let xsd = "http://www.w3.org/2001/XMLSchema#";
    for mut m in members() {
        let base = config(m.suite, Some(CREATED));
        for time in [
            // No time zone, a malformed zone, and an offset beyond 14 hours.
            "2026-01-01T00:00:00",
            "2026-01-01T00:00:00z",
            "2026-01-01T00:00:00Z05:30",
            "2026-01-01T00:00:00+0530",
            "2026-01-01T00:00:00-5:30",
            "2026-01-01T00:00:00+14:01",
            // Invalid dates and times with a valid zone.
            "2026-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-01-01T24:00:01Z",
            "2026-01-01Z",
            "unknown",
            " 2026-01-01T00:00:00Z",
        ] {
            let config = config(m.suite, Some(time));
            assert!(!(m.issues)(DOC, &config), "{} {time}", m.suite);
            assert!(!(m.verifies)(DOC, &config), "{} {time}", m.suite);
        }
        for datatype in ["string", "date", "dateTimeStamp"] {
            let config = base.replace(&format!("{xsd}dateTime"), &format!("{xsd}{datatype}"));
            let config = canonical(&config);
            assert!(!(m.issues)(DOC, &config), "{} {datatype}", m.suite);
            assert!(!(m.verifies)(DOC, &config), "{} {datatype}", m.suite);
        }
    }
}

#[test]
fn two_members_refuse_literals_with_excluded_code_points() {
    let restricted = [
        sha256::EDDSA_SHA256_MERKLE_2026,
        p::SCHNORR_POSEIDON2_MERKLE_2026,
    ];
    let excluded = (0..=0x1f)
        .filter(|c| ![0x0a, 0x0d].contains(c))
        .chain([0x7f, 0xfffe, 0xffff]);
    let excluded: Vec<u32> = excluded.collect();
    for mut m in members() {
        let config = config(m.suite, None);
        for allowed in [0x0a, 0x0d, 0x20, 0x7e, 0x80, 0xfffd, 0x10000] {
            let document = canonical(&format!("<urn:a> <urn:p> \"x\\U{allowed:08X}\" .\n"));
            assert!((m.issues)(&document, &config), "{} {allowed:x}", m.suite);
            assert!((m.verifies)(&document, &config), "{} {allowed:x}", m.suite);
        }
        if !restricted.contains(&m.suite) {
            for c in [0x09, 0x7f, 0xffff] {
                let document = appendix_a(&format!("<urn:a> <urn:p> \"x\\U{c:08X}\" .\n"));
                assert!((m.issues)(&document, &config), "{} {c:x}", m.suite);
                assert!((m.verifies)(&document, &config), "{} {c:x}", m.suite);
            }
            continue;
        }
        for (i, c) in excluded.iter().enumerate() {
            let document = format!("<urn:a> <urn:p> \"x\\U{c:08X}\"@en .\n");
            assert!(!(m.issues)(&document, &config), "{} {c:x}", m.suite);
            if i % 6 == 0 || *c > 0x7e {
                let document = appendix_a(&document);
                assert!(!(m.verifies)(&document, &config), "{} {c:x}", m.suite);
            }
        }
    }
}

fn appendix_a(document: &str) -> String {
    let limits = &sparq_merkle_suite::CANONICALIZATION_LIMITS;
    sparq_canon::canonicalize_nquads_bounded(document, limits).unwrap()
}

#[test]
fn canonicalization_work_is_bounded() {
    // Interchangeable blank nodes multiply the permutations RDFC-1.0 tries.
    let mut clique = String::new();
    for a in 0..6 {
        for b in (0..6).filter(|b| *b != a) {
            clique.push_str(&format!("_:n{a} <urn:p> _:n{b} .\n"));
        }
    }
    let long = "a".repeat(sparq_merkle_suite::CANONICALIZATION_LIMITS.max_input_bytes);
    let long = format!("<urn:a> <urn:p> \"{long}\" .\n");
    for mut m in members() {
        let config = config(m.suite, None);
        assert!(!(m.issues)(&clique, &config), "{}", m.suite);
        assert!(
            !(m.issues)(DOC, &format!("{config}{clique}")),
            "{}",
            m.suite
        );
        assert!(!(m.issues)(&long, &config), "{}", m.suite);
        // Signing the long document outside the suite is slow over a field hash.
        if m.suite.starts_with("eddsa") {
            assert!(!(m.verifies)(&long, &config), "{}", m.suite);
        }
    }
}
