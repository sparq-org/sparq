//! Native, externally unaudited application profile for one unqualified
//! `urn:sparq:odrl:proveAttestation` duty per explicit disclosure permission.
//! Each party provisions its own request per source and predicate. The source
//! determines the trusted issuer set. The ASK binds the requester and asset.
//! No serialized manifest, status flag or caller assertion discharges a duty.

use super::{accept_checked, permits, BTreeMap, Discharges, SourceId, ValidatedPolicy};
use crate::{PlanCommitment, PlanInputs, PlanParameters, PlanParty, SeamError};
use oxrdf::NamedNode;
use sparq_query_protocol::{ChallengeStore, Identifier, QueryForm, SourceEvidence};
use sparq_zk_query::{
    answer::Answer,
    credential::SuiteEncoder,
    driver::{Compiler, Presentation},
    plan::IssuerSuite,
    request::{IssuerPolicy, Request, SignatureMode},
};

/// Local proof manifest entry. Only the presentation comes from the holder.
/// The application stores the fresh request and independently configured
/// issuer root under the source and predicate when issuing the challenge.
pub struct Entry<'a> {
    /// Contributing source with the duty.
    pub source: &'a SourceId,
    /// Target predicate IRI.
    pub predicate: &'a str,
    /// Locally configured issuer set for this duty.
    pub issuer_root: [u8; 32],
    /// Original verifier request with pinned method and verification key.
    pub request: &'a Request,
    /// Holder's response to that request.
    pub presentation: &'a Presentation,
}

/// Verification inputs owned by this party.
pub struct Verifier<'a> {
    /// Existing authenticated query verifier with a trusted backend.
    pub compiler: &'a Compiler,
    /// This verifier's audience.
    pub audience: &'a Identifier,
    /// Authoritative challenge store shared across requests.
    pub challenges: &'a dyn ChallengeStore,
    /// Current Unix time in seconds.
    pub now: &'a dyn Fn() -> u64,
}

/// Refusal at the application, query verification or plan boundary.
#[derive(Debug)]
pub enum Refusal {
    /// Entry does not correspond to an eligible duty and authenticated ASK.
    Profile,
    /// Existing query verifier declined the evidence.
    Proof(sparq_zk_query::Error),
    /// Ordinary routing or signed-plan refusal.
    Plan(SeamError),
}

/// Exact query to store when issuing this profile's challenge.
/// Returns None for invalid requester or asset IRIs.
pub fn query(requester: &str, predicate: &str) -> Option<String> {
    let party = NamedNode::new(requester).ok()?;
    let asset = NamedNode::new(predicate).ok()?;
    Some(format!(
        "ASK {{ {party} <urn:sparq:odrl:attestedFor> {asset} }}"
    ))
}

impl Verifier<'_> {
    /// Check the supplied manifest, then apply the local policy veto and all
    /// ordinary signed-plan checks. No reusable duty receipt leaves this call.
    /// Verified challenges remain consumed even if a later entry or plan fails.
    ///
    /// # Errors
    /// Refuses duplicate or out-of-profile entries, unsuccessful verification,
    /// non-affirmative answers and all ordinary plan errors.
    pub fn accept(
        &self,
        inputs: &PlanInputs<'_>,
        claimed: &PlanCommitment,
        party: PlanParty<'_>,
        policies: &BTreeMap<SourceId, ValidatedPolicy>,
        requester: &str,
        entries: &[Entry<'_>],
    ) -> Result<PlanParameters, Refusal> {
        let mut verified = Discharges::new();
        for entry in entries {
            let policy = policies.get(entry.source).ok_or(Refusal::Profile)?;
            let request = entry.request;
            if !verified.insert((entry.source, entry.predicate))
                || !inputs
                    .privacy
                    .iter()
                    .any(|s| s.id() == entry.source && s.may_disclose(entry.predicate))
                || request.stored().requirements().source_evidence()
                    != SourceEvidence::IssuerAuthenticated
                || request.stored().audience() != self.audience
                || request.stored().form() != QueryForm::Ask
                || query(requester, entry.predicate).as_deref() != Some(request.stored().query())
                || request.issuer_policy() != &IssuerPolicy::Listed
                || request.issuer_suite() != IssuerSuite::Schnorr
                || request.signature_mode() != SignatureMode::Hidden
                || request.issuer_root().map_err(Refusal::Proof)? != entry.issuer_root
                || request.digest() != entry.presentation.request_digest
            {
                return Err(Refusal::Profile);
            }
            let answer = self
                .compiler
                .verify(
                    request,
                    entry.presentation,
                    &SuiteEncoder,
                    self.audience,
                    self.challenges,
                    self.now,
                )
                .map_err(Refusal::Proof)?;
            if !matches!(answer, Answer::Ask(true))
                || !permits(policy, entry.predicate, requester, true)
            {
                return Err(Refusal::Profile);
            }
        }
        accept_checked(inputs, claimed, party, policies, requester, &verified)
            .map_err(Refusal::Plan)
    }
}
