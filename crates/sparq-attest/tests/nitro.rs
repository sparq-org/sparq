//! Nitro documents under a test certificate authority shaped like the real one. Real
//! documents are checked on Nitro hardware.

use std::str::FromStr;
use std::time::Duration;

use ciborium::Value;
use p384::ecdsa::SigningKey;
use p384::elliptic_curve::Generate;
use sparq_attest::Rejected;
use sparq_attest::nitro::{self, Document};
use x509_cert::builder::Profile;
use x509_cert::ext::AsExtension;
use x509_cert::ext::pkix::{BasicConstraints, KeyUsage, KeyUsages};
use x509_cert::name::Name;
use x509_cert::time::Validity;

#[path = "support/nitro.rs"]
mod support;
use support::*;

const DATA: [u8; 32] = [5; 32];
const NONCE: [u8; 32] = [7; 32];

/// A critical extension no verifier understands.
struct UnknownCritical;

impl const_oid::AssociatedOid for UnknownCritical {
    const OID: const_oid::ObjectIdentifier =
        const_oid::ObjectIdentifier::new_unwrap("1.3.6.1.4.1.55555.1");
}

impl der::Encode for UnknownCritical {
    fn encoded_len(&self) -> der::Result<der::Length> {
        der::asn1::Null.encoded_len()
    }
    fn encode(&self, writer: &mut impl der::Writer) -> der::Result<()> {
        der::asn1::Null.encode(writer)
    }
}

impl AsExtension for UnknownCritical {
    fn critical(&self, _: &Name, _: &[x509_cert::ext::Extension]) -> bool {
        true
    }
}

/// Signs a document with `nitro` and verifies it at `now`.
fn check(nitro: &TestNitro, now: u64) -> Result<Document, Rejected> {
    let document = nitro.sign(&nitro.payload(&DATA, &NONCE), -35);
    nitro::verify(&document, &nitro.root, now, MAX_AGE_MS)
}

#[test]
fn a_valid_document_gives_its_payload() {
    let mut nitro = TestNitro::new();
    let now = now_ms();
    nitro.timestamp = Some(now);
    assert_eq!(
        check(&nitro, now).unwrap(),
        Document {
            module_id: "i-test-enc0".into(),
            timestamp: now,
            pcrs: vec![(0, PCR0.to_vec()), (1, vec![0x11; 48])],
            user_data: Some(DATA.to_vec()),
            nonce: Some(NONCE.to_vec()),
            public_key: None,
        }
    );
}

#[test]
fn embedded_aws_root_matches_its_published_fingerprint() {
    use sha2::{Digest, Sha256};

    let root = nitro::aws_root_g1();
    assert!(!root.is_empty());
    assert_eq!(
        <[u8; 32]>::from(Sha256::digest(root)),
        nitro::AWS_ROOT_G1_SHA256
    );
}

#[test]
fn rejections() {
    let mut nitro = TestNitro::new();
    let now = now_ms();
    let document = nitro.sign(&nitro.payload(&DATA, &NONCE), -35);
    let reject = |document: &[u8], root: &[u8], now: u64| {
        nitro::verify(document, root, now, MAX_AGE_MS)
            .unwrap_err()
            .0
    };

    assert_eq!(
        reject(&document, &nitro::aws_root_g1(), now),
        "attestation chain does not start at the trusted root"
    );
    assert_eq!(
        reject(&document, &nitro.root, now + MAX_AGE_MS + 120_000),
        "attestation is too old"
    );
    assert_eq!(
        reject(&document, &nitro.root, now - 120_000),
        "attestation is dated in the future"
    );
    let mut tampered = document.clone();
    tampered[document.len() / 2] ^= 1;
    assert!(nitro::verify(&tampered, &nitro.root, now, MAX_AGE_MS).is_err());
    assert_eq!(
        reject(
            &nitro.sign(&nitro.payload(&DATA, &NONCE), -7),
            &nitro.root,
            now
        ),
        "attestation is not signed with ES384"
    );
    assert_eq!(
        reject(&vec![0; nitro::MAX_DOCUMENT_BYTES + 1], &nitro.root, now),
        "attestation document capacity"
    );

    // A leaf signed by a key outside the chain.
    let mut forged = TestNitro::new();
    forged.root = nitro.root.clone();
    forged.intermediates = nitro.intermediates.clone();
    assert_eq!(
        check(&forged, now).unwrap_err().0,
        "certificate signature does not verify"
    );

    // The certificates of the chain, but signed by another key than the leaf's.
    forged.leaf = nitro.leaf.clone();
    assert_eq!(
        check(&forged, now).unwrap_err().0,
        "attestation signature does not verify"
    );

    // A document dated outside the certificates' validity.
    let later = now + 2 * 3600 * 1000;
    nitro.timestamp = Some(later);
    assert_eq!(
        check(&nitro, later).unwrap_err().0,
        "trusted root certificate is not valid"
    );
}

#[test]
fn each_cbor_item_is_read_exactly_and_headers_name_only_the_algorithm() {
    let nitro = TestNitro::new();
    let now = now_ms();
    let check = |document: Vec<u8>| {
        nitro::verify(&document, &nitro.root, now, MAX_AGE_MS)
            .map(|_| ())
            .map_err(|error| error.0)
    };
    let payload = encode(&nitro.payload(&DATA, &NONCE));
    let int = |n: i64| Value::Integer(n.into());
    let header = |entries: &[(i64, i64)]| {
        encode(&Value::Map(
            entries.iter().map(|&(k, v)| (int(k), int(v))).collect(),
        ))
    };
    let es384 = header(&[(1, -35)]);
    let with_tail = |bytes: &[u8]| [bytes, &[0xf6]].concat();
    let document = nitro.sign_parts(es384.clone(), vec![], payload.clone());

    assert_eq!(check(document.clone()), Ok(()));
    // The tag 18 is optional: `d2` is its one-byte encoding.
    assert_eq!(document[0], 0xd2);
    assert_eq!(check(document[1..].to_vec()), Ok(()));

    let trailing = "attestation has bytes after a CBOR item";
    assert_eq!(check(with_tail(&document)), Err(trailing));
    assert_eq!(
        check(nitro.sign_parts(with_tail(&es384), vec![], payload.clone())),
        Err(trailing)
    );
    assert_eq!(
        check(nitro.sign_parts(es384.clone(), vec![], with_tail(&payload))),
        Err(trailing)
    );
    assert_eq!(
        check(nitro.sign_parts(es384, vec![(int(4), int(0))], payload.clone())),
        Err("attestation has an unprotected header")
    );
    for entries in [
        &[][..],
        &[(1, -35), (4, 0)],
        &[(4, 0), (1, -35)],
        &[(1, -35), (1, -35)],
        &[(3, -35)],
    ] {
        assert_eq!(
            check(nitro.sign_parts(header(entries), vec![], payload.clone())),
            Err("attestation protected header is not the algorithm"),
            "{entries:?}"
        );
    }
}

#[test]
fn certificate_path_constraints() {
    let root_key = SigningKey::generate();
    let mid_key = SigningKey::generate();
    let extra_key = SigningKey::generate();
    let leaf_key = SigningKey::generate();
    let root = cert(Profile::Root, "CN=test-root", &root_key, &root_key);
    // Ahead of the certificates built below, whose notBefore is truncated to
    // the whole second they are built in.
    let now = now_ms() + 2_000;

    // root -> CA with pathLenConstraint 0 -> another CA -> leaf.
    let constrained = cert(
        sub_ca("CN=test-root", Some(0)),
        "CN=test-intermediate",
        &mid_key,
        &root_key,
    );
    let extra = cert(
        sub_ca("CN=test-intermediate", None),
        "CN=test-extra",
        &extra_key,
        &mid_key,
    );
    let leaf = cert(
        leaf_profile("CN=test-extra"),
        "CN=test-enclave",
        &leaf_key,
        &extra_key,
    );
    let nitro = TestNitro::with_chain(
        root.clone(),
        vec![constrained.clone(), extra],
        leaf,
        leaf_key.clone(),
    );
    assert_eq!(
        check(&nitro, now).unwrap_err().0,
        "attestation chain exceeds a path length constraint"
    );

    // The same constraint admits a leaf directly under that CA.
    let leaf = cert(
        leaf_profile("CN=test-intermediate"),
        "CN=test-enclave",
        &leaf_key,
        &mid_key,
    );
    let nitro = TestNitro::with_chain(
        root.clone(),
        vec![constrained],
        leaf.clone(),
        leaf_key.clone(),
    );
    assert!(check(&nitro, now).is_ok());

    // A CA whose key usage excludes certificate signing.
    let no_cert_sign = cert_with(
        Profile::Manual {
            issuer: Some(Name::from_str("CN=test-root").unwrap()),
        },
        "CN=test-intermediate",
        &mid_key,
        &root_key,
        Validity::from_now(Duration::from_secs(3600)).unwrap(),
        |builder| {
            builder
                .add_extension(&BasicConstraints {
                    ca: true,
                    path_len_constraint: None,
                })
                .unwrap();
            builder
                .add_extension(&KeyUsage(KeyUsages::DigitalSignature.into()))
                .unwrap();
        },
    );
    let nitro = TestNitro::with_chain(
        root.clone(),
        vec![no_cert_sign],
        leaf.clone(),
        leaf_key.clone(),
    );
    assert_eq!(
        check(&nitro, now).unwrap_err().0,
        "attestation CA certificate is not for certificate signing"
    );

    // An intermediate with a critical extension the verifier does not process.
    let unknown = cert_with(
        sub_ca("CN=test-root", None),
        "CN=test-intermediate",
        &mid_key,
        &root_key,
        Validity::from_now(Duration::from_secs(3600)).unwrap(),
        |builder| builder.add_extension(&UnknownCritical).unwrap(),
    );
    let nitro = TestNitro::with_chain(root.clone(), vec![unknown], leaf, leaf_key.clone());
    assert_eq!(
        check(&nitro, now).unwrap_err().0,
        "attestation certificate has an unsupported critical extension"
    );

    // A leaf valid when the document was made but expired when it is verified.
    let intermediate = cert(
        sub_ca("CN=test-root", None),
        "CN=test-intermediate",
        &mid_key,
        &root_key,
    );
    let short_leaf = cert_with(
        leaf_profile("CN=test-intermediate"),
        "CN=test-enclave",
        &leaf_key,
        &mid_key,
        window(now, 10),
        |_| {},
    );
    let mut nitro = TestNitro::with_chain(
        root,
        vec![intermediate.clone()],
        short_leaf,
        leaf_key.clone(),
    );
    nitro.timestamp = Some(now);
    assert_eq!(
        check(&nitro, now + 60_000).unwrap_err().0,
        "attestation certificate is not valid now"
    );

    // A root valid when the document was made but expired when it is
    // verified, over an intermediate and leaf that are valid at both times.
    let (root_at, mid_at, leaf_at) = (now - 3_600_000, now - 3_600_000, now - 3_600_000);
    let chain_under = |root_validity: Validity| {
        let root = cert_with(
            Profile::Root,
            "CN=test-root",
            &root_key,
            &root_key,
            root_validity,
            |_| {},
        );
        let intermediate = cert_with(
            sub_ca("CN=test-root", None),
            "CN=test-intermediate",
            &mid_key,
            &root_key,
            window(mid_at, 7200),
            |_| {},
        );
        let leaf = cert_with(
            leaf_profile("CN=test-intermediate"),
            "CN=test-enclave",
            &leaf_key,
            &mid_key,
            window(leaf_at, 7200),
            |_| {},
        );
        TestNitro::with_chain(root, vec![intermediate], leaf, leaf_key.clone())
    };
    let mut nitro = chain_under(window(root_at, 3600 + 30));
    nitro.timestamp = Some(now);
    assert_eq!(
        check(&nitro, now + 60_000).unwrap_err().0,
        "trusted root certificate is not valid"
    );

    // A root valid when the document is verified but not yet valid when it
    // was made.
    let mut nitro = chain_under(window(now - 30_000, 3600));
    nitro.timestamp = Some(now - 120_000);
    assert_eq!(
        check(&nitro, now).unwrap_err().0,
        "trusted root certificate is not valid"
    );

    // A leaf issued after the document's time, under a root valid at both
    // times.
    let mut nitro = chain_under(window(root_at, 7200));
    nitro.leaf = cert_with(
        leaf_profile("CN=test-intermediate"),
        "CN=test-enclave",
        &leaf_key,
        &mid_key,
        window(now - 30_000, 3600),
        |_| {},
    );
    nitro.timestamp = Some(now - 120_000);
    assert_eq!(
        check(&nitro, now).unwrap_err().0,
        "attestation certificate is not valid at the document's time"
    );

    // The same chain with a root valid at both times verifies.
    let mut nitro = chain_under(window(root_at, 7200));
    nitro.timestamp = Some(now - 120_000);
    assert!(check(&nitro, now).is_ok());
}

#[test]
fn p384_certificate_and_cose_bytes() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use p384::pkcs8::{DecodePrivateKey, EncodePrivateKey};

    let der = STANDARD
        .decode(concat!(
            "MIG2AgEAMBAGByqGSM49AgEGBSuBBAAiBIGeMIGbAgEBBDAHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcH",
            "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwehZANiAASwG/xKLX/iCV5mJ8xcr5q9FT1bVR/n9tphXanRv9EB",
            "6NGR6FkCwKNOqjoW5maIC3MFn2WMTWpuV8CVnegBCbD6a1a9Y9HVcBqT0VMi8iZ6FVJmQcYM0HyRKm31",
            "iqmT2Js=",
        ))
        .unwrap();
    let key = SigningKey::from_pkcs8_der(&der).unwrap();
    assert_eq!(&key.to_bytes()[..], &[7; 48]);
    assert_eq!(key.to_pkcs8_der().unwrap().as_bytes(), der);
    assert!(SigningKey::from_pkcs8_der(&der[1..]).is_err());
    let mut wrong_point = der;
    *wrong_point.last_mut().unwrap() ^= 1;
    assert!(SigningKey::from_pkcs8_der(&wrong_point).is_err());

    let root = cert_with(
        Profile::Root,
        "CN=bytes",
        &key,
        &key,
        window(1_700_000_000_000, 3600),
        |_| {},
    );
    assert_eq!(
        STANDARD.encode(&root),
        concat!(
            "MIIBjjCCARSgAwIBAgIBATAKBggqhkjOPQQDAzAQMQ4wDAYDVQQDDAVieXRlczAeFw0yMzExMTQyMjEz",
            "MjBaFw0yMzExMTQyMzEzMjBaMBAxDjAMBgNVBAMMBWJ5dGVzMHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE",
            "sBv8Si1/4gleZifMXK+avRU9W1Uf5/baYV2p0b/RAejRkehZAsCjTqo6FuZmiAtzBZ9ljE1qblfAlZ3o",
            "AQmw+mtWvWPR1XAak9FTIvImehVSZkHGDNB8kSpt9Yqpk9ibo0IwQDAdBgNVHQ4EFgQU/VDXXc6AYmtP",
            "2/GfQ1Jrh82KK14wDwYDVR0TAQH/BAUwAwEB/zAOBgNVHQ8BAf8EBAMCAQYwCgYIKoZIzj0EAwMDaAAw",
            "ZQIxAIrSvJdbQi0DO4GPVhRltwdlMb5fM4zqNbgzV+SwjPbZ9TgL9tjd/iwICz6t0BfUTAIwbLy7Bt5S",
            "IXFOIBR9JQI4/O/Em+b4XWVIZ9s7eeAasXBLFwa9iCw5g3PYigzpNDEW",
        )
    );
    let nitro = TestNitro::with_chain(root, vec![], vec![], key);
    let cose = nitro.sign_parts(vec![0xa1, 1, 0x38, 34], vec![], b"payload".to_vec());
    assert_eq!(
        STANDARD.encode(cose),
        concat!(
            "0oREoQE4IqBHcGF5bG9hZFhg92IrsgGN7f+QM9bqbTeiVoa2ZX+sh70rNQjaSKLCncV+skDPKUopt440",
            "iLkvNYoIMO47T70Fmh/6C5RPog9uFLERlG+8J6tJHEyE3AbX5ePleP+GuDbQRjAwxul+gvhW",
        )
    );
}

#[test]
fn extended_key_usage_requires_a_list_of_identifiers() {
    #[derive(der::Sequence)]
    struct InvalidUsage {
        purpose: der::asn1::Null,
    }

    impl const_oid::AssociatedOid for InvalidUsage {
        const OID: const_oid::ObjectIdentifier = const_oid::db::rfc5280::ID_CE_EXT_KEY_USAGE;
    }

    impl AsExtension for InvalidUsage {
        fn critical(&self, _: &Name, _: &[x509_cert::ext::Extension]) -> bool {
            false
        }
    }

    let root_key = SigningKey::generate();
    let leaf_key = SigningKey::generate();
    let root = cert(Profile::Root, "CN=root", &root_key, &root_key);
    let leaf = cert_with(
        leaf_profile("CN=root"),
        "CN=leaf",
        &leaf_key,
        &root_key,
        Validity::from_now(Duration::from_secs(3600)).unwrap(),
        |builder| {
            builder
                .add_extension(&InvalidUsage {
                    purpose: der::asn1::Null,
                })
                .unwrap();
        },
    );
    let nitro = TestNitro::with_chain(root, vec![], leaf, leaf_key);
    assert_eq!(
        check(&nitro, now_ms()).unwrap_err().0,
        "attestation certificate chain does not verify"
    );
}

#[test]
fn freshness_and_document_size_limits_are_inclusive() {
    let mut nitro = TestNitro::new();
    let now = now_ms();
    nitro.timestamp = Some(now + 60_000);
    let document = nitro.sign(&nitro.payload(&DATA, &NONCE), -35);
    assert_eq!(check(&nitro, now).unwrap().timestamp, now + 60_000);
    assert_eq!(
        check(&nitro, now + 60_000 + MAX_AGE_MS).unwrap().timestamp,
        now + 60_000
    );
    let mut padded = document;
    padded.resize(nitro::MAX_DOCUMENT_BYTES, 0);
    assert_eq!(
        nitro::verify(&padded, &nitro.root, now, MAX_AGE_MS)
            .unwrap_err()
            .0,
        "attestation has bytes after a CBOR item"
    );
}

#[test]
fn measurement_and_bundle_limits() {
    let nitro = TestNitro::new();
    let now = now_ms();
    let with_field = |field: &str, value: Value| {
        let mut payload = nitro.payload(&DATA, &NONCE);
        let fields = payload.as_map_mut().unwrap();
        fields
            .iter_mut()
            .find(|(key, _)| key.as_text() == Some(field))
            .unwrap()
            .1 = value;
        nitro::verify(&nitro.sign(&payload, -35), &nitro.root, now, MAX_AGE_MS)
            .map_err(|error| error.0)
    };
    let pcr = |i: u64| (Value::Integer(i.into()), Value::Bytes(PCR0.to_vec()));
    let full = Value::Map((0..32).map(pcr).collect());
    assert_eq!(
        with_field("pcrs", full).unwrap().pcrs,
        (0..32).map(|i| (i, PCR0.to_vec())).collect::<Vec<_>>()
    );
    assert_eq!(
        with_field("pcrs", Value::Map((0..33).map(pcr).collect())),
        Err("attestation PCR count")
    );
    for entries in [vec![pcr(0), pcr(0)], vec![pcr(32)]] {
        assert_eq!(
            with_field("pcrs", Value::Map(entries)),
            Err("attestation PCR index")
        );
    }
    for len in [0, 1025] {
        assert_eq!(
            with_field("certificate", Value::Bytes(vec![0; len])),
            Err("attestation byte field is missing or too long")
        );
    }
    assert_eq!(
        with_field("nonce", Value::Bytes(vec![7; 1024]))
            .unwrap()
            .nonce,
        Some(vec![7; 1024])
    );
    assert_eq!(
        with_field("nonce", Value::Bytes(vec![7; 1025])),
        Err("attestation user field is not bytes of at most 1024")
    );
    let bundle = |len| Value::Array(vec![Value::Bytes(nitro.leaf.clone()); len]);
    for len in [0, 9] {
        assert_eq!(
            with_field("cabundle", bundle(len)),
            Err("attestation CA bundle length")
        );
    }
    assert_eq!(
        with_field("cabundle", bundle(8)),
        Err("attestation chain does not start at the trusted root")
    );
    assert_eq!(
        with_field(
            "cabundle",
            Value::Array(vec![
                Value::Bytes(nitro.root.clone()),
                Value::Bytes(nitro.leaf.clone())
            ])
        ),
        Err("attestation chain certificate is not a CA")
    );
}
