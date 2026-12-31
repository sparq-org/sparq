//! Research only, externally unaudited. The application authenticates the
//! requester and associates each source with its own current policy. A predicate
//! IRI denotes the asset at that source. No usage ledger or duty evidence is
//! supplied. Hidden means withhold plaintext, never permission to execute.

use std::collections::BTreeMap;

use sparq_fedplan::SourceId;
use sparq_policy::{evaluate, Request, ValidatedPolicy};

use crate::{
    route_operators, PrivateRouting, QueryOperator, RoutingPolicy, SeamError,
    SelectedPrivateSources, SourcePrivacyDescriptor,
};

/// Application profile action for sharing a predicate's bindings with the requester.
pub const DISCLOSE: &str = "urn:sparq:odrl:disclose";

/// Intersect public marks with explicit disclosure grants, then use strict MPC
/// routing even for global IRIs. Missing policy means no public marks. The
/// original descriptors, selection and operator order remain untouched.
///
/// # Errors
/// Propagates all descriptor and operand checks from [`route_operators`].
pub fn split(
    selected: &SelectedPrivateSources,
    privacy: &[SourcePrivacyDescriptor],
    policies: &BTreeMap<SourceId, ValidatedPolicy>,
    requester: &str,
    operators: &[QueryOperator],
) -> Result<PrivateRouting, SeamError> {
    let restricted: Vec<_> = privacy
        .iter()
        .map(|source| {
            let mut builder = SourcePrivacyDescriptor::builder(source.id().clone());
            if let Some(policy) = policies.get(source.id()) {
                for predicate in source.public_predicates() {
                    if !requester.trim().is_empty() && permits(policy, predicate, requester) {
                        builder = builder.public_predicate(predicate);
                    }
                }
            }
            builder.build()
        })
        .collect();
    route_operators(selected, &restricted, operators, RoutingPolicy::Strict)
}

fn permits(policy: &ValidatedPolicy, predicate: &str, requester: &str) -> bool {
    // The general evaluator lets odrl:use subsume custom actions. Require
    // explicit grants in this profile while retaining all prohibitions.
    let mut profile = policy.policy().clone();
    profile.permissions.retain(|rule| {
        rule.action.0 == DISCLOSE
            && rule.target.as_deref() == Some(predicate)
            && rule.assignee.as_deref() == Some(requester)
    });
    let request = Request::new(DISCLOSE).on(predicate).by(requester);
    evaluate(policy, &request).allow
        && profile
            .validate()
            .is_ok_and(|p| evaluate(&p, &request).allow)
}

/// Apply the local disclosure veto before accepting a signed plan. Each party
/// must repeat this check with current policies and the authenticated requester.
/// Policies are local inputs, never added to the plan digest. A fixed run that
/// cannot implement the stricter route must stop before sharing.
///
/// # Errors
/// Returns the first routing mismatch or any normal planning or acceptance error.
pub fn accept(
    inputs: &crate::PlanInputs<'_>,
    claimed: &crate::PlanCommitment,
    party: crate::PlanParty<'_>,
    policies: &BTreeMap<SourceId, ValidatedPolicy>,
    requester: &str,
) -> Result<crate::PlanParameters, SeamError> {
    let plan = crate::plan_query(inputs)?;
    let required = split(
        &plan.selected,
        inputs.privacy,
        policies,
        requester,
        inputs.operators,
    )?;
    // Both routes are built over exactly the same ordered operators.
    if let Some(index) = required
        .routing
        .iter()
        .zip(&plan.routing.routing)
        .position(|(required, planned)| required != planned)
    {
        return Err(SeamError::RunRoutedDifferently { index });
    }
    crate::accept_plan(inputs, claimed, party)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Operand;
    use sparq_mpc::{backend::OperatorClass, pipeline::Routing};
    use sparq_policy::parse_policy_str;

    fn grant() -> ValidatedPolicy {
        parse_policy_str(
            r#"@prefix o: <http://www.w3.org/ns/odrl/2/> .
        <urn:set> a o:Set; o:permission [
        o:action <urn:sparq:odrl:disclose>; o:target <urn:p>; o:assignee <urn:alice> ]."#,
            "turtle",
        )
        .unwrap()
    }

    #[test]
    fn unanimous_explicit_grants_only() {
        let ids = ["a", "b"].map(|s| SourceId(s.into()));
        let mut sources = ids.clone().map(|id| {
            SourcePrivacyDescriptor::builder(id)
                .public_predicate("urn:p")
                .build()
        });
        let ops = [
            Operand::Predicate("urn:p".into()),
            Operand::GlobalIri {
                predicate: "urn:p".into(),
            },
        ]
        .into_iter()
        .enumerate()
        .map(|(i, operand)| {
            QueryOperator::new(i.to_string(), OperatorClass::EqualityJoin, vec![operand])
        })
        .collect::<Vec<_>>();
        let check = |sources: &[_], policies: &BTreeMap<_, _>, requester: &str, expected| {
            let result = split(
                &SelectedPrivateSources::default(),
                sources,
                policies,
                requester,
                &ops,
            )
            .unwrap();
            assert_eq!(
                result.routing.iter().map(|r| r.routing).collect::<Vec<_>>(),
                vec![expected; 2]
            );
        };
        let mut policies = BTreeMap::from([(ids[0].clone(), grant())]);
        check(
            &sources,
            &policies,
            "urn:alice",
            Routing::Hidden(OperatorClass::EqualityJoin),
        );
        policies.insert(ids[1].clone(), grant());
        check(&sources, &policies, "urn:alice", Routing::Disclosed);
        sources.reverse();
        check(&sources, &policies, "urn:alice", Routing::Disclosed);
        check(
            &sources,
            &policies,
            "urn:bob",
            Routing::Hidden(OperatorClass::EqualityJoin),
        );
        sources[0] = SourcePrivacyDescriptor::deny_all(ids[1].clone());
        check(
            &sources,
            &policies,
            "urn:alice",
            Routing::Hidden(OperatorClass::EqualityJoin),
        );
    }
}
