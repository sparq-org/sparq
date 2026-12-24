//! The composition law between trust-graph admission and ODRL: a prohibition on
//! `(principal, mode, target)` overrides any trust-admitted allow for the same tuple,
//! whichever arrived first, however the prohibition is enforced (stored one-shot deny,
//! stored conditional deny, or attached and evaluated per request) and whether the
//! verdict was derived or remembered. Each case has the allow-only control that shows the
//! grant would otherwise hold, so a deny is never vacuous. With neither source used, the
//! same pod decides exactly as WAC alone does.
//!
//! Runs only with both features on (`--features trust-graph,odrl-bridge`).
#![cfg(all(feature = "trust-graph", feature = "odrl-bridge"))]

#[path = "support/trust_fixture.rs"]
mod trust_fixture;

use sparq_policy::{parse_policy_str, Request, ValidatedPolicy};
use sparq_solid::odrl_bridge::BridgeKind;
use sparq_solid::{Mode, PodStore, Session};
use sparq_trust::admit::Session as TrustSession;
use sparq_trust::policy::ControlGate;
use sparq_trust::store::{TrustDocument, TrustLayer};
use trust_fixture::*;

/// How the trust-admitted allow reaches the view.
#[derive(Clone, Copy, Debug)]
enum Admission {
    /// Explicit rules, installed as a conditional grant.
    Static,
    /// The store's own policy, installed as a conditional grant and remembered.
    Policy,
    /// The per-request snapshot: an unconditional `<Jesse> auth:read <resourceX>`.
    Snapshot,
}
const ADMISSIONS: [Admission; 3] = [Admission::Static, Admission::Policy, Admission::Snapshot];

/// How the prohibition is enforced.
#[derive(Clone, Copy, Debug)]
enum Prohibition {
    OneShot,
    Conditional,
    Attached,
}
const PROHIBITIONS: [Prohibition; 3] =
    [Prohibition::OneShot, Prohibition::Conditional, Prohibition::Attached];

/// The WAC pod, its trust policy trusting the government for ages.
fn store() -> PodStore {
    let (_, pk) = gov_key();
    let mut store = wac_store();
    store
        .put_trust_document(TrustDocument::new(
            TrustLayer::ServerWide,
            1,
            age_rules(GOV_ISSUER, &pk, POD, "P30D"),
            ControlGate::assert_control_gated(),
        ))
        .unwrap();
    store
}

/// Admit Jesse's credential for resourceX; the number of grants now in force for it.
fn admit(store: &mut PodStore, how: Admission) -> usize {
    let (sk, pk) = gov_key();
    let cred = signed_cred(&sk, "25");
    let rules = gov_age_rules(GOV_ISSUER, &pk);
    let target = iri(RESOURCE_X);
    match how {
        Admission::Static => {
            store
                .admit_trust_credential_static(&cred, &rules, &target, ACR_ABAC_RULE)
                .unwrap()
                .installed_count
        }
        Admission::Policy => {
            store
                .admit_trust_credential(&cred, &target, ACR_ABAC_RULE, NOW)
                .unwrap()
                .installed_count
        }
        Admission::Snapshot => {
            let session = TrustSession { agent: iri(JESSE), now_unix_secs: NOW };
            store
                .admit_trust_credential_with_rule(&cred, &rules, &session, &target, ACR_ABAC_RULE)
                .unwrap()
                .installed_grants
                .len()
        }
    }
}

/// Jesse is prohibited from reading resourceX, optionally only under `constraint`.
fn prohibition(constraint: &str) -> ValidatedPolicy {
    parse_policy_str(
        &format!(
            "@prefix odrl: <http://www.w3.org/ns/odrl/2/> .\n\
             @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
             <urn:pol/p> a odrl:Set ; odrl:prohibition [ odrl:action odrl:read ; \
             odrl:target <{RESOURCE_X}> ; odrl:assignee <{JESSE}> {constraint} ] ."
        ),
        "turtle",
    )
    .unwrap()
}

fn read_request() -> Request {
    Request::new("http://www.w3.org/ns/odrl/2/read").on(RESOURCE_X).by(JESSE)
}

fn prohibit(store: &mut PodStore, how: Prohibition) {
    let (policy, request) = (prohibition(""), read_request());
    match how {
        Prohibition::OneShot => {
            assert!(store.materialize_odrl_prohibition(&policy, &request).unwrap().prohibited);
        }
        Prohibition::Conditional => {
            assert!(
                store.materialize_odrl_prohibition_conditional(&policy, &request).unwrap().prohibited
            );
        }
        Prohibition::Attached => store.attach_odrl_policy(policy).unwrap(),
    }
}

/// What `store` decides: every mode each session holds on each resource.
fn decisions(store: &PodStore) -> Vec<(String, String, Mode)> {
    let now = at(NOW);
    let mut held = Vec::new();
    for agent in [Some(ALICE), Some(JESSE), Some("https://mallory.ex/card#me"), None] {
        let s = Session { agent, client: None, issuer: None, now: Some(&now) };
        for resource in [RESOURCE_X, RESOURCE_Y] {
            for mode in [Mode::Read, Mode::Write, Mode::Append, Mode::Control] {
                let allow = store.decide(&s, resource, mode).allow;
                let listed = store.accessible(&s, mode).iter().any(|g| g.as_str() == resource);
                assert_eq!(allow, listed, "{agent:?} {resource} {mode:?}");
                if allow {
                    held.push((agent.unwrap_or("anonymous").into(), resource.into(), mode));
                }
            }
        }
    }
    held
}

/// What the pod's `.acl` alone grants.
fn wac_only() -> Vec<(String, String, Mode)> {
    [RESOURCE_X, RESOURCE_Y].map(|r| (ALICE.to_owned(), r.to_owned(), Mode::Read)).to_vec()
}

#[test]
fn with_neither_source_used_the_pod_decides_as_wac_alone() {
    assert_eq!(decisions(&wac_store()), wac_only());
    // Holding a trust policy grants nothing by itself.
    assert_eq!(decisions(&store()), wac_only());
}

#[test]
fn a_trust_grant_alone_adds_exactly_its_own_tuple() {
    let mut expected = wac_only();
    expected.push((JESSE.into(), RESOURCE_X.into(), Mode::Read));
    for admission in ADMISSIONS {
        let mut store = store();
        assert_eq!(admit(&mut store, admission), 1, "{admission:?}");
        assert_eq!(decisions(&store), expected, "{admission:?}");
    }
}

#[test]
fn a_prohibition_overrides_a_trust_grant_in_either_order() {
    for prohibited in PROHIBITIONS {
        // Deny-only control: the stored conditional deny covers every session on the
        // target (it does not re-check who asks), the other two cover Jesse alone, so
        // neither says anything about Jesse that the admission would not have changed.
        let mut denied_only = store();
        prohibit(&mut denied_only, prohibited);
        let without_trust = decisions(&denied_only);
        assert!(without_trust.contains(&(ALICE.into(), RESOURCE_Y.into(), Mode::Read)));
        if !matches!(prohibited, Prohibition::Conditional) {
            assert_eq!(without_trust, wac_only(), "{prohibited:?}");
        }
        for admission in ADMISSIONS {
            let case = format!("{admission:?} against {prohibited:?}");
            let mut store = store();
            assert_eq!(admit(&mut store, admission), 1, "{case}");
            assert!(reads(&store, JESSE, RESOURCE_X, NOW), "{case}: allow-only control");
            prohibit(&mut store, prohibited);
            assert!(!reads(&store, JESSE, RESOURCE_X, NOW), "{case}: prohibited after admission");
            assert_eq!(decisions(&store), without_trust, "{case}");
            // Presenting the credential again, remembered verdict included, changes nothing.
            assert_eq!(admit(&mut store, admission), 1, "{case}");
            assert!(!reads(&store, JESSE, RESOURCE_X, NOW), "{case}: presented again");

            let mut store = self::store();
            prohibit(&mut store, prohibited);
            assert_eq!(admit(&mut store, admission), 1, "{case}");
            assert_eq!(decisions(&store), without_trust, "{case}: prohibited before admission");
        }
    }
}

/// Both sides conditional: the grant's deadline and the attached prohibition's window are
/// read from the same per-request clock.
#[test]
fn a_time_windowed_prohibition_overrides_within_its_window_only() {
    let from = NOW + 5 * DAY;
    let window = format!(
        "; odrl:constraint [ odrl:leftOperand odrl:dateTime ; odrl:operator odrl:gteq ; \
         odrl:rightOperand \"{}\"^^xsd:dateTime ]",
        at(from)
    );
    for admission in [Admission::Static, Admission::Policy] {
        let mut store = store();
        assert_eq!(admit(&mut store, admission), 1);
        assert!(reads(&store, JESSE, RESOURCE_X, from), "{admission:?}: allow-only control");
        store.attach_odrl_policy(prohibition(&window)).unwrap();
        assert!(reads(&store, JESSE, RESOURCE_X, from - 1), "{admission:?}: before the window");
        assert!(!reads(&store, JESSE, RESOURCE_X, from), "{admission:?}: inside the window");
        // Past the credential's own deadline the grant is gone whatever ODRL says.
        store.detach_odrl_policies();
        assert!(reads(&store, JESSE, RESOURCE_X, from), "{admission:?}: detached");
        assert!(!reads(&store, JESSE, RESOURCE_X, NOW + 40 * DAY), "{admission:?}: lapsed");
    }
}

/// Refreshing the bridge rebuilds the view without trust grants (fail closed) and keeps the
/// deny; a remembered verdict does not survive it, so presenting the credential again is a
/// fresh admission that the deny still overrides until the prohibition is withdrawn.
#[test]
fn an_odrl_refresh_never_lets_a_trust_grant_past_the_deny() {
    let mut store = store();
    prohibit(&mut store, Prohibition::OneShot);
    assert_eq!(admit(&mut store, Admission::Policy), 1);
    store.refresh_odrl_grants().unwrap();
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
    let (sk, _) = gov_key();
    let present = |store: &mut PodStore| {
        let cred = signed_cred(&sk, "25");
        store.admit_trust_credential(&cred, &iri(RESOURCE_X), ACR_ABAC_RULE, NOW).unwrap()
    };
    let out = present(&mut store);
    assert_eq!((out.installed_count, out.cached), (1, false));
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));

    let withdrawn = parse_policy_str(
        "@prefix odrl: <http://www.w3.org/ns/odrl/2/> . <urn:pol/p> a odrl:Set .",
        "turtle",
    )
    .unwrap();
    let (matched, retracted) = store
        .refresh_odrl_grant(&withdrawn, &read_request(), BridgeKind::Prohibition)
        .unwrap();
    assert_eq!((matched, retracted), (true, 1));
    assert!(!present(&mut store).cached);
    assert!(reads(&store, JESSE, RESOURCE_X, NOW), "with the prohibition gone the grant holds");
}
