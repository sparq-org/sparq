use super::*;
use sparq_proved_evaluator_model::{
    DatasetAuthority, authenticated_rdf as auth, v3::CanonicalResult,
};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

pub(crate) fn policy(req: &Request) -> auth::Policy {
    let mut keys: Vec<_> = req
        .keys
        .iter()
        .filter_map(|k| {
            let Key::Ed25519(public_key) = k.key else {
                return None;
            };
            Some(auth::AuthorizedKey {
                issuer: k.issuer.clone(),
                verification_method: k.verification_method.clone(),
                public_key,
            })
        })
        .collect();
    keys.sort_by(|a, b| a.verification_method.cmp(&b.verification_method));
    auth::Policy::new(keys)
}

/// The helper is a trusted local binary from the isolated authenticated-rdf host build.
pub struct ZkVm {
    image_id: [u32; 8],
    runner: Option<PathBuf>,
}

impl ZkVm {
    pub fn new(image_id: [u32; 8], runner: impl Into<PathBuf>) -> Self {
        Self {
            image_id,
            runner: Some(runner.into()),
        }
    }

    /// Native development control. Its separate IRI and disclosed mode cannot
    /// satisfy a request for a receipt. It sends the complete witness for replay.
    pub fn development() -> Self {
        Self {
            image_id: [0; 8],
            runner: None,
        }
    }

    fn expected(&self, req: &Request, digest: Digest) -> auth::Request {
        auth::Request {
            version: auth::VERSION,
            query: req.query.clone(),
            nonce: digest,
            policy: policy(req),
            authority: req
                .commitment
                .map_or(DatasetAuthority::HolderDeclared, |commitment| {
                    DatasetAuthority::VerifierAgreed { commitment }
                }),
        }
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
            return Err(Rejection::InvalidProof);
        }
        Ok(output.stdout)
    }
}

fn answer(journal: auth::Journal, expected: &auth::Request) -> Outcome<(Answer, Digest)> {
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
                "urn:sparq:vcq:method:risc0-authenticated-rdf:v5",
                Mode::Hidden,
                Disclosure::OnlyResult,
            )
        } else {
            (
                "urn:sparq:vcq:method:development-replay:v5",
                Mode::Disclosed,
                Disclosure::Credentials,
            )
        };
        Declaration {
            iri,
            mode,
            disclosure,
            profile: QueryProfile::DefaultGraph,
            suite: sparq_vc::CRYPTOSUITE,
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
        let witness = auth::Witness {
            request: self.expected(req, digest),
            dataset: auth::PrivateCredentials {
                credentials: wallet.ed25519.clone(),
                salt,
            },
        };
        let journal = auth::evaluate(&witness).map_err(|_| Rejection::Credential)?;
        let (result, commitment) = answer(journal, &witness.request)?;
        let proof = if self.runner.is_some() {
            self.run("prove", &witness)?
        } else {
            serde_json::to_vec(&witness).map_err(|_| Rejection::Malformed)?
        };
        Ok(Evidence {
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
        let expected = self.expected(req, p.request_digest);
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
            auth::evaluate(&witness).map_err(|_| Rejection::InvalidProof)?
        };
        let (result, commitment) = answer(journal, &expected)?;
        if commitment != p.commitment {
            return Err(Rejection::Commitment);
        }
        if result != p.result {
            return Err(Rejection::ResultMismatch);
        }
        Ok(())
    }
}
