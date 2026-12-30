//! The native compiler admits a single descriptor. Bind the complete outer
//! request as the inner challenge so every other offer is covered as well.
use super::*;
use oxrdf::NamedNode;
use sparq_proved_evaluator_model::authenticated_rdf as auth;
use sparq_query_protocol as protocol;
use sparq_zk::sig;
use sparq_zk_query::{
    Error,
    answer::Answer as NativeAnswer,
    capacity::{Bounds, EcdsaBounds, OpeningProfile},
    credential::SuiteEncoder,
    ecdsa,
    envelope_policy::{PolicyInput, TrustMember},
    method::{Compiler, Presentation},
    plan::ResultForm,
    request::{self, SignatureMode},
    statement::{RecordIdentifiers, RevealedSignature},
};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Circuit<'a> {
    compiler: &'a Compiler,
    bounds: Bounds,
    descriptor: protocol::MethodDescriptor,
    query: String,
    form: ResultForm,
    key: Vec<u8>,
    mode: SignatureMode,
    profile: OpeningProfile,
    // The plan opens scans by index, which discloses more than the result.
    opened: bool,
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

    /// Select the complete W3C P-256 credential opening for this query key.
    pub fn prepare_ecdsa(
        compiler: &'a Compiler,
        query: &str,
        bounds: Bounds,
        mode: SignatureMode,
        bytes: EcdsaBounds,
    ) -> Outcome<Self> {
        Self::prepare_with_profile(
            compiler,
            query,
            bounds,
            mode,
            OpeningProfile::EcdsaRdfc2019(bytes),
        )
    }

    /// Compile the method offer for the selected credential suite and opening.
    ///
    /// A sorted range that checks object keys returns
    /// [`Rejection::IndexedRangeObjectKeys`] before compilation: the holder
    /// would otherwise spend the whole proof on evidence that the verifier may
    /// not accept. Ranges over a predicate alone are supported. A filter that
    /// stays outside the range repeats the same check for each row of its
    /// input and is not refused, so keep the row capacity small there.
    pub fn prepare_with_profile(
        compiler: &'a Compiler,
        query: &str,
        bounds: Bounds,
        mode: SignatureMode,
        profile: OpeningProfile,
    ) -> Outcome<Self> {
        query::parse(query)?;
        if matches!(
            profile,
            OpeningProfile::Indexed {
                presence: false,
                ..
            }
        ) {
            let plan = sparq_zk_query::lower::lower(query, bounds)
                .map_err(refusal)?
                .with_opening_profile(profile);
            if plan.ranges_check_object_keys() {
                return Err(Rejection::IndexedRangeObjectKeys);
            }
        }
        let prepared = compiler
            .prepare_with_opening_profile(query, bounds, None, profile)
            .map_err(refusal)?;
        Ok(Self {
            compiler,
            opened: prepared.plan.opens_scans_by_index(),
            bounds,
            descriptor: prepared.descriptor,
            query: query.into(),
            form: prepared.plan.form(),
            key: prepared.verification_key,
            mode,
            profile,
        })
    }

    fn inner(&self, req: &Request, digest: Digest) -> Outcome<request::Request> {
        use protocol::*;
        if req.query != self.query {
            return Err(Rejection::Pin);
        }
        let (form, contract) = match self.form {
            ResultForm::Construct => return Err(Rejection::UnsupportedQuery),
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
            accepted_suites: vec![id(self.profile.suite())?],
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
            // The inner window excludes its end; the request's includes it.
            not_after: req.valid_until.saturating_add(1),
            base_iri: None,
            describe_policy: None,
        })
        .map_err(|_| Rejection::InvalidRequest)?;
        if let Some(bytes) = self.profile.ecdsa_bounds() {
            let mut members = Vec::new();
            for k in &req.keys {
                if let Key::P256Rdfc(key) = &k.key {
                    members.push(ecdsa::TrustMember {
                        issuer: NamedNode::new(&k.issuer).map_err(|_| Rejection::Issuer)?,
                        verification_method: NamedNode::new(&k.verification_method)
                            .map_err(|_| Rejection::Issuer)?,
                        key: *key,
                    });
                }
            }
            return request::Request::new_ecdsa(
                stored,
                self.bounds,
                self.key.clone(),
                &members,
                bytes,
            )
            .and_then(|r| r.with_signature_mode(self.mode))
            .map_err(refusal);
        }
        let mut policy = PolicyInput::default();
        let indexed = matches!(self.profile, OpeningProfile::Indexed { .. });
        for k in &req.keys {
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
            self.profile,
        )
        .and_then(|r| r.with_signature_mode(self.mode))
        .map_err(refusal)
    }
}

// The wallet stores V5 transport RDF. Recover the Appendix A signing bytes
// and resolve the proof's method against the verifier's P-256 authorizations.
fn circuit_credential(c: &SignedCredential, keys: &[IssuerKey]) -> Outcome<ecdsa::Credential> {
    let config = disclosure::parse(&c.proof_config)?;
    let method = sd::verification_method(&config)?;
    let Some(Key::P256Rdfc(key)) = keys
        .iter()
        .find(|k| k.verification_method == method)
        .map(|k| &k.key)
    else {
        return Err(Rejection::Issuer);
    };
    let canonical = |graph: &[oxrdf::Triple]| {
        let quads = sd::default_graph_quads(graph)?;
        sparq_canon::canonicalize_quads_appendix_a_with::<sha2::Sha256>(
            &quads,
            Some(&auth::RDFC_LIMITS),
        )
        .map_err(|_| Rejection::Credential)
    };
    Ok(ecdsa::Credential {
        document: canonical(&disclosure::parse(&c.document)?)?,
        proof_config: canonical(&config)?,
        signature: c
            .signature
            .as_slice()
            .try_into()
            .map_err(|_| Rejection::Credential)?,
        key: *key,
    })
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
    signatures: Vec<SignatureRecord>,
}

/// One revealed signature in credential order. The request lists its keys, so
/// the policy entry of the verification method supplies the issuer.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignatureRecord {
    securing_mechanism: String,
    cryptosuite: String,
    verification_method: String,
    key: String,
    message: Vec<u8>,
    signature: String,
}
impl SignatureRecord {
    fn new(ids: &RecordIdentifiers, key: String, message: Vec<u8>, signature: String) -> Self {
        Self {
            securing_mechanism: ids.securing_mechanism.as_str().to_owned(),
            cryptosuite: ids.cryptosuite.clone(),
            verification_method: ids.verification_method.as_str().to_owned(),
            key,
            message,
            signature,
        }
    }
    fn identifiers(&self) -> Outcome<RecordIdentifiers> {
        let iri = |s: &str| NamedNode::new(s).map_err(|_| Rejection::Malformed);
        Ok(RecordIdentifiers {
            securing_mechanism: iri(&self.securing_mechanism)?,
            cryptosuite: self.cryptosuite.clone(),
            verification_method: iri(&self.verification_method)?,
            issuer: None,
        })
    }
}

/// What a presentation shows, given the signature mode and whether the plan
/// opens its scans by index.
fn disclosure(mode: SignatureMode, opened: bool) -> (Mode, Disclosure) {
    match (mode, opened) {
        (SignatureMode::Hidden, false) => (Mode::Hidden, Disclosure::OnlyResult),
        (SignatureMode::Hidden, true) => (Mode::Hidden, Disclosure::OpenedScans),
        (SignatureMode::Revealed, false) => (Mode::Revealed, Disclosure::Signatures),
        (SignatureMode::Revealed, true) => (Mode::Revealed, Disclosure::SignaturesAndOpenedScans),
    }
}

impl ProofMethod for Circuit<'_> {
    fn declaration(&self) -> Declaration {
        let (mode, disclosure) = disclosure(self.mode, self.opened);
        // One identifier per profile, shared with the request descriptor and
        // the request's canonical RDF.
        let iri = request::method(self.profile);
        let suite = match self.profile {
            OpeningProfile::Indexed { .. } => sparq_merkle_suite::indexed::NAME,
            OpeningProfile::EcdsaRdfc2019(_) => sparq_vc::ECDSA_RDFC_2019,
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
        let (result, commitment, frame) = if self.profile.ecdsa_bounds().is_some() {
            auth::check_rdf_sizes(&wallet.ecdsa).map_err(|_| Rejection::Capacity)?;
            let credentials = wallet
                .ecdsa
                .iter()
                .map(|c| circuit_credential(c, &req.keys))
                .collect::<Outcome<Vec<_>>>()?;
            let p = self
                .compiler
                .prove_ecdsa(&inner, &credentials, salt, now)
                .map_err(refusal)?;
            let frame = Frame {
                proof: multibase(&p.proof),
                signatures: p
                    .revealed_signatures
                    .iter()
                    .map(|s| {
                        SignatureRecord::new(
                            &s.identifiers,
                            multibase(&s.key),
                            s.hash_data.to_vec(),
                            multibase(&s.signature),
                        )
                    })
                    .collect(),
            };
            (p.result, p.input_commitment, frame)
        } else {
            let credentials = match self.profile {
                OpeningProfile::Indexed { .. } => &wallet.indexed,
                _ => &wallet.circuit,
            };
            let p = self
                .compiler
                .prove(&inner, credentials, &[], &SuiteEncoder, salt, now)
                .map_err(refusal)?;
            let frame = Frame {
                proof: multibase(&p.proof),
                signatures: p
                    .revealed_signatures
                    .iter()
                    .map(|s| {
                        SignatureRecord::new(
                            &s.identifiers,
                            sig::public_key_to_hex(&s.key),
                            s.message.to_vec(),
                            sig::signature_to_hex(&s.signature),
                        )
                    })
                    .collect(),
            };
            (p.result, p.input_commitment, frame)
        };
        let result = match result {
            NativeAnswer::Construct { .. } => return Err(Rejection::ResultForm),
            NativeAnswer::Ask(v) => Answer::Ask(v),
            NativeAnswer::Select { variables, rows } => Answer::Select {
                variables,
                rows: rows
                    .into_iter()
                    .map(|row| row.into_iter().map(|t| t.map(|v| v.to_string())).collect())
                    .collect(),
            },
        };
        Ok(Evidence {
            conditions: Vec::new(),
            result,
            commitment,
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
        let result = match &p.result {
            Answer::Ask(v) => NativeAnswer::Ask(*v),
            Answer::Construct { .. } => return Err(Rejection::ResultForm),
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
        let store = InnerChallenge(p.request_digest, AtomicBool::new(false));
        if self.profile.ecdsa_bounds().is_some() {
            let revealed_signatures = frame
                .signatures
                .into_iter()
                .map(|s| {
                    Ok(ecdsa::RevealedSignature {
                        identifiers: s.identifiers()?,
                        key: decode(&s.key)?
                            .try_into()
                            .map_err(|_| Rejection::Malformed)?,
                        hash_data: s.message.try_into().map_err(|_| Rejection::Malformed)?,
                        signature: decode(&s.signature)?
                            .try_into()
                            .map_err(|_| Rejection::Malformed)?,
                    })
                })
                .collect::<Outcome<_>>()?;
            let native = Presentation {
                request_digest: inner.digest(),
                input_commitment: p.commitment,
                signature_mode: self.mode.word(),
                revealed_signatures,
                result,
                proof: decode(&frame.proof)?,
            };
            self.compiler
                .verify_ecdsa(&inner, &native, inner.stored().audience(), &store, now)
                .map_err(refusal)?;
            return Ok(());
        }
        let revealed_signatures = frame
            .signatures
            .into_iter()
            .map(|s| {
                Ok(RevealedSignature {
                    identifiers: s.identifiers()?,
                    key: sig::public_key_from_hex(&s.key).ok_or(Rejection::InvalidProof)?,
                    message: s.message.try_into().map_err(|_| Rejection::Malformed)?,
                    signature: sig::signature_from_hex(&s.signature)
                        .ok_or(Rejection::InvalidProof)?,
                })
            })
            .collect::<Outcome<_>>()?;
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
                &store,
                now,
            )
            .map_err(refusal)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_admission_reasons_keep_their_public_rejections() {
        assert_eq!(
            refusal(Error::Invalid("indexed issuer repeated".into())),
            Rejection::InvalidProof
        );
        assert_eq!(refusal(Error::DuplicateCredential), Rejection::Credential);
    }

    #[test]
    fn opened_scans_change_only_what_the_declaration_discloses() {
        for (mode, whole) in [
            (SignatureMode::Hidden, Disclosure::OnlyResult),
            (SignatureMode::Revealed, Disclosure::Signatures),
        ] {
            let (declared, scans) = disclosure(mode, true);
            assert_eq!(disclosure(mode, false), (declared, whole));
            assert_ne!(scans, whole);
        }
    }
}
