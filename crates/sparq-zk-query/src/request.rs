//! Verifier-stored query and issuer policy for the research suite profile.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use oxrdf::{Literal, NamedNode};
use sha2::{Digest, Sha256};
use sparq_query_protocol::{
    ArtifactIdentity, DatasetAssembly, Digest32, EvaluationMode, HolderPolicy, Identifier,
    MethodDescriptor, QueryForm, ResultContract, SourceEvidence, StatusPolicy, StoredRequest,
};

pub use crate::issuer_policy::IssuerPolicy;
use crate::{
    capacity::{Bounds, OpeningProfile},
    credential_pq::{self, PqPolicy},
    envelope_policy::{self, PolicyInput},
    lower::lower_with_table_rows,
    plan::{CommitmentHash, EnvelopeFeatures, IssuerSuite, Plan, ResultForm},
    Error,
};

pub const METHOD: &str = "urn:sparq:vcq:method:noir-query:v2";
/// Provisional method identifier for both indexed profiles, including full openings.
pub const INDEXED_METHOD: &str = "urn:sparq:vcq:method:noir-query-pos:v1";
/// The method identifier of an opening profile. Every profile outside the
/// indexed member keeps the original identifier.
pub fn method(profile: OpeningProfile) -> &'static str {
    match profile {
        OpeningProfile::Indexed { .. } => INDEXED_METHOD,
        _ => METHOD,
    }
}
pub const DIALECT: &str = "urn:sparq:sparql11";
pub const PROFILE: &str = "urn:sparq:vcq:noir-query:poseidon2-cells:v1";
pub const INDEXED_SUITE: &str = "urn:sparq:cryptosuite:schnorr-poseidon2-merkle-pos-2026";
pub const SUITE: &str = "urn:sparq:cryptosuite:schnorr-poseidon2-merkle-2026";
pub const ECDSA_SUITE: &str = "urn:sparq:cryptosuite:ecdsa-rdfc-2019";
const BACKEND: &str = "urn:sparq:noir:beta.21:bb:5.0.0-nightly.20260324";
const VCQ: &str = "https://w3id.org/sparq/vcq#";

/// How the verifier checks the issuer signatures for an authenticated request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignatureMode {
    /// The circuit verifies the issuer signatures privately.
    #[default]
    Hidden,
    /// The verifier checks disclosed signatures over the public credential messages.
    Revealed,
}
impl SignatureMode {
    /// The authenticated circuit's public signature mode word.
    pub fn word(self) -> u8 {
        u8::from(self == Self::Hidden)
    }
}

enum Authorization {
    Envelope(crate::statement::EnvelopeInputs),
    PostQuantum(PqPolicy),
}

/// Verifier-owned request. Validating detached issuer evidence leaves its
/// canonical parameters and request digest unchanged.
///
/// The ambiguous unauthenticated constructor is unavailable:
///
/// ```compile_fail,E0599
/// use sparq_zk_query::request::Request;
/// let _ = Request::new;
/// ```
#[derive(Clone, Debug)]
pub struct Request {
    stored: StoredRequest,
    bounds: Bounds,
    key: Vec<u8>,
    digest: [u8; 32],
    canonical_rdf: String,
    envelope: Option<crate::statement::EnvelopeInputs>,
    envelope_policy: Option<crate::envelope_policy::PolicyInput>,
    pq_policy: Option<PqPolicy>,
    credential_quad_bounds: Vec<u32>,
    table_row_bounds: Option<Vec<u32>>,
    opening_profile: OpeningProfile,
    envelope_features: EnvelopeFeatures,
    commitment_hash: CommitmentHash,
    signature_mode: SignatureMode,
    issuer_policy: IssuerPolicy,
    issuer_evidence_len: Option<usize>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) ecdsa_members: Vec<crate::ecdsa::TrustMember>,
}

/// The one trusted plan reconstruction shared by request construction and `Request::plan`.
pub(crate) fn shaped_plan(
    query: &str,
    bounds: Bounds,
    profile: OpeningProfile,
    features: EnvelopeFeatures,
    quad_bounds: Option<&[u32]>,
    table_rows: Option<&[u32]>,
    commitment: CommitmentHash,
) -> Result<Plan, Error> {
    if let Some(bytes) = profile.ecdsa_bounds() {
        bytes.check(0, 0)?;
        if features.mask() != 0 {
            return Err(Error::Unsupported(
                "ecdsa-rdfc-2019 optional envelope".into(),
            ));
        }
        if commitment != CommitmentHash::Sha256 {
            return Err(Error::Unsupported(
                "ecdsa-rdfc-2019 Poseidon2 commitment".into(),
            ));
        }
    }
    let mut plan = lower_with_table_rows(query, bounds, table_rows)?
        .with_opening_profile(profile)
        .with_envelope_features(features)
        .with_commitment_hash(commitment);
    if let Some(quad_bounds) = quad_bounds {
        plan = plan.with_credential_quad_bounds(quad_bounds)?;
    }
    plan.check_final_shape()?;
    plan.validated_access()?;
    Ok(plan)
}

pub fn descriptor(plan: &Plan, key: &[u8]) -> Result<MethodDescriptor, Error> {
    let backend = BACKEND;
    #[cfg(all(feature = "provekit", not(target_arch = "wasm32")))]
    let backend = crate::driver::provekit::backend_id(key).unwrap_or(backend);
    let mut parameters = plan.hash().to_vec();
    let b = plan.bounds();
    for n in [b.credentials, b.quads_per_credential, b.rows_per_table]
        .into_iter()
        .chain(plan.credential_quad_bounds())
    {
        parameters.extend(n.to_be_bytes());
    }
    MethodDescriptor::new(
        Identifier::new(method(plan.opening_profile())).map_err(Error::Protocol)?,
        1,
        Identifier::new(PROFILE).map_err(Error::Protocol)?,
        Digest32::new(Sha256::digest(parameters).into()).map_err(Error::Protocol)?,
        ArtifactIdentity::VerificationKey {
            vk_digest: Digest32::new(Sha256::digest(key).into()).map_err(Error::Protocol)?,
        },
        Identifier::new(backend).map_err(Error::Protocol)?,
    )
    .map_err(Error::Protocol)
}

impl Request {
    /// Construct an unauthenticated request for operator fixtures only.
    /// This request cannot produce an authenticated proof. Supported proof routes
    /// require [`Self::new_authenticated`] or its authenticated variants.
    pub fn new_operator_fixture(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
    ) -> Result<Self, Error> {
        Self::new_inner(stored, bounds, key, None, None)
    }
    /// Store the verifier's authoritative issuer-set root, never a presentation value.
    pub fn new_authenticated(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        issuer_root: [u8; 32],
    ) -> Result<Self, Error> {
        crate::credential::field(issuer_root)?;
        Self::new_inner(
            stored,
            bounds,
            key,
            Some(crate::statement::EnvelopeInputs::issuer_only(issuer_root)),
            None,
        )
    }
    /// Store distinct public quad limits for the ordered credential slots.
    pub fn new_authenticated_with_quad_bounds(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        issuer_root: [u8; 32],
        quad_bounds: &[u32],
    ) -> Result<Self, Error> {
        crate::credential::field(issuer_root)?;
        Self::new_inner(
            stored,
            bounds,
            key,
            Some(crate::statement::EnvelopeInputs::issuer_only(issuer_root)),
            Some(quad_bounds),
        )
    }
    /// Admit typed policy values supplied by the verifier's envelope adapter.
    pub fn new_authenticated_with_policy(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        envelope: crate::statement::EnvelopeInputs,
        quad_bounds: Option<&[u32]>,
    ) -> Result<Self, Error> {
        envelope.validate()?;
        Self::new_inner(stored, bounds, key, Some(envelope), quad_bounds)
    }
    /// Derive policy roots and public words from verifier-stored typed properties.
    /// Validity and freshness instants are Unix epoch milliseconds.
    pub fn new_authenticated_with_envelope(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        policy: crate::envelope_policy::PolicyInput,
        quad_bounds: Option<&[u32]>,
    ) -> Result<Self, Error> {
        Self::new_authenticated_with_issuer_policy(
            stored,
            bounds,
            key,
            policy,
            IssuerPolicy::Listed,
            quad_bounds,
        )
    }
    /// Select listed, digest-pinned or open issuers. Non-listed policies require
    /// empty `trust_members`. Attach detached evidence with [`Self::with_issuer_evidence`]
    /// independently on the holder and verifier before proving or verifying.
    pub fn new_authenticated_with_issuer_policy(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        policy: PolicyInput,
        issuers: IssuerPolicy,
        quad_bounds: Option<&[u32]>,
    ) -> Result<Self, Error> {
        issuers.validate()?;
        let envelope = if issuers == IssuerPolicy::Listed {
            envelope_policy::derive(&policy)?
        } else {
            if !policy.trust_members.is_empty() {
                return Err(Error::Invalid("mixed issuer policies".into()));
            }
            // No issuer root is available when the verifier issues the request.
            // These two reserved words never enter a proof.
            envelope_policy::derive_with_root(&policy, [0; 32], 0)?
        };
        let mut request = Self::new_inner(stored, bounds, key, Some(envelope.into()), quad_bounds)?;
        request.envelope_policy = Some(policy);
        if issuers != IssuerPolicy::Listed {
            if issuers == IssuerPolicy::Open {
                request.signature_mode = SignatureMode::Revealed;
            }
            request.issuer_policy = issuers;
            request.bind_canonical_request(&request.plan()?)?;
        }
        Ok(request)
    }
    pub fn issuer_policy(&self) -> &IssuerPolicy {
        &self.issuer_policy
    }
    /// Validate detached issuer evidence against this request, leaving its digest
    /// unchanged. The verifier must start with its own request. The content bytes
    /// count towards the presentation limit.
    pub fn with_issuer_evidence(mut self, content: &[u8]) -> Result<Self, Error> {
        if content.len() > self.stored.requirements().resources().presentation_bytes() as usize {
            return Err(Error::Capacity("presentation bytes".into()));
        }
        let members = self.issuer_policy.members(content)?;
        if self.issuer_policy == IssuerPolicy::Open {
            self.check_revealed_count(members.len())?;
        }
        let policy = self
            .envelope_policy
            .as_mut()
            .ok_or_else(|| Error::Invalid("issuer policy".into()))?;
        policy.trust_members = members;
        self.issuer_evidence_len = Some(content.len());
        self.envelope_inputs()?;
        Ok(self)
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn issuer_evidence_len(&self) -> usize {
        self.issuer_evidence_len.unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    /// Store a listed P-256 issuer policy for the bounded RDFC opening.
    pub fn new_ecdsa(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        members: &[crate::ecdsa::TrustMember],
        bytes: crate::capacity::EcdsaBounds,
    ) -> Result<Self, Error> {
        Self::new_ecdsa_with_bounds(stored, bounds, key, members, bytes, None, None)
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Retain the verifier's per-credential and per-table overrides from preparation.
    pub fn new_ecdsa_with_bounds(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        members: &[crate::ecdsa::TrustMember],
        bytes: crate::capacity::EcdsaBounds,
        quad_bounds: Option<&[u32]>,
        table_rows: Option<&[u32]>,
    ) -> Result<Self, Error> {
        let entries = members.iter();
        let entries = entries.map(|m| (&m.issuer, &m.verification_method, m.key));
        crate::revealed::check_methods(&entries.collect::<Vec<_>>())?;
        let leaves = members
            .iter()
            .map(crate::ecdsa::TrustMember::digest)
            .collect::<Result<Vec<_>, _>>()?;
        let set = envelope_policy::canonical_set_root(&leaves)?;
        if set.depth > crate::credential::ISSUER_DEPTH {
            return Err(Error::Capacity("issuer set depth".into()));
        }
        let mut envelope = crate::statement::EnvelopeInputs::issuer_only(set.root);
        envelope.issuer_depth = set.depth;
        let mut request = Self::new_inner_with_profile(
            stored,
            bounds,
            key,
            Some(Authorization::Envelope(envelope)),
            quad_bounds,
            OpeningProfile::EcdsaRdfc2019(bytes),
            table_rows,
        )?;
        request.ecdsa_members = members.to_vec();
        Ok(request)
    }

    /// Store the verifier's PQ suite, listed trust set and preparation bounds.
    /// The accepted suite IRI must be `urn:sparq:cryptosuite:` followed by
    /// [`IssuerSuite::name`]. The suite fixes the signature mode.
    pub fn new_pq(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        policy: PqPolicy,
        quad_bounds: Option<&[u32]>,
        profile: OpeningProfile,
        table_rows: Option<&[u32]>,
    ) -> Result<Self, Error> {
        Self::new_inner_with_profile(
            stored,
            bounds,
            key,
            Some(Authorization::PostQuantum(policy)),
            quad_bounds,
            profile,
            table_rows,
        )
    }

    /// Store the same opening profile used to prepare the verification key.
    pub fn new_authenticated_with_opening_profile(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        issuer_root: [u8; 32],
        quad_bounds: Option<&[u32]>,
        profile: OpeningProfile,
    ) -> Result<Self, Error> {
        if profile.ecdsa_bounds().is_some() {
            return Err(Error::Invalid("use Request::new_ecdsa".into()));
        }
        crate::credential::field(issuer_root)?;
        Self::new_inner_with_profile(
            stored,
            bounds,
            key,
            Some(Authorization::Envelope(
                crate::statement::EnvelopeInputs::issuer_only(issuer_root),
            )),
            quad_bounds,
            profile,
            None,
        )
    }
    /// Store typed envelope properties together with verifier-selected opening bounds.
    pub fn new_authenticated_with_envelope_and_profile(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        policy: crate::envelope_policy::PolicyInput,
        quad_bounds: Option<&[u32]>,
        profile: OpeningProfile,
    ) -> Result<Self, Error> {
        Self::new_authenticated_with_envelope_profile_and_table_rows(
            stored,
            bounds,
            key,
            policy,
            quad_bounds,
            profile,
            None,
        )
    }
    /// As `new_authenticated_with_envelope_and_profile`, with per-table row capacities
    /// (one per plan node, see `plan_closed::with_row_bounds`) committed in the plan hash.
    pub fn new_authenticated_with_envelope_profile_and_table_rows(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        policy: crate::envelope_policy::PolicyInput,
        quad_bounds: Option<&[u32]>,
        profile: OpeningProfile,
        table_rows: Option<&[u32]>,
    ) -> Result<Self, Error> {
        if profile.ecdsa_bounds().is_some() {
            return Err(Error::Invalid("use Request::new_ecdsa".into()));
        }
        let envelope = crate::envelope_policy::derive_for(&policy, profile)?.into();
        let mut request = Self::new_inner_with_profile(
            stored,
            bounds,
            key,
            Some(Authorization::Envelope(envelope)),
            quad_bounds,
            profile,
            table_rows,
        )?;
        request.envelope_policy = Some(policy);
        Ok(request)
    }
    fn new_inner(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        envelope: Option<crate::statement::EnvelopeInputs>,
        quad_bounds: Option<&[u32]>,
    ) -> Result<Self, Error> {
        Self::new_inner_with_profile(
            stored,
            bounds,
            key,
            envelope.map(Authorization::Envelope),
            quad_bounds,
            OpeningProfile::default(),
            None,
        )
    }
    fn new_inner_with_profile(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        authorization: Option<Authorization>,
        quad_bounds: Option<&[u32]>,
        opening_profile: OpeningProfile,
        table_rows: Option<&[u32]>,
    ) -> Result<Self, Error> {
        if key.is_empty() {
            return Err(Error::Invalid("verification key".into()));
        }
        let (envelope, pq_policy) = match authorization {
            Some(Authorization::PostQuantum(policy)) => {
                if matches!(
                    opening_profile,
                    OpeningProfile::Indexed { .. } | OpeningProfile::EcdsaRdfc2019(_)
                ) {
                    return Err(Error::Invalid("credential suite mismatch".into()));
                }
                (Some(policy.inputs()?), Some(policy))
            }
            Some(Authorization::Envelope(envelope)) => (Some(envelope), None),
            None => (None, None),
        };
        let issuer_suite = pq_policy.as_ref().map(|p| p.suite).unwrap_or_default();
        let envelope_features = envelope
            .as_ref()
            .map(EnvelopeFeatures::from_policy)
            .unwrap_or_default();
        let shape = |commitment| {
            shaped_plan(
                stored.query(),
                bounds,
                opening_profile,
                envelope_features,
                quad_bounds,
                table_rows,
                commitment,
            )
            .map(|plan| plan.with_issuer_suite(issuer_suite))
        };
        let mut plan = shape(CommitmentHash::Sha256)?;
        let credential_quad_bounds = plan.credential_quad_bounds();
        let requirements = stored.requirements();
        if stored.base_iri().is_some() {
            return Err(Error::Excluded("external base IRI".into()));
        }
        if requirements.mode() != EvaluationMode::ExactBounded {
            return Err(Error::Unsupported("evaluation mode".into()));
        }
        if envelope.is_some() {
            let suite = if issuer_suite.post_quantum() {
                format!("urn:sparq:cryptosuite:{}", issuer_suite.name())
            } else {
                opening_profile.suite().to_owned()
            };
            if requirements.source_evidence() != SourceEvidence::IssuerAuthenticated
                || !requirements
                    .accepted_suites()
                    .iter()
                    .any(|s| s.as_str() == suite)
            {
                return Err(Error::Unsupported(
                    "authenticated credential suite policy".into(),
                ));
            }
        } else if requirements.source_evidence() != SourceEvidence::None {
            return Err(Error::Unsupported("credential suite opening".into()));
        }
        if let Some(policy) = &envelope {
            policy.validate()?;
            if policy.holder_required != (requirements.holder() == HolderPolicy::Required)
                || policy.status_required != (requirements.status() == StatusPolicy::Required)
            {
                return Err(Error::Invalid("request and envelope policy".into()));
            }
        } else if requirements.status() != StatusPolicy::NotRequested {
            return Err(Error::Unsupported("credential status envelope".into()));
        } else if requirements.holder() != HolderPolicy::BearerAccepted {
            return Err(Error::Unsupported("holder envelope".into()));
        }
        if requirements.assembly() != DatasetAssembly::UnionDefaultGraph {
            return Err(Error::Unsupported("dataset assembly".into()));
        }
        if requirements.query_profile().dialect.as_str() != DIALECT
            || requirements.query_profile().fragment.as_str() != PROFILE
            || requirements
                .accepted_mappings()
                .iter()
                .all(|p| p.as_str() != PROFILE)
            || requirements
                .accepted_linking()
                .iter()
                .all(|p| p.as_str() != PROFILE)
        {
            return Err(Error::Unsupported(
                "query mapping and linking profile".into(),
            ));
        }
        let expected = match plan.form() {
            ResultForm::Select => (QueryForm::Select, ResultContract::SelectSequence),
            ResultForm::Ask => (QueryForm::Ask, ResultContract::AskBoolean),
            ResultForm::Construct => (QueryForm::Construct, ResultContract::GraphRdfc10),
        };
        if stored.form() != expected.0 || requirements.contract() != expected.1 {
            return Err(Error::Invalid("query form and result contract".into()));
        }
        // The verifier's descriptor names the plan hash, which fixes the commitment
        // hash. SHA-256 is tried first, so earlier requests are reconstructed unchanged.
        if requirements.methods() != [descriptor(&plan, &key)?] {
            if issuer_suite.post_quantum() {
                return Err(Error::Invalid("method descriptor".into()));
            }
            plan = shape(CommitmentHash::Poseidon2)
                .ok()
                .filter(|p| descriptor(p, &key).is_ok_and(|d| requirements.methods() == [d]))
                .ok_or_else(|| Error::Invalid("method descriptor".into()))?;
        }
        let mut request = Self {
            stored,
            bounds,
            key,
            digest: [0; 32],
            canonical_rdf: String::new(),
            envelope,
            envelope_policy: None,
            pq_policy,
            credential_quad_bounds,
            table_row_bounds: table_rows.map(<[u32]>::to_vec),
            opening_profile,
            envelope_features,
            commitment_hash: plan.commitment_hash(),
            signature_mode: if issuer_suite == IssuerSuite::MlDsa44 {
                SignatureMode::Revealed
            } else {
                SignatureMode::Hidden
            },
            issuer_policy: IssuerPolicy::Listed,
            issuer_evidence_len: None,
            #[cfg(not(target_arch = "wasm32"))]
            ecdsa_members: Vec::new(),
        };
        request.bind_canonical_request(&plan)?;
        Ok(request)
    }
    /// Select the verifier's signature mode and bind it to the request digest.
    /// The plan and key are shared by both modes.
    pub fn with_signature_mode(mut self, mode: SignatureMode) -> Result<Self, Error> {
        if self.signature_mode != mode {
            if self.pq_policy.is_some() {
                return Err(Error::Invalid("issuer suite fixes signature mode".into()));
            }
            if self.issuer_policy == IssuerPolicy::Open {
                return Err(Error::Invalid(
                    "open issuers require revealed signatures".into(),
                ));
            }
            if self.issuer_policy == IssuerPolicy::Listed {
                self.envelope_inputs()?;
            }
            if mode == SignatureMode::Revealed && !self.names_issuers() {
                return Err(Error::Invalid(
                    "revealed signatures require the listed issuers".into(),
                ));
            }
            self.signature_mode = mode;
            self.bind_canonical_request(&self.plan()?)?;
        }
        Ok(self)
    }
    /// An issuer root alone cannot supply the issuer of a revealed record.
    fn names_issuers(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if !self.ecdsa_members.is_empty() {
            return true;
        }
        self.envelope_policy.is_some()
    }
    fn bind_canonical_request(&mut self, plan: &Plan) -> Result<(), Error> {
        self.canonical_rdf = canonical_request(self, plan)?;
        self.digest = Sha256::digest(self.canonical_rdf.as_bytes()).into();
        Ok(())
    }
    pub fn signature_mode(&self) -> SignatureMode {
        self.signature_mode
    }
    /// The Merkle suite selected by the verifier, defaulting to Schnorr.
    pub fn issuer_suite(&self) -> IssuerSuite {
        self.pq_policy.as_ref().map(|p| p.suite).unwrap_or_default()
    }
    pub(crate) fn pq_policy(&self) -> Result<&PqPolicy, Error> {
        self.pq_policy
            .as_ref()
            .ok_or_else(|| Error::Invalid("credential suite mismatch".into()))
    }
    /// Check the fixed disclosure mode and the native ML-DSA evidence before
    /// rebuilding the proof's public inputs. Hash-based signatures stay private.
    pub fn revealed_inputs_pq(
        &self,
        presentation: &credential_pq::Presentation,
    ) -> Result<Option<crate::statement::RevealedInputs>, Error> {
        let policy = self.pq_policy()?;
        let signatures = &presentation.revealed_signatures;
        self.check_signature_disclosure(presentation.signature_mode, signatures.len())?;
        match policy.suite {
            IssuerSuite::HashBased => Ok(None),
            IssuerSuite::MlDsa44 => {
                credential_pq::verify_released(signatures, &policy.members).map(Some)
            }
            IssuerSuite::Schnorr => Err(Error::Invalid("credential suite mismatch".into())),
        }
    }
    /// Collect ordered issuer signatures for the presentation in revealed mode.
    pub fn disclosed_signatures(
        &self,
        credentials: &[crate::credential::Credential],
    ) -> Result<Vec<crate::statement::RevealedSignature>, Error> {
        if self.pq_policy.is_some() {
            return Err(Error::Invalid("credential suite mismatch".into()));
        }
        match self.signature_mode {
            SignatureMode::Hidden => Ok(Vec::new()),
            SignatureMode::Revealed => {
                self.check_revealed_count(credentials.len())?;
                crate::indexed::check_admission(&self.plan()?, credentials)?;
                crate::credential::distinct_credentials(credentials)?;
                crate::statement::RevealedSignature::collect(credentials, &self.issuer_policy)
            }
        }
    }
    /// Check the presentation's mode against this request and verify the disclosed
    /// signatures before reconstructing public inputs. Each record's issuer and
    /// key come from the policy entry with its verification method or, under open
    /// issuers, from the record. The proof checks that every credential slot has
    /// exactly these messages, keys, verification methods and issuers.
    pub fn revealed_inputs(
        &self,
        presentation: &crate::presentation::Presentation,
    ) -> Result<Option<crate::statement::RevealedInputs>, Error> {
        if self.pq_policy.is_some() {
            return Err(Error::Invalid("credential suite mismatch".into()));
        }
        self.require_issuer_evidence()?;
        let signatures = &presentation.revealed_signatures;
        self.check_signature_disclosure(presentation.signature_mode, signatures.len())?;
        if self.signature_mode == SignatureMode::Hidden {
            return Ok(None);
        }
        let policy = self
            .envelope_policy
            .as_ref()
            .ok_or_else(|| Error::Invalid("issuer policy".into()))?;
        crate::statement::RevealedInputs::verify_for_profile(
            self.opening_profile,
            signatures,
            &self.issuer_policy,
            &policy.trust_members,
        )
        .map(Some)
    }
    /// Check presentation mode and slot limits before decoding signature evidence.
    pub fn check_signature_disclosure(&self, mode: u8, count: usize) -> Result<(), Error> {
        if mode != self.signature_mode.word() {
            return Err(match self.signature_mode {
                SignatureMode::Hidden => Error::Unsupported("hidden suite signature mode".into()),
                SignatureMode::Revealed => {
                    let received = if mode == SignatureMode::Hidden.word() {
                        "hidden"
                    } else {
                        "unknown"
                    };
                    Error::Invalid(format!(
                        "signature mode mismatch: expected revealed (0), received {received} ({mode})"
                    ))
                }
            });
        }
        if self.signature_mode == SignatureMode::Hidden && count != 0 {
            return Err(Error::Invalid("hidden mode has revealed signatures".into()));
        }
        self.check_revealed_count(count)
    }
    fn check_revealed_count(&self, count: usize) -> Result<(), Error> {
        if count > self.bounds.credentials as usize {
            return Err(Error::Capacity("revealed credential count".into()));
        }
        Ok(())
    }
    pub fn issuer_root(&self) -> Result<[u8; 32], Error> {
        Ok(self.envelope_inputs()?.issuer_root)
    }
    fn require_issuer_evidence(&self) -> Result<(), Error> {
        if self.issuer_policy != IssuerPolicy::Listed && self.issuer_evidence_len.is_none() {
            return Err(Error::Invalid("missing issuer evidence".into()));
        }
        Ok(())
    }
    /// Single trusted seam for envelope public-input derivation.
    pub fn envelope_inputs(&self) -> Result<crate::statement::EnvelopeInputs, Error> {
        self.require_issuer_evidence()?;
        let policy = if let Some(input) = &self.envelope_policy {
            if self.issuer_policy == IssuerPolicy::Open && input.trust_members.is_empty() {
                // No active slot can use this root: revealed_count is bound to zero.
                envelope_policy::derive_with_root(input, crate::statement::number(1), 0)?.into()
            } else {
                envelope_policy::derive_for(input, self.opening_profile)?.into()
            }
        } else {
            self.envelope
                .clone()
                .ok_or_else(|| Error::Unsupported("authenticated issuer policy required".into()))?
        };
        self.envelope_features.check(&policy)?;
        Ok(policy)
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn envelope_policy(&self) -> Option<&crate::envelope_policy::PolicyInput> {
        self.envelope_policy.as_ref()
    }
    pub fn stored(&self) -> &StoredRequest {
        &self.stored
    }
    pub fn bounds(&self) -> Bounds {
        self.bounds
    }
    pub fn envelope_features(&self) -> EnvelopeFeatures {
        self.envelope_features
    }
    pub fn opening_profile(&self) -> OpeningProfile {
        self.opening_profile
    }
    pub fn commitment_hash(&self) -> CommitmentHash {
        self.commitment_hash
    }
    pub fn key(&self) -> &[u8] {
        &self.key
    }
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
    /// Normative digest input: RDFC canonical N-Quads of this method's request.
    pub fn canonical_rdf(&self) -> &str {
        &self.canonical_rdf
    }
    /// Rebuild the trusted plan and credential limits from this stored request.
    pub fn plan(&self) -> Result<Plan, Error> {
        shaped_plan(
            self.stored.query(),
            self.bounds,
            self.opening_profile,
            self.envelope_features,
            Some(&self.credential_quad_bounds),
            self.table_row_bounds.as_deref(),
            self.commitment_hash,
        )
        .map(|plan| plan.with_issuer_suite(self.issuer_suite()))
    }
    /// Per-table row capacities stored with the request, if any.
    pub fn table_row_bounds(&self) -> Option<&[u32]> {
        self.table_row_bounds.as_deref()
    }
}

fn canonical_request(request: &Request, plan: &Plan) -> Result<String, Error> {
    let stored = &request.stored;
    let b = request.bounds;
    let mut rdf = String::new();
    let mut triple = |subject: &str, predicate: &str, object: String| {
        rdf.push_str(&format!("{subject} <{predicate}> {object} .\n"));
    };
    let literal = |s: &str| Literal::new_simple_literal(s).to_string();
    let integer = |n: u32| {
        Literal::new_typed_literal(
            n.to_string(),
            NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#nonNegativeInteger"),
        )
        .to_string()
    };
    let bytes = |value: &[u8]| {
        Literal::new_typed_literal(
            format!("u{}", URL_SAFE_NO_PAD.encode(value)),
            NamedNode::new_unchecked("https://w3id.org/security#multibase"),
        )
        .to_string()
    };
    triple(
        "_:r",
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
        format!("<{VCQ}QueryRequest>"),
    );
    triple("_:r", &format!("{VCQ}query"), literal(stored.query()));
    triple("_:r", &format!("{VCQ}proofMethod"), "_:m".into());
    triple(
        "_:m",
        &format!("{VCQ}method"),
        format!("<{}>", method(plan.opening_profile())),
    );
    triple("_:m", &format!("{VCQ}verificationKey"), bytes(&request.key));
    // The local structural encoding is an explicitly named method parameter,
    // never substituted for the request's RDF canonicalization.
    let mut parameters = serde_json::json!({
        "bounds": {"credentials":b.credentials, "quadsPerCredential":b.quads_per_credential,"rowsPerTable":b.rows_per_table},
        "planHash": URL_SAFE_NO_PAD.encode(plan.hash()), "profile":PROFILE,
        "credentialQuadBounds":plan.credential_quad_bounds(),
        "openingProfile":plan.opening_profile().name(),
        "envelopeFeatures":plan.envelope_features().mask(),
        "storedRequestEncoding":sparq_query_protocol::LOCAL_ENCODING_PROFILE,
        "storedRequest":URL_SAFE_NO_PAD.encode(sparq_query_protocol::encode_stored_request(stored)),
    });
    if let OpeningProfile::Indexed { run, .. } = plan.opening_profile() {
        parameters["bounds"]["openedRun"] = serde_json::json!(run);
        parameters["suite"] = serde_json::json!(INDEXED_SUITE);
    } else if let Some(bytes) = plan.opening_profile().ecdsa_bounds() {
        parameters["bounds"]["documentBytes"] = serde_json::json!(bytes.document_bytes);
        parameters["bounds"]["configBytes"] = serde_json::json!(bytes.config_bytes);
    }
    match &request.issuer_policy {
        IssuerPolicy::Listed => {}
        IssuerPolicy::TrustList { url, sha256 } => {
            parameters["issuerPolicy"] = serde_json::json!("trustList");
            parameters["trustListUrl"] = serde_json::json!(url.as_str());
            parameters["trustListDigest"] = serde_json::json!(URL_SAFE_NO_PAD.encode(sha256));
        }
        IssuerPolicy::Open => parameters["issuerPolicy"] = serde_json::json!("open"),
    }
    if plan.issuer_suite().post_quantum() {
        parameters["issuerSuite"] = serde_json::json!(plan.issuer_suite().name());
    }
    // Omission is the canonical encoding of the registered SHA-256 commitment.
    if plan.commitment_hash() != CommitmentHash::Sha256 {
        parameters["commitmentHash"] = serde_json::json!(plan.commitment_hash().name());
    }
    // Omission is the canonical encoding of the original hidden mode.
    if request.signature_mode == SignatureMode::Revealed {
        parameters["signatureMode"] = serde_json::json!("revealed");
    }
    if let Some(rows) = &request.table_row_bounds {
        parameters["tableRowBounds"] = serde_json::json!(rows);
    }
    if let Some(policy) = &request.envelope {
        parameters["issuerRoot"] = serde_json::json!(URL_SAFE_NO_PAD.encode(policy.issuer_root));
        parameters["envelope"] = serde_json::json!(policy
            .words()?
            .iter()
            .map(|w| URL_SAFE_NO_PAD.encode(w))
            .collect::<Vec<_>>());
    }
    // This parameter schema contains only strings and bounded integers. Sort
    // both objects explicitly for its canonical RDF JSON lexical form.
    parameters["bounds"].as_object_mut().unwrap().sort_keys();
    parameters.as_object_mut().unwrap().sort_keys();
    triple(
        "_:m",
        &format!("{VCQ}parameters"),
        Literal::new_typed_literal(
            parameters.to_string(),
            NamedNode::new_unchecked("http://www.w3.org/1999/02/22-rdf-syntax-ns#JSON"),
        )
        .to_string(),
    );
    let resources = stored.requirements().resources();
    triple(
        "_:r",
        &format!("{VCQ}maxPresentationBytes"),
        integer(resources.presentation_bytes()),
    );
    triple(
        "_:r",
        &format!("{VCQ}maxResultSize"),
        integer(resources.released_rows()),
    );
    triple(
        "_:r",
        "https://w3id.org/security#challenge",
        literal(&format!(
            "u{}",
            URL_SAFE_NO_PAD.encode(stored.challenge().as_bytes())
        )),
    );
    triple(
        "_:r",
        "https://w3id.org/security#domain",
        literal(stored.audience().as_str()),
    );
    for (name, seconds) in [
        ("validFrom", stored.not_before()),
        ("validUntil", stored.not_after()),
    ] {
        let date = i64::try_from(seconds)
            .ok()
            .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
            .ok_or_else(|| Error::Invalid("request validity date".into()))?;
        triple(
            "_:r",
            &format!("https://www.w3.org/2018/credentials#{name}"),
            Literal::new_typed_literal(
                date.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#dateTime"),
            )
            .to_string(),
        );
    }
    if let Some(anchor) = stored.requirements().anchor() {
        triple(
            "_:r",
            &format!("{VCQ}inputCommitment"),
            bytes(anchor.as_bytes()),
        );
    }
    sparq_canon::canonicalize_nquads(&rdf).map_err(|e| Error::Invalid(format!("request RDF: {e}")))
}
