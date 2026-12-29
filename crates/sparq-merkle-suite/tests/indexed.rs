//! Behaviour of the indexed Poseidon2 member: what it signs, what it refuses
//! to sign, and the holder material it hands to an opening.
use oxrdf::{NamedNode, Quad};
use sha2::{Digest, Sha256};
use sparq_merkle_suite::{configuration, indexed, poseidon as p, Fr};
use sparq_zk::field::field_to_hex;
use sparq_zk::poseidon2;

fn method() -> NamedNode {
    NamedNode::new("urn:method:1").unwrap()
}

fn config() -> String {
    configuration(indexed::NAME, &method(), None)
}

/// The framing every indexed document needs: one credential root with one
/// issuer IRI and one credential subject. All three quads are themselves
/// leaves of the index tree.
const FRAME: &str = concat!(
    "<urn:vc:1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> ",
    "<https://www.w3.org/2018/credentials#VerifiableCredential> .\n",
    "<urn:vc:1> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:1> .\n",
    "<urn:vc:1> <https://www.w3.org/2018/credentials#credentialSubject> ",
    "<urn:subject:1> .\n",
);
/// Leaves the framing contributes to every index tree.
const FRAME_LEAVES: usize = 3;

/// The quads of `FRAME` that the predicate does or does not name, so the frame
/// stays the one source of the framing.
fn frame_quads(subject_quad: bool) -> String {
    FRAME
        .lines()
        .filter(|line| line.contains("#credentialSubject>") == subject_quad)
        .map(|line| format!("{}\n", line))
        .collect()
}

fn issued(document: &str) -> (p::Credential, sparq_zk::sig::PublicKey) {
    let key = p::keypair_from_seed(&[11; 32]);
    let framed = format!("{}{}", FRAME, document);
    let credential = indexed::issue_deterministic(&framed, &config(), &key, &[3; 32]).unwrap();
    let public = key.public_key();
    (credential, public)
}

/// One quad whose subject is distinguished by the value, so a document of
/// several of these has no duplicate index key.
fn literal(value: &str, datatype: &str) -> String {
    format!(
        "<urn:s{}> <urn:p> \"{}\"^^<http://www.w3.org/2001/XMLSchema#{}> .\n",
        value.len(),
        value,
        datatype
    )
}

fn parse(line: &str) -> Quad {
    oxttl::NQuadsParser::new()
        .for_slice(format!("{}\n", line).as_bytes())
        .next()
        .unwrap()
        .unwrap()
}

/// Pins the member check inside `poseidon::verify_for`: an indexed credential
/// names its own member in the proof configuration, so verifying the same bytes
/// as the ordinary member must fail. Dropping that check makes the second
/// assertion below fail.
#[test]
fn an_issued_indexed_credential_verifies_under_its_own_member_only() {
    let (credential, public) = issued(&format!(
        "{}{}",
        literal("2", "integer"),
        literal("30", "integer")
    ));
    assert!(indexed::verify(&credential, &public));
    // The ordinary member names a different suite, so the same bytes are not a
    // credential of it.
    assert!(!p::verify(&credential, &public));
    assert!(indexed::matches(&config()));
    let ordinary = configuration(p::SCHNORR_POSEIDON2_MERKLE_2026, &method(), None);
    assert!(!indexed::matches(&ordinary));
    let key = p::keypair_from_seed(&[11; 32]);
    let document = &credential.document;
    let normal = p::issue(document, &ordinary, &key, credential.salt).unwrap();
    assert!(p::verify(&normal, &public));
    assert!(!indexed::verify(&normal, &public));
    assert_eq!(
        indexed::issue(document, &ordinary, &key, credential.salt)
            .unwrap_err()
            .0,
        "configuration members"
    );
    assert_eq!(
        p::issue(document, &config(), &key, credential.salt)
            .unwrap_err()
            .0,
        "configuration members"
    );
    assert!(indexed::metadata(&ordinary, &public).is_err());
    assert!(sparq_merkle_suite::metadata::from_configuration(&config(), &public).is_err());
}

#[test]
fn both_endpoints_require_the_complete_indexed_configuration() {
    let (credential, public) = issued(&literal("7", "integer"));
    let key = p::keypair_from_seed(&[11; 32]);
    for bad in [
        config()
            .lines()
            .filter(|line| !line.contains("#proofPurpose"))
            .map(|line| format!("{line}\n"))
            .collect(),
        format!("{}_:c14n0 <urn:extra> <urn:value> .\n", config()),
        config().replace("^^<https://w3id.org/security#cryptosuiteString>", ""),
    ] {
        assert!(!indexed::matches(&bad));
        assert!(indexed::issue_deterministic(&credential.document, &bad, &key, &[3; 32]).is_err());
        let mut held = credential.clone();
        held.proof_config = bad;
        assert!(indexed::signed_message(&held, &public).is_err());
        assert!(!indexed::verify(&held, &public));
    }
}

#[test]
fn indexed_member_keeps_its_own_literal_domain() {
    let (credential, public) = issued("<urn:s1> <urn:p> \"a\\tb\" .\n");
    assert!(indexed::verify(&credential, &public));
}

#[test]
fn the_signed_message_binds_both_roots_and_the_issuer_digest() {
    let (credential, public) = issued(&literal("7", "integer"));
    let index = indexed::Index::build(&credential.document, credential.salt).unwrap();
    // Construct the preimage independently of both member message builders.
    let issuer =
        p::resource_digest(&oxrdf::NamedNode::new("urn:issuer:1").unwrap().into()).unwrap();
    let config = Sha256::digest(credential.proof_config.as_bytes());
    let half = |bytes: &[u8]| Fr::from(u128::from_be_bytes(bytes.try_into().unwrap()));
    let key = sparq_merkle_suite::metadata::key_cell(&public).unwrap().enc;
    let metadata = poseidon2::hash(&[
        Fr::from(sparq_merkle_suite::metadata::METADATA_DOMAIN),
        0u64.into(),
        key,
        p::term_cell(&method().into(), 0).unwrap().enc,
    ]);
    let fields = [
        Fr::from(p::MESSAGE_DOMAIN),
        p::hash_bytes(p::SUITE_DOMAIN, b"schnorr-poseidon2-merkle-pos-2026"),
        credential.salt,
        Fr::from(credential.count),
        credential.root,
        index.root(),
        issuer,
        half(&config[..16]),
        half(&config[16..]),
        metadata,
    ];
    let message = |f: &[Fr; 10]| {
        poseidon2::hash(&[
            f[0],
            f[1],
            f[2],
            f[3],
            poseidon2::hash(&f[4..7]),
            f[7],
            f[8],
            f[9],
        ])
    };
    let expected = message(&fields);
    assert_eq!(
        indexed::signed_message(&credential, &public).unwrap(),
        expected
    );
    assert!(sparq_zk::sig::verify(
        &public,
        &expected,
        &credential.signature
    ));
    for i in 0..fields.len() {
        let mut changed = fields;
        changed[i] += Fr::from(1u64);
        assert!(
            !sparq_zk::sig::verify(&public, &message(&changed), &credential.signature),
            "component {i}"
        );
    }

    let offset = credential
        .document
        .lines()
        .position(|line| line.contains("<urn:p>"))
        .unwrap();
    let position = index.offsets().iter().position(|&i| i == offset).unwrap();
    let q = p::quad_hash(&parse(literal("7", "integer").trim())).unwrap();
    let vector = serde_json::json!({
        "keySeedByte": 11, "issuanceSeedByte": 3,
        "canonicalDocument": credential.document, "canonicalConfiguration": credential.proof_config,
        "suiteId": field_to_hex(&fields[1]), "salt": field_to_hex(&credential.salt),
        "count": credential.count, "primaryRoot": field_to_hex(&credential.root),
        "indexRoot": field_to_hex(&index.root()), "issuerDigest": field_to_hex(&issuer),
        "metadata": field_to_hex(&metadata), "message": field_to_hex(&expected),
        "position": position, "quadHash": field_to_hex(&q),
        "leaf": field_to_hex(&p::leaf(q, credential.salt, position as u32)),
        "siblings": index.path(position).unwrap().iter().map(field_to_hex).collect::<Vec<_>>(),
    });
    let pinned: serde_json::Value =
        serde_json::from_str(include_str!("indexed-vector.json")).unwrap();
    assert_eq!(vector, pinned);
}

#[test]
fn the_index_path_reconstructs_the_index_root_at_every_position() {
    let document: String = (0..5)
        .map(|i| literal(&"9".repeat(i + 1), "integer"))
        .collect();
    let (credential, _) = issued(&document);
    let index = indexed::Index::build(&credential.document, credential.salt).unwrap();
    let lines: Vec<&str> = credential.document.lines().collect();
    assert_eq!(index.offsets().len(), 5 + FRAME_LEAVES);
    for (position, offset) in index.offsets().iter().enumerate() {
        let quad = p::quad_hash(&parse(lines[*offset])).unwrap();
        let mut node = p::leaf(quad, credential.salt, position as u32);
        let mut at = position;
        for sibling in index.path(position).unwrap() {
            node = if at % 2 == 0 {
                poseidon2::hash(&[Fr::from(p::NODE_DOMAIN), node, sibling])
            } else {
                poseidon2::hash(&[Fr::from(p::NODE_DOMAIN), sibling, node])
            };
            at >>= 1;
        }
        assert_eq!(node, index.root(), "position {}", position);
    }
    assert!(index.path(5 + FRAME_LEAVES).is_none());
}

#[test]
fn issuance_refuses_a_document_the_index_order_cannot_bracket() {
    let key = p::keypair_from_seed(&[11; 32]);
    let refuse = |document: &str| {
        indexed::issue_deterministic(&format!("{}{}", FRAME, document), &config(), &key, &[3; 32])
            .expect_err("expected a refusal")
            .0
    };
    // An object of the unrepresentable class has no side of an interval, and
    // one of the floating-point class sorts outside the exact classes that the
    // query language still compares it against.
    assert_eq!(
        refuse(&literal("2000-02-29Z05:30", "date")),
        "indexed comparison capacity"
    );
    assert_eq!(
        refuse(&literal("1.5", "double")),
        "indexed comparison capacity"
    );
    assert_eq!(
        refuse(&literal("1.5", "float")),
        "indexed comparison capacity"
    );
    // A named graph would leave the graph term outside the bracketed order.
    assert_eq!(
        refuse("<urn:s> <urn:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> <urn:g> .\n"),
        "indexed credential graph or predicate"
    );
    // Issuance also refuses a repeated index key. That condition is defensive:
    // the key carries the identity of every term, so two leaves can only share
    // it if two distinct terms share an identity, and a repeated quad is one
    // quad after canonicalisation. The test therefore asserts the reachable
    // refusals above and leaves that branch to the specification.
    // An exact decimal is admitted, so the refusals above are not vacuous.
    assert!(indexed::issue_deterministic(
        &format!("{}{}", FRAME, literal("1.5", "decimal")),
        &config(),
        &key,
        &[3; 32]
    )
    .is_ok());
}

/// Verification signs the same rule as issuance: the credential root carries a
/// credential subject. Removing that check in `indexed::Index::build` makes the
/// refusal below fail.
#[test]
fn verification_requires_a_credential_subject_on_the_credential_root() {
    let (credential, public) = issued(&literal("7", "integer"));
    assert!(indexed::verify(&credential, &public));
    // The same credential without the credential-subject quad, with the count
    // and root its remaining quads actually have, so verification reaches the
    // index tree rather than stopping at the document checks.
    let kept: Vec<&str> = credential
        .document
        .lines()
        .filter(|line| !line.contains("#credentialSubject>"))
        .collect();
    let hashes: Vec<Fr> = kept
        .iter()
        .map(|line| p::quad_hash(&parse(line)).unwrap())
        .collect();
    let without = p::Credential {
        document: kept.iter().map(|line| format!("{}\n", line)).collect(),
        count: u32::try_from(kept.len()).unwrap(),
        root: p::root(&hashes, credential.salt).unwrap(),
        ..credential
    };
    assert_eq!(
        indexed::signed_message(&without, &public)
            .expect_err("expected a refusal")
            .0,
        "missing credential subject"
    );
    assert!(!indexed::verify(&without, &public));
}

/// The legacy timezone reading of the comparison key is reserved for the two
/// older suite identifiers. This member reads a timezone the way the current
/// key relation does, so it admits an object literal only where that reading
/// gives it the same key. Removing that check in `indexed::Index::build` makes
/// the refusal below fail.
#[test]
fn the_member_reads_a_timezone_as_the_current_key_relation_does() {
    let key = p::keypair_from_seed(&[11; 32]);
    let issue = |document: &str| {
        indexed::issue_deterministic(&format!("{}{}", FRAME, document), &config(), &key, &[3; 32])
    };
    // A zone that is neither absent, nor `Z`, nor a signed offset. The legacy
    // reading takes the characters after the `Z` as an offset and gives this a
    // date-time key; the current reading gives it no key at all.
    assert_eq!(
        issue(&literal("2026-01-01T00:00:00Z05:30", "dateTime"))
            .expect_err("expected a refusal")
            .0,
        "indexed timezone reading"
    );
    // A signed offset and a zone-free value are read the same way by both, so
    // the refusal above is about the zone form and not about date-times.
    assert!(issue(&literal("2026-01-01T00:00:00+05:30", "dateTime")).is_ok());
    assert!(issue(&literal("2026-01-01T00:00:00", "dateTime")).is_ok());
}

/// A zoned timestamp must also fit the indexed comparison key.
#[test]
fn indexed_creation_metadata_takes_a_zoned_date_time() {
    let key = p::keypair_from_seed(&[11; 32]);
    let public = key.public_key();
    let document = format!("{}{}", FRAME, literal("2", "integer"));
    let config = |time| configuration(indexed::NAME, &method(), Some(time));
    for bad in [
        config("2026-01-01T00:00:00Z05:30"),
        config("2026-01-01T00:00:00"),
        config("2026-13-01T00:00:00Z"),
        config("2026-01-01").replace("#dateTime>", "#date>"),
        config("2026-01-01T00:00:00.0001Z"),
    ] {
        assert_eq!(
            indexed::metadata(&bad, &public).unwrap_err().0,
            "indexed creation time"
        );
        assert_eq!(
            indexed::issue_deterministic(&document, &bad, &key, &[3; 32])
                .unwrap_err()
                .0,
            "indexed creation time"
        );
    }
    for time in ["2026-01-01T00:00:00Z", "2026-01-01T00:00:00+05:30"] {
        let config = config(time);
        let credential = indexed::issue_deterministic(&document, &config, &key, &[3; 32]).unwrap();
        assert!(indexed::verify(&credential, &public));
        assert!(indexed::metadata(&credential.proof_config, &public).is_ok());
    }
}

/// Issuance signs a verifiable credential, so the credential root carries a
/// credential subject. Removing that check in `indexed::Index::build` makes the
/// two refusals below fail.
#[test]
fn issuance_requires_a_credential_subject_on_the_credential_root() {
    let key = p::keypair_from_seed(&[11; 32]);
    let issue = |document: &str| indexed::issue_deterministic(document, &config(), &key, &[3; 32]);
    let claim = literal("2", "integer");
    let root = frame_quads(false);
    assert_eq!(
        issue(&format!("{}{}", root, claim))
            .expect_err("expected a refusal")
            .0,
        "missing credential subject"
    );
    // A credential subject on some other node is not the root's.
    let elsewhere = frame_quads(true).replace("<urn:vc:1>", "<urn:other>");
    assert_eq!(
        issue(&format!("{}{}{}", root, elsewhere, claim))
            .expect_err("expected a refusal")
            .0,
        "missing credential subject"
    );
    // The same document with the root's credential subject is admitted, so the
    // refusals are not vacuous.
    assert!(issue(&format!("{}{}", FRAME, claim)).is_ok());
}

#[test]
fn the_index_order_is_predicate_then_object_value_then_subject() {
    let document = concat!(
        "<urn:s2> <urn:pb> \"5\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        "<urn:s1> <urn:pa> \"30\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        "<urn:s3> <urn:pa> \"4\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
    );
    let (credential, _) = issued(document);
    let index = indexed::Index::build(&credential.document, credential.salt).unwrap();
    let lines: Vec<&str> = credential.document.lines().collect();
    let ordered: Vec<&str> = index.offsets().iter().map(|o| lines[*o]).collect();
    // Within one predicate group the numeric value orders 4 before 30, which
    // the lexical bytes would reverse.
    let pa: Vec<&&str> = ordered.iter().filter(|l| l.contains("urn:pa")).collect();
    assert_eq!(pa.len(), 2);
    assert!(pa[0].contains("\"4\""), "{:?}", ordered);
    assert!(pa[1].contains("\"30\""), "{:?}", ordered);
    // The group is contiguous, so one predicate is one run.
    let first = ordered.iter().position(|l| l.contains("urn:pa")).unwrap();
    assert!(ordered[first + 1].contains("urn:pa"), "{:?}", ordered);
}

#[cfg(feature = "os-random")]
#[test]
fn a_fresh_salt_differs_between_issuances_of_the_same_document() {
    let key = p::keypair_from_seed(&[11; 32]);
    let document = format!("{}{}", FRAME, literal("2", "integer"));
    let one = sparq_merkle_suite::random::issue_indexed(&document, &config(), &key).unwrap();
    let two = sparq_merkle_suite::random::issue_indexed(&document, &config(), &key).unwrap();
    assert!(indexed::verify(&one, &key.public_key()));
    assert!(indexed::verify(&two, &key.public_key()));
    assert_ne!(one.salt, two.salt);
    assert_ne!(one.root, two.root);
}
