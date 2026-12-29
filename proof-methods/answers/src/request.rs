use super::*;
use oxrdf::{Literal, NamedNode};
use sha2::{Digest as _, Sha256};
use std::collections::HashSet;

pub(crate) const VCQ: &str = "https://w3id.org/sparq/vcq#";
pub(crate) const VC: &str = "https://www.w3.org/2018/credentials#";
pub(crate) const SEC: &str = "https://w3id.org/security#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

#[derive(Clone, Debug)]
pub enum Key {
    Ed25519(Digest),
    MlDsa44(Box<[u8; sparq_vc::mldsa::KEY_BYTES]>),
    /// P-256 issuer for ecdsa-sd-2023 only.
    P256([u8; 33]),
    P256Rdfc([u8; 33]),
    /// Compressed P-256 key authorized only for application/vc+jwt.
    Es256([u8; 33]),
    Ed25519Merkle(Digest),
    Bbs2023(sparq_zkrdf::bbs::PublicKey),
    Columns(sparq_zk::sig::PublicKey),
    Schnorr(sparq_zk::sig::PublicKey),
    IndexedSchnorr(sparq_zk::sig::PublicKey),
    /// Legacy true-ASK credential suite.
    Bbs(sparq_zkrdf::bbs::PublicKey),
    /// Dedicated authority for single-witness ASK.
    BbsAskV3(sparq_zkrdf::bbs::PublicKey),
    /// Ordered term slots for the authenticated matches suite only.
    BbsMatches(sparq_zkrdf::bbs::PublicKey),
    /// Dedicated authority for matches with typed comparison constants.
    BbsTypedMatches(sparq_zkrdf::bbs::PublicKey),
    /// Dedicated authority for matches with compact range proofs.
    BbsCompactMatches(sparq_zkrdf::bbs::PublicKey),
}

impl Key {
    pub fn suite(&self) -> &'static str {
        match self {
            Self::MlDsa44(_) => sparq_vc::MLDSA44_RDFC_2024,
            Self::Ed25519(_) => sparq_vc::CRYPTOSUITE,
            Self::P256(_) => sd::SUITE,
            Self::Es256(_) => VmSuite::VcJwtEs256.name(),
            Self::P256Rdfc(_) => sparq_vc::ECDSA_RDFC_2019,
            Self::Ed25519Merkle(_) => VmSuite::EddsaSha256Merkle2026.name(),
            Self::Bbs2023(_) => sd::BBS_SUITE,
            Self::IndexedSchnorr(_) => sparq_merkle_suite::indexed::NAME,
            Self::Columns(_) => sparq_merkle_suite::columns::SUITE,
            Self::Schnorr(_) => "schnorr-poseidon2-merkle-2026",
            Self::Bbs(_) => sparq_zkrdf::declaration().cryptosuite,
            Self::BbsAskV3(_) => sparq_zkrdf::Profile::AskV3.declaration().cryptosuite,
            Self::BbsMatches(_) => sparq_zkrdf::Profile::Matches.declaration().cryptosuite,
            Self::BbsTypedMatches(_) => {
                sparq_zkrdf::Profile::TypedMatches.declaration().cryptosuite
            }
            Self::BbsCompactMatches(_) => {
                sparq_zkrdf::Profile::CompactMatches
                    .declaration()
                    .cryptosuite
            }
        }
    }

    fn multikey(&self) -> Outcome<String> {
        let (prefix, bytes): ([u8; 2], &[u8]) = match self {
            Self::MlDsa44(pk) => return Ok(sparq_vc::did::mldsa44_multikey(pk)),
            Self::Ed25519(pk) | Self::Ed25519Merkle(pk) => ([0xed, 1], pk),
            Self::P256(pk) | Self::P256Rdfc(pk) | Self::Es256(pk) => {
                sparq_vc::ecdsa::compressed_p256_key(pk).map_err(|_| Rejection::Issuer)?;
                ([0x80, 0x24], pk)
            }
            Self::Bbs(pk)
            | Self::BbsAskV3(pk)
            | Self::BbsMatches(pk)
            | Self::BbsTypedMatches(pk)
            | Self::BbsCompactMatches(pk)
            | Self::Bbs2023(pk) => ([0xeb, 1], &pk.to_bytes()), // bls12_381-g2-pub
            Self::Columns(pk) | Self::Schnorr(pk) | Self::IndexedSchnorr(pk) => {
                return sparq_merkle_suite::metadata::multikey(pk).map_err(|_| Rejection::Issuer);
            }
        };
        Ok(format!(
            "z{}",
            bs58::encode([&prefix[..], bytes].concat()).into_string()
        ))
    }
}

#[derive(Clone, Debug)]
pub struct IssuerKey {
    pub issuer: String,
    pub verification_method: String,
    pub key: Key,
}

/// Local IssuerKeys profile. A key's type fixes its suite. The window is in Unix
/// seconds and includes both ends. Each method IRI has one offer. A request with an
/// agreed `commitment` offers only methods that prove exact answers.
#[derive(Clone, Debug)]
pub struct Request {
    pub query: String,
    pub challenge: Digest,
    pub audience: String,
    pub valid_from: u64,
    pub valid_until: u64,
    pub max_presentation_bytes: u32,
    pub max_result_size: u32,
    pub keys: Vec<IssuerKey>,
    pub modes: Vec<Mode>,
    pub methods: Vec<Declaration>,
    pub commitment: Option<Digest>,
    /// This bearer profile refuses every additional credential check.
    pub required_checks: Vec<String>,
}

impl Request {
    pub(crate) fn check_time(&self, now: u64) -> Outcome<()> {
        if (self.valid_from..=self.valid_until).contains(&now) {
            Ok(())
        } else {
            Err(Rejection::Window)
        }
    }

    /// SHA-256 over the request RDF under RDFC-1.0. RDF sets are order-independent.
    pub fn digest(&self) -> Outcome<Digest> {
        if !self.required_checks.is_empty() {
            return Err(Rejection::UnsupportedChecks);
        }
        if self.valid_from >= self.valid_until
            || self.audience.is_empty()
            || self.challenge == [0; 32]
            || self.keys.is_empty()
            || self.methods.is_empty()
            || self.modes.is_empty()
            // The commitment fixes whole credentials, which only an exact
            // answer accounts for.
            || (self.commitment.is_some()
                && self.methods.iter().any(|m| m.result_kind != ResultKind::Exact))
        {
            return Err(Rejection::InvalidRequest);
        }
        let mut rdf = String::new();
        let mut emit = |s: &str, ns: &str, p: &str, o: String| {
            rdf.push_str(&format!("{s} <{ns}{p}> {o} .\n"));
        };
        let iri = |s: &str| {
            NamedNode::new(s)
                .map(|n| n.to_string())
                .map_err(|_| Rejection::InvalidRequest)
        };
        let text = |s: &str| Literal::new_simple_literal(s).to_string();
        let typed = |s: String, ns: &str, ty: &str| {
            Literal::new_typed_literal(s, NamedNode::new_unchecked(format!("{ns}{ty}"))).to_string()
        };
        let bytes = |b: &[u8]| typed(multibase(b), SEC, "multibase");
        emit("_:r", RDF, "type", format!("<{VCQ}QueryRequest>"));
        emit("_:r", VCQ, "query", text(&self.query));
        emit("_:r", SEC, "domain", text(&self.audience));
        emit("_:r", SEC, "challenge", text(&multibase(&self.challenge)));
        for (name, value) in [
            ("validFrom", self.valid_from),
            ("validUntil", self.valid_until),
        ] {
            let time = i64::try_from(value)
                .ok()
                .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
                .ok_or(Rejection::InvalidRequest)?;
            emit(
                "_:r",
                VC,
                name,
                typed(
                    time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    XSD,
                    "dateTime",
                ),
            );
        }
        for (name, value) in [
            ("maxPresentationBytes", self.max_presentation_bytes),
            ("maxResultSize", self.max_result_size),
        ] {
            emit(
                "_:r",
                VCQ,
                name,
                typed(value.to_string(), XSD, "nonNegativeInteger"),
            );
        }
        if let Some(anchor) = self.commitment {
            emit("_:r", VCQ, "inputCommitment", bytes(&anchor));
        }
        for mode in &self.modes {
            let name = match mode {
                Mode::Hidden => "hidden",
                Mode::Revealed => "revealed",
            };
            emit("_:r", VCQ, "signatureMode", format!("<{VCQ}{name}>"));
        }
        let mut ids = HashSet::new();
        for (i, k) in self.keys.iter().enumerate() {
            if !ids.insert(&k.verification_method) {
                return Err(Rejection::InvalidRequest);
            }
            let node = format!("_:i{i}");
            let vm = iri(&k.verification_method)?;
            emit("_:r", VCQ, "trustedIssuers", node.clone());
            emit(&node, RDF, "type", format!("<{VCQ}IssuerKeys>"));
            emit(&node, VCQ, "issuer", iri(&k.issuer)?);
            // Different suites can share the same Multikey encoding. Bind each
            // authorization to its suite as well as the request-wide suite set.
            emit(
                &node,
                SEC,
                "cryptosuite",
                typed(k.key.suite().into(), SEC, "cryptosuiteString"),
            );
            emit(&node, SEC, "verificationMethod", vm.clone());
            emit(&vm, RDF, "type", format!("<{SEC}Multikey>"));
            emit(&vm, SEC, "controller", iri(&k.issuer)?);
            emit(
                &vm,
                SEC,
                "publicKeyMultibase",
                typed(k.key.multikey()?, SEC, "multibase"),
            );
            emit(
                "_:r",
                SEC,
                "cryptosuite",
                typed(k.key.suite().into(), SEC, "cryptosuiteString"),
            );
        }
        let mut methods = HashSet::new();
        for (i, m) in self.methods.iter().enumerate() {
            if !methods.insert(m.iri) {
                return Err(Rejection::InvalidRequest);
            }
            let node = format!("_:m{i}");
            emit("_:r", VCQ, "proofMethod", node.clone());
            emit(&node, VCQ, "method", iri(m.iri)?);
            emit(&node, VCQ, "verificationKey", bytes(&m.verification_key));
            let params = serde_json::json!({"disclosure":m.disclosure,
                "mode":m.mode, "parameters":m.parameters, "profile":m.profile,
                "resultKind":m.result_kind, "suite":m.suite});
            emit(
                &node,
                VCQ,
                "parameters",
                typed(params.to_string(), RDF, "JSON"),
            );
        }
        let nq = sparq_canon::canonicalize_nquads(&rdf).map_err(|_| Rejection::InvalidRequest)?;
        Ok(Sha256::digest(nq).into())
    }
}
