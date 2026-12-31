//! Input commitments that every holder signs, and an outcome bound to them.
//!
//! A run without this module leaves no record of what each holder put in. Here each
//! holder commits to its private inputs and signs the commitment before the computation
//! starts. Afterwards every holder signs the outcome together with the whole set of
//! commitments. The steps are:
//!
//! 1. The verifier fixes the [`RunTerms`]: its fresh challenge, the digest of the query
//!    with its public parameters, and the roster of holders and their keys.
//! 2. Each holder calls [`commit_inputs`]. It publishes the [`SignedCommitment`] and keeps
//!    the [`InputOpening`] private.
//! 3. Each holder calls [`accept_commitments`] on the published set, **before it shares an
//!    input**. This refuses a set that is incomplete, badly signed, or does not hold the
//!    holder's own commitment. Then the holders run the computation.
//! 4. Each holder calls [`AcceptedCommitments::sign_outcome`], which signs over the set it
//!    accepted in step 3 and no other. A commitment that a holder makes once it knows the
//!    result therefore finds no honest signer.
//! 5. The verifier checks the [`SignedOutcome`] with [`SignedOutcome::verify`].
//!
//! ## What the evidence shows
//!
//! - Every holder on the roster accepted this outcome, for this challenge and query, and
//!   for one common set of input commitments. No holder can later deny that or replace its
//!   inputs, unless it breaks Ed25519 or finds a collision in the truncated SHA-512.
//! - An auditor to whom the holders open their inputs can check the openings against the
//!   signed commitments ([`SignedOutcome::open_inputs`]), evaluate the query in the clear
//!   and compare. A commitment reveals its inputs to nobody else: it includes 256 random
//!   bits, so small inputs cannot be found by trying them all.
//!
//! ## What it does not show
//!
//! - **It is not a proof.** Nothing here shows that a holder secret-shared the inputs it
//!   committed to, or that the outcome is correct. An audit finds a deviation only if it
//!   changed the outcome: a slightly different input that leaves a verdict as it was goes
//!   unnoticed. It does not say which holder caused a mismatch.
//! - It does not show that the inputs are true or that an issuer signed them.
//! - If all holders collude, they can sign any outcome.
//!
//! The separate `sparq-verifiable-aggregate` crate (`proof-methods/aggregate`) does prove
//! the result against signed commitments, for counts, sums and thresholds on them. This
//! module covers any query, but only an audit can check the result.
//!
//! Neither this module nor the crate has been audited externally (sq-qhy4).

use std::collections::BTreeSet;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::federated_binding::{key_set_digest, BindingError, FieldWord, VerifierChallenge};
use crate::partial::{HolderId, PartialResult};
use crate::rng::{MpcRng, SecureRng};

/// Domain tag of [`RunTerms::digest`].
pub const RUN_TERMS_DOMAIN_TAG: &[u8] = b"sparq-mpc/run-terms/v1\0";
/// Domain tag of an input commitment ([`commit_inputs`]).
pub const INPUT_COMMITMENT_DOMAIN_TAG: &[u8] = b"sparq-mpc/input-commitment/v1\0";
/// Domain tag of the message a holder signs over its own commitment.
pub const COMMITMENT_SIGNATURE_DOMAIN_TAG: &[u8] = b"sparq-mpc/input-commitment-signature/v1\0";
/// Domain tag of the message every holder signs over the outcome.
pub const OUTCOME_SIGNATURE_DOMAIN_TAG: &[u8] = b"sparq-mpc/outcome-signature/v1\0";
/// Domain tag of [`query_digest`].
pub const QUERY_DOMAIN_TAG: &[u8] = b"sparq-mpc/query/v1\0";
/// Domain tag of [`result_digest`].
pub const RESULT_DOMAIN_TAG: &[u8] = b"sparq-mpc/disclosed-result/v1\0";
/// Domain tag of [`statement_digest`].
pub const STATEMENT_DOMAIN_TAG: &[u8] = b"sparq-mpc/proof-statement/v1\0";

/// Digest of the query text, byte for byte, and of each public parameter that is not part
/// of the text: a number, such as a threshold, as eight big-endian bytes, a name in UTF-8,
/// and a digest, such as that of a query plan, as its 32 bytes. The text is not normalised, so the parties must agree on the exact bytes, and on
/// which parameters there are and in what order.
pub fn query_digest(query: &str, parameters: &[&[u8]]) -> FieldWord {
    let mut parts: Vec<&[u8]> = vec![query.as_bytes()];
    parts.extend(parameters);
    FieldWord::digest(QUERY_DOMAIN_TAG, &parts)
}

/// Digest of the disclosed results, in the given order.
///
/// Each result contributes its variable count, its variable names in projection order, its
/// row count and its rows, sorted by their bytes because a result is a multiset. A row is
/// the concatenation of its slots: `0x00` for an unbound slot, otherwise `0x01`, the length
/// of the term in N-Triples as eight big-endian bytes, and the term. Blank nodes count by
/// label. The holder id of a result is not covered.
pub fn result_digest(results: &[&PartialResult]) -> FieldWord {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    for result in results {
        parts.push((result.vars.len() as u64).to_be_bytes().to_vec());
        parts.extend(result.vars.iter().map(|v| v.as_str().as_bytes().to_vec()));
        parts.push((result.rows.len() as u64).to_be_bytes().to_vec());
        let mut rows: Vec<Vec<u8>> = result
            .rows
            .iter()
            .map(|row| {
                let mut bytes = Vec::new();
                for slot in row {
                    match slot {
                        None => bytes.push(0),
                        Some(term) => {
                            let term = term.to_string();
                            bytes.push(1);
                            bytes.extend_from_slice(&(term.len() as u64).to_be_bytes());
                            bytes.extend_from_slice(term.as_bytes());
                        }
                    }
                }
                bytes
            })
            .collect();
        rows.sort_unstable();
        parts.extend(rows);
    }
    let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    FieldWord::digest(RESULT_DOMAIN_TAG, &parts)
}

/// Digest of the public statement: the challenge, the query, the issuer key-set `K` and the
/// disclosed result, in that order (`site/specs/mpc-sparql.typ`, "The proof statement").
/// `K` is sorted and deduplicated first.
pub fn statement_digest(
    challenge: &VerifierChallenge,
    query: &FieldWord,
    key_set: &[String],
    result: &FieldWord,
) -> FieldWord {
    FieldWord::digest(
        STATEMENT_DOMAIN_TAG,
        &[
            challenge.as_word().as_be_bytes(),
            query.as_be_bytes(),
            key_set_digest(key_set).as_be_bytes(),
            result.as_be_bytes(),
        ],
    )
}

/// A holder's Ed25519 signing key. The key is overwritten on drop.
pub struct HolderSigningKey(SigningKey);

impl HolderSigningKey {
    /// A new key from the operating system's randomness.
    pub fn generate() -> Self {
        let mut seed = random_bytes();
        let key = Self::from_seed(&seed);
        seed.zeroize();
        key
    }

    /// The key for a 32-byte Ed25519 seed, which must be secret and random.
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        HolderSigningKey(SigningKey::from_bytes(seed))
    }

    /// The matching public key.
    pub fn public_key(&self) -> HolderPublicKey {
        HolderPublicKey(self.0.verifying_key().to_bytes())
    }

    fn sign(&self, tag: &[u8], digest: &FieldWord) -> [u8; 64] {
        self.0.sign(&tagged(tag, digest)).to_bytes()
    }
}

/// A holder's Ed25519 public key. The caller must know that it belongs to the holder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HolderPublicKey(pub [u8; 32]);

impl HolderPublicKey {
    /// Strict verification, which also refuses keys of small order.
    fn verifies(&self, tag: &[u8], digest: &FieldWord, signature: &[u8; 64]) -> bool {
        VerifyingKey::from_bytes(&self.0).is_ok_and(|key| {
            key.verify_strict(&tagged(tag, digest), &Signature::from_bytes(signature))
                .is_ok()
        })
    }
}

fn tagged(tag: &[u8], digest: &FieldWord) -> Vec<u8> {
    [tag, digest.as_be_bytes()].concat()
}

fn random_bytes() -> [u8; 32] {
    let mut rng = SecureRng::from_os();
    let mut bytes = [0u8; 32];
    for chunk in bytes.chunks_mut(8) {
        chunk.copy_from_slice(&rng.next_u64().to_be_bytes());
    }
    bytes
}

/// What a run is about, fixed before any holder commits.
///
/// The verifier builds this from its own challenge, query and roster, never from values the
/// federation sent. The roster names the holders of inputs only: the signatures say nothing
/// about how many compute parties took part, or which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunTerms {
    challenge: VerifierChallenge,
    query: FieldWord,
    roster: Vec<(HolderId, HolderPublicKey)>,
}

impl RunTerms {
    /// Terms for the given roster of input holders. The order of the roster does not matter.
    /// Refuses an empty roster and a repeated holder or key.
    pub fn new(
        challenge: VerifierChallenge,
        query: FieldWord,
        mut roster: Vec<(HolderId, HolderPublicKey)>,
    ) -> Result<Self, BindingError> {
        if roster.is_empty() {
            return Err(BindingError::EmptyFederation);
        }
        roster.sort_unstable();
        let mut keys = BTreeSet::new();
        for (i, (holder, key)) in roster.iter().enumerate() {
            if (i > 0 && roster[i - 1].0 == *holder) || !keys.insert(key) {
                return Err(BindingError::DuplicateHolder {
                    holder: holder.clone(),
                });
            }
        }
        Ok(RunTerms {
            challenge,
            query,
            roster,
        })
    }

    /// The verifier's challenge.
    pub fn challenge(&self) -> &VerifierChallenge {
        &self.challenge
    }

    /// The query digest ([`query_digest`]).
    pub fn query(&self) -> &FieldWord {
        &self.query
    }

    /// Digest of the challenge, the query and the sorted roster.
    pub fn digest(&self) -> FieldWord {
        let challenge = self.challenge.as_word();
        let mut parts: Vec<&[u8]> = vec![challenge.as_be_bytes(), self.query.as_be_bytes()];
        for (holder, key) in &self.roster {
            parts.push(holder.as_str().as_bytes());
            parts.push(&key.0);
        }
        FieldWord::digest(RUN_TERMS_DOMAIN_TAG, &parts)
    }

    fn require_key(&self, holder: &HolderId, key: &HolderSigningKey) -> Result<(), BindingError> {
        if self.roster.contains(&(holder.clone(), key.public_key())) {
            Ok(())
        } else {
            Err(BindingError::NotOnRoster {
                holder: holder.clone(),
            })
        }
    }
}

/// The private half of a commitment: the inputs and the random nonce. Only the holder keeps
/// it, and gives it only to an auditor that may see the inputs. It has no `Debug`, and it is
/// overwritten on drop. To store or send one, take it apart with the accessors and rebuild it
/// with [`InputOpening::from_parts`].
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct InputOpening {
    #[zeroize(skip)]
    holder: HolderId,
    values: Vec<u64>,
    nonce: [u8; 32],
}

impl InputOpening {
    /// Rebuild an opening. Whether it fits a commitment is checked where it is used.
    pub fn from_parts(holder: HolderId, values: Vec<u64>, nonce: [u8; 32]) -> Self {
        InputOpening {
            holder,
            values,
            nonce,
        }
    }

    /// The holder these inputs belong to.
    pub fn holder(&self) -> &HolderId {
        &self.holder
    }

    /// The inputs. **Private.**
    pub fn values(&self) -> &[u64] {
        &self.values
    }

    /// The random nonce. **Private**: with it, small inputs can be found from the commitment
    /// by trying them all.
    pub fn nonce(&self) -> &[u8; 32] {
        &self.nonce
    }

    fn commitment(&self, terms: &FieldWord) -> FieldWord {
        let mut values: Vec<[u8; 8]> = self.values.iter().map(|v| v.to_be_bytes()).collect();
        let mut parts: Vec<&[u8]> = vec![
            terms.as_be_bytes(),
            self.holder.as_str().as_bytes(),
            &self.nonce,
        ];
        parts.extend(values.iter().map(|v| v.as_slice()));
        let commitment = FieldWord::digest(INPUT_COMMITMENT_DOMAIN_TAG, &parts);
        values.zeroize();
        commitment
    }
}

/// A holder's published commitment to its inputs, with its signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedCommitment {
    /// The holder that made it.
    pub holder: HolderId,
    /// The hash commitment.
    pub commitment: FieldWord,
    /// Ed25519 signature over the run terms, the holder and the commitment.
    pub signature: [u8; 64],
}

fn commitment_message(terms: &FieldWord, holder: &HolderId, commitment: &FieldWord) -> FieldWord {
    FieldWord::digest(
        COMMITMENT_SIGNATURE_DOMAIN_TAG,
        &[
            terms.as_be_bytes(),
            holder.as_str().as_bytes(),
            commitment.as_be_bytes(),
        ],
    )
}

/// Commit to a holder's private inputs under `terms` and sign the commitment.
///
/// Refuses a holder and key that are not a pair on the roster. Publish the first value and
/// keep the second. The commitment does not reveal the inputs or their number.
pub fn commit_inputs(
    terms: &RunTerms,
    holder: &HolderId,
    key: &HolderSigningKey,
    values: &[u64],
) -> Result<(SignedCommitment, InputOpening), BindingError> {
    terms.require_key(holder, key)?;
    let opening = InputOpening {
        holder: holder.clone(),
        values: values.to_vec(),
        nonce: random_bytes(),
    };
    Ok((sign_commitment(terms, key, &opening), opening))
}

fn sign_commitment(
    terms: &RunTerms,
    key: &HolderSigningKey,
    opening: &InputOpening,
) -> SignedCommitment {
    let terms = terms.digest();
    let commitment = opening.commitment(&terms);
    let signature = key.sign(
        COMMITMENT_SIGNATURE_DOMAIN_TAG,
        &commitment_message(&terms, &opening.holder, &commitment),
    );
    SignedCommitment {
        holder: opening.holder.clone(),
        commitment,
        signature,
    }
}

/// The commitments in roster order, if there is exactly one validly signed commitment for
/// each holder on the roster.
fn signed_commitments<'a>(
    terms: &RunTerms,
    commitments: &'a [SignedCommitment],
) -> Result<Vec<&'a SignedCommitment>, BindingError> {
    let terms_digest = terms.digest();
    let by_holder = one_per_holder(terms, commitments, |c| &c.holder)?;
    for (commitment, (holder, key)) in by_holder.iter().zip(&terms.roster) {
        let message = commitment_message(&terms_digest, holder, &commitment.commitment);
        if !key.verifies(
            COMMITMENT_SIGNATURE_DOMAIN_TAG,
            &message,
            &commitment.signature,
        ) {
            return Err(BindingError::BadSignature {
                holder: holder.clone(),
                what: "input commitment",
            });
        }
    }
    Ok(by_holder)
}

/// The message that every holder signs for `statement`, over [`signed_commitments`].
fn outcome_message(
    terms: &RunTerms,
    commitments: &[SignedCommitment],
    statement: &FieldWord,
) -> Result<FieldWord, BindingError> {
    let terms_digest = terms.digest();
    let mut parts: Vec<&[u8]> = vec![terms_digest.as_be_bytes(), statement.as_be_bytes()];
    let commitments = signed_commitments(terms, commitments)?;
    parts.extend(
        commitments
            .iter()
            .map(|c| c.commitment.as_be_bytes().as_slice()),
    );
    Ok(FieldWord::digest(OUTCOME_SIGNATURE_DOMAIN_TAG, &parts))
}

/// The items in roster order, if there is exactly one for each holder on the roster.
fn one_per_holder<'a, T>(
    terms: &RunTerms,
    items: &'a [T],
    holder_of: impl Fn(&T) -> &HolderId,
) -> Result<Vec<&'a T>, BindingError> {
    let mut sorted: Vec<&T> = items.iter().collect();
    sorted.sort_by(|a, b| holder_of(a).cmp(holder_of(b)));
    for (i, item) in sorted.iter().enumerate() {
        let holder = holder_of(item);
        if i > 0 && holder_of(sorted[i - 1]) == holder {
            return Err(BindingError::DuplicateHolder {
                holder: holder.clone(),
            });
        }
        if !terms.roster.iter().any(|(h, _)| h == holder) {
            return Err(BindingError::NotOnRoster {
                holder: holder.clone(),
            });
        }
    }
    // Distinct holders, all on the roster: only an absent one can still be wrong.
    for (holder, _) in &terms.roster {
        if !sorted.iter().any(|item| holder_of(item) == holder) {
            return Err(BindingError::MissingHolder {
                holder: holder.clone(),
            });
        }
    }
    Ok(sorted)
}

/// A holder's signature over the outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeSignature {
    /// The holder that signed.
    pub holder: HolderId,
    /// Ed25519 signature over the run terms, the statement and all commitments.
    pub signature: [u8; 64],
}

/// The commitment set that one holder received before it shared an input. Only
/// [`accept_commitments`] makes one, and signing uses it up.
///
/// It exists only in memory. A holder that loses it, for example in a restart, must not sign
/// this run any more, because it can no longer show itself which set it accepted.
pub struct AcceptedCommitments<'k> {
    terms: RunTerms,
    holder: HolderId,
    key: &'k HolderSigningKey,
    commitments: Vec<SignedCommitment>,
}

/// Accept the published commitments as the holder of `opening`. **Call this before sharing
/// the input, and once for each run.**
///
/// Refuses unless `key` is the caller's key on the roster, `commitments` holds one validly
/// signed commitment for each holder on the roster, and the caller's own one opens to
/// `opening`. Once a result is known, no set may be
/// accepted for its terms any more: a holder that has seen the result could have replaced its
/// commitment by one that fits. This function cannot check that.
pub fn accept_commitments<'k>(
    terms: &RunTerms,
    commitments: &[SignedCommitment],
    opening: &InputOpening,
    key: &'k HolderSigningKey,
) -> Result<AcceptedCommitments<'k>, BindingError> {
    terms.require_key(&opening.holder, key)?;
    signed_commitments(terms, commitments)?;
    require_opens(terms, commitments, opening)?;
    Ok(AcceptedCommitments {
        terms: terms.clone(),
        holder: opening.holder.clone(),
        key,
        commitments: commitments.to_vec(),
    })
}

impl AcceptedCommitments<'_> {
    /// Sign the outcome of the run together with the accepted commitments.
    ///
    /// A holder must call this only for a `statement` ([`statement_digest`]) that it computed
    /// itself from the outcome it saw. It signs one outcome for each run, so this takes
    /// `self`.
    pub fn sign_outcome(self, statement: &FieldWord) -> Result<OutcomeSignature, BindingError> {
        let message = outcome_message(&self.terms, &self.commitments, statement)?;
        Ok(OutcomeSignature {
            holder: self.holder,
            signature: self.key.sign(OUTCOME_SIGNATURE_DOMAIN_TAG, &message),
        })
    }
}

fn require_opens(
    terms: &RunTerms,
    commitments: &[SignedCommitment],
    opening: &InputOpening,
) -> Result<(), BindingError> {
    let expected = opening.commitment(&terms.digest());
    let published = commitments.iter().find(|c| c.holder == opening.holder);
    if published.is_some_and(|c| c.commitment == expected) {
        Ok(())
    } else {
        Err(BindingError::OpeningMismatch {
            holder: opening.holder.clone(),
        })
    }
}

/// The evidence a run returns: all signed commitments and every holder's signature over the
/// outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedOutcome {
    /// One commitment for each holder on the roster, in any order.
    pub commitments: Vec<SignedCommitment>,
    /// One signature for each holder on the roster, in any order.
    pub signatures: Vec<OutcomeSignature>,
}

impl SignedOutcome {
    /// Check that every holder on the roster signed `statement` for one common set of
    /// commitments. The module documentation says what that does and does not show.
    ///
    /// Build `terms` and `statement` from your own challenge, query and roster and from the
    /// outcome you received. This does not spend the challenge: do that first, with
    /// [`SeenChallenges`](crate::federated_binding::SeenChallenges).
    pub fn verify(&self, terms: &RunTerms, statement: &FieldWord) -> Result<(), BindingError> {
        let message = outcome_message(terms, &self.commitments, statement)?;
        let signatures = one_per_holder(terms, &self.signatures, |s| &s.holder)?;
        for (signature, (holder, key)) in signatures.into_iter().zip(&terms.roster) {
            if !key.verifies(OUTCOME_SIGNATURE_DOMAIN_TAG, &message, &signature.signature) {
                return Err(BindingError::BadSignature {
                    holder: holder.clone(),
                    what: "outcome",
                });
            }
        }
        Ok(())
    }

    /// For an auditor: [`SignedOutcome::verify`], then check each holder's opening against
    /// its signed commitment and return the inputs, sorted by holder. Refuses unless every
    /// holder on the roster opens.
    pub fn open_inputs(
        &self,
        terms: &RunTerms,
        statement: &FieldWord,
        openings: &[InputOpening],
    ) -> Result<Vec<(HolderId, Vec<u64>)>, BindingError> {
        self.verify(terms, statement)?;
        one_per_holder(terms, openings, |o| &o.holder)?
            .into_iter()
            .map(|opening| {
                require_opens(terms, &self.commitments, opening)?;
                Ok((opening.holder.clone(), opening.values.clone()))
            })
            .collect()
    }
}

/// Independent issuer endorsements of the signed threshold pipeline's scalar inputs.
///
/// This research profile reuses the existing commitment message and strict Ed25519 check.
/// Role separation relies on dedicated issuer keys that are never used as holder keys.
/// The verifier pins the holder-to-issuer mapping and key versions out of band. The issuer
/// learns the nonce and run terms and already knows the value. No external audit.
pub mod issuer {
    use super::*;
    use crate::MpcError;
    use std::collections::BTreeMap;

    /// Trusted issuer identifier and dedicated public key for each holder.
    pub type Issuers = BTreeMap<HolderId, (String, HolderPublicKey)>;
    /// One detached issuer signature per holder. No openings go to the verifier.
    pub type Endorsements = BTreeMap<HolderId, [u8; 64]>;

    /// Reconstruct the commitment from the issuer's own authoritative scalar and the
    /// holder's nonce. Authenticate the holder and approve the run terms before calling.
    /// Use an issuer-only key. Never take the scalar from the holder's opening.
    ///
    /// # Errors
    /// Rejects a holder absent from the run or a signing key on the holder roster.
    pub fn endorse(
        terms: &RunTerms,
        holder: &HolderId,
        value: u64,
        nonce: [u8; 32],
        issuer: &HolderSigningKey,
    ) -> Result<[u8; 64], MpcError> {
        if !terms.roster.iter().any(|(id, _)| id == holder) {
            return Err(BindingError::NotOnRoster {
                holder: holder.clone(),
            }
            .into());
        }
        let public = issuer.public_key();
        if terms.roster.iter().any(|(_, k)| *k == public) {
            return Err(MpcError::Protocol("expected a dedicated issuer key".into()));
        }
        let opening = InputOpening::from_parts(holder.clone(), vec![value], nonce);
        Ok(sign_commitment(terms, issuer, &opening).signature)
    }

    /// Check endorsements against the same commitments used in the signed response.
    /// Returns the canonical issuer set digest. This function only checks the issuer
    /// layer. Call [crate::verify_signed_response] first with the same terms and outcome
    /// to spend the challenge and authenticate the response and holder signatures.
    ///
    /// # Errors
    /// Requires exact roster coverage, distinct key roles, an unambiguous mapping between
    /// issuer identifiers and keys, and a valid issuer signature for every commitment.
    pub fn verify(
        terms: &RunTerms,
        outcome: &SignedOutcome,
        issuers: &Issuers,
        signatures: &Endorsements,
    ) -> Result<FieldWord, MpcError> {
        let commitments = one_per_holder(terms, &outcome.commitments, |c| &c.holder)?;
        if issuers.len() != commitments.len() || signatures.len() != commitments.len() {
            return Err(MpcError::Protocol(
                "expected issuer coverage of the roster".into(),
            ));
        }
        let digest = terms.digest();
        let mut by_id = BTreeMap::new();
        let mut by_key = BTreeMap::new();
        for signed in commitments {
            let holder = &signed.holder;
            let missing = || BindingError::MissingHolder {
                holder: holder.clone(),
            };
            let (id, key) = issuers.get(holder).ok_or_else(missing)?;
            let signature = signatures.get(holder).ok_or_else(missing)?;
            if id.trim().is_empty()
                || terms.roster.iter().any(|(_, k)| k == key)
                || by_id.insert(id, key).is_some_and(|old| old != key)
                || by_key.insert(key, id).is_some_and(|old| old != id)
            {
                return Err(MpcError::Protocol(
                    "expected unambiguous dedicated issuer keys".into(),
                ));
            }
            let message = commitment_message(&digest, holder, &signed.commitment);
            if !key.verifies(COMMITMENT_SIGNATURE_DOMAIN_TAG, &message, signature) {
                return Err(BindingError::BadSignature {
                    holder: holder.clone(),
                    what: "issuer endorsement",
                }
                .into());
            }
        }
        Ok(key_set_digest(
            &by_id.into_keys().cloned().collect::<Vec<_>>(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{BlankNode, Literal, NamedNode, Term, Variable};

    fn word(byte: u8) -> FieldWord {
        FieldWord::from_be_bytes([byte; 32])
    }

    fn hex(word: &FieldWord) -> String {
        word.as_be_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn key(i: u8) -> HolderSigningKey {
        HolderSigningKey::from_seed(&[i; 32])
    }

    fn holder(i: u8) -> HolderId {
        HolderId::new(format!("holder-{i}"))
    }

    fn terms_with(challenge: u8, query: u8, holders: &[u8]) -> RunTerms {
        RunTerms::new(
            VerifierChallenge::from_word(word(challenge)),
            word(query),
            holders
                .iter()
                .map(|&i| (holder(i), key(i).public_key()))
                .collect(),
        )
        .unwrap()
    }

    /// Terms, commitments and openings of holders 1 to 3. Holder `i` commits to `[i, 10]`.
    fn committed() -> (RunTerms, Vec<SignedCommitment>, Vec<InputOpening>) {
        let terms = terms_with(1, 2, &[1, 2, 3]);
        let (commitments, openings) = (1..=3)
            .map(|i| commit_inputs(&terms, &holder(i), &key(i), &[i.into(), 10]).unwrap())
            .unzip();
        (terms, commitments, openings)
    }

    fn sign(
        terms: &RunTerms,
        commitments: &[SignedCommitment],
        statement: &FieldWord,
        i: u8,
        opening: &InputOpening,
    ) -> Result<OutcomeSignature, BindingError> {
        accept_commitments(terms, commitments, opening, &key(i))?.sign_outcome(statement)
    }

    fn signed(
        terms: &RunTerms,
        commitments: &[SignedCommitment],
        openings: &[InputOpening],
        statement: &FieldWord,
    ) -> SignedOutcome {
        SignedOutcome {
            commitments: commitments.to_vec(),
            signatures: openings
                .iter()
                .zip(1..)
                .map(|(o, i)| sign(terms, commitments, statement, i, o).unwrap())
                .collect(),
        }
    }

    #[test]
    fn a_signed_outcome_verifies_in_any_order_and_opens() {
        let (terms, commitments, openings) = committed();
        let statement = word(9);
        let mut outcome = signed(&terms, &commitments, &openings, &statement);
        outcome.verify(&terms, &statement).unwrap();
        outcome.commitments.reverse();
        outcome.signatures.rotate_left(1);
        let terms = terms_with(1, 2, &[3, 1, 2]);
        outcome.verify(&terms, &statement).unwrap();
        let opened = outcome.open_inputs(&terms, &statement, &openings).unwrap();
        let expected: Vec<_> = (1..=3).map(|i| (holder(i), vec![i.into(), 10])).collect();
        assert_eq!(opened, expected);
    }

    /// The same evidence fails for another challenge, query, roster or statement.
    #[test]
    fn an_outcome_is_bound_to_its_terms_and_statement() {
        let (terms, commitments, openings) = committed();
        let outcome = signed(&terms, &commitments, &openings, &word(9));
        for other in [terms_with(7, 2, &[1, 2, 3]), terms_with(1, 7, &[1, 2, 3])] {
            assert_eq!(
                outcome.verify(&other, &word(9)),
                Err(BindingError::BadSignature {
                    holder: holder(1),
                    what: "input commitment"
                })
            );
        }
        assert_eq!(
            outcome.verify(&terms_with(1, 2, &[1, 2]), &word(9)),
            Err(BindingError::NotOnRoster { holder: holder(3) })
        );
        assert_eq!(
            outcome.verify(&terms_with(1, 2, &[1, 2, 3, 4]), &word(9)),
            Err(BindingError::MissingHolder { holder: holder(4) })
        );
        assert_eq!(
            outcome.verify(&terms, &word(8)),
            Err(BindingError::BadSignature {
                holder: holder(1),
                what: "outcome"
            })
        );
    }

    #[test]
    fn missing_repeated_swapped_and_altered_items_are_refused() {
        let (terms, commitments, openings) = committed();
        let statement = word(9);
        let honest = signed(&terms, &commitments, &openings, &statement);
        let refused = |change: &dyn Fn(&mut SignedOutcome)| {
            let mut outcome = honest.clone();
            change(&mut outcome);
            outcome.verify(&terms, &statement).unwrap_err()
        };
        let missing = BindingError::MissingHolder { holder: holder(2) };
        let repeated = BindingError::DuplicateHolder { holder: holder(1) };
        let bad = |i, what| BindingError::BadSignature {
            holder: holder(i),
            what,
        };
        assert_eq!(refused(&|o| drop(o.commitments.remove(1))), missing);
        assert_eq!(refused(&|o| drop(o.signatures.remove(1))), missing);
        assert_eq!(
            refused(&|o| o.commitments.push(o.commitments[0].clone())),
            repeated
        );
        assert_eq!(
            refused(&|o| o.signatures[1] = o.signatures[0].clone()),
            repeated
        );
        assert_eq!(
            refused(&|o| o.commitments[1].commitment = word(3)),
            bad(2, "input commitment")
        );
        assert_eq!(
            refused(&|o| o.commitments[1].signature[0] ^= 1),
            bad(2, "input commitment")
        );
        assert_eq!(
            refused(&|o| o.signatures[2].signature[0] ^= 1),
            bad(3, "outcome")
        );
        // One holder cannot pass off another's commitment or signature as its own.
        assert_eq!(
            refused(&|o| {
                o.commitments[1] = SignedCommitment {
                    holder: holder(2),
                    ..o.commitments[0].clone()
                }
            }),
            bad(2, "input commitment")
        );
        assert_eq!(
            refused(&|o| o.signatures[1].signature = o.signatures[0].signature),
            bad(2, "outcome")
        );
    }

    /// A holder that signs a new commitment after the outcome cannot swap it in: the other
    /// holders signed the old one.
    #[test]
    fn a_holder_cannot_replace_its_commitment_later() {
        let (terms, commitments, openings) = committed();
        let mut outcome = signed(&terms, &commitments, &openings, &word(9));
        let (new, opening) = commit_inputs(&terms, &holder(2), &key(2), &[2, 10]).unwrap();
        outcome.commitments[1] = new;
        outcome.signatures[1] = sign(&terms, &outcome.commitments, &word(9), 2, &opening).unwrap();
        assert_eq!(
            outcome.verify(&terms, &word(9)),
            Err(BindingError::BadSignature {
                holder: holder(1),
                what: "outcome"
            })
        );
    }

    /// A holder that replaces its commitment once the result is known, before anyone has
    /// signed, gets no honest signature: the others sign over the set they accepted earlier.
    #[test]
    fn a_commitment_made_after_the_result_finds_no_signer() {
        let (terms, commitments, openings) = committed();
        let keys: Vec<_> = (1..=3).map(key).collect();
        let accepted: Vec<_> = openings
            .iter()
            .zip(&keys)
            .map(|(o, key)| accept_commitments(&terms, &commitments, o, key).unwrap())
            .collect();
        // Here the holders share, compute, and see the result.
        let (new, opening) = commit_inputs(&terms, &holder(3), &key(3), &[0]).unwrap();
        let mut replaced = commitments.clone();
        replaced[2] = new;
        let mut signatures: Vec<_> = accepted
            .into_iter()
            .map(|a| a.sign_outcome(&word(9)).unwrap())
            .collect();
        signatures[2] = sign(&terms, &replaced, &word(9), 3, &opening).unwrap();
        let outcome = |commitments: &[SignedCommitment]| SignedOutcome {
            commitments: commitments.to_vec(),
            signatures: signatures.clone(),
        };
        let refused = |i| {
            Err(BindingError::BadSignature {
                holder: holder(i),
                what: "outcome",
            })
        };
        assert_eq!(outcome(&replaced).verify(&terms, &word(9)), refused(1));
        assert_eq!(outcome(&commitments).verify(&terms, &word(9)), refused(3));
    }

    /// An opening survives being taken apart, and only the right key signs for its holder.
    #[test]
    fn an_opening_can_be_stored_and_only_its_holder_signs() {
        let (terms, commitments, openings) = committed();
        let o = &openings[0];
        let rebuilt = InputOpening::from_parts(o.holder().clone(), o.values().to_vec(), *o.nonce());
        assert!(accept_commitments(&terms, &commitments, &rebuilt, &key(1)).is_ok());
        assert_eq!(
            accept_commitments(&terms, &commitments, &rebuilt, &key(2)).err(),
            Some(BindingError::NotOnRoster { holder: holder(1) })
        );
    }

    /// The refusal comes before the holder shares its input, not only when it signs.
    #[test]
    fn a_holder_does_not_accept_an_incomplete_or_forged_set() {
        let (terms, commitments, openings) = committed();
        let refusal = |commitments: &[SignedCommitment]| {
            accept_commitments(&terms, commitments, &openings[0], &key(1)).err()
        };
        assert_eq!(refusal(&commitments), None);
        assert!(refusal(&commitments[..2]).is_some());

        let bad = |i| {
            Some(BindingError::BadSignature {
                holder: holder(i),
                what: "input commitment",
            })
        };
        let mut forged = commitments.clone();
        forged[1].signature[0] ^= 1;
        assert_eq!(refusal(&forged), bad(2));

        // A commitment that holder 3 made for another run.
        let mut other_run = commitments.clone();
        let other_terms = terms_with(8, 2, &[1, 2, 3]);
        other_run[2] = commit_inputs(&other_terms, &holder(3), &key(3), &[1])
            .unwrap()
            .0;
        assert_eq!(refusal(&other_run), bad(3));
    }

    #[test]
    fn a_holder_signs_only_a_set_with_its_own_commitment() {
        let (terms, commitments, openings) = committed();
        let sign = |commitments: &[SignedCommitment], i: u8, opening| {
            sign(&terms, commitments, &word(9), i, opening).map(drop)
        };
        assert_eq!(sign(&commitments, 1, &openings[0]), Ok(()));
        // Someone replaced this holder's commitment by an older one of its own.
        let (older, _) = commit_inputs(&terms, &holder(1), &key(1), &[1, 10]).unwrap();
        let mut replaced = commitments.clone();
        replaced[0] = older;
        assert_eq!(
            sign(&replaced, 1, &openings[0]),
            Err(BindingError::OpeningMismatch { holder: holder(1) })
        );
        assert_eq!(
            sign(&commitments[..2], 1, &openings[0]),
            Err(BindingError::MissingHolder { holder: holder(3) })
        );
        assert_eq!(
            sign(&commitments, 2, &openings[0]),
            Err(BindingError::NotOnRoster { holder: holder(1) })
        );
        assert!(matches!(
            commit_inputs(&terms, &holder(1), &key(2), &[]),
            Err(BindingError::NotOnRoster { .. })
        ));
    }

    #[test]
    fn an_opening_must_match_what_was_signed() {
        let (terms, commitments, openings) = committed();
        let statement = word(9);
        let outcome = signed(&terms, &commitments, &openings, &statement);
        let open = |openings: &[InputOpening]| {
            outcome
                .open_inputs(&terms, &statement, openings)
                .unwrap_err()
        };
        let mismatch = BindingError::OpeningMismatch { holder: holder(2) };
        let changes: [fn(&mut InputOpening); 4] = [
            |o| o.values[0] += 1,
            |o| o.values.swap(0, 1),
            |o| o.values.push(0),
            |o| o.nonce[0] ^= 1,
        ];
        for change in changes {
            let mut changed = openings.clone();
            change(&mut changed[1]);
            assert_eq!(open(&changed), mismatch);
        }
        let mut repeated = openings.clone();
        repeated[2] = openings[1].clone();
        assert_eq!(
            open(&repeated),
            BindingError::DuplicateHolder { holder: holder(2) }
        );
        assert_eq!(
            open(&openings[1..]),
            BindingError::MissingHolder { holder: holder(1) }
        );
        // Openings do not rescue an outcome that does not verify.
        assert!(outcome.open_inputs(&terms, &word(8), &openings).is_err());
    }

    /// Known answers for the messages of `site/specs/mpc-sparql.typ` §7.6, computed with an
    /// independent script from the text of the specification.
    #[test]
    fn commitments_and_signatures_match_the_specification() {
        let terms = terms_with(1, 2, &[2, 1]);
        assert_eq!(
            hex(&terms.digest()),
            "00c868c45ea394f28e152afeba97c81f1db3a129fe04aff8600dbbc914cbf1d6"
        );
        let opening =
            |i: u8, values: &[u64]| InputOpening::from_parts(holder(i), values.to_vec(), [i; 32]);
        let commitments: Vec<_> = [(1u8, opening(1, &[5, 6])), (2, opening(2, &[]))]
            .iter()
            .map(|(i, opening)| sign_commitment(&terms, &key(*i), opening))
            .collect();
        assert_eq!(
            hex(&commitments[0].commitment),
            "0080e30f86e818f57ad7df6019842892c3b826f9843f84ef17a390529ba64280"
        );
        assert_eq!(
            hex(&commitments[1].commitment),
            "00690c7f0397a120223e997110a9a19e7ddecac0cb47ae26b01db09d44b24a1d"
        );
        let outcome = sign(&terms, &commitments, &word(9), 2, &opening(2, &[])).unwrap();
        let hex = |s: [u8; 64]| s.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(commitments[0].signature),
            "94dfb7d44a2117118ae162f75c7e24799501042afd1df154b66d907ee6a64d8c\
             cbe9afef1332c6e557470fcb5f84148df8efd3e403eb8d79dbbc3cd294e8e105"
        );
        assert_eq!(
            hex(outcome.signature),
            "b91922f4a2a0f8615c02405722fb1f04ec3337946356e205109943ea984ce20f\
             7bb9f5825b31498680f6cde4c60533c4057de42ec43f4fa54ba1f36be569df00"
        );
    }

    /// Two commitments to the same input differ, so equal inputs do not show.
    #[test]
    fn commitments_are_randomised() {
        let terms = terms_with(1, 2, &[1]);
        let commit = || commit_inputs(&terms, &holder(1), &key(1), &[5]).unwrap().0;
        assert_ne!(commit().commitment, commit().commitment);
        assert_ne!(
            HolderSigningKey::generate().public_key(),
            HolderSigningKey::generate().public_key()
        );
    }

    #[test]
    fn a_roster_has_distinct_holders_and_keys() {
        let challenge = VerifierChallenge::from_word(word(1));
        let roster = |entries: &[(u8, u8)]| {
            let entries = entries
                .iter()
                .map(|&(h, k)| (holder(h), key(k).public_key()))
                .collect();
            RunTerms::new(challenge, word(2), entries).map(drop)
        };
        let terms = terms_with(1, 2, &[1]);
        assert_eq!((terms.challenge(), terms.query()), (&challenge, &word(2)));
        assert_eq!(roster(&[]), Err(BindingError::EmptyFederation));
        assert_eq!(roster(&[(1, 1), (2, 2)]), Ok(()));
        for repeated in [[(1, 1), (1, 2)], [(1, 1), (2, 1)]] {
            assert!(matches!(
                roster(&repeated),
                Err(BindingError::DuplicateHolder { .. })
            ));
        }
    }

    /// The identity point is a key of small order: anyone can sign for it without strict
    /// verification.
    #[test]
    fn a_small_order_key_verifies_nothing() {
        let mut identity = [0u8; 32];
        identity[0] = 1;
        // R = identity and s = 0 satisfy the cofactored equation for every message.
        let mut signature = [0u8; 64];
        signature[0] = 1;
        assert!(!HolderPublicKey(identity).verifies(b"tag", &word(1), &signature));
    }

    fn result(vars: &[&str], rows: Vec<Vec<Option<Term>>>) -> PartialResult {
        PartialResult {
            holder: HolderId::new("federation"),
            vars: vars.iter().map(|v| Variable::new_unchecked(*v)).collect(),
            rows,
        }
    }

    #[test]
    fn a_result_digest_is_of_a_multiset_of_rows() {
        let a = || Some(Term::from(NamedNode::new_unchecked("http://ex/a")));
        let b = || Some(Term::from(Literal::new_simple_literal("http://ex/a")));
        let base = result(&["x", "y"], vec![vec![a(), None], vec![b(), a()]]);
        let digest = |r: &PartialResult| result_digest(&[r]);
        let mut reordered = base.clone();
        reordered.rows.reverse();
        reordered.holder = HolderId::new("other");
        assert_eq!(digest(&base), digest(&reordered));
        for other in [
            result(&["y", "x"], base.rows.clone()),
            result(&["x", "y"], vec![vec![None, a()], vec![b(), a()]]),
            result(&["x", "y"], vec![vec![b(), None], vec![b(), a()]]),
            result(
                &["x", "y"],
                [base.rows.clone(), vec![vec![a(), None]]].concat(),
            ),
            result(&["x", "y"], vec![]),
        ] {
            assert_ne!(digest(&base), digest(&other), "{other:?}");
        }
        // The boundary between two results counts.
        let empty = result(&[], vec![]);
        assert_ne!(
            result_digest(&[&base, &empty]),
            result_digest(&[&empty, &base])
        );
        assert_ne!(result_digest(&[&base]), result_digest(&[&base, &empty]));
    }

    /// Known answers for the digests that `site/specs/mpc-sparql.typ` defines. They were
    /// computed with an independent script, from the text of the specification.
    #[test]
    fn digests_match_the_specification() {
        let query = query_digest("ASK { ?s ?p ?o }", &[&100_000u64.to_be_bytes(), b"flat"]);
        let disclosed = result(
            &["s", "v"],
            vec![
                vec![Some(BlankNode::new_unchecked("b0").into()), None],
                vec![
                    Some(NamedNode::new_unchecked("http://ex/a").into()),
                    Some(Literal::from(true).into()),
                ],
            ],
        );
        let result = result_digest(&[&disclosed]);
        let challenge = VerifierChallenge::from_word(word(1));
        let keys = ["k2".to_string(), "k1".to_string(), "k2".to_string()];
        let statement = statement_digest(&challenge, &query, &keys, &result);
        assert_eq!(
            hex(&query),
            "004f195339587fc8ef809e8953477b623d51628301aaf49afd5725ff50966c0e"
        );
        assert_eq!(
            hex(&result),
            "00ec12adee18dc72860ec127193f5edeabc8834fa78f3de5303671307063932b"
        );
        // Escapes and the language tag as in canonical N-Triples.
        let literal = Literal::new_language_tagged_literal("a\tb\u{1}", "EN-gb").unwrap();
        assert_eq!(
            hex(&result_digest(&[&self::result(
                &["s"],
                vec![vec![Some(literal.into())]]
            )])),
            "003a5310c69c277b8d35c3610b71a0c174d98f70c2b9a1ce02b0a941495a998b"
        );
        assert_eq!(
            hex(&key_set_digest(&keys)),
            "00e95094b921250a63fb983fa34eb9244ebf2158b15f2ba99519594b2e789987"
        );
        assert_eq!(
            hex(&statement),
            "00640861cd737382871a2029d7ef05dff95fc07cf944cc5674b8b746a4e08b0c"
        );
    }
}
