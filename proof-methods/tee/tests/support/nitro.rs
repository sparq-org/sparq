//! A test certificate authority shaped like the Nitro one (P-384 root,
//! intermediate, leaf; ES384 COSE_Sign1 documents), shared by the TEE tests
//! here and by the envelope tests of `sparq-zk-answers`.

#![allow(dead_code)]

use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ciborium::Value;
use der::Encode;
use p384::ecdsa::signature::Signer;
use p384::ecdsa::{DerSignature, Signature, SigningKey, VerifyingKey};
use p384::elliptic_curve::Generate;
use sparq_vcq_tee::protocol::Attester;
use sparq_vcq_tee::{Rejected, TrustPolicy};
use x509_cert::builder::{Builder, CertificateBuilder, Profile};
use x509_cert::der::asn1::UtcTime;
use x509_cert::name::Name;
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::{self, SubjectPublicKeyInfoOwned};
use x509_cert::time::{Time, Validity};

pub const PCR0: [u8; 48] = [0x42; 48];
pub const MAX_AGE_MS: u64 = 5 * 60 * 1000;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

pub fn cert(profile: Profile, subject: &str, key: &SigningKey, signer: &SigningKey) -> Vec<u8> {
    cert_with(
        profile,
        subject,
        key,
        signer,
        Validity::from_now(Duration::from_secs(3600)).unwrap(),
        |_| {},
    )
}

/// Validity from `start_ms` (truncated to whole seconds) for `secs` seconds.
pub fn window(start_ms: u64, secs: u64) -> Validity {
    let at = |s: u64| Time::UtcTime(UtcTime::from_unix_duration(Duration::from_secs(s)).unwrap());
    Validity {
        not_before: at(start_ms / 1000),
        not_after: at(start_ms / 1000 + secs),
    }
}

// Keep the same X.509 builder and DER format as the verifier. Its signing traits
// predate P-384 0.14, so pass public keys and the final signature through DER.
pub struct CertSigner<'a>(&'a SigningKey);

#[derive(Clone)]
pub struct CertKey(VerifyingKey);

impl signature::Keypair for CertSigner<'_> {
    type VerifyingKey = CertKey;

    fn verifying_key(&self) -> CertKey {
        CertKey(*self.0.verifying_key())
    }
}

impl spki::EncodePublicKey for CertKey {
    fn to_public_key_der(&self) -> spki::Result<der::Document> {
        use p384::pkcs8::EncodePublicKey;
        let encoded = self.0.to_public_key_der().unwrap();
        Ok(der::Document::try_from(encoded.as_bytes())?)
    }
}

impl spki::SignatureAlgorithmIdentifier for CertSigner<'_> {
    type Params = der::AnyRef<'static>;

    const SIGNATURE_ALGORITHM_IDENTIFIER: spki::AlgorithmIdentifier<Self::Params> =
        spki::AlgorithmIdentifier {
            oid: der::oid::db::rfc5912::ECDSA_WITH_SHA_384,
            parameters: None,
        };
}

pub fn cert_with(
    profile: Profile,
    subject: &str,
    key: &SigningKey,
    signer: &SigningKey,
    validity: Validity,
    extend: impl FnOnce(&mut CertificateBuilder<'_, CertSigner<'_>>),
) -> Vec<u8> {
    let spki = SubjectPublicKeyInfoOwned::from_key(CertKey(*key.verifying_key())).unwrap();
    let issuer = CertSigner(signer);
    let mut builder = CertificateBuilder::new(
        profile,
        SerialNumber::from(1u32),
        validity,
        Name::from_str(subject).unwrap(),
        spki,
        &issuer,
    )
    .unwrap();
    extend(&mut builder);
    let signature: DerSignature = signer.sign(&builder.finalize().unwrap());
    builder
        .assemble(der::asn1::BitString::from_bytes(signature.as_bytes()).unwrap())
        .unwrap()
        .to_der()
        .unwrap()
}

pub fn sub_ca(issuer: &str, path_len_constraint: Option<u8>) -> Profile {
    Profile::SubCA {
        issuer: Name::from_str(issuer).unwrap(),
        path_len_constraint,
    }
}

pub fn leaf_profile(issuer: &str) -> Profile {
    Profile::Leaf {
        issuer: Name::from_str(issuer).unwrap(),
        enable_key_agreement: false,
        enable_key_encipherment: false,
        include_subject_key_identifier: true,
    }
}

/// A root, an intermediate and a leaf key, and documents signed by the leaf.
pub struct TestNitro {
    pub root: Vec<u8>,
    pub intermediates: Vec<Vec<u8>>,
    pub leaf: Vec<u8>,
    pub leaf_key: SigningKey,
    pub pcr0: [u8; 48],
    pub timestamp: Option<u64>,
}

impl TestNitro {
    pub fn new() -> Self {
        let root_key = SigningKey::generate();
        let mid_key = SigningKey::generate();
        let leaf_key = SigningKey::generate();
        let root = cert(Profile::Root, "CN=test-root", &root_key, &root_key);
        let intermediate = cert(
            sub_ca("CN=test-root", None),
            "CN=test-intermediate",
            &mid_key,
            &root_key,
        );
        let leaf = cert(
            leaf_profile("CN=test-intermediate"),
            "CN=test-enclave",
            &leaf_key,
            &mid_key,
        );
        Self::with_chain(root, vec![intermediate], leaf, leaf_key)
    }

    pub fn with_chain(
        root: Vec<u8>,
        intermediates: Vec<Vec<u8>>,
        leaf: Vec<u8>,
        leaf_key: SigningKey,
    ) -> Self {
        Self {
            root,
            intermediates,
            leaf,
            leaf_key,
            pcr0: PCR0,
            timestamp: None,
        }
    }

    pub fn policy(&self) -> TrustPolicy {
        TrustPolicy {
            root: self.root.clone(),
            pcr0: vec![PCR0],
            max_age_ms: MAX_AGE_MS,
        }
    }

    pub fn payload(&self, user_data: &[u8], nonce: &[u8]) -> Value {
        let text = |s: &str| Value::Text(s.into());
        Value::Map(vec![
            (text("module_id"), text("i-test-enc0")),
            (text("digest"), text("SHA384")),
            (
                text("timestamp"),
                Value::Integer(self.timestamp.unwrap_or_else(now_ms).into()),
            ),
            (
                text("pcrs"),
                Value::Map(vec![
                    (Value::Integer(0.into()), Value::Bytes(self.pcr0.to_vec())),
                    (Value::Integer(1.into()), Value::Bytes(vec![0x11; 48])),
                ]),
            ),
            (text("certificate"), Value::Bytes(self.leaf.clone())),
            (
                text("cabundle"),
                Value::Array(
                    std::iter::once(&self.root)
                        .chain(&self.intermediates)
                        .map(|der| Value::Bytes(der.clone()))
                        .collect(),
                ),
            ),
            (text("public_key"), Value::Null),
            (text("user_data"), Value::Bytes(user_data.to_vec())),
            (text("nonce"), Value::Bytes(nonce.to_vec())),
        ])
    }

    pub fn sign(&self, payload: &Value, algorithm: i64) -> Vec<u8> {
        let protected = encode(&Value::Map(vec![(
            Value::Integer(1.into()),
            Value::Integer(algorithm.into()),
        )]));
        self.sign_parts(protected, Vec::new(), encode(payload))
    }

    /// Signs exactly these header and payload bytes.
    pub fn sign_parts(
        &self,
        protected: Vec<u8>,
        unprotected: Vec<(Value, Value)>,
        payload: Vec<u8>,
    ) -> Vec<u8> {
        let tbs = encode(&Value::Array(vec![
            Value::Text("Signature1".into()),
            Value::Bytes(protected.clone()),
            Value::Bytes(Vec::new()),
            Value::Bytes(payload.clone()),
        ]));
        let signature: Signature = self.leaf_key.sign(&tbs);
        encode(&Value::Tag(
            18,
            Box::new(Value::Array(vec![
                Value::Bytes(protected),
                Value::Map(unprotected),
                Value::Bytes(payload),
                Value::Bytes(signature.to_bytes().to_vec()),
            ])),
        ))
    }
}

pub fn encode(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).unwrap();
    out
}

impl Attester for TestNitro {
    fn attest(&mut self, user_data: &[u8; 32], nonce: &[u8; 32]) -> Result<Vec<u8>, Rejected> {
        Ok(self.sign(&self.payload(user_data, nonce), -35))
    }
}
