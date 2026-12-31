//! Verifier-side assembly for the signed threshold pipeline (#5543, #5544, #2970).
//!
//! The existing signed query digest covers the threshold and join variable, followed by
//! the accepted plan and descriptor digests. Carry it in the existing M4-v1 query slot.
//! This keeps the plan canonicalisation and every word offset unchanged. Applications
//! must explicitly select this profile and agree on both parameters before signing.
//!
//! Research only, without external audit. Holder signatures attest agreement on the
//! commitments and outcome. They do not establish issuer provenance, correct computation,
//! execution of the plan or a collaborative proof. The statement describes inputs only.
//! The signed outcome remains necessary for the disclosed result and verdict.

use crate::PlanParameters;
use sparq_mpc::{
    key_set_digest, signed_run_terms, verify_signed_response, BindingError, FederatedQuery,
    FederatedResponse, FederatedStatement, HolderId, HolderPublicKey, HolderSegment, MpcError,
    SeenChallenges, SignedOutcome, ValidityWindow, VerifierChallenge,
};

/// Verifier policy for one signed threshold run. Supply all fields independently of the response.
pub struct InputPolicy {
    /// Challenge issued for this run.
    pub challenge: VerifierChallenge,
    /// Local acceptance interval for this challenge. The holders do not sign the clock bounds.
    pub window: ValidityWindow,
    /// Trusted holder signing keys, one per participant.
    pub roster: Vec<(HolderId, HolderPublicKey)>,
    /// Exact expected set of issuer identifiers. Names alone do not authenticate issuers.
    pub expected_issuers: Vec<String>,
}

impl InputPolicy {
    /// Assemble one signed private-input commitment per holder, with no disclosed input rows.
    /// Pass the verifier's accepted plan and its own query with exactly the two parameters
    /// from [PlanParameters::as_parameters]. Keep a shared, durable challenge store across calls.
    ///
    /// # Errors
    ///
    /// Rejects inconsistent local parameters or terms. The signed verifier burns the challenge
    /// before checking the response, including on failure. Window, issuer set and statement
    /// checks then apply without consuming the challenge a second time.
    pub fn assemble(
        self,
        plan: &PlanParameters,
        query: &FederatedQuery<'_>,
        response: &FederatedResponse,
        outcome: &SignedOutcome,
        now: u64,
        seen: &mut dyn SeenChallenges,
    ) -> Result<FederatedStatement, MpcError> {
        if query.public_parameters != plan.as_parameters() {
            return Err(MpcError::Protocol(
                "expected accepted plan and descriptor parameters".into(),
            ));
        }
        let terms = signed_run_terms(query, self.challenge, self.roster)?;
        verify_signed_response(response, outcome, query, &terms, seen)?;
        if !self.window.contains(now) {
            return Err(BindingError::OutsideValidityWindow {
                now,
                not_before: self.window.not_before(),
                not_after: self.window.not_after(),
            }
            .into());
        }
        let keys = key_set_digest(&self.expected_issuers);
        if self.expected_issuers.is_empty()
            || self.expected_issuers.iter().any(|id| id.trim().is_empty())
            || keys != key_set_digest(&response.statement.disclosed_key_set)
        {
            return Err(MpcError::Protocol(
                "expected a nonempty matching issuer set".into(),
            ));
        }
        let segments = outcome
            .commitments
            .iter()
            .map(|signed| {
                HolderSegment::new(
                    signed.holder.clone(),
                    vec![signed.commitment],
                    vec![],
                    0,
                    vec![true],
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(FederatedStatement::new(
            self.challenge,
            *terms.query(),
            keys,
            self.window,
            segments,
        )?)
    }
}
