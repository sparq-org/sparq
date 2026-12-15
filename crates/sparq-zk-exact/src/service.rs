//! Closed draft carrier. Only the canonical JSON subset produced here is
//! accepted. Appendix A is compiled into the RDF mapping, with no context I/O.
use crate::{
    Approved, Digest, Error, Evidence, Imported, Issuer, Request, Result, VerifierKey, METHOD,
    PROFILE,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, SecondsFormat};
use oxrdf::{Literal, NamedNode};
use rand::{rngs::OsRng, RngCore};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use sparq_canon::{canonicalize_nquads_bounded, CanonicalizationLimits};
use sparq_merkle_suite::{
    columns::{LICENCE, SUITE},
    metadata::multikey,
};

const CTX: &str = "https://w3id.org/sparq/vcq/v1";
const ISSUANCE: &str = "urn:sparq:vcq:issuance:columns:v1";
const VCQ: &str = "https://w3id.org/sparq/vcq#";
const SEC: &str = "https://w3id.org/security#";
const VC: &str = "https://www.w3.org/2018/credentials#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const MAX_REQUEST: usize = 65536;

fn mb(b: &[u8]) -> String {
    format!("u{}", URL_SAFE_NO_PAD.encode(b))
}
fn text(v: &Value) -> Result<&str> {
    v.as_str().ok_or(Error::Encoding)
}
fn raw(v: &Value) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(text(v)?.strip_prefix('u').ok_or(Error::Encoding)?)
        .map_err(|_| Error::Encoding)
}
fn digest(v: &Value) -> Result<Digest> {
    raw(v)?.try_into().map_err(|_| Error::Encoding)
}
fn instant(s: u64) -> Result<String> {
    let dt = DateTime::from_timestamp(i64::try_from(s).map_err(|_| Error::Window)?, 0)
        .ok_or(Error::Window)?;
    if s > 253402300799 {
        return Err(Error::Window);
    }
    Ok(dt.to_rfc3339_opts(SecondsFormat::Secs, true))
}
fn seconds(v: &Value) -> Result<u64> {
    DateTime::parse_from_rfc3339(text(v)?)
        .map_err(|_| Error::Window)?
        .timestamp()
        .try_into()
        .map_err(|_| Error::Window)
}

fn request_bytes(r: &Request) -> Result<(Vec<u8>, Digest)> {
    let mut rdf = String::new();
    let mut emit =
        |s: &str, ns: &str, p: &str, o: String| rdf.push_str(&format!("{s} <{ns}{p}> {o} .\n"));
    let typed = |s: &str, ns: &str, t: &str| {
        Literal::new_typed_literal(s, NamedNode::new_unchecked(format!("{ns}{t}"))).to_string()
    };
    let from = instant(r.from)?;
    let until = instant(r.until)?;
    let params = json!({"profile":PROFILE,"schema":LICENCE,"allowedTypes":r.allowed_types,"minCredentials":r.min_credentials,"maxCredentials":r.max_credentials});
    emit("_:r", RDF, "type", format!("<{VCQ}QueryRequest>"));
    emit(
        "_:r",
        VCQ,
        "query",
        Literal::new_simple_literal(&r.query).to_string(),
    );
    emit(
        "_:r",
        SEC,
        "domain",
        Literal::new_simple_literal(&r.domain).to_string(),
    );
    emit(
        "_:r",
        SEC,
        "challenge",
        Literal::new_simple_literal(mb(&r.challenge)).to_string(),
    );
    emit("_:r", VC, "validFrom", typed(&from, XSD, "dateTime"));
    emit("_:r", VC, "validUntil", typed(&until, XSD, "dateTime"));
    emit(
        "_:r",
        VCQ,
        "maxPresentationBytes",
        typed(&r.max_bytes.to_string(), XSD, "nonNegativeInteger"),
    );
    emit(
        "_:r",
        VCQ,
        "maxResultSize",
        typed(&r.max_results.to_string(), XSD, "nonNegativeInteger"),
    );
    emit(
        "_:r",
        SEC,
        "cryptosuite",
        typed(SUITE, SEC, "cryptosuiteString"),
    );
    emit("_:r", VCQ, "signatureMode", format!("<{VCQ}hidden>"));
    emit("_:r", VCQ, "proofMethod", "_:m".into());
    emit("_:m", VCQ, "method", format!("<{METHOD}>"));
    emit(
        "_:m",
        VCQ,
        "verificationKey",
        typed(&mb(&r.verification_key), SEC, "multibase"),
    );
    emit(
        "_:m",
        VCQ,
        "parameters",
        typed(&params.to_string(), RDF, "JSON"),
    );
    let mut trusted = vec![];
    for (i, k) in r.issuers.iter().enumerate() {
        let node = format!("_:i{i}");
        let vm = format!("<{}>", k.method);
        let pk = multikey(&k.key).map_err(|_| Error::Issuer)?;
        emit("_:r", VCQ, "trustedIssuers", node.clone());
        emit(&node, RDF, "type", format!("<{VCQ}IssuerKeys>"));
        emit(&node, VCQ, "securingMechanism", format!("<{ISSUANCE}>"));
        emit(&node, VCQ, "issuer", format!("<{}>", k.iri));
        emit(&node, SEC, "verificationMethod", vm.clone());
        emit(&vm, RDF, "type", format!("<{SEC}Multikey>"));
        emit(&vm, SEC, "controller", format!("<{}>", k.iri));
        emit(&vm, SEC, "publicKeyMultibase", typed(&pk, SEC, "multibase"));
        trusted.push(json!({"type":"IssuerKeys","issuer":k.iri,"securingMechanism":[ISSUANCE],
            "verificationMethod":[{"id":k.method,"type":"Multikey","controller":k.iri,"publicKeyMultibase":pk}]}));
    }
    let bytes=json!({"@context":CTX,"type":"QueryRequest","query":r.query,"trustedIssuers":trusted,
        "cryptosuite":[SUITE],"signatureMode":["hidden"],"proofMethod":[{"method":METHOD,
        "parameters":params,"verificationKey":mb(&r.verification_key)}],"challenge":mb(&r.challenge),
        "domain":r.domain,"validFrom":from,"validUntil":until,"maxPresentationBytes":r.max_bytes,
        "maxResultSize":r.max_results}).to_string().into_bytes();
    if bytes.len() > MAX_REQUEST {
        return Err(Error::Capacity);
    }
    let canonical = canonicalize_nquads_bounded(
        &rdf,
        &CanonicalizationLimits {
            max_input_bytes: 4 * MAX_REQUEST,
            max_output_bytes: 4 * MAX_REQUEST,
            max_quads: 64,
            max_hndq_calls: 4000,
            max_permutation_steps: 20000,
        },
    )
    .map_err(|_| Error::Encoding)?;
    Ok((bytes, Sha256::digest(canonical).into()))
}

fn presentation(r: &Request, e: &Evidence) -> Vec<u8> {
    json!({"@context":["https://www.w3.org/ns/credentials/v2",CTX],
        "type":["VerifiablePresentation","QueryAnswerPresentation"],
        "requestDigest":mb(&r.digest),"inputCommitment":mb(&e.commitment),"signatureMode":"hidden",
        "result":{"head":{},"boolean":e.answer},
        "proof":{"type":"QueryAnswerProof","proofPurpose":"queryAnswer","proofMethod":METHOD,
        "challenge":mb(&r.challenge),"domain":r.domain,"proofValue":mb(&e.proof)}})
    .to_string()
    .into_bytes()
}

/// Credit only the local session that created the challenge.
#[derive(Debug, PartialEq, Eq)]
pub struct Acceptance {
    pub session: Digest,
    pub answer: bool,
}

pub struct StoredRequest {
    session: Option<Digest>,
    bytes: Vec<u8>,
    request: Request,
}

impl StoredRequest {
    /// Replace the template's digest, challenge and verifier pin.
    pub fn create(mut r: Request, v: &VerifierKey, session: Digest) -> Result<Self> {
        OsRng.fill_bytes(&mut r.challenge);
        r.verification_key = v.digest();
        Self::build(r, v.digest(), Some(session))
    }
    fn build(mut r: Request, pin: Digest, session: Option<Digest>) -> Result<Self> {
        r.admit(pin)?;
        let (bytes, h) = request_bytes(&r)?;
        r.digest = h;
        // Bound both answers without inspecting a wallet.
        if presentation(
            &r,
            &Evidence {
                answer: false,
                commitment: [0; 32],
                proof: vec![0; 128],
            },
        )
        .len()
            > r.max_bytes as usize
        {
            return Err(Error::Capacity);
        }
        Ok(Self {
            session,
            bytes,
            request: r,
        })
    }

    /// Independently reconstruct every field against locally resolved issuer
    /// tuples and the approved verifier key. Exact re-encoding rejects unknown,
    /// duplicate, omitted or noncanonical members, including nested ones.
    pub fn read(bytes: &[u8], issuers: Vec<Issuer>, holder: &Approved) -> Result<Self> {
        Self::parse(bytes, issuers, holder).map_err(|_| Error::Refused)
    }

    fn parse(bytes: &[u8], issuers: Vec<Issuer>, holder: &Approved) -> Result<Self> {
        if bytes.len() > MAX_REQUEST {
            return Err(Error::Capacity);
        }
        let doc: Value = serde_json::from_slice(bytes).map_err(|_| Error::Encoding)?;
        if [
            "validityTime",
            "earliestCreated",
            "statusPolicy",
            "holderBinding",
        ]
        .iter()
        .any(|k| doc.get(k).is_some())
        {
            return Err(Error::UnsupportedChecks);
        }
        let bound = |k: &str| {
            doc[k]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or(Error::Encoding)
        };
        let params = &doc["proofMethod"][0]["parameters"];
        let count = |k: &str| {
            params[k]
                .as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .ok_or(Error::Capacity)
        };
        let r = Request {
            allowed_types: serde_json::from_value(params["allowedTypes"].clone())
                .map_err(|_| Error::Encoding)?,
            min_credentials: count("minCredentials")?,
            max_credentials: count("maxCredentials")?,
            digest: [0; 32],
            domain: text(&doc["domain"])?.into(),
            challenge: digest(&doc["challenge"])?,
            from: seconds(&doc["validFrom"])?,
            until: seconds(&doc["validUntil"])?,
            max_bytes: bound("maxPresentationBytes")?,
            max_results: bound("maxResultSize")?,
            verification_key: digest(&doc["proofMethod"][0]["verificationKey"])?,
            issuers,
            checks: vec![],
            query: text(&doc["query"])?.into(),
        };
        let stored = Self::build(r, holder.digest(), None)?;
        if stored.bytes != bytes {
            return Err(Error::Encoding);
        }
        Ok(stored)
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn request(&self) -> &Request {
        &self.request
    }

    /// Use the origin authenticated by the transport. Consent runs before
    /// wallet lookup and selects one credential for either possible answer.
    pub fn present(
        &self,
        holder: &Approved,
        origin: &str,
        wallet: &[Imported],
        now: impl Fn() -> u64,
        consent: impl FnOnce(&Request) -> Option<usize>,
    ) -> Result<Vec<u8>> {
        let r = &self.request;
        let window = r.from..=r.until;
        if !window.contains(&now()) {
            return Err(Error::Refused);
        }
        let e = holder.prove(r, origin, wallet, consent)?;
        let bytes = presentation(r, &e);
        if bytes.len() > r.max_bytes as usize || !window.contains(&now()) {
            return Err(Error::Refused);
        }
        Ok(bytes)
    }

    pub fn verify(
        &self,
        v: &VerifierKey,
        bytes: &[u8],
        domain: &str,
        store: &impl AcceptOnce,
    ) -> Result<Acceptance> {
        let session = self.session.ok_or(Error::InvalidRequest)?;
        let r = &self.request;
        if bytes.len() > r.max_bytes as usize || bytes.len() > 2 * MAX_REQUEST {
            return Err(Error::Capacity);
        }
        if r.domain != domain {
            return Err(Error::InvalidRequest);
        }
        let p: Value = serde_json::from_slice(bytes).map_err(|_| Error::Encoding)?;
        let e = Evidence {
            answer: p["result"]["boolean"].as_bool().ok_or(Error::Encoding)?,
            proof: raw(&p["proof"]["proofValue"])?,
            commitment: digest(&p["inputCommitment"])?,
        };
        if presentation(r, &e) != bytes {
            return Err(Error::Encoding);
        }
        v.verify(r, &e)?;
        store.accept_once(r.challenge, r.from, r.until)?;
        Ok(Acceptance {
            session,
            answer: e.answer,
        })
    }
}

/// Implement as one durable transaction using the authoritative monotone clock.
/// All verifier instances and methods must share a challenge namespace.
pub trait AcceptOnce {
    fn accept_once(&self, challenge: Digest, from: u64, until: u64) -> Result<()>;
}

/// Local Unix service. Supply a pre-existing private durable directory on a
/// filesystem supporting flock and directory sync. Markers are never pruned.
#[cfg(unix)]
pub struct DirectoryStore<'a> {
    pub path: &'a std::path::Path,
    pub clock: &'a (dyn Fn() -> u64 + Sync),
}
#[cfg(unix)]
impl AcceptOnce for DirectoryStore<'_> {
    fn accept_once(&self, challenge: Digest, from: u64, until: u64) -> Result<()> {
        use std::fs::{File, OpenOptions};
        let dir = File::open(self.path).map_err(|_| Error::Store)?;
        rustix::fs::flock(&dir, rustix::fs::FlockOperation::LockExclusive)
            .map_err(|_| Error::Store)?;
        if !(from..=until).contains(&(self.clock)()) {
            return Err(Error::Window);
        }
        let marker = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(self.path.join(mb(&challenge)))
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    Error::Replay
                } else {
                    Error::Store
                }
            })?;
        marker
            .sync_all()
            .and_then(|_| dir.sync_all())
            .map_err(|_| Error::Store)
    }
}
