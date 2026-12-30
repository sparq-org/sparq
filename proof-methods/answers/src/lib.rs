//! Research-grade, externally unaudited SPARQL answer methods.
//! Use [`prove`] and [`verify`] for the protocol. A backend checks only its own evidence.

mod attested;
mod circuit;
mod disclosure;
#[path = "../../../crates/sparq-lws-authn/src/es256.rs"]
mod es256;
mod exact;
mod query;
mod request;
pub mod sd;
mod vm;
mod zkrdf;

pub use attested::{
    DisclosedReevaluation, Enclave, EnclaveRequest, EnclaveResponse, MAX_AGE_RANGE_MS, NitroPolicy,
    TeeAttestation, TeePlatform, TeeProof,
};
pub use circuit::Circuit;
pub use disclosure::{
    FULL_DISCLOSURE as FullDisclosure, FULL_DISCLOSURE_BBS as FullDisclosureBbs,
    FULL_DISCLOSURE_ECDSA as FullDisclosureEcdsa,
    FULL_DISCLOSURE_ECDSA_SD as FullDisclosureEcdsaSd, FULL_DISCLOSURE_JWT as FullDisclosureVcJwt,
    FULL_DISCLOSURE_MERKLE as FullDisclosureMerkle,
    FULL_DISCLOSURE_MLDSA44 as FullDisclosureMlDsa44, SELECTIVE_DISCLOSURE as SelectiveDisclosure,
    SELECTIVE_DISCLOSURE_BBS as SelectiveDisclosureBbs, sign_ed25519, sign_mldsa44, sign_p256,
    sign_vc_jwt,
};
pub use exact::ExactG16;
pub use request::{IssuerKey, Key, Request};
pub use sparq_proved_evaluator_model::authenticated_rdf::{
    Cryptosuite as VmSuite, SignedCredential, verify_vc_jwt,
};
pub use sparq_query_protocol::{
    Challenge32, ChallengeOutcome, ChallengeStore, ChallengeStoreError,
};
pub use sparq_zkrdf::ResultKind;
pub use vm::ZkVm;
pub use zkrdf::{ZkRdf, ZkRdfAskV3, ZkRdfCompactMatches, ZkRdfMatches, ZkRdfTypedMatches};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sparq_zk_query::credential::Credential;
use std::collections::BTreeMap;

pub type Digest = [u8; 32];
pub type Outcome<T> = Result<T, Rejection>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// Uniform holder response for an exact-g16 presentation that was not sent.
    Refused,
    PresentationSize,
    Malformed,
    InvalidRequest,
    RequestDigest,
    Window,
    Challenge,
    Audience,
    Replay,
    Store,
    Method,
    Pin,
    Commitment,
    Mode,
    Issuer,
    Credential,
    UnsupportedChecks,
    NeededConditions(sparq_zk_exact::ConditionSet),
    UnsupportedQuery,
    RequiresCompleteDataset,
    /// Native zkRDF refusals such as a false ASK over an open-world view.
    ZkRdf(sparq_zkrdf::Error),
    ResultForm,
    ResultSize,
    ResultMismatch,
    InvalidProof,
    Capacity,
    BackendUnavailable,
    /// The query needs a sorted range that fixes the object or bounds it by an
    /// interval. Such a circuit can be too large for the native prover to
    /// prove reliably, so [`Circuit::prepare_with_profile`] refuses it uncompiled.
    /// Use the presence opening for a positive `ASK`, or another profile.
    IndexedRangeObjectKeys,
    /// The holder would need more than `limit` ([`sparq_zkrdf::MAX_SELECTIONS`])
    /// choices of one BBS credential per issuer.
    SelectionLimit {
        limit: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// The verifier receives a proof that the issuer signatures are valid.
    Hidden,
    /// The verifier checks the issuer signatures itself, either from records
    /// or on the credentials in the evidence.
    Revealed,
}

impl Mode {
    /// Mode of evidence that carries credentials under this suite. A derived
    /// BBS proof hides the signature. Every other suite sends one to check.
    pub(crate) fn of_credentials(suite: VmSuite) -> Self {
        match suite {
            VmSuite::Bbs2023 => Self::Hidden,
            _ => Self::Revealed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Disclosure {
    OnlyResult,
    ResultAndConditions,
    Signatures,
    Credentials,
    MatchingStatements,
    MaskedStatements,
    /// The result, that no two credentials share an issuer and that no scan
    /// selected more statements of one credential than the request's run limit.
    OpenedScans,
    /// [`Self::Signatures`] and [`Self::OpenedScans`].
    SignaturesAndOpenedScans,
}

/// Scope of the common ASK/SELECT fragment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum QueryProfile {
    CredentialGraphs,
    PositiveDisclosed,
}

/// Verifier-owned method configuration. Each method IRI occurs once in a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    pub iri: &'static str,
    pub verification_key: Vec<u8>,
    pub parameters: BTreeMap<&'static str, String>,
    pub profile: QueryProfile,
    pub result_kind: ResultKind,
    pub suite: &'static str,
    pub mode: Mode,
    pub disclosure: Disclosure,
}

impl Declaration {
    // ECDSA-SD authenticates a view even when the holder selects every statement.
    fn is_open_world(&self) -> bool {
        match self.disclosure {
            Disclosure::MatchingStatements | Disclosure::MaskedStatements => true,
            Disclosure::OnlyResult
            | Disclosure::ResultAndConditions
            | Disclosure::Signatures
            | Disclosure::Credentials
            | Disclosure::OpenedScans
            | Disclosure::SignaturesAndOpenedScans => self.suite == sd::SUITE,
        }
    }
}

/// Each method reads only its credential suite. No private input is serialized by default.
#[derive(Default)]
pub struct Wallet {
    pub ed25519: Vec<SignedCredential>,
    pub ecdsa: Vec<SignedCredential>,
    pub vc_jwt: Vec<SignedCredential>,
    pub mldsa44: Vec<SignedCredential>,
    pub merkle: Vec<SignedCredential>,
    pub bbs: Vec<sd::BaseCredential>,
    pub selective: Vec<sd::BaseCredential>,
    pub circuit: Vec<Credential>,
    pub indexed: Vec<Credential>,
    pub columns: Vec<sparq_zk_exact::Imported>,
    /// Opt in to the exact method's explicitly declared data conditions.
    pub allow_conditions: bool,
    pub zkrdf: Vec<sparq_zkrdf::Credential>,
}

/// Local typed encoding. SELECT cells contain N-Triples terms or an unbound value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Answer {
    Ask(bool),
    /// Canonical RDFC-1.0 default graph for exact answers or sorted
    /// default-graph N-Triples for authenticated CONSTRUCT matches.
    Construct {
        nquads: String,
    },
    Select {
        variables: Vec<String>,
        rows: Vec<Vec<Option<String>>>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnswerPresentation {
    pub method: String,
    pub suite: String,
    pub request_digest: Digest,
    pub challenge: Digest,
    pub audience: String,
    pub mode: Mode,
    pub commitment: Digest,
    pub result_kind: ResultKind,
    pub result: Answer,
    /// Conditions proved alongside an exact answer, absent on other methods.
    #[serde(
        default,
        rename = "dataConditions",
        skip_serializing_if = "Vec::is_empty",
        with = "exact::conditions"
    )]
    pub conditions: Vec<sparq_zk_exact::Condition>,
    /// Multibase base64url, without padding.
    pub proof: String,
}

impl AnswerPresentation {
    pub fn encode(&self) -> Vec<u8> {
        if self.method == sparq_zk_exact::METHOD {
            return exact::encode(self);
        }
        // The outer commitment is randomized along with the masked view.
        if self.method == sparq_zkrdf::ask_v3_iri()
            || self.method == sparq_zkrdf::matches_iri()
            || self.method == sparq_zkrdf::typed_matches_iri()
            || self.method == sparq_zkrdf::compact_matches_iri()
        {
            sparq_zkrdf::encode_presentation(self)
        } else {
            serde_json::to_vec(self)
        }
        .expect("serializable answer")
    }

    fn check_result(&self, commitment: Digest, result: Answer) -> Outcome<()> {
        if commitment != self.commitment {
            return Err(Rejection::Commitment);
        }
        if result != self.result {
            return Err(Rejection::ResultMismatch);
        }
        Ok(())
    }
}

pub struct Verifier<'a> {
    pub audience: &'a str,
    pub now: &'a dyn Fn() -> u64,
    /// Share one durable atomic store across every method and verifier instance.
    pub challenges: &'a dyn ChallengeStore,
}

pub struct Options<'a> {
    pub now: &'a dyn Fn() -> u64,
    /// Supply the agreed salt only when re-opening a prior commitment.
    pub salt: Option<Digest>,
}

pub struct Evidence {
    pub result: Answer,
    pub conditions: Vec<sparq_zk_exact::Condition>,
    pub commitment: Digest,
    pub proof: Vec<u8>,
}

/// A trusted local backend. Only the protocol entry point [`verify`] accepts answers.
pub trait ProofMethod {
    fn declaration(&self) -> Declaration;

    fn make_evidence(
        &self,
        request: &Request,
        digest: Digest,
        wallet: &Wallet,
        salt: Digest,
        now: &dyn Fn() -> u64,
    ) -> Outcome<Evidence>;

    /// Check the proof against *both* the commitment and result, using only stored policy.
    fn check_evidence(
        &self,
        request: &Request,
        answer: &AnswerPresentation,
        proof: &[u8],
        now: &dyn Fn() -> u64,
    ) -> Outcome<()>;
}

fn admit(request: &Request, local: &Declaration, iri: &str, suite: &str) -> Outcome<()> {
    let stored = request
        .methods
        .iter()
        .find(|d| d.iri == iri && d.suite == suite)
        .ok_or(Rejection::Method)?;
    if local.iri != iri || local.suite != suite {
        return Err(Rejection::Method);
    }
    if stored != local {
        return Err(Rejection::Pin);
    }
    if !request.keys.iter().any(|k| k.key.suite() == local.suite) {
        return Err(Rejection::Issuer);
    }
    Ok(())
}

fn check_statement(
    request: &Request,
    declaration: &Declaration,
    p: &AnswerPresentation,
) -> Outcome<()> {
    if request.commitment.is_some_and(|k| k != p.commitment) {
        return Err(Rejection::Commitment);
    }
    if p.mode != declaration.mode || !request.modes.contains(&p.mode) {
        return Err(Rejection::Mode);
    }
    if p.result_kind != declaration.result_kind {
        return Err(Rejection::ResultForm);
    }
    if !p.conditions.is_empty() && declaration.iri != sparq_zk_exact::METHOD {
        return Err(Rejection::Malformed);
    }
    query::check(request, declaration, Some(&p.result))?;
    Ok(())
}

fn envelope(
    request: &Request,
    digest: Digest,
    declaration: &Declaration,
    evidence: Evidence,
) -> AnswerPresentation {
    AnswerPresentation {
        method: declaration.iri.into(),
        suite: declaration.suite.into(),
        request_digest: digest,
        challenge: request.challenge,
        audience: request.audience.clone(),
        mode: declaration.mode,
        commitment: evidence.commitment,
        result_kind: declaration.result_kind,
        result: evidence.result,
        conditions: evidence.conditions,
        proof: multibase(&evidence.proof),
    }
}

/// Prepare a presentation using the same admission rules as the relying party.
pub fn prove(
    method: &dyn ProofMethod,
    request: &Request,
    wallet: &Wallet,
    options: &Options<'_>,
) -> Outcome<AnswerPresentation> {
    let declaration = method.declaration();
    let result = prepare_answer(method, request, wallet, options, &declaration);
    if declaration.iri == sparq_zk_exact::METHOD {
        return result.map_err(|_| Rejection::Refused);
    }
    result
}

fn prepare_answer(
    method: &dyn ProofMethod,
    request: &Request,
    wallet: &Wallet,
    options: &Options<'_>,
    declaration: &Declaration,
) -> Outcome<AnswerPresentation> {
    let digest = request.digest()?;
    admit(request, declaration, declaration.iri, declaration.suite)?;
    request.check_time((options.now)())?;
    if !request.modes.contains(&declaration.mode) {
        return Err(Rejection::Mode);
    }
    query::check(request, declaration, None)?;
    let salt = match options.salt {
        Some(agreed) => agreed,
        None => sparq_vcq_tee::protocol::draw_salt().map_err(|_| Rejection::BackendUnavailable)?,
    };
    let evidence = method.make_evidence(request, digest, wallet, salt, options.now)?;
    let answer = envelope(request, digest, declaration, evidence);
    // The original ASK adapter exposes its precise local errors.
    // New masked methods coalesce all wallet-dependent failures.
    let public_error = |error| {
        if declaration.disclosure == Disclosure::MaskedStatements
            && declaration != &ZkRdf.declaration()
        {
            zkrdf::HOLDER_REFUSAL
        } else {
            error
        }
    };
    check_statement(request, declaration, &answer).map_err(public_error)?;
    if answer.encode().len() > request.max_presentation_bytes as usize {
        return Err(public_error(Rejection::PresentationSize));
    }
    Ok(answer)
}

/// Algorithm 2 for the local JSON carrier. Limit bytes before decoding anything.
/// The final clock check and atomic consumption apply even to slow backends.
pub fn verify(
    method: &dyn ProofMethod,
    request: &Request,
    bytes: &[u8],
    verifier: &Verifier<'_>,
) -> Outcome<AnswerPresentation> {
    if bytes.len() > request.max_presentation_bytes as usize {
        return Err(Rejection::PresentationSize);
    }
    let declaration = method.declaration();
    let exact = declaration.iri == sparq_zk_exact::METHOD;
    let p: AnswerPresentation = if exact {
        exact::parse(bytes)?
    } else {
        serde_json::from_slice(bytes).map_err(|_| Rejection::Malformed)?
    };
    // Check the locally selected carrier before inspecting the untrusted digest.
    // Exact supports CONSTRUCT but has no authenticated matches result kind.
    if zkrdf::extended_profile(&declaration).is_none()
        && (p.result_kind == ResultKind::AuthenticatedMatches
            || (!exact && matches!(p.result, Answer::Construct { .. })))
    {
        return Err(Rejection::Malformed);
    }
    if p.request_digest != request.digest()? {
        return Err(Rejection::RequestDigest);
    }
    request.check_time((verifier.now)())?;
    if p.challenge != request.challenge {
        return Err(Rejection::Challenge);
    }
    if p.audience != request.audience || p.audience != verifier.audience {
        return Err(Rejection::Audience);
    }
    admit(request, &declaration, &p.method, &p.suite)?;
    check_statement(request, &declaration, &p)?;
    let proof = decode(&p.proof)?;
    method.check_evidence(request, &p, &proof, verifier.now)?;
    request.check_time((verifier.now)())?;
    let challenge = Challenge32::new(request.challenge).map_err(|_| Rejection::InvalidRequest)?;
    match verifier
        .challenges
        .consume(&challenge)
        .map_err(|_| Rejection::Store)?
    {
        ChallengeOutcome::Fresh => {
            // A durable store may have blocked until after the deadline.
            request.check_time((verifier.now)())?;
            Ok(p)
        }
        ChallengeOutcome::AlreadyConsumed => Err(Rejection::Replay),
    }
}

fn multibase(bytes: &[u8]) -> String {
    format!("u{}", URL_SAFE_NO_PAD.encode(bytes))
}

fn decode(text: &str) -> Outcome<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(text.strip_prefix('u').ok_or(Rejection::Malformed)?)
        .map_err(|_| Rejection::Malformed)
}
