//! Verifier-stored query and issuer policy for the research suite profile.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use oxrdf::{Literal, NamedNode};
use sha2::{Digest, Sha256};
use sparq_query_protocol::{
    ArtifactIdentity, DatasetAssembly, Digest32, EvaluationMode, HolderPolicy, Identifier,
    MethodDescriptor, QueryForm, ResultContract, SourceEvidence, StatusPolicy, StoredRequest,
};

use crate::{
    capacity::{Bounds, OpeningProfile},
    coverage::Coverage,
    lower::lower,
    plan::{EnvelopeFeatures, Plan, ResultForm},
    Error,
};

pub const METHOD: &str = "urn:sparq:vcq:method:noir-query:v1";
pub const DIALECT: &str = "urn:sparq:sparql11";
pub const PROFILE: &str = "urn:sparq:vcq:noir-query:poseidon2-cells:v1";
pub const SUITE: &str = "urn:sparq:cryptosuite:schnorr-poseidon2-merkle-2026";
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

/// Immutable verifier request. No field is obtained from the presentation.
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
    credential_quad_bounds: Vec<u32>,
    coverage: Option<Coverage>,
    table_row_bounds: Option<Vec<u32>>,
    opening_profile: OpeningProfile,
    envelope_features: EnvelopeFeatures,
    signature_mode: SignatureMode,
}

/// The one trusted plan reconstruction shared by request construction and `Request::plan`.
pub(crate) fn shaped_plan(
    query: &str,
    bounds: Bounds,
    profile: OpeningProfile,
    features: EnvelopeFeatures,
    quad_bounds: Option<&[u32]>,
    table_rows: Option<&[u32]>,
) -> Result<Plan, Error> {
    let mut plan = lower(query, bounds)?
        .with_opening_profile(profile)
        .with_envelope_features(features);
    if let Some(rows) = table_rows {
        plan = crate::plan_closed::with_row_bounds(plan, bounds, rows)?;
    }
    if let Some(quad_bounds) = quad_bounds {
        plan = plan.with_credential_quad_bounds(quad_bounds)?;
    }
    Ok(plan)
}

pub fn descriptor(plan: &Plan, key: &[u8]) -> Result<MethodDescriptor, Error> {
    let mut parameters = plan.hash().to_vec();
    let b = plan.bounds();
    for n in [b.credentials, b.quads_per_credential, b.rows_per_table]
        .into_iter()
        .chain(plan.credential_quad_bounds())
    {
        parameters.extend(n.to_be_bytes());
    }
    MethodDescriptor::new(
        Identifier::new(METHOD).map_err(Error::Protocol)?,
        1,
        Identifier::new(PROFILE).map_err(Error::Protocol)?,
        Digest32::new(Sha256::digest(parameters).into()).map_err(Error::Protocol)?,
        ArtifactIdentity::VerificationKey {
            vk_digest: Digest32::new(Sha256::digest(key).into()).map_err(Error::Protocol)?,
        },
        Identifier::new(BACKEND).map_err(Error::Protocol)?,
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
        let envelope = crate::envelope_policy::derive(&policy)?.into();
        let mut request = Self::new_inner(stored, bounds, key, Some(envelope), quad_bounds)?;
        request.envelope_policy = Some(policy);
        Ok(request)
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
        crate::credential::field(issuer_root)?;
        Self::new_inner_with_profile(
            stored,
            bounds,
            key,
            Some(crate::statement::EnvelopeInputs::issuer_only(issuer_root)),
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
        let envelope = crate::envelope_policy::derive(&policy)?.into();
        let mut request = Self::new_inner_with_profile(
            stored,
            bounds,
            key,
            Some(envelope),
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
            envelope,
            quad_bounds,
            OpeningProfile::default(),
            None,
        )
    }
    fn new_inner_with_profile(
        stored: StoredRequest,
        bounds: Bounds,
        key: Vec<u8>,
        envelope: Option<crate::statement::EnvelopeInputs>,
        quad_bounds: Option<&[u32]>,
        opening_profile: OpeningProfile,
        table_rows: Option<&[u32]>,
    ) -> Result<Self, Error> {
        if key.is_empty() {
            return Err(Error::Invalid("verification key".into()));
        }
        if stored.coverage_digest().is_some() {
            return Err(Error::Invalid("coverage credential required".into()));
        }
        let envelope_features = envelope
            .as_ref()
            .map(EnvelopeFeatures::from_policy)
            .unwrap_or_default();
        let plan = shaped_plan(
            stored.query(),
            bounds,
            opening_profile,
            envelope_features,
            quad_bounds,
            table_rows,
        )?;
        let credential_quad_bounds = plan.credential_quad_bounds();
        let requirements = stored.requirements();
        if stored.base_iri().is_some() {
            return Err(Error::Excluded("external base IRI".into()));
        }
        if requirements.mode() != EvaluationMode::ExactBounded {
            return Err(Error::Unsupported("evaluation mode".into()));
        }
        if envelope.is_some() {
            if requirements.source_evidence() != SourceEvidence::IssuerAuthenticated
                || !requirements
                    .accepted_suites()
                    .iter()
                    .any(|s| s.as_str() == SUITE)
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
        };
        if stored.form() != expected.0 || requirements.contract() != expected.1 {
            return Err(Error::Invalid("query form and result contract".into()));
        }
        if requirements.methods() != [descriptor(&plan, &key)?] {
            return Err(Error::Invalid("method descriptor".into()));
        }
        let mut request = Self {
            stored,
            bounds,
            key,
            digest: [0; 32],
            canonical_rdf: String::new(),
            envelope,
            envelope_policy: None,
            credential_quad_bounds,
            coverage: None,
            table_row_bounds: table_rows.map(<[u32]>::to_vec),
            opening_profile,
            envelope_features,
            signature_mode: SignatureMode::Hidden,
        };
        request.bind_canonical_request(&plan)?;
        Ok(request)
    }
    /// Select the verifier's signature mode and bind it to the request digest.
    /// The plan and key are shared by both modes.
    pub fn with_signature_mode(mut self, mode: SignatureMode) -> Result<Self, Error> {
        if self.signature_mode != mode {
            self.envelope_inputs()?;
            self.signature_mode = mode;
            self.bind_canonical_request(&self.plan()?)?;
        }
        Ok(self)
    }
    fn bind_canonical_request(&mut self, plan: &Plan) -> Result<(), Error> {
        self.canonical_rdf = canonical_request(self, plan)?;
        self.digest = Sha256::digest(self.canonical_rdf.as_bytes()).into();
        Ok(())
    }
    pub fn signature_mode(&self) -> SignatureMode {
        self.signature_mode
    }
    /// Collect ordered issuer signatures for the presentation in revealed mode.
    pub fn disclosed_signatures(
        &self,
        credentials: &[crate::credential::Credential],
    ) -> Result<Vec<crate::statement::RevealedSignature>, Error> {
        match self.signature_mode {
            SignatureMode::Hidden => Ok(Vec::new()),
            SignatureMode::Revealed => {
                self.check_revealed_count(credentials.len())?;
                crate::statement::RevealedSignature::collect(credentials)
            }
        }
    }
    /// Check the presentation's mode against this request and verify the disclosed
    /// signatures before reconstructing public inputs. The proof checks the full
    /// issuer, verification method and signer key against the stored issuer root.
    pub fn revealed_inputs(
        &self,
        presentation: &crate::presentation::Presentation,
    ) -> Result<Option<crate::statement::RevealedInputs>, Error> {
        let signatures = &presentation.revealed_signatures;
        self.check_signature_disclosure(presentation.signature_mode, signatures.len())?;
        if self.signature_mode == SignatureMode::Hidden {
            return Ok(None);
        }
        if let Some(policy) = &self.envelope_policy {
            for signature in signatures {
                if !policy
                    .trust_members
                    .iter()
                    .any(|member| member.key == signature.key)
                {
                    return Err(Error::Invalid("revealed issuer key is untrusted".into()));
                }
            }
        }
        crate::statement::RevealedInputs::verify(signatures).map(Some)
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
    /// Single trusted seam for envelope public-input derivation.
    pub fn envelope_inputs(&self) -> Result<crate::statement::EnvelopeInputs, Error> {
        let policy = if let Some(input) = &self.envelope_policy {
            crate::envelope_policy::derive(input)?.into()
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
    /// Binds verified coverage using the verifier's request creation time in Unix seconds.
    pub fn with_coverage(mut self, coverage: Coverage, issued_at: u64) -> Result<Self, Error> {
        coverage.check_valid_at(issued_at)?;
        let claims = coverage.claims();
        if self.stored.requirements().anchor() != Some(&claims.input_commitment) {
            return Err(Error::Invalid("coverage dataset commitment".into()));
        }
        if self.stored.not_before() < claims.as_of || self.stored.not_after() > claims.expires_at {
            return Err(Error::Invalid("coverage validity window".into()));
        }
        let plan = self.plan()?;
        self.stored = self
            .stored
            .with_coverage_digest(coverage.digest())
            .map_err(Error::Protocol)?;
        self.bind_canonical_request(&plan)?;
        self.coverage = Some(coverage);
        Ok(self)
    }
    /// Returns the verified coverage evidence stored with this request.
    pub fn coverage(&self) -> Option<&Coverage> {
        self.coverage.as_ref()
    }
    /// Checks the request's agreed dataset commitment, when present.
    pub fn check_dataset_agreement(&self, commitment: [u8; 32]) -> Result<(), Error> {
        if self
            .stored
            .requirements()
            .anchor()
            .is_some_and(|anchor| anchor.as_bytes() != &commitment)
        {
            return Err(Error::Invalid("dataset commitment agreement".into()));
        }
        Ok(())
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
        )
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
    triple("_:m", &format!("{VCQ}method"), format!("<{METHOD}>"));
    triple("_:m", &format!("{VCQ}verificationKey"), bytes(&request.key));
    // The local structural encoding is an explicitly named method parameter,
    // never substituted for the request's RDF canonicalization.
    let mut parameters = serde_json::json!({
        "bounds": {"credentials":b.credentials, "quadsPerCredential":b.quads_per_credential,"rowsPerTable":b.rows_per_table},
        "planHash": URL_SAFE_NO_PAD.encode(plan.hash()), "profile":PROFILE,
        "credentialQuadBounds":plan.credential_quad_bounds(),
        "openingProfile":plan.opening_profile().name(),
        "envelopeFeatures":plan.envelope_features().mask(),
        "storedRequestEncoding":sparq_query_protocol::stored_request_encoding_profile(stored),
        "storedRequest":URL_SAFE_NO_PAD.encode(sparq_query_protocol::encode_stored_request(stored)),
    });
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
    if let Some(digest) = stored.coverage_digest() {
        triple(
            "_:r",
            &format!("{VCQ}coverageDigest"),
            bytes(digest.as_bytes()),
        );
    }
    sparq_canon::canonicalize_nquads(&rdf).map_err(|e| Error::Invalid(format!("request RDF: {e}")))
}
