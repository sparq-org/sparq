//! Local comparison carrier. The separate draft carrier lives in sparq-zk-exact.
use super::*;
use sparq_merkle_suite::columns;
use sparq_zk_exact as g16;

pub struct ExactG16 {
    owner: g16::VerifierKey,
    holder: g16::Approved,
}

impl ExactG16 {
    /// Accept only holder-validated artifacts, pinned in the stored declaration.
    pub fn new(owner: g16::VerifierKey, holder: g16::Approved) -> Outcome<Self> {
        if owner.digest() != holder.digest() {
            return Err(Rejection::Pin);
        }
        Ok(Self { owner, holder })
    }
    pub fn verifier(&self) -> &g16::VerifierKey {
        &self.owner
    }
    pub fn approved(&self) -> &g16::Approved {
        &self.holder
    }
    fn request(&self, r: &Request, digest: Digest) -> Outcome<g16::Request> {
        if r.methods.as_slice() != [self.declaration()] {
            return Err(Rejection::Method);
        }
        if r.commitment.is_some() {
            return Err(Rejection::Commitment);
        }
        let issuers = r
            .keys
            .iter()
            .map(|k| match k.key {
                Key::Columns(key) => Ok(g16::Issuer {
                    schema: columns::SCHEMA,
                    iri: k.issuer.clone(),
                    method: k.verification_method.clone(),
                    key,
                }),
                _ => Err(Rejection::Issuer),
            })
            .collect::<Outcome<Vec<_>>>()?;
        Ok(g16::Request {
            digest,
            domain: r.audience.clone(),
            challenge: r.challenge,
            from: r.valid_from,
            until: r.valid_until,
            max_bytes: r.max_presentation_bytes,
            max_results: r.max_result_size,
            min_credentials: 1,
            max_credentials: 1,
            verification_key: self.owner.digest(),
            issuers,
            checks: r.required_checks.clone(),
            query: r.query.clone(),
        })
    }
}

fn reject(e: g16::Error) -> Rejection {
    match e {
        g16::Error::UnsupportedQuery => Rejection::UnsupportedQuery,
        g16::Error::UnsupportedChecks => Rejection::UnsupportedChecks,
        g16::Error::Credential => Rejection::Credential,
        g16::Error::Issuer => Rejection::Issuer,
        g16::Error::InvalidRequest => Rejection::InvalidRequest,
        g16::Error::Capacity => Rejection::Capacity,
        _ => Rejection::InvalidProof,
    }
}

impl ProofMethod for ExactG16 {
    fn declaration(&self) -> Declaration {
        Declaration {
            iri: g16::METHOD,
            verification_key: self.owner.digest().to_vec(),
            parameters: BTreeMap::from([
                ("profile", g16::PROFILE.into()),
                ("schema", columns::LICENCE.into()),
                ("minCredentials", "1".into()),
                ("maxCredentials", "1".into()),
            ]),
            profile: QueryProfile::DefaultGraph,
            result_kind: ResultKind::Exact,
            suite: columns::SUITE,
            mode: Mode::Hidden,
            disclosure: Disclosure::OnlyResult,
        }
    }
    fn make_evidence(
        &self,
        r: &Request,
        digest: Digest,
        wallet: &Wallet,
        _salt: Digest,
        _now: &dyn Fn() -> u64,
    ) -> Outcome<Evidence> {
        let req = self.request(r, digest)?;
        req.admit(self.holder.digest()).map_err(reject)?;
        let [c] = wallet.columns.as_slice() else {
            return Err(Rejection::Credential);
        };
        let e = self.holder.prove(&req, c).map_err(reject)?;
        Ok(Evidence {
            result: Answer::Ask(e.answer),
            commitment: e.commitment,
            proof: e.proof,
        })
    }
    fn check_evidence(
        &self,
        r: &Request,
        p: &AnswerPresentation,
        proof: &[u8],
        _now: &dyn Fn() -> u64,
    ) -> Outcome<()> {
        let Answer::Ask(answer) = p.result else {
            return Err(Rejection::ResultForm);
        };
        self.owner
            .verify(
                &self.request(r, p.request_digest)?,
                &g16::Evidence {
                    answer,
                    commitment: p.commitment,
                    proof: proof.to_vec(),
                },
            )
            .map_err(reject)
    }
}

// Fixed-width multibase for randomized bytes. Preserve the legacy carrier
// byte for byte for all other methods.
pub(super) fn encode(p: &AnswerPresentation) -> Vec<u8> {
    let mut wire = serde_json::to_value(p).expect("presentation");
    wire["commitment"] = multibase(&p.commitment).into();
    wire["request_digest"] = multibase(&p.request_digest).into();
    wire["challenge"] = multibase(&p.challenge).into();
    serde_json::to_vec(&wire).expect("presentation")
}
pub(super) fn parse(bytes: &[u8]) -> Outcome<AnswerPresentation> {
    let mut wire: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| Rejection::Malformed)?;
    for k in ["commitment", "request_digest", "challenge"] {
        wire[k] = decode(wire[k].as_str().ok_or(Rejection::Malformed)?)?.into();
    }
    let p = serde_json::from_value(wire).map_err(|_| Rejection::Malformed)?;
    if encode(&p) != bytes {
        return Err(Rejection::Malformed);
    }
    Ok(p)
}
