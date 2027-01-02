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

use crate::{accept_plan, PlanCommitment, PlanInputs, PlanParameters, PlanParty, SeamError};
use sparq_mpc::signed_outcome::issuer::{self, Endorsements, Issuers};
use sparq_mpc::{
    key_set_digest, signed_run_terms, verify_signed_response, BindingError, FederatedQuery,
    FederatedResponse, FederatedStatement, HolderId, HolderPublicKey, HolderSegment, MpcError,
    SeenChallenges, SignedOutcome, ValidityWindow, VerifierChallenge,
};

/// Verifier policy for one signed threshold run. Supply all fields independently of the response.
pub struct InputPolicy {
    plan: PlanParameters,
    routing: Vec<sparq_mpc::OperatorRouting>,
    challenge: VerifierChallenge,
    window: ValidityWindow,
    roster: Vec<(HolderId, HolderPublicKey)>,
    issuers: Issuers,
}

impl InputPolicy {
    /// Recompute and ratify the claimed plan as the verifier. Retain the same roster and
    /// routing for the response check. Independently pin the issuer key for each holder.
    /// The window is local policy for this challenge. Holders do not sign its clock bounds.
    ///
    /// # Errors
    /// Propagates all [accept_plan] checks, including the verifier's disclosure limit.
    pub fn for_plan(
        inputs: &PlanInputs<'_>,
        claimed: &PlanCommitment,
        max_disclosed_operands: Option<usize>,
        challenge: VerifierChallenge,
        window: ValidityWindow,
        issuers: Issuers,
    ) -> Result<Self, SeamError> {
        let plan = accept_plan(
            inputs,
            claimed,
            PlanParty::Verifier {
                max_disclosed_operands,
            },
        )?;
        Ok(Self {
            plan,
            routing: inputs.run_routing.to_vec(),
            challenge,
            window,
            roster: inputs.roster.to_vec(),
            issuers,
        })
    }

    /// Parameters for the verifier's own threshold query.
    pub fn parameters(&self) -> PlanParameters {
        self.plan
    }

    /// Assemble one signed private-input commitment per holder, with no disclosed input rows.
    /// Supply the signed outcome and detached issuer endorsements together. The separate
    /// issuer check authenticates each scalar commitment under the pinned key for its holder.
    /// Pass the verifier's own query with exactly the two parameters
    /// from [PlanParameters::as_parameters]. Keep a shared, durable challenge store across calls.
    ///
    /// # Errors
    ///
    /// Rejects inconsistent local parameters or terms. The signed verifier burns the challenge
    /// before checking the response, including on failure. Window, issuer set and statement
    /// checks then apply without consuming the challenge a second time.
    pub fn assemble(
        self,
        query: &FederatedQuery<'_>,
        response: &FederatedResponse,
        evidence: (&SignedOutcome, &Endorsements),
        now: u64,
        seen: &mut dyn SeenChallenges,
    ) -> Result<FederatedStatement, MpcError> {
        if query.public_parameters != self.plan.as_parameters() {
            return Err(MpcError::Protocol(
                "expected accepted plan and descriptor parameters".into(),
            ));
        }
        let terms = signed_run_terms(query, self.challenge, self.roster)?;
        let (outcome, endorsements) = evidence;
        verify_signed_response(response, outcome, query, &terms, seen)?;
        if self.routing != sparq_mpc::federated_routing(query.threshold)
            || response.routing != self.routing
        {
            return Err(MpcError::Protocol(
                "expected the accepted threshold routing".into(),
            ));
        }
        if !self.window.contains(now) {
            return Err(BindingError::OutsideValidityWindow {
                now,
                not_before: self.window.not_before(),
                not_after: self.window.not_after(),
            }
            .into());
        }
        let keys = issuer::verify(&terms, outcome, &self.issuers, endorsements)?;
        if keys != key_set_digest(&response.statement.disclosed_key_set) {
            return Err(MpcError::Protocol("expected the pinned issuer set".into()));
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
