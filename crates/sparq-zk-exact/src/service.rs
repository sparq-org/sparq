//! Closed draft carrier. Only the canonical JSON subset produced here is
//! accepted. Appendix A is compiled into the RDF mapping, with no context I/O.
use crate::{
    Approved, Checks, Condition, Digest, Error, Evidence, Imported, Inputs, Issuer, Request,
    Result, StatusPolicy, TrustList, VerifierKey, PROFILE,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Datelike, SecondsFormat};
use oxrdf::{Literal, NamedNode};
use rand::{rngs::OsRng, RngCore};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use sparq_canon::{canonicalize_nquads_bounded, CanonicalizationLimits};
use sparq_merkle_suite::{columns::LICENCE, metadata::multikey};

const CTX: &str = "https://w3id.org/sparq/vcq/v1";
const ISSUANCE: &str = "urn:sparq:vcq:issuance:columns:v1";
const VCQ: &str = "https://w3id.org/sparq/vcq#";
const SEC: &str = "https://w3id.org/security#";
const VC: &str = "https://www.w3.org/2018/credentials#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
pub(crate) const MAX_PRESENTATION: usize = 1 << 20;
/// Request bytes and quads. A registry entry carries an ML-DSA key, a root
/// signature and four more quads, so sixteen of them need the larger bounds.
pub(crate) const fn request_bounds(pq: bool) -> (usize, usize) {
    if pq {
        (1 << 17, 320)
    } else {
        (1 << 16, 256)
    }
}

pub(crate) fn mb(b: &[u8]) -> String {
    format!("u{}", URL_SAFE_NO_PAD.encode(b))
}
fn text(v: &Value) -> Result<&str> {
    v.as_str().ok_or(Error::Encoding)
}
fn raw(v: &Value) -> Result<Vec<u8>> {
    multibase(text(v)?)
}
pub(crate) fn multibase(s: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(s.strip_prefix('u').ok_or(Error::Encoding)?)
        .map_err(|_| Error::Encoding)
}
fn digest(v: &Value) -> Result<Digest> {
    raw(v)?.try_into().map_err(|_| Error::Encoding)
}
fn conditions(parent: &Value) -> Result<Vec<Condition>> {
    let Some(list) = parent.get("dataConditions") else {
        return Ok(vec![]);
    };
    list.as_array()
        .filter(|items| (1..=Condition::ALL.len()).contains(&items.len()))
        .ok_or(Error::Encoding)?
        .iter()
        .map(|v| Condition::parse(text(v)?).ok_or(Error::Encoding))
        .collect()
}

fn put_conditions(parent: &mut Value, conditions: &[Condition]) {
    if !conditions.is_empty() {
        parent["dataConditions"] = conditions.iter().map(|c| c.as_str()).collect();
    }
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
    let mut params = json!({"profile":PROFILE,"schema":LICENCE,"columnSchema":r.schema().to_be_bytes(),"allowedTypes":r.allowed_types,"minCredentials":r.min_credentials,"maxCredentials":r.max_credentials});
    put_conditions(&mut params, &r.checks.conditions);
    if let Some(policy) = &r.checks.pseudonym {
        params["pseudonym"] = json!({"label":policy.label,"uses":policy.uses});
    }
    if let Some(policy) = &r.checks.signed_status {
        params["signedStatus"] = policy.json();
    }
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
        typed(r.suite(), SEC, "cryptosuiteString"),
    );
    emit("_:r", VCQ, "signatureMode", format!("<{VCQ}{}>", r.mode()));
    emit("_:r", VCQ, "proofMethod", "_:m".into());
    emit("_:m", VCQ, "method", format!("<{}>", r.method()));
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
        typed(&crate::compact_json(&params), RDF, "JSON"),
    );
    let mut trusted = vec![];
    if let Some(t) = &r.trust_list {
        emit("_:r", VCQ, "trustedIssuers", "_:list".into());
        emit("_:list", RDF, "type", format!("<{VCQ}TrustListReference>"));
        emit("_:list", VCQ, "securingMechanism", format!("<{ISSUANCE}>"));
        emit("_:list", VCQ, "trustListUrl", format!("<{}>", t.url));
        emit(
            "_:list",
            VCQ,
            "trustListDigest",
            typed(&mb(&t.digest), SEC, "multibase"),
        );
        trusted.push(json!({"type":"TrustListReference","securingMechanism":[ISSUANCE],"trustListUrl":t.url,"trustListDigest":mb(&t.digest)}));
    } else {
        for (i, k) in r.issuers.iter().enumerate() {
            let node = format!("_:i{i}");
            let vm = format!("<{}>", k.method);
            let (pk, key_type) = match &k.key {
                crate::IssuerKey::Hidden(pk) => {
                    (multikey(pk).map_err(|_| Error::Issuer)?, "Multikey")
                }
                crate::IssuerKey::Linkable(pk) => (mb(pk.bytes()), "NativeIssuerKey"),
                crate::IssuerKey::Registry { key, .. } => (mb(key.bytes()), "RegistryIssuerKey"),
            };
            emit("_:r", VCQ, "trustedIssuers", node.clone());
            emit(&node, RDF, "type", format!("<{VCQ}IssuerKeys>"));
            emit(&node, VCQ, "securingMechanism", format!("<{ISSUANCE}>"));
            emit(&node, VCQ, "issuer", format!("<{}>", k.iri));
            emit(&node, SEC, "verificationMethod", vm.clone());
            emit(
                &vm,
                RDF,
                "type",
                format!(
                    "<{}{key_type}>",
                    if r.link_key().is_some() || r.is_pq() {
                        VCQ
                    } else {
                        SEC
                    }
                ),
            );
            emit(&vm, SEC, "controller", format!("<{}>", k.iri));
            emit(&vm, SEC, "publicKeyMultibase", typed(&pk, SEC, "multibase"));
            let mut entry = json!({"type":"IssuerKeys","issuer":k.iri,"securingMechanism":[ISSUANCE],
            "verificationMethod":[{"id":k.method,"type":key_type,"controller":k.iri,"publicKeyMultibase":pk}]});
            if let crate::IssuerKey::Registry { root, .. } = &k.key {
                // The signed root is state of the key, so it sits on the key object.
                let method = &mut entry["verificationMethod"][0];
                let digest = mb(&crate::pq::encode_field(root.root));
                emit(&vm, VCQ, "registryRoot", typed(&digest, SEC, "multibase"));
                emit(
                    &vm,
                    VCQ,
                    "registryEpoch",
                    typed(&root.epoch.to_string(), XSD, "nonNegativeInteger"),
                );
                emit(
                    &vm,
                    VCQ,
                    "registrySize",
                    typed(&root.size.to_string(), XSD, "nonNegativeInteger"),
                );
                emit(
                    &vm,
                    VCQ,
                    "registrySignature",
                    typed(&mb(&root.signature), SEC, "multibase"),
                );
                method["registryRoot"] = digest.into();
                method["registryEpoch"] = root.epoch.into();
                method["registrySize"] = root.size.into();
                method["registrySignature"] = mb(&root.signature).into();
            }
            trusted.push(entry);
        }
    }
    let mut doc = json!({"@context":CTX,"type":"QueryRequest","query":r.query,"trustedIssuers":trusted,
        "cryptosuite":[r.suite()],"signatureMode":[r.mode()],"proofMethod":[{"method":r.method(),
        "parameters":params,"verificationKey":mb(&r.verification_key)}],"challenge":mb(&r.challenge),
        "domain":r.domain,"validFrom":from,"validUntil":until,"maxPresentationBytes":r.max_bytes,
        "maxResultSize":r.max_results});
    for (name, stamp) in [
        ("validityTime", r.checks.validity_time),
        ("earliestCreated", r.checks.earliest_created),
    ] {
        if let Some(ms) = stamp {
            let dt = DateTime::from_timestamp_millis(ms).ok_or(Error::Window)?;
            if !(1..=9999).contains(&dt.year()) {
                return Err(Error::Window);
            }
            let text = dt.to_rfc3339_opts(SecondsFormat::AutoSi, true);
            emit("_:r", VCQ, name, typed(&text, XSD, "dateTime"));
            doc[name] = text.into();
        }
    }
    if let Some(scope) = &r.checks.holder_binding {
        emit("_:r", VCQ, "holderBinding", "_:h".into());
        doc["holderBinding"] = json!({});
        if !scope.is_empty() {
            doc["holderBinding"]["issuer"] = json!(scope);
            for issuer in scope {
                emit("_:h", VCQ, "issuer", format!("<{issuer}>"));
            }
        }
    }
    if let Some(s) = &r.checks.status {
        emit("_:r", VCQ, "statusPolicy", "_:s".into());
        let digests = s.accepted.iter().map(|d| mb(d)).collect::<Vec<_>>();
        for d in &digests {
            emit("_:s", VCQ, "acceptedSnapshot", typed(d, SEC, "multibase"));
        }
        emit(
            "_:s",
            VCQ,
            "allowMissingStatus",
            typed(&s.allow_missing.to_string(), XSD, "boolean"),
        );
        doc["statusPolicy"] =
            json!({"acceptedSnapshot":digests,"allowMissingStatus":s.allow_missing});
    }
    if let Some(k) = r.input_commitment {
        emit(
            "_:r",
            VCQ,
            "inputCommitment",
            typed(&mb(&k), SEC, "multibase"),
        );
        doc["inputCommitment"] = mb(&k).into();
    }
    let bytes = crate::compact_json(&doc).into_bytes();

    let (max_bytes, max_quads) = request_bounds(r.is_pq());
    if bytes.len() > max_bytes {
        return Err(Error::Capacity);
    }
    let canonical = canonicalize_nquads_bounded(
        &rdf,
        &CanonicalizationLimits {
            max_input_bytes: 4 * max_bytes,
            max_output_bytes: 4 * max_bytes,
            max_quads,
            max_hndq_calls: 4000,
            max_permutation_steps: 20000,
        },
    )
    .map_err(|_| Error::Encoding)?;
    Ok((bytes, Sha256::digest(canonical).into()))
}

pub(crate) fn envelope_bytes(r: &Request) -> usize {
    presentation(
        r,
        &Evidence {
            conditions: r.checks.conditions.clone(),
            answer: false,
            graph: None,
            select: None,
            commitment: [0; 32],
            pseudonym: r.checks.pseudonym.as_ref().map(|_| [0; 32]),
            proof: vec![0; r.proof_len()],
        },
    )
    .len()
}
pub(super) fn presentation(r: &Request, e: &Evidence) -> Vec<u8> {
    // The method defines the proof value. A pseudonym leads it, because
    // a presentation admits no member outside its published context.
    let value = [e.pseudonym.as_ref().map_or(&[][..], |n| n), &e.proof].concat();
    let mut doc = json!({"@context":["https://www.w3.org/ns/credentials/v2",CTX],
        "type":["VerifiablePresentation","QueryAnswerPresentation"],
        "requestDigest":mb(&r.digest),"inputCommitment":mb(&e.commitment),"signatureMode":r.mode(),
        "result":{"head":{},"boolean":e.answer},
        "proof":{"type":"QueryAnswerProof","proofPurpose":"queryAnswer","proofMethod":r.method(),
        "challenge":mb(&r.challenge),"domain":r.domain,"proofValue":mb(&value)}});
    if let Some(g) = &e.graph {
        doc.as_object_mut().unwrap().remove("result");
        doc["resultGraph"] = g.json();
    }
    if let Some(s) = &e.select {
        doc["result"] = s.json();
    }
    if let Some(list) = &r.trust_list {
        doc["trustListContent"] = mb(&list.content).into();
    }
    crate::compact_json(&doc).into_bytes()
}

/// Trusted holder clock. Use the same absolute UTC second for all outcomes
/// of a request. A transport must not expose preparation or cache progress.
pub trait ReleaseClock {
    fn now(&self) -> u64;
    fn wait_until(&self, second: u64);
}

/// Blocking wall clock for a native holder.
/// `wasm32-unknown-unknown` has no system clock and this one panics there, so
/// a browser host implements [`ReleaseClock`] itself.
pub struct UtcClock;
impl ReleaseClock for UtcClock {
    fn now(&self) -> u64 {
        std::time::SystemTime::UNIX_EPOCH
            .elapsed()
            .map_or(u64::MAX, |d| d.as_secs())
    }
    fn wait_until(&self, second: u64) {
        use std::time::{Duration, SystemTime};
        if let Some(target) = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(second)) {
            if let Ok(delay) = target.duration_since(SystemTime::now()) {
                std::thread::sleep(delay);
            }
        }
    }
}

/// Fix the public release second before fetching the artifact, with room
/// for validation on a cold device, proving, local approval and transport.
/// Only a fully checked candidate reaches the disclosure callback.
pub struct ReleaseSlot<'a> {
    pub at: u64,
    pub clock: &'a dyn ReleaseClock,
    pub consent: &'a dyn Fn(&Request, &Evidence) -> bool,
}

/// Local issuer policy for an incoming canonical request.
pub enum IssuerSource {
    Resolved(Vec<Issuer>),
    Pinned(Vec<u8>),
}

/// Public inputs known before requesting an untrusted setup artifact.
pub struct Incoming<'a> {
    pub request: &'a [u8],
    pub origin: &'a str,
    pub pin: Digest,
    pub issuers: IssuerSource,
}

impl ReleaseSlot<'_> {
    /// Fetch and check a fresh artifact inside the agreed interval. This path
    /// has no cross-request approval cache. Use it when another party can
    /// choose the artifact or observe whether a fetch takes place.
    /// Only the default shape uses the process-wide base matrix. Either
    /// receive path initializes it on first use.
    /// Budget for a cold check, proof and user decision on every invocation.
    pub fn receive(
        self,
        incoming: Incoming<'_>,
        fetch: impl FnOnce() -> Result<Vec<u8>>,
        wallet: &[Imported],
        inputs: &Inputs<'_>,
        select: impl FnOnce(&Request) -> Option<Vec<usize>>,
    ) -> Result<Vec<u8>> {
        self.receive_with_cache(
            &mut crate::HolderCache::with_capacity(0),
            incoming,
            fetch,
            wallet,
            inputs,
            select,
        )
    }

    /// Receive inside the release slot with a caller-owned approval cache.
    /// Always fetch the complete artifact. Reusing an approval requires
    /// the same verifier pin and identical bytes. A new key still undergoes
    /// full validation, but can share a resident local matrix across pins
    /// when all public synthesis inputs match. A tight deadline can reveal
    /// that prior use through success or refusal. Budget for cold validation
    /// and keep a separate cache per trust context. [Self::receive] disables
    /// approval retention. Only the default shape shares a process-wide
    /// base matrix, initialized on first use by either path.
    pub fn receive_with_cache(
        self,
        cache: &mut crate::HolderCache,
        incoming: Incoming<'_>,
        fetch: impl FnOnce() -> Result<Vec<u8>>,
        wallet: &[Imported],
        inputs: &Inputs<'_>,
        select: impl FnOnce(&Request) -> Option<Vec<usize>>,
    ) -> Result<Vec<u8>> {
        self.run(|| {
            // These checks depend only on the request and local public
            // policy. No wallet or artifact cache is consulted. The proof
            // path still repeats admission against the validated artifact.
            let (issuers, content) = match incoming.issuers {
                IssuerSource::Resolved(keys) => (keys, None),
                IssuerSource::Pinned(list) => (vec![], Some(list)),
            };
            let stored = StoredRequest::parse(incoming.request, issuers, content, incoming.pin)?;
            let r = &stored.request;
            if r.domain != incoming.origin || !inputs.allows(r) {
                return Err(Error::Refused);
            }
            r.shape_for_generation()?.check()?;
            self.window(r)?;
            let artifact = fetch()?;
            let holder = cache.prefetch(incoming.pin, &artifact)?;
            drop(artifact);
            stored.candidate(&holder, incoming.origin, wallet, inputs, &self, select)
        })
    }

    fn window(&self, request: &Request) -> Result<()> {
        let window = request.from..=request.until;
        let start = self.clock.now();
        if !window.contains(&self.at) || !window.contains(&start) || start >= self.at {
            return Err(Error::Refused);
        }
        Ok(())
    }

    fn run(&self, prepare: impl FnOnce() -> Result<Vec<u8>>) -> Result<Vec<u8>> {
        if self.clock.now() >= self.at {
            return Err(Error::Refused);
        }
        let result = prepare().map_err(|_| Error::Refused);
        // All local work, including dropping a declined candidate, finishes
        // before sleeping. A missed second or early wakeup fails closed.
        if self.clock.now() >= self.at {
            return Err(Error::Refused);
        }
        self.clock.wait_until(self.at);
        if self.clock.now() != self.at {
            return Err(Error::Refused);
        }
        result
    }
}

/// Credit only the local session that created the challenge.
#[derive(Debug, PartialEq, Eq)]
pub struct Acceptance {
    pub conditions: Vec<Condition>,
    pub session: Digest,
    /// Scoped value consumed in the same transaction as the challenge, also
    /// when the answer is false. Read `answer` before granting anything.
    pub pseudonym: Option<Digest>,
    pub answer: bool,
    pub select: Option<crate::Select>,
    pub graph: Option<crate::Construct>,
}

pub struct StoredRequest {
    session: Option<Digest>,
    bytes: Vec<u8>,
    request: Request,
}

impl StoredRequest {
    /// Check the request's profile before fetching or approving setup.
    /// Check the size limit, compact JSON round trip, `QueryRequest` type
    /// and one exact proof method with the current profile.
    /// It does not authenticate a request, admit a query or check the key.
    /// Still call [`Self::read`] or [`Self::read_pinned`] on the same bytes
    /// after approval. [`ReleaseSlot::receive`] screens before fetching.
    pub fn check_profile(bytes: &[u8]) -> Result<()> {
        let doc = Self::profile_document(bytes).map_err(|_| Error::Refused)?;
        // Reject duplicate members, including a second profile. The full
        // reader independently re-encodes every field from the request.
        if crate::compact_json(&doc).as_bytes() != bytes {
            return Err(Error::Refused);
        }
        Ok(())
    }

    fn profile_document(bytes: &[u8]) -> Result<Value> {
        if bytes.len() > request_bounds(true).0 {
            return Err(Error::Capacity);
        }
        let doc: Value = serde_json::from_slice(bytes).map_err(|_| Error::Encoding)?;
        let Some([method]) = doc["proofMethod"].as_array().map(Vec::as_slice) else {
            return Err(Error::Encoding);
        };
        if bytes.len() > request_bounds(method["method"] == crate::pq::METHOD).0 {
            return Err(Error::Capacity);
        }
        if doc["type"] != "QueryRequest"
            || !matches!(
                method["method"].as_str(),
                Some(crate::METHOD | crate::LINKABLE_METHOD | crate::pq::METHOD)
            )
            || method["parameters"]["profile"] != PROFILE
        {
            return Err(Error::Encoding);
        }
        Ok(doc)
    }

    /// Replace the template's digest, challenge and verifier pin.
    pub fn create(mut r: Request, v: &VerifierKey, session: Digest) -> Result<Self> {
        OsRng.fill_bytes(&mut r.challenge);
        r.verification_key = v.digest();
        Self::build(r, v, Some(session))
    }
    fn build(mut r: Request, verifier: &VerifierKey, session: Option<Digest>) -> Result<Self> {
        r.admit_for(verifier)?;
        let (bytes, h) = request_bytes(&r)?;
        r.digest = h;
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
        Self::parse(bytes, issuers, None, holder.digest())
            .and_then(|s| s.admitted(holder))
            .map_err(Error::admission_refusal)
    }

    /// Supply the preloaded exact list bytes. No URL is dereferenced.
    pub fn read_pinned(bytes: &[u8], content: Vec<u8>, holder: &Approved) -> Result<Self> {
        Self::parse(bytes, vec![], Some(content), holder.digest())
            .and_then(|s| s.admitted(holder))
            .map_err(Error::admission_refusal)
    }
    fn admitted(self, holder: &Approved) -> Result<Self> {
        self.request.admit_for(&holder.verifier)?;
        Ok(self)
    }
    fn parse(
        bytes: &[u8],
        mut issuers: Vec<Issuer>,
        content: Option<Vec<u8>>,
        pin: Digest,
    ) -> Result<Self> {
        let doc = Self::profile_document(bytes)?;
        let stamp = |name: &str| {
            doc.get(name)
                .map(|v| {
                    DateTime::parse_from_rfc3339(text(v)?)
                        .map(|t| t.timestamp_millis())
                        .map_err(|_| Error::Window)
                })
                .transpose()
        };
        let holder_binding = if let Some(h) = doc.get("holderBinding") {
            Some(match h.get("issuer") {
                None => vec![],
                Some(v) => serde_json::from_value(v.clone()).map_err(|_| Error::Encoding)?,
            })
        } else {
            None
        };
        let status = if let Some(s) = doc.get("statusPolicy") {
            Some(StatusPolicy {
                allow_missing: s["allowMissingStatus"].as_bool().ok_or(Error::Encoding)?,
                accepted: s["acceptedSnapshot"]
                    .as_array()
                    .ok_or(Error::Encoding)?
                    .iter()
                    .map(digest)
                    .collect::<Result<Vec<_>>>()?,
            })
        } else {
            None
        };
        let params = &doc["proofMethod"][0]["parameters"];
        let mut checks = Checks {
            conditions: conditions(params)?,
            pseudonym: None,
            signed_status: None,
            validity_time: stamp("validityTime")?,
            earliest_created: stamp("earliestCreated")?,
            holder_binding,
            status,
        };
        let trust_list = if let Some(content) = content {
            let reference = &doc["trustedIssuers"][0];
            let list = TrustList {
                url: text(&reference["trustListUrl"])?.into(),
                digest: digest(&reference["trustListDigest"])?,
                content,
            };
            issuers = list.resolve()?;
            Some(list)
        } else {
            None
        };
        let input_commitment = doc.get("inputCommitment").map(digest).transpose()?;
        let bound = |k: &str| {
            doc[k]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or(Error::Encoding)
        };
        if let Some(p) = params.get("pseudonym") {
            checks.pseudonym = Some(crate::Pseudonym {
                label: text(&p["label"])?.into(),
                uses: p["uses"]
                    .as_u64()
                    .and_then(|v| u8::try_from(v).ok())
                    .ok_or(Error::Encoding)?,
            });
        }
        checks.signed_status = params
            .get("signedStatus")
            .map(|v| crate::SignedStatus::parse(v, &issuers))
            .transpose()?;
        let count = |k: &str| {
            params[k]
                .as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .ok_or(Error::Capacity)
        };
        let mut r = Request {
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
            checks,
            trust_list,
            input_commitment,
            query: text(&doc["query"])?.into(),
        };
        // The post-quantum key is a digest of locally compiled matrices.
        // Reject non-canonical bytes before any local compilation.
        let pin = if r.is_pq() {
            if request_bytes(&r)?.0 != bytes {
                return Err(Error::Encoding);
            }
            crate::pq::verification_key(&r)?
        } else {
            pin
        };
        r.check_fields(pin)?;
        let (canonical, digest) = request_bytes(&r)?;
        if canonical != bytes {
            return Err(Error::Encoding);
        }
        r.digest = digest;
        Ok(Self {
            session: None,
            bytes: canonical,
            request: r,
        })
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn request(&self) -> &Request {
        &self.request
    }

    /// Selection authorizes private processing. Only the slot's separate
    /// consent callback can authorize disclosure.
    pub fn present(
        &self,
        holder: &Approved,
        origin: &str,
        wallet: &[Imported],
        slot: ReleaseSlot<'_>,
        select: impl FnOnce(&Request) -> Option<usize>,
    ) -> Result<Vec<u8>> {
        self.present_many(holder, origin, wallet, &Inputs::default(), slot, |r| {
            select(r).map(|i| vec![i])
        })
    }

    /// Present with an already approved local key. For an incoming artifact
    /// use [ReleaseSlot::receive] to include fetching and validation.
    pub fn present_many(
        &self,
        holder: &Approved,
        origin: &str,
        wallet: &[Imported],
        inputs: &Inputs<'_>,
        slot: ReleaseSlot<'_>,
        select: impl FnOnce(&Request) -> Option<Vec<usize>>,
    ) -> Result<Vec<u8>> {
        slot.run(|| self.candidate(holder, origin, wallet, inputs, &slot, select))
    }

    fn candidate(
        &self,
        holder: &Approved,
        origin: &str,
        wallet: &[Imported],
        inputs: &Inputs<'_>,
        slot: &ReleaseSlot<'_>,
        select: impl FnOnce(&Request) -> Option<Vec<usize>>,
    ) -> Result<Vec<u8>> {
        self.release(slot, || {
            holder.prepare_many(&self.request, origin, wallet, inputs, select)
        })
    }

    fn release(
        &self,
        slot: &ReleaseSlot<'_>,
        prove: impl FnOnce() -> Result<Evidence>,
    ) -> Result<Vec<u8>> {
        let r = &self.request;
        slot.window(r)?;
        let evidence = prove()?;
        let bytes = presentation(r, &evidence);
        if bytes.len() > r.max_bytes as usize
            || bytes.len() > MAX_PRESENTATION
            || slot.clock.now() >= slot.at
            || !(slot.consent)(r, &evidence)
        {
            return Err(Error::Refused);
        }
        Ok(bytes)
    }

    /// The presentation of evidence that [`crate::joint::Session::compute`]
    /// returned for this request. It has the form that [`Self::present`]
    /// makes for one holder. The computing parties choose when to release it.
    pub fn present_joint(&self, evidence: &Evidence) -> Result<Vec<u8>> {
        if self.request.is_pq() {
            return Err(Error::Key);
        }
        let bytes = presentation(&self.request, evidence);
        if bytes.len() > self.request.max_bytes as usize || bytes.len() > MAX_PRESENTATION {
            return Err(Error::Capacity);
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
        if self.request.is_pq() {
            return Err(Error::Key);
        }
        self.accept(bytes, domain, store, |r, e| v.verify(r, e))
    }

    /// Create a post-quantum request. Its verification key is the digest of
    /// the locally compiled matrices; there is no setup to distribute.
    pub fn create_pq(mut r: Request, session: Digest) -> Result<Self> {
        if !r.is_pq() {
            return Err(Error::Key);
        }
        OsRng.fill_bytes(&mut r.challenge);
        r.verification_key = crate::pq::verification_key(&r)?;
        r.admit(r.verification_key)?;
        let (bytes, h) = request_bytes(&r)?;
        r.digest = h;
        Ok(Self {
            session: Some(session),
            bytes,
            request: r,
        })
    }

    /// Holder side of [`Self::read`] for the post-quantum method: the
    /// carried verification key must equal the locally compiled digest.
    pub fn read_pq(bytes: &[u8], issuers: Vec<Issuer>) -> Result<Self> {
        Self::parse(bytes, issuers, None, [0; 32])
            .and_then(Self::only_pq)
            .map_err(|_| Error::Refused)
    }

    /// Post-quantum counterpart of [`Self::read_pinned`].
    pub fn read_pinned_pq(bytes: &[u8], content: Vec<u8>) -> Result<Self> {
        Self::parse(bytes, vec![], Some(content), [0; 32])
            .and_then(Self::only_pq)
            .map_err(|_| Error::Refused)
    }

    /// Verifier side: restore a request that this verifier created with
    /// [`Self::create_pq`], from its own saved [`Self::bytes`] and session.
    ///
    /// Read `bytes` from the verifier's own store, never from a holder. A
    /// carrier that came from anyone else lets that party choose the query,
    /// the issuers and the challenge. Every field is reconstructed and checked
    /// as in [`Self::read_pq`]. Replay refusal stays with [`AcceptOnce`], which
    /// must outlive the process just as the saved request does.
    pub fn restore_pq(bytes: &[u8], issuers: Vec<Issuer>, session: Digest) -> Result<Self> {
        Self::parse(bytes, issuers, None, [0; 32])?.restored(session)
    }

    /// [`Self::restore_pq`] for a request with a pinned trust list.
    pub fn restore_pinned_pq(bytes: &[u8], content: Vec<u8>, session: Digest) -> Result<Self> {
        Self::parse(bytes, vec![], Some(content), [0; 32])?.restored(session)
    }

    fn restored(self, session: Digest) -> Result<Self> {
        let mut stored = self.only_pq()?;
        stored.session = Some(session);
        Ok(stored)
    }

    fn only_pq(self) -> Result<Self> {
        if !self.request.is_pq() {
            return Err(Error::Refused);
        }
        Ok(self)
    }

    /// Post-quantum counterpart of [`Self::present_many`].
    pub fn present_pq(
        &self,
        origin: &str,
        wallet: &[Imported],
        inputs: &Inputs<'_>,
        slot: ReleaseSlot<'_>,
        select: impl FnOnce(&Request) -> Option<Vec<usize>>,
    ) -> Result<Vec<u8>> {
        slot.run(|| {
            self.release(&slot, || {
                crate::pq::prove(&self.request, origin, wallet, inputs, select, |_, _| true)
            })
        })
    }

    /// Post-quantum counterpart of [`Self::verify`].
    pub fn verify_pq(
        &self,
        bytes: &[u8],
        domain: &str,
        store: &impl AcceptOnce,
    ) -> Result<Acceptance> {
        if !self.request.is_pq() {
            return Err(Error::Key);
        }
        self.accept(bytes, domain, store, crate::pq::verify)
    }

    fn accept(
        &self,
        bytes: &[u8],
        domain: &str,
        store: &impl AcceptOnce,
        check: impl FnOnce(&Request, &Evidence) -> Result<()>,
    ) -> Result<Acceptance> {
        let session = self.session.ok_or(Error::InvalidRequest)?;
        let r = &self.request;
        if bytes.len() > r.max_bytes as usize || bytes.len() > MAX_PRESENTATION {
            return Err(Error::Capacity);
        }
        if r.domain != domain {
            return Err(Error::InvalidRequest);
        }
        let p: Value = serde_json::from_slice(bytes).map_err(|_| Error::Encoding)?;
        // The original request holds the prevalidated policy. Compare exact
        // carried bytes and pin before any policy decoding.
        if let Some(list) = &r.trust_list {
            let content = raw(&p["trustListContent"])?;
            if content != list.content || Sha256::digest(&content).as_slice() != list.digest {
                return Err(Error::Issuer);
            }
        }
        let select = if p["result"].get("results").is_some() {
            Some(crate::Select::read(&p["result"])?)
        } else {
            None
        };
        let graph = p
            .get("resultGraph")
            .map(crate::Construct::read)
            .transpose()?;
        let mut proof = raw(&p["proof"]["proofValue"])?;
        let pseudonym = if r.checks.pseudonym.is_some() {
            let rest = proof.split_off(proof.len().min(32));
            let lead = std::mem::replace(&mut proof, rest);
            Some(lead.try_into().map_err(|_| Error::Encoding)?)
        } else {
            None
        };
        let e = Evidence {
            // The request names them. A presentation doesn't repeat the list.
            conditions: r.checks.conditions.clone(),
            answer: if let Some(g) = &graph {
                !g.is_empty()
            } else if let Some(s) = &select {
                !s.rows.is_empty()
            } else {
                p["result"]["boolean"].as_bool().ok_or(Error::Encoding)?
            },
            select,
            graph,
            proof,
            commitment: digest(&p["inputCommitment"])?,
            pseudonym,
        };
        if presentation(r, &e) != bytes {
            return Err(Error::Encoding);
        }
        check(r, &e)?;
        if let Some(n) = e.pseudonym {
            store.accept_once_with_pseudonym(r.challenge, r.from, r.until, n)?;
        } else {
            store.accept_once(r.challenge, r.from, r.until)?;
        }
        Ok(Acceptance {
            conditions: e.conditions,
            pseudonym: e.pseudonym,
            session,
            answer: e.answer,
            select: e.select,
            graph: e.graph,
        })
    }
}

/// Implement as one durable transaction using the authoritative monotone clock.
/// All verifier instances and methods must share a challenge namespace.
pub trait AcceptOnce {
    fn accept_once(&self, challenge: Digest, from: u64, until: u64) -> Result<()>;

    /// Check the window and atomically consume both previously unused values.
    /// Share challenges with ordinary calls and pseudonyms across requests,
    /// including across changes to the use limit or the verifier key.
    /// Challenge-only stores refuse this mode.
    fn accept_once_with_pseudonym(
        &self,
        _challenge: Digest,
        _from: u64,
        _until: u64,
        _pseudonym: Digest,
    ) -> Result<()> {
        Err(Error::UnsupportedChecks)
    }
}

/// Local Unix service. Supply a pre-existing private durable directory on a
/// filesystem supporting flock, hard links and directory sync. Keep all
/// markers. A backup copies the files and keeps the links between them. It must
/// not link to the live files, because a second name marks a pseudonym as spent.
#[cfg(unix)]
pub struct DirectoryStore<'a> {
    pub path: &'a std::path::Path,
    pub clock: &'a (dyn Fn() -> u64 + Sync),
}
#[cfg(unix)]
impl AcceptOnce for DirectoryStore<'_> {
    fn accept_once(&self, challenge: Digest, from: u64, until: u64) -> Result<()> {
        self.record(challenge, from, until, None)
    }

    fn accept_once_with_pseudonym(
        &self,
        challenge: Digest,
        from: u64,
        until: u64,
        pseudonym: Digest,
    ) -> Result<()> {
        self.record(challenge, from, until, Some(pseudonym))
    }
}

#[cfg(unix)]
impl DirectoryStore<'_> {
    fn record(
        &self,
        challenge: Digest,
        from: u64,
        until: u64,
        pseudonym: Option<Digest>,
    ) -> Result<()> {
        use std::fs::{File, OpenOptions};
        use std::io::Write;
        let dir = File::open(self.path).map_err(|_| Error::Store)?;
        rustix::fs::flock(&dir, rustix::fs::FlockOperation::LockExclusive)
            .map_err(|_| Error::Store)?;
        if !(from..=until).contains(&(self.clock)()) {
            return Err(Error::Window);
        }
        let challenge = self.path.join(mb(&challenge));
        let conflict = |e: std::io::Error| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Error::Replay
            } else {
                Error::Store
            }
        };
        let mut create = OpenOptions::new();
        create.create_new(true).write(true);
        if let Some(n) = pseudonym {
            use std::os::unix::fs::MetadataExt;
            // One name and no content is an uncommitted reservation, which
            // is reusable after a crash. Persist it before creating the
            // second name. The one atomic link publishes both the challenge
            // and nlink == 2. The byte written after it keeps the pseudonym
            // spent if the challenge name is lost later. Losing the `nym-`
            // name frees it, so every marker must be kept.
            let reservation = self.path.join(format!("nym-{}", mb(&n)));
            let reserved = match OpenOptions::new().write(true).open(&reservation) {
                Ok(mut file) => {
                    let state = file.metadata().map_err(|_| Error::Store)?;
                    if state.nlink() != 1 || state.len() != 0 {
                        // A crash can also come between the link and the byte.
                        // Any retry completes the record, also one with the
                        // same challenge.
                        if state.len() == 0 {
                            file.write_all(&[1])
                                .and_then(|_| file.sync_all())
                                .map_err(|_| Error::Store)?;
                        }
                        return Err(Error::Replay);
                    }
                    Some(file)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => return Err(Error::Store),
            };
            if challenge.try_exists().map_err(|_| Error::Store)? {
                return Err(Error::Replay);
            }
            let mut marker = match reserved {
                Some(file) => file,
                None => create.open(&reservation).map_err(|_| Error::Store)?,
            };
            marker
                .sync_all()
                .and_then(|_| dir.sync_all())
                .map_err(|_| Error::Store)?;
            std::fs::hard_link(&reservation, &challenge).map_err(conflict)?;
            dir.sync_all()
                .and_then(|_| marker.write_all(&[1]))
                .and_then(|_| marker.sync_all())
                .map_err(|_| Error::Store)?;
        } else {
            create
                .open(challenge)
                .map_err(conflict)?
                .sync_all()
                .map_err(|_| Error::Store)?;
        }
        dir.sync_all().map_err(|_| Error::Store)
    }
}

#[test]
fn canonical_json_request_matches_the_default_profile() {
    // Pin the compact bytes separately from the canonical RDF digest.
    // The RDF parameters are themselves a JSON literal.
    let mut req = crate::tests::request([1; 32]);
    let (bytes, digest) = request_bytes(&req).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        "e1c1b27a6b9f3b54d6d2bd21f1d615c24e78320e37fcd1e5ede34ab12d21a142"
    );
    assert_eq!(mb(&digest), "u3hAUqpBDtS9srjiBBCz5zCl6Oom4cKkLDAh99Y2sDqQ");
    StoredRequest::check_profile(&bytes).unwrap();
    let parse = |b: &[u8]| StoredRequest::parse(b, req.issuers.clone(), None, [1; 32]);
    let parsed = parse(&bytes).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    let keys = r#""maxCredentials":1,"minCredentials":1"#;
    for replacement in [
        r#""minCredentials":1,"maxCredentials":1"#,
        r#""maxCredentials":1,"minCredentials":1,"minCredentials":1"#,
    ] {
        let changed = text.replace(keys, replacement);
        assert_ne!(changed, text);
        assert_eq!(
            serde_json::from_str::<Value>(&changed).unwrap(),
            serde_json::from_str::<Value>(text).unwrap()
        );
        assert_eq!(
            StoredRequest::check_profile(changed.as_bytes()),
            Err(Error::Refused)
        );
        assert!(matches!(parse(changed.as_bytes()), Err(Error::Encoding)));
    }
    req.digest = digest;
    assert_eq!(parsed.request(), &req);
}

#[test]
fn every_list_of_conditions_is_read_back() {
    let mut req = crate::tests::request([1; 32]);
    let parse = |b: &[u8]| StoredRequest::parse(b, req.issuers.clone(), None, [1; 32]);
    let mut longest = 0;
    for bits in 0..1 << 5 {
        let list = crate::ConditionSet::from_bits(bits).to_vec();
        longest = longest.max(list.len());
        let mut req = req.clone();
        req.checks.conditions.clone_from(&list);
        let (bytes, _) = request_bytes(&req).unwrap();
        assert_eq!(parse(&bytes).unwrap().request().checks.conditions, list);
    }
    assert_eq!(longest, 5);
    // One more name than there are conditions repeats one.
    req.checks.conditions = vec![Condition::ShortIri; longest + 1];
    let (bytes, _) = request_bytes(&req).unwrap();
    assert!(matches!(parse(&bytes), Err(Error::Encoding)));
}

#[test]
fn canonical_json_select_preserves_row_order_and_multiplicity() {
    use ark_bn254::Fr;
    let mut req = crate::tests::request([1; 32]);
    req.query = "SELECT ?v { ?s <urn:payments:amount> ?v }".into();
    req.max_results = 8;
    req.max_bytes = 1 << 18;
    req.digest = request_bytes(&req).unwrap().1;
    // The datatype key is inserted last, inside two arrays of objects.
    let select = crate::Select {
        variables: vec!["v".into()],
        rows: [2_i64, 1, 2]
            .map(|n| vec![Some(Literal::from(n).into())])
            .to_vec(),
    };
    let e = Evidence {
        conditions: vec![],
        answer: true,
        graph: None,
        select: Some(select.clone()),
        commitment: [3; 32],
        pseudonym: None,
        proof: vec![9; req.proof_len()],
    };
    let bytes = presentation(&req, &e);
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        "0ef1aa22f99311d7ee82870213c62c7f086a753bfd08f927119fa2a49e46725a"
    );
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(crate::Select::read(&doc["result"]).unwrap(), select);
    let statement = crate::statement::Statement::new(
        &req,
        &req.admit([1; 32]).unwrap(),
        true,
        Default::default(),
        crate::plan::Release {
            select: Some(select),
            ..Default::default()
        },
    );
    assert_eq!(
        statement.context,
        [
            Fr::from(0xb5817a96e40c611e2ece2c93a7848924_u128),
            Fr::from(0xcb0d914a258c9d6f03627ee57b6b53e1_u128),
        ]
    );
}

#[test]
fn profile_screen_precedes_setup_and_requires_one_unambiguous_method() {
    let (bytes, _) = request_bytes(&crate::tests::request([1; 32])).unwrap();
    let screen = StoredRequest::check_profile;
    assert_eq!(screen(&bytes), Ok(()));
    let valid: Value = serde_json::from_slice(&bytes).unwrap();
    let mut wrong = valid.clone();
    for old in [
        "algebra-bn254-v12",
        "algebra-bn254-v13",
        "algebra-bn254-v14",
        "algebra-bn254-v15",
        "algebra-bn254-v16",
    ] {
        wrong["proofMethod"][0]["parameters"]["profile"] = old.into();
        assert_eq!(screen(wrong.to_string().as_bytes()), Err(Error::Refused));
    }
    let mut wrong_type = valid.clone();
    wrong_type["type"] = "QueryResponse".into();
    let mut wrong_method = valid.clone();
    wrong_method["proofMethod"][0]["method"] = "unknown".into();
    let mut many = valid.clone();
    many["proofMethod"] = json!([valid["proofMethod"][0], wrong["proofMethod"][0]]);
    let mut absent = valid.clone();
    absent["proofMethod"][0]["parameters"]
        .as_object_mut()
        .unwrap()
        .remove("profile");
    let mut no_method = valid.clone();
    no_method["proofMethod"] = json!([]);
    for doc in [
        wrong,
        wrong_type,
        wrong_method,
        many,
        absent,
        no_method,
        Value::Null,
    ] {
        assert_eq!(screen(doc.to_string().as_bytes()), Err(Error::Refused));
    }
    let duplicate = std::str::from_utf8(&bytes).unwrap().replace(
        r#""profile":"#,
        r#""profile":"algebra-bn254-v10","profile":"#,
    );
    assert_eq!(serde_json::from_str::<Value>(&duplicate).unwrap(), valid);
    assert_eq!(screen(duplicate.as_bytes()), Err(Error::Refused));
    assert_eq!(screen(&bytes[..bytes.len() - 1]), Err(Error::Refused));

    // Screening is independent of admission. Pin the size boundary
    // using a canonical JSON string, without a padding parse failure.
    let mut long = valid;
    long["query"] = "".into();
    let size = long.to_string().len();
    long["query"] = "x".repeat(request_bounds(false).0 - size).into();
    assert_eq!(screen(long.to_string().as_bytes()), Ok(()));
    long["query"] = "x".repeat(request_bounds(false).0 + 1 - size).into();
    assert_eq!(screen(long.to_string().as_bytes()), Err(Error::Refused));
}
