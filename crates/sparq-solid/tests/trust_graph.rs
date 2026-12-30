//! Trust-graph PoC end-to-end through the REAL `PodStore` (the `trust-graph` feature).
//!
//! Proves: a trusted-government-issued VC `<Jesse> age 25` + a Control-gated trust
//! policy + the `.acr` ABAC rule ⇒ `<Jesse>` gains a real `auth:read` grant on
//! `<resourceX>` that `PodStore::accessible` / `query_as` honour — and the negative
//! cases (untrusted issuer, age 16) do NOT. Plus the strict-additivity check: with the
//! feature compiled in but NO admission call, the store behaves EXACTLY as WAC/ACP.
//!
//! Compiled only under `--features trust-graph`.
//!
//! sq-pfae PoC (issue #940). 🤖 SPARQ agent — trust-graph authorisation PoC.
#![cfg(feature = "trust-graph")]

#[path = "support/trust_fixture.rs"]
mod trust_fixture;

use sparq_core::Graph;
use sparq_solid::{AclStatus, Mode, PodStore, Session};
use sparq_trust::admit::{PresentedCredential, Session as TrustSession};
use sparq_trust::policy::{ControlGate, TrustRule};
use sparq_trust::store::{TrustDocument, TrustLayer, TrustStore};
use sparq_zk::sig::SecretKey;
use trust_fixture::*;

fn jesse_can_read_resource_x(store: &mut PodStore) -> bool {
    let jesse = Session {
        agent: Some(JESSE),
        client: None,
        issuer: None,
        now: None,
    };
    store
        .accessible(&jesse, Mode::Read)
        .iter()
        .any(|n| n.as_str() == RESOURCE_X)
}

#[test]
fn age_25_grants_real_podstore_read_end_to_end() {
    let (sk, pk) = gov_key();
    let mut store = PodStore::new(Graph::load_dataset(&pod_nquads(), "nquads").unwrap());
    store.materialize_wac().unwrap();
    // Baseline: Jesse cannot read resourceX (only Alice is granted by the .acl).
    assert!(
        !jesse_can_read_resource_x(&mut store),
        "baseline: no Jesse read"
    );

    let cred = signed_cred(&sk, "25");
    let rules = gov_age_rules(GOV_ISSUER, &pk);
    let session = TrustSession {
        agent: iri(JESSE),
        now_unix_secs: NOW,
    };
    let outcome = store
        .admit_trust_credential_with_rule(&cred, &rules, &session, &iri(RESOURCE_X), ACR_ABAC_RULE)
        .unwrap();
    assert_eq!(outcome.admitted.len(), 1, "the age fact is admitted");
    assert_eq!(
        outcome.installed_grants.len(),
        1,
        "one read grant derived + installed"
    );
    // The REAL PodStore now grants Jesse read on resourceX.
    assert!(
        jesse_can_read_resource_x(&mut store),
        "age 25 from the trusted gov issuer ⇒ <Jesse> auth:read <resourceX> through the \
         real PodStore (admission + N3 merge + materialise)"
    );
    // And a query as Jesse now sees the resource content.
    // sq-gq28y: explicit GRAPH ?g (empty-default spec flip — identical row count
    // for this single-triple probe as the old union-always bare pattern).
    let q = "SELECT ?t WHERE { GRAPH ?g { ?s <https://ex.dev/ns#title> ?t } }";
    let jesse = Session {
        agent: Some(JESSE),
        client: None,
        issuer: None,
        now: None,
    };
    assert_eq!(store.query_as(&jesse, Mode::Read, q).unwrap().rows.len(), 1);
}

#[test]
fn untrusted_issuer_grants_nothing_through_podstore() {
    let (_gov_sk, gov_pk) = gov_key();
    let forge_sk = SecretKey::from_seed(0x111222);
    let mut store = PodStore::new(Graph::load_dataset(&pod_nquads(), "nquads").unwrap());
    store.materialize_wac().unwrap();
    // Credential signed by the forge key; policy trusts the GOV key → no verify → no admit.
    let cred = signed_cred(&forge_sk, "25");
    let rules = gov_age_rules(GOV_ISSUER, &gov_pk);
    let session = TrustSession {
        agent: iri(JESSE),
        now_unix_secs: NOW,
    };
    let outcome = store
        .admit_trust_credential_with_rule(&cred, &rules, &session, &iri(RESOURCE_X), ACR_ABAC_RULE)
        .unwrap();
    assert!(
        outcome.admitted.is_empty(),
        "untrusted issuer ⇒ nothing admitted"
    );
    assert!(
        !jesse_can_read_resource_x(&mut store),
        "untrusted issuer ⇒ no real access"
    );
}

#[test]
fn age_16_admitted_but_no_grant_through_podstore() {
    let (sk, pk) = gov_key();
    let mut store = PodStore::new(Graph::load_dataset(&pod_nquads(), "nquads").unwrap());
    store.materialize_wac().unwrap();
    let cred = signed_cred(&sk, "16");
    let rules = gov_age_rules(GOV_ISSUER, &pk);
    let session = TrustSession {
        agent: iri(JESSE),
        now_unix_secs: NOW,
    };
    let outcome = store
        .admit_trust_credential_with_rule(&cred, &rules, &session, &iri(RESOURCE_X), ACR_ABAC_RULE)
        .unwrap();
    assert_eq!(
        outcome.admitted.len(),
        1,
        "age 16 is admitted (a trusted age statement)"
    );
    assert!(
        outcome.installed_grants.is_empty(),
        "but the >18 rule denies → no grant"
    );
    assert!(
        !jesse_can_read_resource_x(&mut store),
        "age 16 ⇒ no real access"
    );
}

// --- the static/dynamic admission split (sq-xc4y) ---------------------------

fn read_at(store: &mut PodStore, agent: &str, now: &str) -> bool {
    store
        .accessible(&session(agent, now), Mode::Read)
        .iter()
        .any(|n| n.as_str() == RESOURCE_X)
}

/// THE LOAD-BEARING sq-xc4y SOUNDNESS TEST. Static admission installs a CONDITIONAL
/// grant whose holder + freshness are re-checked PER REQUEST — so the per-request
/// decision is NOT frozen into the materialise-once view:
/// 1. as Jesse, before the deadline → GRANTED;
/// 2. as Jesse, AFTER the freshness deadline → DENIED (the freshness lapsed at query
///    time, without any re-materialise);
/// 3. as a DIFFERENT requester (Mallory), before the deadline → DENIED (the holder
///    binding is re-checked against Session.agent, not frozen as Jesse's allow).
#[test]
fn static_admission_defers_holder_and_freshness_to_query_time() {
    let (sk, pk) = gov_key();
    let mut store = PodStore::new(Graph::load_dataset(&pod_nquads(), "nquads").unwrap());
    store.materialize_wac().unwrap();

    // Credential issued at NOW-1day, P30D window ⇒ deadline = NOW - 1day + 30days.
    let cred = signed_cred(&sk, "25");
    let rules = gov_age_rules(GOV_ISSUER, &pk);
    let outcome = store
        .admit_trust_credential_static(&cred, &rules, &iri(RESOURCE_X), ACR_ABAC_RULE)
        .unwrap();
    assert_eq!(
        outcome.installed_count, 1,
        "one conditional grant installed for the age fact"
    );
    let deadline = cred.issued_at_unix_secs + 30 * 86_400;

    // (1) Jesse, well before the deadline → GRANTED.
    let before = at(NOW);
    assert!(
        read_at(&mut store, JESSE, &before),
        "static admission ⇒ Jesse is granted read while the credential is fresh"
    );

    // (2) Jesse, AFTER the freshness deadline → DENIED, without a re-materialise. This
    // is the proof the freshness is NOT frozen into the view.
    let after = at(deadline + 86_400);
    assert!(
        !read_at(&mut store, JESSE, &after),
        "a request past trust:freshWithin is denied at QUERY TIME — the freshness was \
         deferred to the per-request conditional check, not frozen into the view (sq-xc4y)"
    );

    // (3) Mallory (a different requester), before the deadline → DENIED. The holder
    // binding is re-checked against Session.agent; the grant is pinned to Jesse.
    let mallory = "https://mallory.ex/card#me";
    assert!(
        !read_at(&mut store, mallory, &before),
        "a different requester (Mallory) is denied — the holder binding is re-checked \
         per request against Session.agent, never frozen as a bare allow (sq-xc4y)"
    );

    // (4) And the fresh-Jesse request still works (idempotent, repeatable check).
    assert!(
        read_at(&mut store, JESSE, &before),
        "still granted for fresh Jesse"
    );
}

/// A grant is in force from the credential's issue time, for the rule's freshness window.
#[test]
fn a_static_grant_starts_at_the_issue_time() {
    let (sk, pk) = gov_key();
    let mut store = PodStore::new(Graph::load_dataset(&pod_nquads(), "nquads").unwrap());
    store.materialize_wac().unwrap();
    let rules = gov_age_rules(GOV_ISSUER, &pk);
    let mut cred = signed_cred(&sk, "25");
    let day = 86_400;
    for issued_at in [NOW + 100 * day, NOW + 200 * day] {
        cred.issued_at_unix_secs = issued_at;
        store
            .admit_trust_credential_static(&cred, &rules, &iri(RESOURCE_X), ACR_ABAC_RULE)
            .unwrap();
    }
    for (days, reads) in [(0, false), (99, false), (100, true), (130, true), (131, false), (200, true)] {
        assert_eq!(read_at(&mut store, JESSE, &at(NOW + days * day)), reads, "day {days}");
    }
}

/// A credential admitted for one resource grants nothing on another the rule names.
#[test]
fn grants_are_installed_on_the_admitted_target_only() {
    const Y: &str = "https://pod.ex/resourceY";
    let (sk, pk) = gov_key();
    let mut rules = gov_age_rules(GOV_ISSUER, &pk);
    for rule in &mut rules {
        rule.scope = iri("https://pod.ex/");
    }
    let cred = signed_cred(&sk, "25");
    let pod = pod_nquads() + &format!("<{Y}#it> <https://ex.dev/ns#title> \"y\" <{Y}> .\n");
    let session = TrustSession {
        agent: iri(JESSE),
        now_unix_secs: NOW,
    };
    for (target, granted) in [(RESOURCE_X, vec![RESOURCE_X]), (Y, vec![])] {
        for snapshot in [false, true] {
            let mut store = PodStore::new(Graph::load_dataset(&pod, "nquads").unwrap());
            store.materialize_wac().unwrap();
            let target = iri(target);
            let installed = if snapshot {
                store
                    .admit_trust_credential_with_rule(&cred, &rules, &session, &target, ACR_ABAC_RULE)
                    .unwrap()
                    .installed_grants
                    .len()
            } else {
                store
                    .admit_trust_credential_static(&cred, &rules, &target, ACR_ABAC_RULE)
                    .unwrap()
                    .installed_count
            };
            assert_eq!(installed, granted.len(), "{target} snapshot {snapshot}");
            let now = at(NOW);
            let jesse = Session {
                agent: Some(JESSE),
                now: Some(&now),
                ..Session::default()
            };
            let read = store.accessible(&jesse, Mode::Read);
            let read: Vec<&str> = read.iter().map(|n| n.as_str()).collect();
            assert_eq!(read, granted, "{target} snapshot {snapshot}");
        }
    }
}

/// A deny the rule derives holds on a resource other than the admitted one too.
#[test]
fn a_derived_deny_is_installed_on_any_resource() {
    const Y: &str = "https://pod.ex/resourceY";
    let (sk, pk) = gov_key();
    let acl = "http://www.w3.org/ns/auth/acl#";
    let mut pod = pod_nquads() + &format!("<{Y}#it> <https://ex.dev/ns#title> \"y\" <{Y}> .\n");
    for (p, o) in [
        ("http://www.w3.org/1999/02/22-rdf-syntax-ns#type".to_owned(), format!("{acl}Authorization")),
        (format!("{acl}agent"), JESSE.to_owned()),
        (format!("{acl}accessTo"), Y.to_owned()),
        (format!("{acl}mode"), format!("{acl}Read")),
    ] {
        pod += &format!("<{Y}.acl#a> <{p}> <{o}> <{Y}.acl> .\n");
    }
    let mut store = PodStore::new(Graph::load_dataset(&pod, "nquads").unwrap());
    store.materialize_wac().unwrap();
    let jesse = Session {
        agent: Some(JESSE),
        ..Session::default()
    };
    let read = |store: &PodStore| {
        let read = store.accessible(&jesse, Mode::Read);
        read.iter().map(|n| n.as_str().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(read(&store), [Y]);
    let rule = format!(
        "@prefix schema: <http://schema.org/> . @prefix auth: <https://sparq.dev/ns/auth#> .\n\
         {{ ?x schema:age ?y }} => {{ ?x auth:read <{RESOURCE_X}> . ?x auth:denyRead <{Y}> }} ."
    );
    let session = TrustSession {
        agent: iri(JESSE),
        now_unix_secs: NOW,
    };
    let rules = gov_age_rules(GOV_ISSUER, &pk);
    store
        .admit_trust_credential_with_rule(&signed_cred(&sk, "25"), &rules, &session, &iri(RESOURCE_X), &rule)
        .unwrap();
    assert_eq!(read(&store), [RESOURCE_X]);
}

/// Each allow holds on the admitted target only and each deny anywhere, whatever the mode. Any other
/// `auth:` property fails the call and installs nothing.
#[test]
fn every_mode_has_its_deny_and_nothing_else_is_accepted() {
    const Y: &str = "https://pod.ex/resourceY";
    let (sk, pk) = gov_key();
    let rules = gov_age_rules(GOV_ISSUER, &pk);
    let session = TrustSession {
        agent: iri(JESSE),
        now_unix_secs: NOW,
    };
    let derive = |head: &str| {
        let mut store = PodStore::new(Graph::load_dataset(&pod_nquads(), "nquads").unwrap());
        store.materialize_wac().unwrap();
        let rule = format!(
            "@prefix schema: <http://schema.org/> . @prefix auth: <https://sparq.dev/ns/auth#> .\n\
             {{ ?x schema:age ?y }} => {{ {head} }} ."
        );
        let out = store.admit_trust_credential_with_rule(
            &signed_cred(&sk, "25"),
            &rules,
            &session,
            &iri(RESOURCE_X),
            &rule,
        );
        let read = jesse_can_read_resource_x(&mut store);
        (out.map(|out| out.installed_grants.len()), read)
    };
    for mode in ["read", "write", "append", "control"] {
        let deny = format!("deny{}{}", mode[..1].to_uppercase(), &mode[1..]);
        let head = |p: &str, o: &str| format!("?x auth:{p} <{o}>");
        assert_eq!(derive(&head(mode, RESOURCE_X)).0, Ok(1), "{mode}");
        assert_eq!(derive(&head(mode, Y)).0, Ok(0), "{mode}");
        assert_eq!(derive(&head(&deny, RESOURCE_X)).0, Ok(1), "{deny}");
        assert_eq!(derive(&head(&deny, Y)).0, Ok(1), "{deny}");
    }
    for other in [
        format!("<{Y}> auth:withheld true"),
        format!("<urn:g> auth:effect auth:Deny ; auth:agent ?x ; auth:graph <{RESOURCE_X}>"),
        format!("<urn:g> auth:graph <{Y}>"),
    ] {
        let (out, read) = derive(&format!("?x auth:read <{RESOURCE_X}> . {other}"));
        assert!(out.unwrap_err().contains("does not install"), "{other}");
        assert!(!read, "{other}");
    }
}

/// STRICT ADDITIVITY (G6): with the `trust-graph` feature compiled in but NO admission
/// call made, the store's auth view is IDENTICAL to a plain WAC materialise — the
/// feature is additive, never a behaviour change to the WAC/ACP path. (The byte-level
/// feature-OFF parity is asserted by the always-compiled WAC/ACP test suites, which
/// run unchanged in both feature states; this test pins the in-feature no-op.)
#[test]
fn strict_additivity_no_admission_is_unchanged_wac() {
    let mut a = PodStore::new(Graph::load_dataset(&pod_nquads(), "nquads").unwrap());
    a.materialize_wac().unwrap();
    let alice = Session {
        agent: Some("https://alice.ex/card#me"),
        client: None,
        issuer: None,
        now: None,
    };
    // Alice's legit Read is intact; Jesse has nothing — exactly WAC.
    assert!(a
        .accessible(&alice, Mode::Read)
        .iter()
        .any(|n| n.as_str() == RESOURCE_X));
    assert!(!jesse_can_read_resource_x(&mut a));
    // No admission call was made → the auth view is the plain WAC view.
}

/// A resource whose access control document cannot be used gets no trust grant either:
/// the admitted credential installs its grant, and the resource stays withheld.
#[test]
fn trust_grants_do_not_apply_to_a_withheld_resource() {
    let acp = "http://www.w3.org/ns/solid/acp#";
    let acl = "http://www.w3.org/ns/auth/acl#";
    let acr = format!("{RESOURCE_X}.acr");
    let pod = format!(
        "<{RESOURCE_X}#it> <https://ex.dev/ns#title> \"x\" <{RESOURCE_X}> .\n\
         <{acr}> <{acp}accessControl> <{acr}#c> <{acr}> .\n\
         <{acr}#c> <{acp}apply> <{acr}#p> <{acr}> .\n\
         <{acr}#p> <{acp}allow> <{acl}Read> <{acr}> .\n\
         <{acr}#p> <{acp}anyOf> <{acr}#m> <{acr}> .\n\
         <{acr}#m> <{acp}agent> <https://alice.ex/card#me> <{acr}> .\n\
         <https://elsewhere.ex/x#n> <https://ex.dev/ns#t> \"t\" <{acr}> .\n"
    );
    let (sk, pk) = gov_key();
    let mut store = PodStore::new(Graph::load_dataset(&pod, "nquads").unwrap());
    store.materialize_acp().unwrap();
    let cred = signed_cred(&sk, "25");
    let rules = gov_age_rules(GOV_ISSUER, &pk);
    let outcome = store
        .admit_trust_credential_static(&cred, &rules, &iri(RESOURCE_X), ACR_ABAC_RULE)
        .unwrap();
    assert_eq!(outcome.installed_count, 1, "the grant is installed");
    assert!(!read_at(&mut store, JESSE, &at(NOW)), "the withheld resource stays closed");
}

// --- the store's own trust policy (`PodStore::admit_trust_credential`) -------

fn document(layer: TrustLayer, version: u64, rules: Vec<TrustRule>) -> TrustDocument {
    TrustDocument::new(layer, version, rules, ControlGate::assert_control_gated())
}

fn container(path: &str) -> TrustLayer {
    TrustLayer::Container(iri(path))
}

/// A WAC pod whose server-wide policy trusts the government for ages across the pod, and
/// the credential for Jesse's age.
fn policy_store() -> (PodStore, PresentedCredential) {
    let (sk, pk) = gov_key();
    let mut store = wac_store();
    store
        .put_trust_document(document(
            TrustLayer::ServerWide,
            1,
            age_rules(GOV_ISSUER, &pk, POD, "P30D"),
        ))
        .unwrap();
    (store, signed_cred(&sk, "25"))
}

/// Present `cred` for resourceX at `now`; `(installed, answered from the cache)`.
fn present(store: &mut PodStore, cred: &PresentedCredential, now: i64) -> (usize, bool) {
    let out = store
        .admit_trust_credential(cred, &iri(RESOURCE_X), ACR_ABAC_RULE, now)
        .unwrap();
    (out.installed_count, out.cached)
}

#[test]
fn store_policy_admits_and_a_repeat_is_answered_from_the_cache() {
    let (mut store, cred) = policy_store();
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(present(&mut store, &cred, NOW), (1, false));
    assert!(reads(&store, JESSE, RESOURCE_X, NOW));
    assert!(!reads(&store, "https://mallory.ex/card#me", RESOURCE_X, NOW));

    let generation = store.auth_generation();
    assert_eq!(present(&mut store, &cred, NOW + 5), (1, true));
    assert_eq!(store.auth_generation(), generation, "a cached verdict rebuilds nothing");

    // Every other input makes it a different admission: evidence, target and ABAC rule.
    let mut later = cred.clone();
    later.issued_at_unix_secs += 60;
    assert_eq!(present(&mut store, &later, NOW), (1, false));
    let (sk, _) = gov_key();
    assert_eq!(present(&mut store, &signed_cred(&sk, "16"), NOW), (0, false));
    let deny_rule = ACR_ABAC_RULE.replace("18", "30");
    let out = store.admit_trust_credential(&cred, &iri(RESOURCE_X), &deny_rule, NOW).unwrap();
    assert_eq!((out.installed_count, out.cached), (0, false));
    let out = store.admit_trust_credential(&cred, &iri(RESOURCE_Y), ACR_ABAC_RULE, NOW).unwrap();
    assert_eq!((out.installed_count, out.cached), (0, false), "the rule grants resourceX only");
    assert!(!reads(&store, JESSE, RESOURCE_Y, NOW));
}

#[test]
fn no_server_wide_policy_admits_nothing() {
    let (sk, pk) = gov_key();
    let mut store = wac_store();
    let cred = signed_cred(&sk, "25");
    assert_eq!(present(&mut store, &cred, NOW), (0, false));
    // A per-`.acr` document alone has no ceiling to narrow.
    store
        .put_trust_document(document(container(POD), 1, age_rules(GOV_ISSUER, &pk, POD, "P30D")))
        .unwrap();
    assert_eq!(present(&mut store, &cred, NOW), (0, false));
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
}

#[test]
fn a_covering_document_narrows_and_cannot_broaden() {
    let (_, pk) = gov_key();
    let (mut store, cred) = policy_store();
    assert_eq!(present(&mut store, &cred, NOW), (1, false));
    assert!(reads(&store, JESSE, RESOURCE_X, NOW + 5 * DAY));

    // Two days of freshness instead of thirty: the thirty-day grant goes with the document
    // that shortened it, before anyone presents the credential again.
    let narrowed = document(container(POD), 1, age_rules(GOV_ISSUER, &pk, POD, "P2D"));
    assert_eq!(store.put_trust_document(narrowed).unwrap(), 1);
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(present(&mut store, &cred, NOW), (1, false));
    assert!(reads(&store, JESSE, RESOURCE_X, NOW));
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW + 5 * DAY));

    // An issuer only the container document names is not trusted.
    let other = SecretKey::from_seed(0x111222);
    let mut rules = age_rules("https://other.example/issuer", &other.public_key(), POD, "P30D");
    rules.extend(age_rules(GOV_ISSUER, &pk, POD, "P2D"));
    store.put_trust_document(document(container(POD), 2, rules)).unwrap();
    assert_eq!(present(&mut store, &signed_cred(&other, "25"), NOW), (0, false));
}

#[test]
fn a_policy_change_retracts_only_what_it_covers() {
    let (_, pk) = gov_key();
    let rules = |fresh| age_rules(GOV_ISSUER, &pk, POD, fresh);
    let (mut store, cred) = policy_store();
    present(&mut store, &cred, NOW);

    // A document elsewhere changes nothing here.
    let elsewhere = document(container("https://pod.ex/other/"), 1, rules("P1D"));
    assert_eq!(store.put_trust_document(elsewhere).unwrap(), 0);
    assert_eq!(present(&mut store, &cred, NOW), (1, true));

    // A replayed version is refused and changes nothing.
    assert!(store
        .put_trust_document(document(TrustLayer::ServerWide, 1, rules("P1D")))
        .is_err());
    assert_eq!(present(&mut store, &cred, NOW), (1, true));

    // Revoking the server-wide document withdraws the grant at once and for good, also when
    // a document with the version of the revoked one takes its place.
    assert!(reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(store.revoke_trust_document(&TrustLayer::ServerWide).unwrap(), 1);
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(present(&mut store, &cred, NOW), (0, false));
    let other = SecretKey::from_seed(0x111222);
    let untrusting = age_rules(GOV_ISSUER, &other.public_key(), POD, "P30D");
    store.put_trust_document(document(TrustLayer::ServerWide, 1, untrusting)).unwrap();
    assert_eq!(present(&mut store, &cred, NOW), (0, false));
    assert!(reads(&store, ALICE, RESOURCE_X, NOW), "the static grant stands throughout");
}

/// Replacing the whole policy retracts everything admitted under the previous one, even
/// when every version number matches.
#[test]
fn replacing_the_policy_retracts_its_grants() {
    let (mut store, cred) = policy_store();
    present(&mut store, &cred, NOW);
    let same_versions = store.trust_store().clone();
    assert_eq!(store.set_trust_store(same_versions).unwrap(), 1);
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(present(&mut store, &cred, NOW), (1, false));
    assert_eq!(store.set_trust_store(TrustStore::new()).unwrap(), 1);
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
}

#[test]
fn a_revoked_credential_loses_its_grant_and_a_forged_copy_revokes_nothing() {
    let (mut store, cred) = policy_store();
    present(&mut store, &cred, NOW);

    // The same claims without the issuer's signature: refused, and Jesse keeps the grant.
    let mut forged = cred.clone();
    forged.issuer_signature_hex = SecretKey::from_seed(7).sign_commitment(
        &sparq_zk::commit::commit_triples(
            &forged.graph,
            sparq_zk::encode::salt_from_bytes(&forged.salt),
        )
        .unwrap()
        .commitment,
    );
    assert_eq!(present(&mut store, &forged, NOW), (0, false));
    assert!(reads(&store, JESSE, RESOURCE_X, NOW));

    // Presented as revoked, whatever the presentation says about its age.
    let mut revoked = cred.clone();
    revoked.revoked = true;
    revoked.issued_at_unix_secs += 60;
    assert_eq!(present(&mut store, &revoked, NOW), (0, false));
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));

    // Withdrawn by a status check, for the explicit-rules path as well.
    let (_, pk) = gov_key();
    assert_eq!(present(&mut store, &cred, NOW), (1, false));
    store
        .admit_trust_credential_static(&cred, &gov_age_rules(GOV_ISSUER, &pk), &iri(RESOURCE_X), ACR_ABAC_RULE)
        .unwrap();
    assert_eq!(store.revoke_trust_credential(&cred).unwrap(), 2);
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(store.revoke_trust_credential(&cred).unwrap(), 0);
}

#[test]
fn a_lapsed_credential_is_neither_installed_nor_kept() {
    let (mut store, cred) = policy_store();
    present(&mut store, &cred, NOW);
    let deadline = cred.issued_at_unix_secs + 30 * DAY;
    assert_eq!(present(&mut store, &cred, deadline), (1, true), "the deadline is inclusive");
    assert!(reads(&store, JESSE, RESOURCE_X, deadline));
    assert_eq!(present(&mut store, &cred, deadline + 1), (0, false));
    // Not even a session whose clock is behind finds the grant.
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));

    // Nor is one issued after the time it is presented at.
    let issued = cred.issued_at_unix_secs;
    assert_eq!(present(&mut store, &cred, issued - 1), (0, false));
    assert_eq!(present(&mut store, &cred, issued), (1, false));
}

/// A static re-materialization rebuilds the view without trust grants, so a verdict from
/// before it is not reused: the credential must be presented, and checked, again.
#[test]
fn a_rebuilt_view_forgets_every_verdict() {
    let (mut store, cred) = policy_store();
    present(&mut store, &cred, NOW);
    store.materialize_wac().unwrap();
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(present(&mut store, &cred, NOW), (1, false));
    assert!(reads(&store, JESSE, RESOURCE_X, NOW));
}

/// The explicit-rules entry point runs the same path, and a policy change leaves what it
/// installed alone, also where the two rest on one conditional grant.
#[test]
fn explicit_rules_are_cached_and_outlive_a_policy_change() {
    let (_, pk) = gov_key();
    let (mut store, cred) = policy_store();
    present(&mut store, &cred, NOW);
    let rules = gov_age_rules(GOV_ISSUER, &pk);
    let mut explicit = |rules: &[TrustRule]| {
        let out = store
            .admit_trust_credential_static(&cred, rules, &iri(RESOURCE_X), ACR_ABAC_RULE)
            .unwrap();
        (out.installed_count, out.cached)
    };
    assert_eq!(explicit(&rules), (1, false));
    assert_eq!(explicit(&rules), (1, true));
    assert_eq!(explicit(&[]), (0, false), "no rules, no verdict, whatever others admitted");
    assert_eq!(store.revoke_trust_document(&TrustLayer::ServerWide).unwrap(), 1);
    assert!(reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(present(&mut store, &cred, NOW), (0, false));
}

/// Rules parsed afresh for each presentation are the same rules under new blank-node labels:
/// they replace the verdict they repeat, so verdicts do not pile up.
#[test]
fn explicit_rules_parsed_afresh_replace_their_verdict() {
    let (sk, pk) = gov_key();
    let mut store = wac_store();
    let cred = signed_cred(&sk, "25");
    for _ in 0..3 {
        let rules = gov_age_rules(GOV_ISSUER, &pk);
        let out = store
            .admit_trust_credential_static(&cred, &rules, &iri(RESOURCE_X), ACR_ABAC_RULE)
            .unwrap();
        assert_eq!(out.installed_count, 1);
        assert!(reads(&store, JESSE, RESOURCE_X, NOW));
    }
    assert_eq!(store.revoke_trust_credential(&cred).unwrap(), 1);
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
}

/// The same credential with its signature written in other letters is still that credential.
#[test]
fn a_re_encoded_credential_replaces_its_verdict() {
    let (mut store, cred) = policy_store();
    assert_eq!(present(&mut store, &cred, NOW), (1, false));
    let mut upper = cred.clone();
    upper.issuer_signature_hex = cred.issuer_signature_hex.to_uppercase();
    assert_ne!(upper, cred);
    assert_eq!(present(&mut store, &upper, NOW), (1, false));
    assert!(reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(store.revoke_trust_credential(&upper).unwrap(), 1);
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
}

/// Replacing the whole policy retracts what the policy admitted, not what a caller did under
/// its own rules.
#[test]
fn replacing_the_policy_leaves_explicit_grants() {
    let (_, pk) = gov_key();
    let (mut store, cred) = policy_store();
    present(&mut store, &cred, NOW);
    store
        .admit_trust_credential_static(&cred, &gov_age_rules(GOV_ISSUER, &pk), &iri(RESOURCE_X), ACR_ABAC_RULE)
        .unwrap();
    assert_eq!(store.set_trust_store(TrustStore::default()).unwrap(), 1);
    assert!(reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(store.revoke_trust_credential(&cred).unwrap(), 1);
}

/// An access-control write that rebuilds only its own origin drops trust grants too, and the
/// credential presented again gets its grant back.
#[test]
fn a_scoped_rebuild_drops_trust_grants() {
    let acl = |pod: &str, agent: &str| {
        let ns = "http://www.w3.org/ns/auth/acl#";
        format!(
            "<{pod}.acl#a> a <{ns}Authorization> ; <{ns}default> <{pod}> ; \
             <{ns}accessTo> <{pod}> ; <{ns}agent> <{agent}> ; <{ns}mode> <{ns}Read> ."
        )
    };
    let (mut store, cred) = policy_store();
    let write = |store: &mut PodStore, pod: &str, agent: &str| {
        store.put_acl(&format!("{pod}.acl"), &acl(pod, agent), "turtle").unwrap();
        store.last_rebuild().unwrap().scoped_origins
    };
    write(&mut store, "https://p1.ex/", ALICE);
    write(&mut store, "https://p2.ex/", ALICE);
    assert_eq!(present(&mut store, &cred, NOW), (1, false));
    assert!(write(&mut store, "https://p1.ex/", JESSE).is_some(), "the rebuild was scoped");
    assert!(!reads(&store, JESSE, RESOURCE_X, NOW));
    assert_eq!(present(&mut store, &cred, NOW), (1, false), "not answered from the old verdict");
    assert!(reads(&store, JESSE, RESOURCE_X, NOW));
}

/// Retracting the only grant of a materialized view leaves "nothing granted", not
/// "never materialized".
#[test]
fn retracting_the_last_grant_keeps_the_view_materialized() {
    let (sk, pk) = gov_key();
    let nq = format!(
        "<{RESOURCE_X}#it> <https://ex.dev/ns#title> \"x\" <{RESOURCE_X}> .\n\
         <{POD}.acl#a> <https://ex.dev/ns#note> \"no authorization\" <{POD}.acl> .\n"
    );
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").unwrap());
    store.materialize_wac().unwrap();
    let server = document(TrustLayer::ServerWide, 1, age_rules(GOV_ISSUER, &pk, POD, "P30D"));
    store.put_trust_document(server).unwrap();
    assert_eq!(present(&mut store, &signed_cred(&sk, "25"), NOW), (1, false));
    store.revoke_trust_document(&TrustLayer::ServerWide).unwrap();
    let now = at(NOW);
    let decision = store.decide(&session(JESSE, &now), RESOURCE_X, Mode::Read);
    assert_eq!((decision.allow, decision.status), (false, AclStatus::Resolved));
}
