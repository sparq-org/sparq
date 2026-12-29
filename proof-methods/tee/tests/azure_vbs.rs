//! Platform `azure-vbs`: round trips and rejections against synthetic Microsoft
//! Azure Attestation tokens, signed by the local test keys in `fixtures/` under
//! a test certificate authority shaped like Microsoft's. Real tokens are checked
//! on a Windows VBS machine by `sparq-vcq-tee-vbs bench`.

use std::str::FromStr;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use der::Encode;
use der::asn1::BitString;
use p384::ecdsa::signature::{Error, Keypair, Signer};
use ring::rand::SystemRandom;
use ring::signature::{KeyPair, RSA_PKCS1_SHA256, RsaKeyPair};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_proved_evaluator_model::authenticated_rdf::Request;
use sparq_vcq_disclosed::fixtures::{self, QUERIES};
use sparq_vcq_tee::azure_vbs::{self, MIN_ENCLAVE_SVN, SigningKeys, TrustPolicy};
use sparq_vcq_tee::{METHOD_VERSION, Rejected, Statement, TeeProof, protocol, statement_digest};
use x509_cert::builder::{Builder, CertificateBuilder, Profile};
use x509_cert::ext::pkix::BasicConstraints;
use x509_cert::name::Name;
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::{
    self, AlgorithmIdentifierOwned, Document, DynSignatureAlgorithmIdentifier, EncodePublicKey,
    ObjectIdentifier, SignatureBitStringEncoding, SubjectPublicKeyInfoOwned,
};
use x509_cert::time::Validity;

#[path = "support/confidential_space.rs"]
mod support;
use support::{KID, b64, header, jwk, key_a, key_b, now_ms, sign};

const ISSUER: &str = "https://test.example.attest.azure.net";
const POLICY_HASH: &str = "policy-hash";
const AIK: &str = "aik-pub-hash";
const NONCE: [u8; 32] = [7; 32];
const ROOT: &str = "CN=Test Root";
const CA: &str = "CN=Test Attestation CA";

type Edit = (&'static str, Value, &'static str);

const RSA_ENCRYPTION: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1");
const SHA256_WITH_RSA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.11");

fn algorithm(oid: ObjectIdentifier) -> AlgorithmIdentifierOwned {
    AlgorithmIdentifierOwned {
        oid,
        parameters: Some(der::Any::null()),
    }
}

/// `sha256WithRSAEncryption` over certificates, as the certificate builder calls it.
struct CertSigner(RsaKeyPair);

#[derive(Clone)]
struct PublicKey(Vec<u8>);

struct CertSignature(Vec<u8>);

impl EncodePublicKey for PublicKey {
    fn to_public_key_der(&self) -> spki::Result<Document> {
        SubjectPublicKeyInfoOwned {
            algorithm: algorithm(RSA_ENCRYPTION),
            subject_public_key: BitString::from_bytes(&self.0)?,
        }
        .try_into()
    }
}

impl SignatureBitStringEncoding for CertSignature {
    fn to_bitstring(&self) -> der::Result<BitString> {
        BitString::from_bytes(&self.0)
    }
}

impl Keypair for CertSigner {
    type VerifyingKey = PublicKey;

    fn verifying_key(&self) -> PublicKey {
        public(&self.0)
    }
}

impl DynSignatureAlgorithmIdentifier for CertSigner {
    fn signature_algorithm_identifier(&self) -> spki::Result<AlgorithmIdentifierOwned> {
        Ok(algorithm(SHA256_WITH_RSA))
    }
}

impl Signer<CertSignature> for CertSigner {
    fn try_sign(&self, message: &[u8]) -> Result<CertSignature, Error> {
        let mut signature = vec![0; self.0.public().modulus_len()];
        self.0
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                message,
                &mut signature,
            )
            .map_err(|_| Error::new())?;
        Ok(CertSignature(signature))
    }
}

fn public(key: &RsaKeyPair) -> PublicKey {
    PublicKey(key.public_key().as_ref().to_vec())
}

/// The token signing key.
fn leaf_key() -> RsaKeyPair {
    key_a()
}

/// The key of every certificate authority.
fn ca_key() -> RsaKeyPair {
    key_b()
}

fn name(text: &str) -> Name {
    Name::from_str(text).unwrap()
}

fn cert(profile: Profile, subject: &str, key: &RsaKeyPair, constraints: bool) -> Vec<u8> {
    let signer = CertSigner(ca_key());
    let mut builder = CertificateBuilder::new(
        profile,
        SerialNumber::from(1u32),
        Validity::from_now(Duration::from_secs(3600)).unwrap(),
        name(subject),
        SubjectPublicKeyInfoOwned::from_key(public(key)).unwrap(),
        &signer,
    )
    .unwrap();
    if constraints {
        builder
            .add_extension(&BasicConstraints {
                ca: true,
                path_len_constraint: None,
            })
            .unwrap();
    }
    builder.build::<CertSignature>().unwrap().to_der().unwrap()
}

fn root() -> Vec<u8> {
    cert(Profile::Root, ROOT, &ca_key(), false)
}

fn intermediate() -> Vec<u8> {
    let profile = Profile::SubCA {
        issuer: name(ROOT),
        path_len_constraint: None,
    };
    cert(profile, CA, &ca_key(), false)
}

fn end_entity(issuer: &str, key: &RsaKeyPair) -> Vec<u8> {
    let profile = Profile::Leaf {
        issuer: name(issuer),
        enable_key_agreement: false,
        enable_key_encipherment: false,
        include_subject_key_identifier: true,
    };
    cert(profile, "CN=Test Attestation", key, false)
}

fn hash(root: &[u8]) -> [u8; 32] {
    Sha256::digest(root).into()
}

/// An `<instance>/certs` entry for key A with `chain`, leaf first.
fn entry(chain: &[&Vec<u8>]) -> Value {
    let mut entry = jwk(KID, &key_a());
    entry["x5c"] = chain.iter().map(|der| STANDARD.encode(der)).collect();
    entry
}

fn keys_from(entries: &[Value], root: &[u8], now_ms: u64) -> Result<SigningKeys, Rejected> {
    let certs = json!({ "keys": entries }).to_string();
    SigningKeys::from_certs(certs.as_bytes(), &hash(root), now_ms)
}

fn policy() -> TrustPolicy {
    let root = root();
    let good = entry(&[&end_entity(CA, &leaf_key()), &intermediate(), &root]);
    TrustPolicy {
        keys: keys_from(&[good], &root, now_ms()).unwrap(),
        issuer: ISSUER.into(),
        policy_hash: POLICY_HASH.into(),
        author_ids: vec!["author".into()],
        min_enclave_svn: 0,
        max_age_ms: 5 * 60 * 1000,
        allow_debug_enclave: false,
        aik_pub_hashes: vec![AIK.into()],
        allow_no_secure_boot: false,
    }
}

fn request() -> Request {
    fixtures::request(QUERIES[0].text, DatasetAuthority::HolderDeclared, NONCE)
}

fn statement() -> Statement {
    protocol::evaluate(&request(), fixtures::credentials(1), [0xa5; 32]).unwrap()
}

/// Claims shaped like those of a real token.
fn claims(statement: &Statement, now_s: u64) -> Value {
    let bound = azure_vbs::rp_data(&statement_digest(statement), &NONCE);
    json!({
        "iss": ISSUER, "iat": now_s, "nbf": now_s - 300, "exp": now_s + 345_600,
        "jti": "1", "ver": "1.0", "x-ms-ver": "1.0",
        "rp_data": bound, "nonce": bound, "x-ms-policy-hash": POLICY_HASH,
        "aikPubHash": AIK, "aikValidated": false,
        "bootDebuggingDisabled": true, "notSafeMode": true, "notWinPE": true,
        "secureBootEnabled": true, "iommuEnabled": false, "tpmVersion": 2,
        "vbsEnabled": true, "vbsReportPresent": true,
        "enclaveAuthorId": "author", "enclaveFlags": 0,
        "enclaveFamilyId": b64(&azure_vbs::FAMILY_ID),
        "enclaveImageId": b64(&azure_vbs::IMAGE_ID),
        "enclavePlatformSvn": 2, "enclaveSvn": MIN_ENCLAVE_SVN,
    })
}

fn proof(claims: &Value) -> TeeProof {
    TeeProof {
        version: METHOD_VERSION,
        platform: azure_vbs::PLATFORM.into(),
        attestation: sign(&key_a(), &header(), claims).into_bytes(),
    }
}

fn verify(claims: &Value, policy: &TrustPolicy) -> Result<azure_vbs::Attestation, Rejected> {
    azure_vbs::verify(&request(), &statement(), &proof(claims), policy, now_ms())
        .map(|(_, attestation)| attestation)
}

fn reason<T>(result: Result<T, Rejected>) -> &'static str {
    result.err().expect("must be rejected").0
}

#[test]
fn a_token_for_the_statement_verifies() {
    let claims = claims(&statement(), now_ms() / 1000);
    let attestation = verify(&claims, &policy()).unwrap();
    assert_eq!(attestation.key_id, KID);
    assert_eq!(attestation.enclave_svn, MIN_ENCLAVE_SVN);
    assert!(attestation.secure_boot && !attestation.aik_validated);
}

#[test]
fn each_claim_is_required_and_checked() {
    let boot = "attestation is not from a normally booted machine";
    let vbs = "attestation carries no VBS enclave report";
    let svn = "enclave security version is too old";
    let cases: Vec<Edit> = vec![
        (
            "iss",
            json!("https://other"),
            "attestation token is from another issuer",
        ),
        (
            "x-ms-policy-hash",
            json!("x"),
            "attestation was issued under another policy",
        ),
        ("vbsEnabled", json!(false), vbs),
        ("vbsReportPresent", json!(false), vbs),
        (
            "aikPubHash",
            json!("x"),
            "attestation key of the TPM is neither validated nor accepted",
        ),
        ("bootDebuggingDisabled", json!(false), boot),
        ("notSafeMode", json!(false), boot),
        ("notWinPE", json!(false), boot),
        (
            "secureBootEnabled",
            json!(false),
            "attestation is not from a secure-booted machine",
        ),
        (
            "enclaveFlags",
            json!(1),
            "attestation is from a debuggable enclave",
        ),
        (
            "enclaveAuthorId",
            json!("x"),
            "enclave author is not accepted",
        ),
        (
            "enclaveImageId",
            json!(b64(b"vbs-rung2\0\0\0\0\0\0\0")),
            "enclave image is not accepted",
        ),
        (
            "enclaveFamilyId",
            json!("x"),
            "enclave family is not accepted",
        ),
        ("enclaveSvn", json!(MIN_ENCLAVE_SVN - 1), svn),
        (
            "rp_data",
            json!("x"),
            "attestation nonce differs from its rp_data",
        ),
        (
            "nonce",
            json!("x"),
            "attestation nonce differs from its rp_data",
        ),
    ];
    let good = claims(&statement(), now_ms() / 1000);
    let policy = policy();
    for (claim, value, expected) in cases {
        let mut changed = good.clone();
        changed[claim] = value;
        assert_eq!(reason(verify(&changed, &policy)), expected, "{claim}");
        changed.as_object_mut().unwrap().remove(claim);
        assert!(verify(&changed, &policy).is_err(), "{claim} missing");
    }
    for claim in ["iat", "nbf", "exp"] {
        let mut changed = good.clone();
        changed.as_object_mut().unwrap().remove(claim);
        assert!(verify(&changed, &policy).is_err(), "{claim} missing");
    }
}

#[test]
fn the_policy_decides_on_the_tpm_key_and_the_security_version() {
    let mut claims = claims(&statement(), now_ms() / 1000);
    let mut strict = policy();
    strict.aik_pub_hashes.clear();
    assert!(verify(&claims, &strict).is_err());
    claims["aikValidated"] = json!(true);
    assert!(verify(&claims, &strict).unwrap().aik_validated);
    strict.min_enclave_svn = MIN_ENCLAVE_SVN + 1;
    assert_eq!(
        reason(verify(&claims, &strict)),
        "enclave security version is too old"
    );
}

#[test]
fn the_token_binds_the_statement_and_the_nonce() {
    let statement = statement();
    let unbound = "attestation does not bind the statement and request nonce";
    for (digest, nonce) in [([1; 32], NONCE), (statement_digest(&statement), [8; 32])] {
        let mut claims = claims(&statement, now_ms() / 1000);
        claims["rp_data"] = json!(azure_vbs::rp_data(&digest, &nonce));
        claims["nonce"] = claims["rp_data"].clone();
        assert_eq!(reason(verify(&claims, &policy())), unbound);
    }
}

#[test]
fn stale_foreign_and_tampered_tokens_are_refused() {
    let (statement, policy) = (statement(), policy());
    let now_s = now_ms() / 1000;
    let old = claims(&statement, now_s - 301);
    assert_eq!(reason(verify(&old, &policy)), "attestation is too old");
    let future = claims(&statement, now_s + 120);
    assert_eq!(
        reason(verify(&future, &policy)),
        "attestation token is not yet valid"
    );

    let good = claims(&statement, now_s);
    let mut foreign = proof(&good);
    foreign.attestation = sign(&key_b(), &header(), &good).into_bytes();
    let result = azure_vbs::verify(&request(), &statement, &foreign, &policy, now_ms());
    assert_eq!(
        reason(result),
        "attestation token signature does not verify"
    );
    let mut other = proof(&good);
    other.platform = "aws-nitro".into();
    let result = azure_vbs::verify(&request(), &statement, &other, &policy, now_ms());
    assert_eq!(reason(result), "unsupported TEE platform");
}

#[test]
fn only_keys_that_chain_to_the_pinned_root_are_kept() {
    let (root, ca, leaf) = (root(), intermediate(), end_entity(CA, &leaf_key()));
    let now = now_ms();
    let good = entry(&[&leaf, &ca, &root]);
    // MAA lists a self-signed key beside the chained one.
    let mut own = jwk("self-signed", &key_b());
    own["x5c"] = json!([STANDARD.encode(&root)]);
    let kept = keys_from(&[own.clone(), good.clone()], &root, now).unwrap();
    assert_eq!(kept.key_ids().collect::<Vec<_>>(), [KID]);

    let direct = end_entity(ROOT, &leaf_key());
    assert!(keys_from(&[entry(&[&direct, &root])], &root, now).is_ok());

    // An issuing certificate that is no CA, and one without keyCertSign.
    let not_ca = end_entity(ROOT, &ca_key());
    let under_not_ca = end_entity("CN=Test Attestation", &leaf_key());
    let manual = Profile::Manual {
        issuer: Some(name(ROOT)),
    };
    let no_usage = cert(manual, CA, &ca_key(), true);
    let certifies_other = end_entity(CA, &ca_key());
    let mut unchained = good.clone();
    unchained.as_object_mut().unwrap().remove("x5c");
    let refused = [
        ("self-signed", own),
        ("no chain", unchained),
        ("no intermediate", entry(&[&leaf, &root])),
        (
            "issuer is not a CA",
            entry(&[&under_not_ca, &not_ca, &root]),
        ),
        (
            "issuer lacks keyCertSign",
            entry(&[&leaf, &no_usage, &root]),
        ),
        (
            "another key's certificate",
            entry(&[&certifies_other, &ca, &root]),
        ),
    ];
    for (case, entry) in refused {
        assert!(keys_from(&[entry], &root, now).is_err(), "{case}");
    }
    let day = 24 * 3600 * 1000;
    assert!(keys_from(std::slice::from_ref(&good), &root, now + day).is_err());
    assert!(keys_from(std::slice::from_ref(&good), &root, now - day).is_err());
    assert!(keys_from(&[good], &ca, now).is_err(), "another root");
}

#[test]
fn a_key_is_refused_once_its_chain_has_expired() {
    let statement = statement();
    let later = now_ms() + 2 * 3600 * 1000;
    let token = proof(&claims(&statement, later / 1000));
    let result = azure_vbs::verify(&request(), &statement, &token, &policy(), later);
    assert_eq!(
        reason(result),
        "signing key certificate is outside its validity"
    );
}

#[test]
fn the_enclave_hashes_statements_under_the_shared_tag() {
    assert_eq!(
        sparq_vcq_tee::STATEMENT_DIGEST_TAG,
        sparq_vcq_tee_vbs_request::STATEMENT_DIGEST_TAG
    );
}

/// Checks a saved `<instance>/certs` document against Microsoft's root:
/// `SPARQ_VBS_CERTS=certs.json cargo test -- --ignored saved_key_set`.
#[test]
#[ignore = "needs a saved key set of a real MAA instance"]
fn saved_key_set_chains_to_microsoft() {
    let path = std::env::var("SPARQ_VBS_CERTS").expect("SPARQ_VBS_CERTS");
    let certs = std::fs::read(path).unwrap();
    let keys =
        SigningKeys::from_certs(&certs, &azure_vbs::MICROSOFT_ROOT_2011_SHA256, now_ms()).unwrap();
    assert!(keys.key_ids().count() > 0);
}
