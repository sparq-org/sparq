//! Positive answers over a holder-selected, BBS-authenticated RDF view.
use super::*;
use sparq_zkrdf::{Answer as NativeAnswer, Error, Presentation, Profile, QueryRequest, Selection};

/// Open-world selective disclosure with hidden joins and integer or date bounds.
pub struct ZkRdf;

/// Single-witness ASK with fixed-width presentation framing.
pub struct ZkRdfAskV3;

/// Individually authenticated matches under a separate method and result kind.
pub struct ZkRdfMatches;

/// Authenticated matches with typed comparison constants, under a separate suite.
pub struct ZkRdfTypedMatches;

/// Typed matches with one compact range proof and visible expressions.
pub struct ZkRdfCompactMatches;

struct Available<T>(T);
struct Separate<T>(T);

impl<T: MaskedMethod> MaskedMethod for Available<T> {
    const PROFILE: Profile = T::PROFILE;
    const SELECTION: Selection = Selection::Available;
}
impl<T: MaskedMethod> MaskedMethod for Separate<T> {
    const PROFILE: Profile = T::PROFILE;
    const SELECTION: Selection = Selection::SeparateMasks;
}

impl ZkRdfMatches {
    /// Let the holder omit solutions with an unwitnessed OPTIONAL or an
    /// unsupported operand. Use the ordinary matches declaration and verifier.
    pub fn available(self) -> impl ProofMethod {
        Available(self)
    }

    /// Omit rows that need incompatible visibility for a shared position.
    /// Use separate placeholders for independent hidden terms, even if equal.
    /// Like [`Self::available`], this changes only the holder's selection.
    pub fn separate_masks(self) -> impl ProofMethod {
        Separate(self)
    }
}

impl ZkRdfTypedMatches {
    /// As [`ZkRdfMatches::available`], using the typed matches verifier.
    pub fn available(self) -> impl ProofMethod {
        Available(self)
    }

    /// As [`ZkRdfMatches::separate_masks`], using the typed matches verifier.
    pub fn separate_masks(self) -> impl ProofMethod {
        Separate(self)
    }
}

impl ZkRdfCompactMatches {
    /// As [`ZkRdfMatches::available`], using the compact matches verifier.
    pub fn available(self) -> impl ProofMethod {
        Available(self)
    }

    /// As [`ZkRdfMatches::separate_masks`], using the compact matches verifier.
    pub fn separate_masks(self) -> impl ProofMethod {
        Separate(self)
    }
}

pub(super) const HOLDER_REFUSAL: Rejection = Rejection::ZkRdf(Error::ResultNotProvable);

trait MaskedMethod {
    const PROFILE: Profile;
    const SELECTION: Selection = Selection::Strict;
}
impl MaskedMethod for ZkRdf {
    const PROFILE: Profile = Profile::Ask;
}
impl MaskedMethod for ZkRdfAskV3 {
    const PROFILE: Profile = Profile::AskV3;
}
impl MaskedMethod for ZkRdfTypedMatches {
    const PROFILE: Profile = Profile::TypedMatches;
}
impl MaskedMethod for ZkRdfCompactMatches {
    const PROFILE: Profile = Profile::CompactMatches;
}
impl MaskedMethod for ZkRdfMatches {
    const PROFILE: Profile = Profile::Matches;
}

// A request fixes all envelope fields except the answer and the proof.
// Keep the measured room local to this call, including during bag retries.
fn cached_budget(measure: impl Fn(&NativeAnswer) -> usize) -> impl Fn(&NativeAnswer) -> usize {
    let rooms = std::cell::RefCell::new(std::collections::HashMap::new());
    move |answer| {
        let mut rooms = rooms.borrow_mut();
        if let Some(&room) = rooms.get(answer) {
            return room;
        }
        let room = measure(answer);
        rooms.insert(answer.clone(), room);
        room
    }
}

fn refusal(error: Error) -> Rejection {
    match error {
        // `ResultNotProvable` is the specification's RESULT_NOT_PROVABLE_ERROR.
        Error::ResultNotProvable
        | Error::FalseAsk
        | Error::NoSolutions
        | Error::UnsupportedComparison => Rejection::ZkRdf(error),
        Error::AbsenceDependent | Error::Aggregate => Rejection::RequiresCompleteDataset,
        Error::UnsupportedQuery => Rejection::UnsupportedQuery,
        Error::InvalidKey | Error::UntrustedIssuer => Rejection::Issuer,
        Error::InvalidSignature | Error::UnsupportedRdf => Rejection::Credential,
        Error::InvalidRequest => Rejection::InvalidRequest,
        // The specification's RESOURCE_LIMIT_ERROR.
        Error::Capacity => Rejection::Capacity,
        Error::WrongAnswer => Rejection::ResultMismatch,
        Error::InvalidProof | Error::Evaluation => Rejection::InvalidProof,
        Error::SelectionLimit { limit } => Rejection::SelectionLimit { limit },
    }
}

pub(super) fn extended_profile(method: &Declaration) -> Option<Profile> {
    if method == &ZkRdfAskV3.declaration() {
        Some(Profile::AskV3)
    } else if method == &ZkRdfMatches.declaration() {
        Some(Profile::Matches)
    } else if method == &ZkRdfTypedMatches.declaration() {
        Some(Profile::TypedMatches)
    } else if method == &ZkRdfCompactMatches.declaration() {
        Some(Profile::CompactMatches)
    } else {
        None
    }
}

pub(super) fn admit(profile: Profile, query: &str) -> Outcome<()> {
    profile.declaration().admit(query).map_err(refusal)
}

fn inner(profile: Profile, req: &Request, digest: Digest) -> QueryRequest {
    // The RDF request is a set. Give the view's issuer indices a stable order.
    let issuers: BTreeMap<_, _> = req
        .keys
        .iter()
        .filter_map(|k| match (profile, &k.key) {
            (Profile::Ask, Key::Bbs(pk))
            | (Profile::AskV3, Key::BbsAskV3(pk))
            | (Profile::Matches, Key::BbsMatches(pk))
            | (Profile::TypedMatches, Key::BbsTypedMatches(pk))
            | (Profile::CompactMatches, Key::BbsCompactMatches(pk)) => Some((
                &k.verification_method,
                sparq_zkrdf::IssuerKey {
                    issuer: k.issuer.clone(),
                    verification_method: k.verification_method.clone(),
                    key: *pk,
                },
            )),
            _ => None,
        })
        .collect();
    QueryRequest {
        profile,
        query: req.query.clone(),
        trusted_issuers: issuers.into_values().collect(),
        domain: req.audience.clone(),
        // Bind the entire offer, including the original challenge and time window.
        challenge: digest,
        max_result_size: req.max_result_size as usize,
        max_presentation_bytes: req.max_presentation_bytes as usize,
    }
}

// The proof keeps its own row sequence. For compact matches the envelope shows
// canonical row order. The older profiles show the sequence of the proof.
fn answer(profile: Profile, result: NativeAnswer) -> Answer {
    match result {
        NativeAnswer::Ask(value) => Answer::Ask(value),
        NativeAnswer::Construct { nquads } => Answer::Construct { nquads },
        NativeAnswer::Select { variables, rows } => Answer::Select {
            variables,
            rows: {
                let mut rows: Vec<Vec<_>> = rows
                    .into_iter()
                    .map(|row| row.into_iter().map(Some).collect())
                    .collect();
                if profile == Profile::CompactMatches {
                    rows.sort_by(|a, b| sparq_engine::canonical::row_order(a, b, None));
                }
                rows.into_iter()
                    .map(|row| row.into_iter().map(|t| t.map(|t| t.to_string())).collect())
                    .collect()
            },
        },
    }
}

impl<T: MaskedMethod> ProofMethod for T {
    fn declaration(&self) -> Declaration {
        let native = T::PROFILE.declaration();
        Declaration {
            iri: native.method,
            suite: native.cryptosuite,
            profile: QueryProfile::PositiveDisclosed,
            result_kind: native.result_kind,
            // The older native declarations keep the word that their proofs
            // sign. Every profile proves knowledge of the signatures.
            mode: Mode::Hidden,
            disclosure: Disclosure::MaskedStatements,
            verification_key: vec![],
            parameters: BTreeMap::new(),
        }
    }

    fn make_evidence(
        &self,
        req: &Request,
        digest: Digest,
        wallet: &Wallet,
        _: Digest,
        _: &dyn Fn() -> u64,
    ) -> Outcome<Evidence> {
        let request = inner(T::PROFILE, req, digest);
        // Keep original ASK's precise errors and compact envelope check.
        if T::PROFILE == Profile::Ask {
            let p = sparq_zkrdf::prove(&request, &wallet.zkrdf).map_err(refusal)?;
            return Ok(Evidence {
                conditions: Vec::new(),
                proof: p.encode().map_err(refusal)?,
                commitment: p.input_commitment,
                result: answer(T::PROFILE, p.result),
            });
        }
        // The outer digest and commitment have fixed-width encodings. The
        // empty proof already includes the multibase prefix. Its unpadded
        // base64url payload needs ceil(4 * bytes / 3) additional characters.
        let declaration = self.declaration();
        let budget = cached_budget(|candidate| {
            let frame = envelope(
                req,
                digest,
                &declaration,
                Evidence {
                    conditions: Vec::new(),
                    commitment: [0; 32],
                    result: answer(T::PROFILE, candidate.clone()),
                    proof: Vec::new(),
                },
            );
            let room = (req.max_presentation_bytes as usize).saturating_sub(frame.encode().len());
            room / 4 * 3 + room % 4 * 3 / 4
        });
        let p = T::SELECTION
            .prove_with_budget(&request, &wallet.zkrdf, budget)
            .map_err(|error| match error {
                // The native request rejects a repeated public key before
                // inspecting even the first credential.
                Error::InvalidKey => Rejection::Issuer,
                _ => HOLDER_REFUSAL,
            })?;
        Ok(Evidence {
            conditions: Vec::new(),
            proof: p.encode().map_err(|_| HOLDER_REFUSAL)?,
            commitment: p.input_commitment,
            result: answer(T::PROFILE, p.result),
        })
    }

    fn check_evidence(
        &self,
        req: &Request,
        p: &AnswerPresentation,
        proof: &[u8],
        _: &dyn Fn() -> u64,
    ) -> Outcome<()> {
        let expected = inner(T::PROFILE, req, p.request_digest);
        let view = Presentation::decode(&expected, proof).map_err(refusal)?;
        let kind = sparq_zkrdf::verify(&expected, &view).map_err(refusal)?;
        if kind != p.result_kind {
            return Err(Rejection::ResultForm);
        }
        p.check_result(view.input_commitment, answer(T::PROFILE, view.result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_room_is_reused_only_for_the_same_answer() {
        let calls = std::cell::Cell::new(0);
        let budget = cached_budget(|_| {
            calls.set(calls.get() + 1);
            calls.get()
        });
        let ask = NativeAnswer::Ask(true);
        let graph = NativeAnswer::Construct {
            nquads: "<urn:x> <urn:p> <urn:y> .".into(),
        };
        assert_eq!(budget(&ask), 1);
        assert_eq!(budget(&graph), 2);
        assert_eq!(budget(&ask), 1);
        assert_eq!(budget(&graph.clone()), 2);
        assert_eq!(calls.get(), 2);
    }
}
