//! Disclosed re-evaluation and TEE attestation inside the request envelope.
//!
//! Both methods run the authenticated-RDF v5 relation over a model request
//! whose nonce is the envelope digest ([`Request::digest`]), as [`ZkVm`] does.
//! That digest covers the query, audience, validity window, accepted methods,
//! signature modes and challenge, so whatever binds the nonce binds all of
//! them: the journal's request digest for both methods, and for TEE
//! attestation also the document `nonce` (`aws-nitro`) or the second
//! `eat_nonce` of the token (`gcp-confidential-space`). [`verify`] checks the
//! audience, window and challenge before the evidence and consumes the
//! challenge once after it.

use super::*;
use sparq_proved_evaluator_model::authenticated_rdf as auth;
use sparq_vcq_tee::confidential_space as cs;
pub use sparq_vcq_tee::protocol::{EnclaveRequest, EnclaveResponse};
pub use sparq_vcq_tee::{TeeProof, TrustPolicy as NitroPolicy};

/// For `disclosed-reevaluation:v2` the holder sends public credentials and the
/// commitment salt. The verifier checks the proofs and evaluates the query.
/// BBS derived proofs bind the request digest. Other disclosed credentials
/// can be reused to answer a new request. The verifier consumes each challenge
/// once across all suites and methods.
#[derive(Clone, Copy)]
pub struct DisclosedReevaluation {
    suite: VmSuite,
}

/// The default `eddsa-rdfc-2022` adapter.
pub const DISCLOSED_REEVALUATION: DisclosedReevaluation = DisclosedReevaluation {
    suite: VmSuite::EddsaRdfc2022,
};
pub use DISCLOSED_REEVALUATION as DisclosedReevaluation;

impl DisclosedReevaluation {
    /// Pin the issuer suite for public re-evaluation.
    #[must_use]
    pub fn with_suite(self, suite: VmSuite) -> Self {
        Self { suite }
    }
}

impl ProofMethod for DisclosedReevaluation {
    fn declaration(&self) -> Declaration {
        Declaration {
            iri: sparq_vcq_disclosed::METHOD_ID,
            mode: Mode::of_credentials(self.suite),
            disclosure: Disclosure::Credentials,
            result_kind: vm::result_kind(self.suite),
            profile: QueryProfile::CredentialGraphs,
            suite: self.suite.name(),
            verification_key: Vec::new(),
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
        let expected = vm::guest_request(req, digest, self.suite);
        let credentials = wallet.disclosed_credentials(self.suite, &expected.nonce)?;
        let (statement, proof) = sparq_vcq_disclosed::present(&expected, credentials, salt)
            .map_err(|_| Rejection::Credential)?;
        let (result, commitment) = vm::answer(statement, &expected)?;
        Ok(Evidence {
            conditions: Vec::new(),
            result,
            commitment,
            proof: serde_json::to_vec(&proof).map_err(|_| Rejection::Malformed)?,
        })
    }

    fn check_evidence(
        &self,
        req: &Request,
        p: &AnswerPresentation,
        proof: &[u8],
        _: &dyn Fn() -> u64,
    ) -> Outcome<()> {
        let proof = sparq_vcq_disclosed::decode_proof(proof).map_err(|_| Rejection::Malformed)?;
        let expected = vm::guest_request(req, p.request_digest, self.suite);
        let own = sparq_vcq_disclosed::reevaluate(&expected, &proof)
            .map_err(|_| Rejection::InvalidProof)?;
        let (result, commitment) = vm::answer(own, &expected)?;
        p.check_result(commitment, result)
    }
}

/// Runs one guest input in an enclave and returns its answer: the vsock
/// channel to a Nitro Enclave, the Confidential Space workload, or a test
/// double around [`sparq_vcq_tee::protocol::handle`].
pub trait Enclave {
    fn run(&self, input: &EnclaveRequest) -> Outcome<EnclaveResponse>;
}

/// The platform of a `tee-attestation:v2` entry and the verifier's trust in it.
#[derive(Clone, Debug)]
pub enum TeePlatform {
    /// `aws-nitro`: the pinned root, one accepted PCR0 and the largest age.
    Nitro(NitroPolicy),
    /// `gcp-confidential-space`: the issuer's keys, the token audience, the
    /// accepted image digests and hardware, and the largest age.
    ConfidentialSpace(cs::TrustPolicy),
}

/// For `tee-attestation:v2` the holder's enclave evaluates the query over
/// private credentials and attests the statement digest with the
/// envelope digest as its nonce. Hidden mode only.
///
/// The verifier needs only the platform policy; the prover also needs an
/// [`Enclave`]. The entry's `verificationKey` is the measurement the policy
/// accepts (PCR0 on `aws-nitro`; the UTF-8 of the accepted image digests, one
/// per line, on `gcp-confidential-space`), and `parameters` name the
/// platform, suite and largest age, so the request digest pins all three.
pub struct TeeAttestation {
    platform: TeePlatform,
    suite: VmSuite,
    enclave: Option<Box<dyn Enclave>>,
}

/// The method proof: the journal the enclave returned, and its attestation.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TeeEvidence {
    statement: auth::Journal,
    attestation: TeeProof,
}

/// The `maxAge` values an entry may declare, in milliseconds (TEE-8).
pub const MAX_AGE_RANGE_MS: std::ops::RangeInclusive<u64> = 1..=600_000;

fn checked_max_age(max_age_ms: u64) -> Outcome<()> {
    if MAX_AGE_RANGE_MS.contains(&max_age_ms) {
        Ok(())
    } else {
        Err(Rejection::InvalidRequest)
    }
}

impl TeeAttestation {
    /// An `aws-nitro` entry for one enclave image measurement.
    ///
    /// # Errors
    /// [`Rejection::InvalidRequest`] when `max_age_ms` is outside
    /// [`MAX_AGE_RANGE_MS`].
    pub fn nitro(root: Vec<u8>, pcr0: [u8; 48], max_age_ms: u64) -> Outcome<Self> {
        checked_max_age(max_age_ms)?;
        Ok(Self {
            platform: TeePlatform::Nitro(NitroPolicy {
                root,
                pcr0: vec![pcr0],
                max_age_ms,
            }),
            suite: VmSuite::EddsaRdfc2022,
            enclave: None,
        })
    }

    /// A `gcp-confidential-space` entry for `policy`.
    ///
    /// # Errors
    /// [`Rejection::InvalidRequest`] when `policy.max_age_ms` is outside
    /// [`MAX_AGE_RANGE_MS`].
    pub fn confidential_space(policy: cs::TrustPolicy) -> Outcome<Self> {
        checked_max_age(policy.max_age_ms)?;
        Ok(Self {
            platform: TeePlatform::ConfidentialSpace(policy),
            suite: VmSuite::EddsaRdfc2022,
            enclave: None,
        })
    }

    /// Pin the issuer suite for both the enclave and verifier.
    #[must_use]
    pub fn with_suite(mut self, suite: VmSuite) -> Self {
        self.suite = suite;
        self
    }

    /// The enclave the prover sends guest inputs to.
    #[must_use]
    pub fn with_enclave(mut self, enclave: Box<dyn Enclave>) -> Self {
        self.enclave = Some(enclave);
        self
    }

    fn attest_checked(
        &self,
        expected: &auth::Request,
        statement: &auth::Journal,
        proof: &TeeProof,
        now: &dyn Fn() -> u64,
    ) -> Outcome<()> {
        let now_ms = now().saturating_mul(1000);
        match &self.platform {
            TeePlatform::Nitro(policy) => {
                sparq_vcq_tee::verify(expected, statement, proof, policy, now_ms)
            }
            TeePlatform::ConfidentialSpace(policy) => {
                cs::verify(expected, statement, proof, policy, now_ms)
            }
        }
        .map(|_| ())
        .map_err(|_| Rejection::InvalidProof)
    }
}

impl ProofMethod for TeeAttestation {
    fn declaration(&self) -> Declaration {
        let (platform, verification_key, max_age_ms, extra) = match &self.platform {
            TeePlatform::Nitro(policy) => (
                sparq_vcq_tee::PLATFORM,
                policy.pcr0.concat(),
                policy.max_age_ms,
                None,
            ),
            TeePlatform::ConfidentialSpace(policy) => (
                cs::PLATFORM,
                policy.image_digests.join("\n").into_bytes(),
                policy.max_age_ms,
                Some(policy.audience.clone()),
            ),
        };
        let mut parameters = BTreeMap::from([
            ("platform", platform.to_owned()),
            ("cryptosuite", self.suite.name().to_owned()),
            ("maxAge", max_age_ms.to_string()),
        ]);
        if let Some(audience) = extra {
            parameters.insert("tokenAudience", audience);
        }
        Declaration {
            iri: sparq_vcq_tee::METHOD_ID,
            mode: Mode::Hidden,
            disclosure: Disclosure::OnlyResult,
            result_kind: vm::result_kind(self.suite),
            profile: QueryProfile::CredentialGraphs,
            suite: self.suite.name(),
            verification_key,
            parameters,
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
        let enclave = self
            .enclave
            .as_deref()
            .ok_or(Rejection::BackendUnavailable)?;
        // Refuse the query before any credential reaches the enclave.
        auth::check_dataset_query(&req.query).map_err(|_| Rejection::UnsupportedQuery)?;
        let expected = vm::guest_request(req, digest, self.suite);
        let input = EnclaveRequest {
            request: expected.clone(),
            credentials: wallet.private_credentials(self.suite)?,
            salt,
        };
        let (statement, attestation) = match enclave.run(&input)? {
            EnclaveResponse::Presentation { statement, proof } => (*statement, proof),
            EnclaveResponse::Rejected(_) => return Err(Rejection::Credential),
        };
        // Send only what the verifier will accept.
        self.attest_checked(&expected, &statement, &attestation, now)?;
        let (result, commitment) = vm::answer(statement.clone(), &expected)?;
        let proof = serde_json::to_vec(&TeeEvidence {
            statement,
            attestation,
        })
        .map_err(|_| Rejection::Malformed)?;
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
        now: &dyn Fn() -> u64,
    ) -> Outcome<()> {
        let evidence: TeeEvidence =
            serde_json::from_slice(proof).map_err(|_| Rejection::Malformed)?;
        // The nonce of the expected request is the envelope digest, so the
        // journal and the attestation must both name this request.
        let expected = vm::guest_request(req, p.request_digest, self.suite);
        let (result, commitment) = vm::answer(evidence.statement.clone(), &expected)?;
        p.check_result(commitment, result)?;
        self.attest_checked(&expected, &evidence.statement, &evidence.attestation, now)
    }
}
