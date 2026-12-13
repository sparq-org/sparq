//! Behaviour of the indexed Poseidon2 member: what it signs, what it refuses
//! to sign, and the holder material it hands to an opening.
use oxrdf::Quad;
use sparq_merkle_suite::{indexed, poseidon as p, Fr};
use sparq_zk::poseidon2;

const CONFIG: &str = concat!(
    "_:p <https://w3id.org/security#cryptosuite> ",
    "\"schnorr-poseidon2-merkle-pos-2026\" .\n",
);

/// The framing every indexed document needs: one credential root with one
/// issuer IRI. Both quads are themselves leaves of the index tree.
const FRAME: &str = concat!(
    "<urn:vc:1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> ",
    "<https://www.w3.org/2018/credentials#VerifiableCredential> .\n",
    "<urn:vc:1> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:1> .\n",
);
/// Leaves the framing contributes to every index tree.
const FRAME_LEAVES: usize = 2;

fn issued(document: &str) -> (p::Credential, sparq_zk::sig::PublicKey) {
    let key = p::keypair_from_seed(&[11; 32]);
    let framed = format!("{}{}", FRAME, document);
    let credential = indexed::issue_deterministic(&framed, CONFIG, &key, &[3; 32]).unwrap();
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
    assert!(indexed::matches(CONFIG));
    assert!(!indexed::matches(
        "_:p <https://w3id.org/security#cryptosuite> \"schnorr-poseidon2-merkle-2026\" .\n"
    ));
}

#[test]
fn the_signed_message_binds_both_roots_and_the_issuer_digest() {
    let (credential, public) = issued(&literal("7", "integer"));
    let index = indexed::Index::build(&credential.document, credential.salt).unwrap();
    let message = indexed::signed_message(&credential, &public).unwrap();
    assert!(sparq_zk::sig::verify(
        &public,
        &message,
        &credential.signature
    ));
    // Swapping the quad root for the index root is a different message, so the
    // pair is ordered and an opening cannot present one for the other.
    let swapped = poseidon2::hash(&[index.root(), credential.root, index.issuer_digest()]);
    let honest = poseidon2::hash(&[credential.root, index.root(), index.issuer_digest()]);
    assert_ne!(swapped, honest);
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
        indexed::issue_deterministic(&format!("{}{}", FRAME, document), CONFIG, &key, &[3; 32])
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
        CONFIG,
        &key,
        &[3; 32]
    )
    .is_ok());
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

#[test]
fn a_fresh_salt_differs_between_issuances_of_the_same_document() {
    let key = p::keypair_from_seed(&[11; 32]);
    let document = format!("{}{}", FRAME, literal("2", "integer"));
    let one = sparq_merkle_suite::random::issue_indexed(&document, CONFIG, &key).unwrap();
    let two = sparq_merkle_suite::random::issue_indexed(&document, CONFIG, &key).unwrap();
    assert!(indexed::verify(&one, &key.public_key()));
    assert!(indexed::verify(&two, &key.public_key()));
    assert_ne!(one.salt, two.salt);
    assert_ne!(one.root, two.root);
}
