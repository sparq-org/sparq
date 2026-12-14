//! The native compiler admits a single descriptor. Bind the complete outer
//! request as the inner challenge so every other offer is covered as well.
use super::*;
use oxrdf::NamedNode;
use sparq_query_protocol as protocol;
use sparq_zk::sig;
use sparq_zk_query::{
    Error,
    answer::Answer as NativeAnswer,
    capacity::{Bounds, OpeningProfile},
    credential::SuiteEncoder,
    envelope_policy::{PolicyInput, TrustMember},
    method::{Compiler, Presentation},
    plan::ResultForm,
    request::{self, SignatureMode},
    statement::RevealedSignature,
};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Circuit<'a> {
    compiler: &'a Compiler,
    bounds: Bounds,
    opening: OpeningProfile,
    descriptor: protocol::MethodDescriptor,
    query: String,
    form: ResultForm,
    key: Vec<u8>,
    mode: SignatureMode,
}

fn refusal(e: Error) -> Rejection {
    match e {
        Error::Capacity(_) | Error::EvaluationCapacity => Rejection::Capacity,
        Error::Infrastructure(_) => Rejection::BackendUnavailable,
        Error::Unsupported(_) | Error::Excluded(_) | Error::Parse(_) => Rejection::UnsupportedQuery,
        Error::DuplicateCredential => Rejection::Credential,
        Error::RowBucketsNotAllowed => Rejection::Pin,
        Error::Invalid(_) | Error::Protocol(_) => Rejection::InvalidProof,
    }
}

impl<'a> Circuit<'a> {
    /// Independently compile the key using the holder's configured bucket policy.
    pub fn prepare(
        compiler: &'a Compiler,
        query: &str,
        bounds: Bounds,
        mode: SignatureMode,
    ) -> Outcome<Self> {
        Self::prepare_with_profile(compiler, query, bounds, mode, OpeningProfile::default())
    }

    /// The indexed suite has a separate method offer, credential set and key.
    pub fn prepare_with_profile(
        compiler: &'a Compiler,
        query: &str,
        bounds: Bounds,
        mode: SignatureMode,
        opening: OpeningProfile,
    ) -> Outcome<Self> {
        let prepared = compiler
            .prepare_with_opening_profile(query, bounds, None, opening)
            .map_err(refusal)?;
        Ok(Self {
            compiler,
            bounds,
            opening,
            descriptor: prepared.descriptor,
            query: query.into(),
            form: prepared.plan.form(),
            key: prepared.verification_key,
            mode,
        })
    }

    fn inner(&self, req: &Request, digest: Digest) -> Outcome<request::Request> {
        use protocol::*;
        if req.query != self.query {
            return Err(Rejection::Pin);
        }
        let (form, contract) = match self.form {
            ResultForm::Select => (QueryForm::Select, ResultContract::SelectSequence),
            ResultForm::Ask => (QueryForm::Ask, ResultContract::AskBoolean),
        };
        let id = |s: &str| Identifier::new(s).map_err(|_| Rejection::InvalidRequest);
        let profile = id(request::PROFILE)?;
        let requirements = QueryRequirements::new(RequirementsSpec {
            contract,
            mode: EvaluationMode::ExactBounded,
            authority: if req.commitment.is_some() {
                ScopeAuthority::VerifierAgreedAnchor
            } else {
                ScopeAuthority::HolderDeclared
            },
            anchor: req
                .commitment
                .map(Digest32::new)
                .transpose()
                .map_err(|_| Rejection::Commitment)?,
            source_evidence: Some(SourceEvidence::IssuerAuthenticated),
            status: Some(StatusPolicy::NotRequested),
            holder: Some(HolderPolicy::BearerAccepted),
            assembly: DatasetAssembly::UnionDefaultGraph,
            query_profile: QueryProfile {
                dialect: id(request::DIALECT)?,
                fragment: profile.clone(),
            },
            accepted_suites: vec![id(self.opening.suite())?],
            accepted_mappings: vec![profile.clone()],
            accepted_linking: vec![profile],
            resources: ResourceBounds::new(req.max_result_size, req.max_presentation_bytes)
                .map_err(|_| Rejection::InvalidRequest)?,
            methods: vec![self.descriptor.clone()],
        })
        .map_err(|_| Rejection::InvalidRequest)?;
        let stored = StoredRequest::new(StoredRequestSpec {
            requirements,
            query: req.query.clone(),
            form,
            challenge: Challenge32::new(digest).map_err(|_| Rejection::Challenge)?,
            audience: id(&req.audience)?,
            not_before: req.valid_from,
            not_after: req.valid_until,
            base_iri: None,
            describe_policy: None,
        })
        .map_err(|_| Rejection::InvalidRequest)?;
        let mut policy = PolicyInput::default();
        for k in &req.keys {
            let indexed = matches!(self.opening, OpeningProfile::Indexed { .. });
            if let (true, Key::IndexedSchnorr(key)) | (false, Key::Schnorr(key)) = (indexed, &k.key)
            {
                policy.trust_members.push(TrustMember {
                    issuer: NamedNode::new(&k.issuer).map_err(|_| Rejection::Issuer)?,
                    verification_method: NamedNode::new(&k.verification_method)
                        .map_err(|_| Rejection::Issuer)?,
                    key: *key,
                });
            }
        }
        request::Request::new_authenticated_with_envelope_and_profile(
            stored,
            self.bounds,
            self.key.clone(),
            policy,
            None,
            self.opening,
        )
        .and_then(|r| r.with_signature_mode(self.mode))
        .map_err(refusal)
    }
}

// The inner API consumes the derived challenge for this invocation. The outer
// verifier owns the durable, cross-method check on the original challenge.
struct InnerChallenge(Digest, AtomicBool);
impl ChallengeStore for InnerChallenge {
    fn consume(&self, c: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
        if c.as_bytes() != &self.0 {
            return Err(ChallengeStoreError::new("wrong inner challenge"));
        }
        Ok(if self.1.swap(true, Ordering::SeqCst) {
            ChallengeOutcome::AlreadyConsumed
        } else {
            ChallengeOutcome::Fresh
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    proof: String,
    signatures: Vec<(String, Digest, String)>,
}

impl ProofMethod for Circuit<'_> {
    fn declaration(&self) -> Declaration {
        let (mode, disclosure) = match self.mode {
            SignatureMode::Hidden => (Mode::Hidden, Disclosure::OnlyResult),
            SignatureMode::Revealed => (Mode::Revealed, Disclosure::Signatures),
        };
        // One identifier per profile, shared with the request descriptor and
        // the request's canonical RDF.
        let iri = request::method(self.opening);
        let suite = match self.opening {
            OpeningProfile::Indexed { .. } => sparq_merkle_suite::indexed::NAME,
            _ => sparq_merkle_suite::poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
        };
        Declaration {
            iri,
            result_kind: ResultKind::Exact,
            profile: QueryProfile::CredentialGraphs,
            verification_key: self.key.clone(),
            suite,
            mode,
            disclosure,
            parameters: BTreeMap::from([
                ("backend", self.descriptor.backend().as_str().to_owned()),
                (
                    "planAndBounds",
                    multibase(self.descriptor.parameter_digest().as_bytes()),
                ),
            ]),
        }
    }

    fn make_evidence(
        &self,
        req: &Request,
        digest: Digest,
        wallet: &Wallet,
        salt: Digest,
        now: &dyn Fn() -> u64,
    ) -> Outcome<Evidence> {
        let inner = self.inner(req, digest)?;
        let credentials = match self.opening {
            OpeningProfile::Indexed { .. } => &wallet.indexed,
            _ => &wallet.circuit,
        };
        let p = self
            .compiler
            .prove(&inner, credentials, &[], &SuiteEncoder, salt, now)
            .map_err(refusal)?;
        let result = match p.result {
            NativeAnswer::Ask(v) => Answer::Ask(v),
            NativeAnswer::Select { variables, rows } => Answer::Select {
                variables,
                rows: rows
                    .into_iter()
                    .map(|row| row.into_iter().map(|t| t.map(|v| v.to_string())).collect())
                    .collect(),
            },
        };
        let frame = Frame {
            proof: multibase(&p.proof),
            signatures: p
                .revealed_signatures
                .iter()
                .map(|s| {
                    (
                        sig::public_key_to_hex(&s.key),
                        s.message,
                        sig::signature_to_hex(&s.signature),
                    )
                })
                .collect(),
        };
        Ok(Evidence {
            result,
            commitment: p.input_commitment,
            proof: serde_json::to_vec(&frame).map_err(|_| Rejection::Malformed)?,
        })
    }

    fn check_evidence(
        &self,
        req: &Request,
        p: &AnswerPresentation,
        proof: &[u8],
        now: &dyn Fn() -> u64,
    ) -> Outcome<()> {
        let inner = self.inner(req, p.request_digest)?;
        let frame: Frame = serde_json::from_slice(proof).map_err(|_| Rejection::Malformed)?;
        let revealed_signatures = frame
            .signatures
            .into_iter()
            .map(|(k, message, s)| {
                Ok(RevealedSignature {
                    key: sig::public_key_from_hex(&k).ok_or(Rejection::InvalidProof)?,
                    message,
                    signature: sig::signature_from_hex(&s).ok_or(Rejection::InvalidProof)?,
                })
            })
            .collect::<Outcome<_>>()?;
        let result = match &p.result {
            Answer::Ask(v) => NativeAnswer::Ask(*v),
            Answer::Select { variables, rows } => NativeAnswer::Select {
                variables: variables.clone(),
                rows: rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|t| {
                                t.as_ref()
                                    .map(|v| v.parse().map_err(|_| Rejection::ResultForm))
                                    .transpose()
                            })
                            .collect()
                    })
                    .collect::<Outcome<_>>()?,
            },
        };
        let native = Presentation {
            request_digest: inner.digest(),
            input_commitment: p.commitment,
            signature_mode: self.mode.word(),
            revealed_signatures,
            result,
            proof: decode(&frame.proof)?,
        };
        self.compiler
            .verify(
                &inner,
                &native,
                &SuiteEncoder,
                inner.stored().audience(),
                &InnerChallenge(p.request_digest, AtomicBool::new(false)),
                now,
            )
            .map_err(refusal)?;
        Ok(())
    }
}
