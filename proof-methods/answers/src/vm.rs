use super::*;
use sparq_proved_evaluator_model::{
    DatasetAuthority, authenticated_rdf as auth, v3::CanonicalResult,
};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

impl Wallet {
    /// Build a private witness for the TEE or zkVM. Never transmit base proofs
    /// to a verifier. Use [`Self::disclosed_credentials`] for public evidence.
    pub fn private_credentials(&self, suite: VmSuite) -> Outcome<Vec<SignedCredential>> {
        self.credentials(suite, None)
    }

    /// Select every statement. BBS binds the derived proof to the request nonce.
    pub fn disclosed_credentials(
        &self,
        suite: VmSuite,
        nonce: &Digest,
    ) -> Outcome<Vec<SignedCredential>> {
        self.credentials(suite, Some(nonce))
    }

    fn credentials(
        &self,
        suite: VmSuite,
        disclosure: Option<&Digest>,
    ) -> Outcome<Vec<SignedCredential>> {
        let complete = match suite {
            VmSuite::EddsaRdfc2022 => &self.ed25519,
            VmSuite::Mldsa44Rdfc2024 => &self.mldsa44,
            VmSuite::EcdsaRdfc2019 => &self.ecdsa,
            VmSuite::VcJwtEs256 => &self.vc_jwt,
            VmSuite::EddsaSha256Merkle2026 => &self.merkle,
            VmSuite::EcdsaSd2023 | VmSuite::Bbs2023 => {
                let bases = if suite == VmSuite::Bbs2023 {
                    &self.bbs
                } else {
                    &self.selective
                };
                disclosure::check_count(bases.len())?;
                return bases
                    .iter()
                    .map(|base| match disclosure {
                        None => base.private_credential(suite),
                        Some(nonce) if suite == VmSuite::Bbs2023 => {
                            base.derive_bbs(nonce, |_| true)
                        }
                        Some(_) => base.derive(|_| true),
                    })
                    .collect();
            }
        };
        disclosure::check_count(complete.len())?;
        Ok(complete.clone())
    }
}

impl Request {
    /// Resolve the keys authorized for one issuance method in the V5 relation.
    pub fn issuer_policy(&self, suite: VmSuite) -> auth::Policy {
        let mut keys: Vec<_> = self
            .keys
            .iter()
            .filter_map(|k| {
                let public_key = match (&k.key, suite) {
                    (Key::Ed25519(pk), VmSuite::EddsaRdfc2022)
                    | (Key::Ed25519Merkle(pk), VmSuite::EddsaSha256Merkle2026) => pk.to_vec(),
                    (Key::MlDsa44(pk), VmSuite::Mldsa44Rdfc2024) => pk.to_vec(),
                    (Key::P256Rdfc(pk), VmSuite::EcdsaRdfc2019)
                    | (Key::Es256(pk), VmSuite::VcJwtEs256)
                    | (Key::P256(pk), VmSuite::EcdsaSd2023) => pk.to_vec(),
                    (Key::Bbs2023(pk), VmSuite::Bbs2023) => pk.to_bytes().to_vec(),
                    _ => return None,
                };
                Some(auth::AuthorizedKey {
                    issuer: k.issuer.clone(),
                    verification_method: k.verification_method.clone(),
                    public_key,
                })
            })
            .collect();
        keys.sort_by(|a, b| a.verification_method.cmp(&b.verification_method));
        auth::Policy::new(keys).with_cryptosuite(suite)
    }
}

/// The model request of `req` whose nonce is the envelope digest `digest`, so
/// whatever binds the nonce binds the query, audience, window and challenge.
pub(crate) fn guest_request(req: &Request, digest: Digest, suite: VmSuite) -> auth::Request {
    auth::Request {
        version: auth::VERSION,
        query: req.query.clone(),
        nonce: digest,
        policy: req.issuer_policy(suite),
        authority: req
            .commitment
            .map_or(DatasetAuthority::HolderDeclared, |commitment| {
                DatasetAuthority::VerifierAgreed { commitment }
            }),
    }
}

/// ECDSA SD authenticates statements without authenticating their total count.
pub(crate) fn result_kind(suite: VmSuite) -> ResultKind {
    if suite == VmSuite::EcdsaSd2023 {
        ResultKind::Contained
    } else {
        ResultKind::Exact
    }
}

/// The helper is a trusted local binary from the isolated authenticated-rdf host build.
pub struct ZkVm {
    image_id: [u32; 8],
    runner: Option<PathBuf>,
    suite: VmSuite,
}

impl ZkVm {
    pub fn new(image_id: [u32; 8], runner: impl Into<PathBuf>) -> Self {
        Self {
            image_id,
            suite: VmSuite::EddsaRdfc2022,
            runner: Some(runner.into()),
        }
    }

    /// Native development control. Its separate IRI and disclosed mode cannot
    /// satisfy a request for a receipt. It sends public credentials for replay.
    pub fn development() -> Self {
        Self {
            image_id: [0; 8],
            runner: None,
            suite: VmSuite::EddsaRdfc2022,
        }
    }

    /// Pin the issuer suite for this receipt or development replay.
    #[must_use]
    pub fn with_suite(mut self, suite: VmSuite) -> Self {
        self.suite = suite;
        self
    }

    fn run(&self, action: &str, input: &impl Serialize) -> Outcome<Vec<u8>> {
        let path = self.runner.as_ref().ok_or(Rejection::BackendUnavailable)?;
        let mut child = Command::new(path)
            .arg(action)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| Rejection::BackendUnavailable)?;
        let written = serde_json::to_writer(
            child.stdin.take().ok_or(Rejection::BackendUnavailable)?,
            &(self.image_id, input),
        );
        let output = child
            .wait_with_output()
            .map_err(|_| Rejection::BackendUnavailable)?;
        if written.is_err() || !output.status.success() {
            // A failed prover has supplied no receipt for us to check.
            return Err(match action {
                "prove" => Rejection::BackendUnavailable,
                _ => Rejection::InvalidProof,
            });
        }
        Ok(output.stdout)
    }
}

pub(crate) fn answer(
    journal: auth::Journal,
    expected: &auth::Request,
) -> Outcome<(Answer, Digest)> {
    auth::bind_journal(&journal, expected).map_err(|_| Rejection::InvalidProof)?;
    let result = match journal.result {
        CanonicalResult::Ask(v) => Answer::Ask(v),
        CanonicalResult::Select {
            variables, rows, ..
        } => Answer::Select { variables, rows },
        CanonicalResult::Graph { .. } => return Err(Rejection::ResultForm),
    };
    Ok((result, journal.dataset_commitment))
}

impl ProofMethod for ZkVm {
    fn declaration(&self) -> Declaration {
        let (iri, mode, disclosure) = if self.runner.is_some() {
            (
                "urn:sparq:vcq:method:risc0-authenticated-rdf:v6",
                Mode::Hidden,
                Disclosure::OnlyResult,
            )
        } else {
            (
                "urn:sparq:vcq:method:development-replay:v6",
                Mode::Disclosed,
                Disclosure::Credentials,
            )
        };
        Declaration {
            iri,
            mode,
            disclosure,
            result_kind: result_kind(self.suite),
            // The relation builds one graph per credential, the issuer graph and
            // their default-graph merge, so GRAPH is admitted.
            profile: QueryProfile::CredentialGraphs,
            suite: self.suite.name(),
            verification_key: self.image_id.iter().flat_map(|n| n.to_le_bytes()).collect(),
            parameters: BTreeMap::new(),
        }
    }

    fn make_evidence(
        &self,
        req: &Request,
        digest: Digest,
        wallet: &Wallet,
        salt: Digest,
        _: &dyn Fn() -> u64,
    ) -> Outcome<Evidence> {
        auth::check_dataset_query(&req.query).map_err(|_| Rejection::UnsupportedQuery)?;
        let witness = auth::Witness {
            request: guest_request(req, digest, self.suite),
            dataset: auth::PrivateCredentials {
                credentials: if self.runner.is_some() {
                    wallet.private_credentials(self.suite)?
                } else {
                    wallet.disclosed_credentials(self.suite, &digest)?
                },
                salt,
            },
        };
        let journal = if self.runner.is_some() {
            auth::evaluate(&witness)
        } else {
            auth::evaluate_disclosed(&witness)
        }
        .map_err(|_| Rejection::Credential)?;
        let (result, commitment) = answer(journal, &witness.request)?;
        let proof = if self.runner.is_some() {
            self.run("prove", &witness)?
        } else {
            serde_json::to_vec(&witness).map_err(|_| Rejection::Malformed)?
        };
        Ok(Evidence {
            conditions: Vec::new(),
            result,
            commitment,
            proof,
        })
    }

    fn check_evidence(
        &self,
        req: &Request,
        p: &AnswerPresentation,
        proof: &[u8],
        _: &dyn Fn() -> u64,
    ) -> Outcome<()> {
        let expected = guest_request(req, p.request_digest, self.suite);
        let journal = if self.runner.is_some() {
            let receipt = std::str::from_utf8(proof).map_err(|_| Rejection::Malformed)?;
            serde_json::from_slice(&self.run("verify", &(&expected, receipt))?)
                .map_err(|_| Rejection::InvalidProof)?
        } else {
            let witness: auth::Witness =
                serde_json::from_slice(proof).map_err(|_| Rejection::Malformed)?;
            if witness.request != expected {
                return Err(Rejection::RequestDigest);
            }
            auth::evaluate_disclosed(&witness).map_err(|_| Rejection::InvalidProof)?
        };
        let (result, commitment) = answer(journal, &expected)?;
        p.check_result(commitment, result)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_prover_failure_from_receipt_rejection() {
        let vm = ZkVm::new([1; 8], "false");
        assert_eq!(vm.run("prove", &()), Err(Rejection::BackendUnavailable));
        assert_eq!(vm.run("verify", &()), Err(Rejection::InvalidProof));
    }
}
