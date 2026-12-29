//! The bridge ledger against a from-scratch oracle.
//!
//! A refresh rebuilds the auth view from the ledger, so the ledger must hold every
//! recorded decision that is still in force: refreshing, or re-materializing the static
//! rules, must give the view that evaluating each live recorded request on a fresh store
//! gives.
#![cfg(feature = "odrl-bridge")]

use sparq_core::Graph;
use sparq_policy::{parse_policy_str, Request, ValidatedPolicy, Value};
use sparq_solid::odrl_bridge::{
    materialize_permission, materialize_policy, materialize_prohibition,
    materialize_prohibition_conditional,
};
use sparq_solid::{
    BridgeKind, BridgeOutcome, Mode, PodStore, Session, AUTH_BRIDGED_GRAPH, AUTH_GRAPH,
};
use std::collections::BTreeSet;

const N1: &str = "https://pod.ex/notes/n1";
const N2: &str = "https://pod.ex/notes/n2";
const COLL: &str = "https://pod.ex/coll";
const TEAM: &str = "https://pod.ex/team";
/// A collection no policy names.
const OTHER: &str = "https://pod.ex/other";
const RECIPIENT: &str = "http://www.w3.org/ns/odrl/2/recipient";
const ALICE: &str = "https://alice.ex/card#me";
const BOB: &str = "https://bob.ex/card#me";

/// Both notes, each readable and writable by alice and bob under WAC.
fn pod() -> PodStore {
    let mut nq = String::new();
    for n in [N1, N2] {
        nq += &format!("<{n}#it> <https://ex.dev/ns#title> \"t\" <{n}> .\n");
        let (acl, wac) = (format!("{n}.acl"), "http://www.w3.org/ns/auth/acl#");
        for (p, o) in [
            (
                "http://www.w3.org/1999/02/22-rdf-syntax-ns#type".to_owned(),
                format!("{wac}Authorization"),
            ),
            (format!("{wac}accessTo"), n.to_owned()),
            (format!("{wac}agent"), ALICE.to_owned()),
            (format!("{wac}agent"), BOB.to_owned()),
            (format!("{wac}mode"), format!("{wac}Read")),
            (format!("{wac}mode"), format!("{wac}Write")),
        ] {
            nq += &format!("<{acl}#a> <{p}> <{o}> <{acl}> .\n");
        }
    }
    PodStore::new(Graph::load_dataset(&nq, "nquads").unwrap())
}

fn wac_pod() -> PodStore {
    let mut store = pod();
    store.materialize_wac().unwrap();
    store
}

/// A policy named `iri` (a blank node when `None`) holding `rules`.
fn policy(iri: Option<&str>, rules: &str) -> ValidatedPolicy {
    let subject = iri.map_or("[]".to_owned(), |i| format!("<{i}>"));
    parse_policy_str(
        &format!(
            "@prefix odrl: <http://www.w3.org/ns/odrl/2/> . \
             @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . \
             {subject} a odrl:Set {rules} ."
        ),
        "turtle",
    )
    .unwrap()
}

fn rule(kind: &str, action: &str, target: &str, party: &str) -> String {
    format!(
        "; odrl:{kind} [ odrl:action odrl:{action} ; odrl:target <{target}> ; \
         odrl:assignee <{party}> ]"
    )
}

fn req(action: &str, target: &str, party: &str) -> Request {
    Request::new(format!("http://www.w3.org/ns/odrl/2/{action}"))
        .on(target)
        .by(party)
}

fn can(store: &PodStore, agent: Option<&str>, mode: Mode, target: &str) -> bool {
    let session = Session {
        agent,
        ..Session::default()
    };
    store
        .accessible(&session, mode)
        .iter()
        .any(|g| g.as_str() == target)
}

fn materialize(
    store: &mut PodStore,
    p: &ValidatedPolicy,
    r: &Request,
    kind: BridgeKind,
) -> BridgeOutcome {
    match kind {
        BridgeKind::Permission => store.materialize_odrl_permission(p, r),
        BridgeKind::Prohibition => store.materialize_odrl_prohibition(p, r),
        BridgeKind::Policy => store.materialize_odrl_policy(p, r),
        BridgeKind::PermissionConditional => store.materialize_odrl_permission_conditional(p, r),
        BridgeKind::ProhibitionConditional => store.materialize_odrl_prohibition_conditional(p, r),
        #[cfg(feature = "count-enforcement")]
        BridgeKind::PermissionCounted => {
            let counter: std::sync::Arc<dyn sparq_policy::UsageCounterStore + Send + Sync> =
                std::sync::Arc::new(sparq_policy::InMemoryCounterStore::new());
            store.materialize_odrl_permission_counted(p, r, &counter)
        }
    }
    .unwrap()
}

const DENY_KINDS: [BridgeKind; 3] = [
    BridgeKind::Prohibition,
    BridgeKind::Policy,
    BridgeKind::ProhibitionConditional,
];

/// Every entry point's kind.
const KINDS: &[BridgeKind] = &[
    BridgeKind::Permission,
    BridgeKind::Prohibition,
    BridgeKind::Policy,
    BridgeKind::PermissionConditional,
    BridgeKind::ProhibitionConditional,
    #[cfg(feature = "count-enforcement")]
    BridgeKind::PermissionCounted,
];

#[test]
fn each_action_on_an_asset_keeps_its_own_entry() {
    for kind in DENY_KINDS {
        let mut store = wac_pod();
        for action in ["modify", "read"] {
            let p = policy(Some("urn:p"), &rule("prohibition", action, N1, ALICE));
            assert!(materialize(&mut store, &p, &req(action, N1, ALICE), kind).prohibited);
        }
        for _ in 0..2 {
            assert_eq!(store.refresh_odrl_grants().unwrap(), 0, "{kind:?}");
            assert!(!can(&store, Some(ALICE), Mode::Write, N1), "{kind:?}");
            assert!(!can(&store, Some(ALICE), Mode::Read, N1), "{kind:?}");
            store.materialize_wac().unwrap();
        }
        assert_eq!(store.bridge_ledger().entries().len(), 2, "{kind:?}");
    }
}

#[test]
fn a_batch_keeps_an_entry_per_action() {
    let mut store = wac_pod();
    let rules = rule("prohibition", "modify", N1, ALICE) + &rule("prohibition", "read", N1, ALICE);
    let requests = ["modify", "read", "modify"].map(|a| req(a, N1, ALICE));
    store
        .materialize_odrl_policy_for_each(&policy(Some("urn:p"), &rules), &requests)
        .unwrap();
    store.refresh_odrl_grants().unwrap();
    assert!(!can(&store, Some(ALICE), Mode::Write, N1));
    assert!(!can(&store, Some(ALICE), Mode::Read, N1));
    assert_eq!(store.bridge_ledger().entries().len(), 2);
}

#[test]
fn the_n3_entry_point_keeps_an_entry_per_action() {
    let mut store = wac_pod();
    for action in ["modify", "read"] {
        let ttl = format!(
            "@prefix odrl: <http://www.w3.org/ns/odrl/2/> . <urn:p> a odrl:Set {} .",
            rule("prohibition", action, N1, ALICE)
        );
        assert!(
            store
                .materialize_odrl_n3(&ttl, &req(action, N1, ALICE))
                .unwrap()
                .prohibited
        );
    }
    store.refresh_odrl_grants().unwrap();
    assert!(!can(&store, Some(ALICE), Mode::Write, N1));
    assert!(!can(&store, Some(ALICE), Mode::Read, N1));
}

/// Two policies prohibit the same thing: withdrawing one leaves the other's deny.
#[test]
fn a_withdrawal_ends_only_the_named_policys_deny() {
    let r = req("modify", N1, ALICE);
    for kind in DENY_KINDS {
        let mut store = wac_pod();
        for iri in ["urn:p", "urn:q"] {
            let p = policy(Some(iri), &rule("prohibition", "modify", N1, ALICE));
            assert!(materialize(&mut store, &p, &r, kind).prohibited);
        }
        for (iri, retracted, denied) in
            [("urn:q", 1, true), ("urn:q", 0, true), ("urn:p", 1, false)]
        {
            let out = store
                .refresh_odrl_grant(&policy(Some(iri), ""), &r, kind)
                .unwrap();
            assert_eq!(out, (retracted == 1, retracted), "{kind:?} {iri}");
            assert_eq!(
                can(&store, Some(ALICE), Mode::Write, N1),
                !denied,
                "{kind:?} {iri}"
            );
        }
    }
}

/// Recording a permission under the IRI of a recorded prohibition does not withdraw it;
/// `refresh_odrl_grant` does.
#[test]
fn recording_a_permission_withdraws_no_deny() {
    let r = req("modify", N1, ALICE);
    let mut store = wac_pod();
    let deny = policy(Some("urn:p"), &rule("prohibition", "modify", N1, ALICE));
    let permit = policy(Some("urn:p"), &rule("permission", "modify", N1, ALICE));
    assert!(store.materialize_odrl_policy(&deny, &r).unwrap().prohibited);
    assert!(store.materialize_odrl_policy(&permit, &r).unwrap().granted);
    store.refresh_odrl_grants().unwrap();
    assert!(!can(&store, Some(ALICE), Mode::Write, N1));
    assert!(
        store
            .refresh_odrl_grant(&permit, &r, BridgeKind::Policy)
            .unwrap()
            .0
    );
    assert!(can(&store, Some(ALICE), Mode::Write, N1));
}

/// A blank-node policy has no name to withdraw it by. It is replaced only when it is the
/// slot's one entry.
#[test]
fn unnamed_policies_are_never_confused() {
    let r = req("modify", N1, ALICE);
    let deny = |extra: &str| policy(None, &(rule("prohibition", "modify", N1, ALICE) + extra));
    let mut store = wac_pod();
    assert!(
        store
            .materialize_odrl_prohibition(&deny(""), &r)
            .unwrap()
            .prohibited
    );
    let other = deny(&rule("prohibition", "read", N2, BOB));
    assert!(
        store
            .materialize_odrl_prohibition(&other, &r)
            .unwrap()
            .prohibited
    );
    let withdrawn = policy(None, "");
    assert_eq!(
        store
            .refresh_odrl_grant(&withdrawn, &r, BridgeKind::Prohibition)
            .unwrap(),
        (false, 0)
    );
    assert!(!can(&store, Some(ALICE), Mode::Write, N1));

    let mut store = wac_pod();
    assert!(
        store
            .materialize_odrl_prohibition(&deny(""), &r)
            .unwrap()
            .prohibited
    );
    assert_eq!(
        store
            .refresh_odrl_grant(&withdrawn, &r, BridgeKind::Prohibition)
            .unwrap(),
        (true, 1)
    );
    assert!(can(&store, Some(ALICE), Mode::Write, N1));
}

/// A policy materialized again without the permission it granted before loses the grant
/// at the next refresh; the same policy asked about another recipient does not.
#[test]
fn a_revised_policy_ends_its_own_allow_only() {
    let carol = "https://carol.ex/card#me";
    let r = req("read", N1, carol);
    let allow = |iri| policy(Some(iri), &rule("permission", "read", N1, carol));
    for kind in [
        BridgeKind::Permission,
        BridgeKind::Policy,
        BridgeKind::PermissionConditional,
    ] {
        let mut store = wac_pod();
        for iri in ["urn:p", "urn:q"] {
            assert!(materialize(&mut store, &allow(iri), &r, kind).granted);
        }
        let elsewhere = r.clone().with(RECIPIENT, Value::Iri(BOB.to_owned()));
        assert!(!materialize(&mut store, &allow("urn:p"), &elsewhere, kind).granted);
        assert_eq!(store.refresh_odrl_grants().unwrap(), 0, "{kind:?}");

        for (iri, access) in [("urn:p", true), ("urn:q", false)] {
            assert!(!materialize(&mut store, &policy(Some(iri), ""), &r, kind).granted);
            assert_eq!(store.refresh_odrl_grants().unwrap(), 1, "{kind:?}");
            assert_eq!(can(&store, Some(carol), Mode::Read, N1), access, "{kind:?}");
        }
    }
}

/// A new version the bridge refuses proves nothing about the prohibition: the deny stays
/// as it was tracked until a version it accepts replaces it. An allow ends.
#[test]
fn a_refused_version_keeps_the_deny_and_ends_the_allow() {
    let carol = "https://carol.ex/card#me";
    for conflict in ["odrl:perm", "<urn:unknown>", "odrl:invalid"] {
        let refused = |kind: &str, party| {
            let both = rule("permission", "modify", N1, party) + &rule(kind, "modify", N1, party);
            policy(Some("urn:p"), &format!("; odrl:conflict {conflict} {both}"))
        };
        for kind in DENY_KINDS {
            let mut store = wac_pod();
            let r = req("modify", N1, ALICE);
            let deny = policy(Some("urn:p"), &rule("prohibition", "modify", N1, ALICE));
            assert!(materialize(&mut store, &deny, &r, kind).prohibited);
            let updated = refused("prohibition", ALICE);
            assert!(
                materialize(&mut store, &updated, &r, kind).refused,
                "{conflict}"
            );
            assert_eq!(
                store.refresh_odrl_grant(&updated, &r, kind).unwrap(),
                (true, 0)
            );
            store.materialize_wac().unwrap();
            assert!(
                !can(&store, Some(ALICE), Mode::Write, N1),
                "{kind:?} {conflict}"
            );
            let withdrawn = policy(Some("urn:p"), "");
            assert_eq!(
                store.refresh_odrl_grant(&withdrawn, &r, kind).unwrap(),
                (true, 1)
            );
            assert!(
                can(&store, Some(ALICE), Mode::Write, N1),
                "{kind:?} {conflict}"
            );
        }
        if conflict == "odrl:invalid" {
            continue; // refused only over a conflict, and an allow's policy has none
        }
        for kind in [BridgeKind::Permission, BridgeKind::Policy] {
            let mut store = wac_pod();
            let r = req("modify", N1, carol);
            let allow = policy(Some("urn:p"), &rule("permission", "modify", N1, carol));
            assert!(materialize(&mut store, &allow, &r, kind).granted);
            let updated = refused("permission", carol);
            assert_eq!(
                store.refresh_odrl_grant(&updated, &r, kind).unwrap(),
                (true, 1)
            );
            assert!(
                !can(&store, Some(carol), Mode::Write, N1),
                "{kind:?} {conflict}"
            );
        }
    }
}

/// A deny that rests on evidence the update does not mention stays. Stating the evidence
/// without what the deny rests on ends it.
#[test]
fn omitted_evidence_withdraws_no_deny() {
    let bare = || req("read", N1, ALICE);
    let read = |rest: &str| {
        let rule = format!("; odrl:prohibition [ odrl:action odrl:read ; {rest} ]");
        policy(Some("urn:p"), &rule)
    };
    let to_bob = format!(
        "odrl:target <{N1}> ; odrl:constraint [ odrl:leftOperand odrl:recipient ; \
         odrl:operator odrl:eq ; odrl:rightOperand <{BOB}> ]"
    );
    let research = format!(
        "odrl:target <{N1}> ; odrl:constraint [ odrl:leftOperand odrl:purpose ; \
         odrl:operator odrl:eq ; odrl:rightOperand <urn:research> ]"
    );
    let trial = || bare().for_purpose(Value::Iri("urn:trial".to_owned()));
    let cases = [
        (
            read(&format!("odrl:target <{COLL}>")),
            bare().with_asset_membership(N1, COLL),
            bare(),
            bare().with_asset_membership(N1, OTHER),
        ),
        (
            read(&format!("odrl:target <{N1}> ; odrl:assignee <{TEAM}>")),
            bare().with_party_membership(ALICE, TEAM),
            bare(),
            bare().with_party_membership(ALICE, OTHER),
        ),
        (
            read(&to_bob),
            bare().with(RECIPIENT, Value::Iri(BOB.to_owned())),
            bare(),
            bare().with(RECIPIENT, Value::Iri(ALICE.to_owned())),
        ),
        (
            read(&research),
            trial().with_purpose_subsumption("urn:trial", "urn:research"),
            trial(),
            trial().with_purpose_subsumption("urn:trial", "urn:care"),
        ),
    ];
    for (p, recorded, silent, moved) in &cases {
        for kind in [BridgeKind::Prohibition, BridgeKind::Policy] {
            let mut store = wac_pod();
            assert!(materialize(&mut store, p, recorded, kind).prohibited);
            for _ in 0..2 {
                assert_eq!(
                    store.refresh_odrl_grant(p, silent, kind).unwrap(),
                    (true, 0)
                );
                assert!(
                    !can(&store, Some(ALICE), Mode::Read, N1),
                    "{kind:?} {recorded:?}"
                );
            }
            assert_eq!(store.refresh_odrl_grant(p, moved, kind).unwrap(), (true, 1));
            assert!(
                can(&store, Some(ALICE), Mode::Read, N1),
                "{kind:?} {recorded:?}"
            );
        }
    }
}

/// Requests with different evidence are kept apart, so a later version that keeps only
/// one of the prohibitions they rest on keeps the deny.
#[test]
fn a_deny_is_kept_for_each_evidence_it_rests_on() {
    let on = |target| rule("prohibition", "read", target, ALICE);
    let member = req("read", N1, ALICE).with_asset_membership(N1, COLL);
    let direct = req("read", N1, ALICE);
    for kind in DENY_KINDS {
        for batch in [false, true] {
            if batch && kind != BridgeKind::Policy {
                continue;
            }
            let mut store = wac_pod();
            let both = policy(Some("urn:p"), &(on(COLL) + &on(N1)));
            if batch {
                let requests = [member.clone(), direct.clone(), direct.clone()];
                store
                    .materialize_odrl_policy_for_each(&both, &requests)
                    .unwrap();
            } else {
                for r in [&member, &direct, &direct] {
                    materialize(&mut store, &both, r, kind);
                }
            }
            assert_eq!(store.bridge_ledger().entries().len(), 2);
            let revised = policy(Some("urn:p"), &on(COLL));
            store.refresh_odrl_grant(&revised, &direct, kind).unwrap();
            assert!(!can(&store, Some(ALICE), Mode::Read, N1), "{kind:?}");
        }
    }
}

/// Materializing one named policy again and again, parsed anew each time, tracks it once.
#[test]
fn recording_again_does_not_grow_the_ledger() {
    let mut store = wac_pod();
    for minute in 0..20 {
        for (kind, action) in [("prohibition", "modify"), ("permission", "read")] {
            let p = policy(Some(&format!("urn:{kind}")), &rule(kind, action, N1, ALICE));
            let r = req(action, N1, ALICE).at(format!("2026-01-01T00:{minute:02}:00Z"));
            store.materialize_odrl_policy(&p, &r).unwrap();
        }
    }
    assert_eq!(store.bridge_ledger().entries().len(), 2);
}

/// A deterministic pseudo-random stream (xorshift).
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
    fn pick<T: Clone>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())].clone()
    }
}

/// One recorded request that is still live.
#[derive(Clone)]
struct Live {
    kind: BridgeKind,
    policy: ValidatedPolicy,
    request: Request,
}

impl Live {
    fn in_slot(&self, kind: BridgeKind, r: &Request) -> bool {
        self.kind == kind
            && self.request.action == r.action
            && self.request.target == r.target
            && self.request.party == r.party
    }
    fn is_named(&self, p: &ValidatedPolicy) -> bool {
        p.iri.is_some() && self.policy.iri == p.iri
    }
    fn is_deny(&self) -> bool {
        !self.policy.prohibitions.is_empty()
    }
}

type Triples = BTreeSet<String>;

/// The provenance mirror, without the records of which rule each statement came from.
fn mirror(dataset: &Graph) -> Triples {
    let mut all = triples(dataset, AUTH_BRIDGED_GRAPH);
    all.retain(|t| !t.starts_with("[Some(NamedNode(NamedNode { iri: \"urn:sparq:odrl-origin?"));
    all
}

fn triples(dataset: &Graph, graph: &str) -> Triples {
    let q = format!("SELECT ?s ?p ?o WHERE {{ GRAPH <{graph}> {{ ?s ?p ?o }} }}");
    let rows = sparq_engine::query(dataset, &q).unwrap().rows;
    rows.iter().map(|r| format!("{r:?}")).collect()
}

/// The static rules in force and the request-time policy state, both outside the ledger.
#[derive(Clone, Copy)]
struct Around {
    acp: bool,
    attached: bool,
    member: bool,
}

/// The auth view and provenance mirror one live request gives on an empty graph, and
/// whether that is a deny.
fn evaluated(l: &Live) -> (Triples, bool) {
    let mut graph = Graph::default();
    let out = match l.kind {
        BridgeKind::Prohibition => materialize_prohibition(&mut graph, &l.policy, &l.request),
        BridgeKind::Policy => materialize_policy(&mut graph, &l.policy, &l.request),
        BridgeKind::ProhibitionConditional => {
            materialize_prohibition_conditional(&mut graph, &l.policy, &l.request)
        }
        _ => materialize_permission(&mut graph, &l.policy, &l.request),
    }
    .unwrap();
    let view = triples(&graph, AUTH_GRAPH);
    assert_eq!(view, mirror(&graph));
    (view, out.prohibited)
}

/// The union over `live`. An entry that yields nothing is dropped, as a refresh drops it.
fn oracle(live: &mut Vec<Live>) -> Triples {
    let mut union = Triples::new();
    live.retain(|l| {
        let (mut one, _) = evaluated(l);
        let kept = !one.is_empty();
        union.append(&mut one);
        kept
    });
    union
}

/// A store with the rules and request-time policy of `around` and no bridged entries.
fn around_pod(around: Around) -> PodStore {
    let mut store = pod();
    if around.acp {
        store.materialize_acp().unwrap();
    } else {
        store.materialize_wac().unwrap();
    }
    if around.attached {
        let rule = rule("prohibition", "read", COLL, BOB);
        store
            .attach_odrl_policy(policy(Some("urn:attached"), &rule))
            .unwrap();
    }
    if around.member {
        store.add_odrl_asset_membership(N1, COLL);
    }
    store
}

fn random_policy(rng: &mut Rng, iri: Option<&str>, rule_count: usize) -> ValidatedPolicy {
    let mut rules = String::new();
    let kinds = rng.pick(&[
        &["permission"][..],
        &["prohibition"],
        &["permission", "prohibition"],
    ]);
    for _ in 0..rule_count {
        let kind = rng.pick(kinds);
        let action = rng.pick(&["use", "use", "use", "read", "modify"]);
        let target = rng.pick(&[N1, N1, N2, COLL]);
        let mut rule = rule(
            kind,
            action,
            target,
            rng.pick(&[ALICE, ALICE, ALICE, ALICE, BOB, TEAM]),
        );
        if kind == "prohibition" && rng.below(3) == 0 {
            rule = rule
                .replace(&format!("; odrl:assignee <{ALICE}>"), "")
                .replace(&format!("; odrl:assignee <{BOB}>"), "");
        }
        rule.truncate(rule.len() - " ]".len());
        let constrained = kind == "prohibition" || rng.below(4) == 0;
        if constrained && rng.below(4) == 0 {
            rule +=
                " ; odrl:constraint [ odrl:leftOperand odrl:dateTime ; odrl:operator odrl:lt ; \
                     odrl:rightOperand \"2026-01-01T00:00:00Z\"^^xsd:dateTime ]";
        }
        if constrained && rng.below(6) == 0 {
            rule += &format!(
                " ; odrl:constraint [ odrl:leftOperand odrl:recipient ; odrl:operator odrl:eq ; \
                 odrl:rightOperand <{BOB}> ]"
            );
        }
        rule += " ]";
        rules += &rule;
    }
    rules += match rng.below(16) {
        0 => "; odrl:conflict odrl:prohibit",
        1 => "; odrl:conflict odrl:perm",
        _ => "",
    };
    policy(iri, &rules)
}

/// A request for a random slot.
fn random_request(rng: &mut Rng) -> Request {
    let action = rng.pick(&["read", "read", "display", "modify"]);
    let target = rng.pick(&[N1, N1, N1, N2]);
    let r = Request::new(format!("http://www.w3.org/ns/odrl/2/{action}")).on(target);
    match rng.pick(&[Some(ALICE), Some(ALICE), Some(ALICE), Some(BOB), None]) {
        Some(party) => r.by(party),
        None => r,
    }
}

/// `r` with random evidence.
fn with_evidence(rng: &mut Rng, mut r: Request) -> Request {
    if let Some(at) = rng.pick(&[
        None,
        None,
        Some("2025-06-01T00:00:00Z"),
        Some("2026-06-01T00:00:00Z"),
    ]) {
        r = r.at(at);
    }
    let few = [None, None, None, None, Some(true), Some(false)];
    if let Some(named) = rng.pick(&few) {
        let target = r.target.clone().unwrap();
        r = r.with_asset_membership(target, if named { COLL } else { OTHER });
    }
    if let (Some(named), Some(party)) = (rng.pick(&few), r.party.clone()) {
        r = r.with_party_membership(party, if named { TEAM } else { OTHER });
    }
    if let Some(named) = rng.pick(&few) {
        r = r.with(
            RECIPIENT,
            Value::Iri(if named { BOB } else { ALICE }.to_owned()),
        );
    }
    r
}

/// `new` with each kind of evidence `old` states and `new` does not mention.
fn filled(new: &Request, old: &Request) -> Request {
    let mut r = new.clone();
    let states = |r: &Request, c| r.asset_matches(c);
    if ![COLL, OTHER].iter().any(|c| states(new, c)) {
        for c in [COLL, OTHER].into_iter().filter(|c| states(old, c)) {
            r = r.with_asset_membership(new.target.clone().unwrap(), c);
        }
    }
    let states = |r: &Request, c| !r.party_collection_members(c).is_empty();
    if ![TEAM, OTHER].iter().any(|c| states(new, c)) {
        for c in [TEAM, OTHER].into_iter().filter(|c| states(old, c)) {
            r = r.with_party_membership(new.party.clone().unwrap(), c);
        }
    }
    if let (None, Some(v)) = (new.context.get(RECIPIENT), old.context.get(RECIPIENT)) {
        r = r.with(RECIPIENT, v.clone());
    }
    r
}

/// Whether `agent`'s access to each note is what the static rules, the attached policy and
/// the `live` requests, each materialized once on a fresh store, give.
fn assert_decisions(store: &PodStore, around: Around, live: &[Live], case: &str) {
    let mut want = around_pod(around);
    for l in live {
        materialize(&mut want, &l.policy, &l.request, l.kind);
    }
    for agent in [
        Some(ALICE),
        Some(BOB),
        Some("https://carol.ex/card#me"),
        None,
    ] {
        for mode in [Mode::Read, Mode::Write, Mode::Append] {
            for target in [N1, N2] {
                assert_eq!(
                    can(store, agent, mode, target),
                    can(&want, agent, mode, target),
                    "{case} {agent:?} {mode:?} {target}"
                );
            }
        }
    }
}

/// A version whose prohibition does not cover the request it is materialized for ends the
/// earlier allow and denies nothing, however the earlier request was stated.
#[test]
fn a_version_that_reports_no_deny_denies_nothing_later() {
    let permit = rule("permission", "read", N1, ALICE);
    let v1 = policy(Some("urn:p"), &permit);
    let mut lapsed = rule("prohibition", "read", N1, ALICE);
    lapsed.truncate(lapsed.len() - " ]".len());
    lapsed += " ; odrl:constraint [ odrl:leftOperand odrl:dateTime ; odrl:operator odrl:lt ; \
               odrl:rightOperand \"2026-01-01T00:00:00Z\"^^xsd:dateTime ] ]";
    let v2 = policy(Some("urn:p"), &(permit + &lapsed));
    let at = |year: &str| req("read", N1, ALICE).at(format!("{year}-06-01T00:00:00Z"));
    // Under WAC alice may read N1; in the empty store only the policy lets her.
    let empty = || {
        PodStore::new(
            Graph::load_dataset(
                &format!("<{N1}#it> <https://ex.dev/ns#title> \"t\" <{N1}> .\n"),
                "nquads",
            )
            .unwrap(),
        )
    };
    for (mut store, by_wac) in [(wac_pod(), true), (empty(), false)] {
        for batch in [false, true] {
            assert!(materialize(&mut store, &v1, &at("2025"), BridgeKind::Policy).granted);
            assert!(can(&store, Some(ALICE), Mode::Read, N1));
            let out = if batch {
                store
                    .materialize_odrl_policy_for_each(&v2, &[at("2027")])
                    .unwrap()
                    .remove(0)
            } else {
                materialize(&mut store, &v2, &at("2027"), BridgeKind::Policy)
            };
            assert!(!out.granted && !out.prohibited);
            store.refresh_odrl_grants().unwrap();
            assert_eq!(
                can(&store, Some(ALICE), Mode::Read, N1),
                by_wac,
                "batch {batch}, static grant {by_wac}"
            );
        }
    }
}

/// Random recordings, withdrawals, refreshes, static rebuilds and membership changes.
/// Live denies are in the view after every step; after every step that rebuilds it, the
/// view and its provenance mirror are exactly the oracle's.
#[test]
fn a_refresh_matches_evaluating_every_live_request() {
    let (mut denies, mut allows, mut withdrawals, mut kept) = (0, 0, 0, 0);
    let statics = [false, true].map(|acp| {
        triples(
            around_pod(Around {
                acp,
                attached: false,
                member: false,
            })
            .graph(),
            AUTH_GRAPH,
        )
    });
    for seed in 1..=100u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut around = Around {
            acp: false,
            attached: rng.below(2) == 0,
            member: false,
        };
        let mut store = around_pod(around);
        let mut live: Vec<Live> = Vec::new();
        // Few policies and slots, so recordings collide often.
        for step in 0..40 {
            let op = rng.below(20);
            match op {
                0..=11 => {
                    let iri = rng.pick(&[Some("urn:p"), Some("urn:q"), None]);
                    let rule_count = 1 + rng.below(3);
                    let p = random_policy(&mut rng, iri, rule_count);
                    let r = random_request(&mut rng);
                    let r = with_evidence(&mut rng, r);
                    let kind = if p.prohibitions.is_empty() || rng.below(4) == 0 {
                        rng.pick(KINDS)
                    } else {
                        rng.pick(&DENY_KINDS)
                    };
                    let out = if kind == BridgeKind::Policy && rng.below(2) == 0 {
                        let batch = [r.clone()];
                        store
                            .materialize_odrl_policy_for_each(&p, &batch)
                            .unwrap()
                            .remove(0)
                    } else {
                        materialize(&mut store, &p, &r, kind)
                    };
                    // A recording revises the policy's own allows, or ends them if the new
                    // version prohibits, and withdraws no deny.
                    live.retain_mut(|l| {
                        let revised = l.in_slot(kind, &r) && l.is_named(&p) && !l.is_deny();
                        if revised {
                            l.policy = p.clone();
                        }
                        !(revised && l.is_deny())
                    });
                    denies += usize::from(out.prohibited);
                    allows += usize::from(out.granted);
                    if out.granted || out.prohibited {
                        live.push(Live {
                            kind,
                            policy: p,
                            request: r,
                        });
                    }
                }
                12..=15 => {
                    // Revise or withdraw a tracked slot's policy.
                    let Some(l) = (!live.is_empty()).then(|| rng.pick(&live)) else {
                        continue;
                    };
                    let iri = match l.policy.iri.as_deref() {
                        Some(own) if rng.below(4) > 0 => own.to_owned(),
                        _ => rng.pick(&["urn:p", "urn:q"]).to_owned(),
                    };
                    let rule_count = rng.below(3);
                    let p = random_policy(&mut rng, Some(&iri), rule_count);
                    let hit = |e: &Live| e.in_slot(l.kind, &l.request);
                    let named = live.iter().any(|e| hit(e) && e.is_named(&p));
                    let r = with_evidence(&mut rng, {
                        let slot = Request::new(l.request.action.clone()).on(l
                            .request
                            .target
                            .clone()
                            .unwrap());
                        match l.request.party.clone() {
                            Some(party) => slot.by(party),
                            None => slot,
                        }
                    });
                    let refused = sparq_policy::conflict_admissibility(&p).is_err();
                    let mut matched = false;
                    for e in &mut live {
                        if !hit(e) || !(if named { e.is_named(&p) } else { !e.is_deny() }) {
                            continue;
                        }
                        matched = true;
                        if e.is_deny() && refused {
                            kept += 1;
                            continue;
                        }
                        // The deny stays if the new version denies on what this update
                        // states, or on that and the evidence it leaves out.
                        let with = |request| Live {
                            kind: e.kind,
                            policy: p.clone(),
                            request,
                        };
                        let (new, filled) = (with(r.clone()), with(filled(&r, &e.request)));
                        let on_omitted = e.is_deny() && evaluated(&filled).1;
                        kept += usize::from(on_omitted && !evaluated(&new).1);
                        *e = if on_omitted { filled } else { new };
                    }
                    let out = store.refresh_odrl_grant(&p, &r, l.kind).unwrap();
                    assert_eq!(out.0, matched, "seed {seed} step {step}");
                    withdrawals += out.1;
                }
                16 | 17 => {
                    store.refresh_odrl_grants().unwrap();
                }
                18 => {
                    around.acp = rng.below(2) == 0;
                    if around.acp {
                        store.materialize_acp().unwrap();
                    } else {
                        store.materialize_wac().unwrap();
                    }
                }
                _ => {
                    around.member = !around.member;
                    if around.member {
                        store.add_odrl_asset_membership(N1, COLL);
                    } else {
                        store.remove_odrl_asset_membership(N1, COLL);
                    }
                }
            }
            let case = format!("seed {seed} step {step} op {op}");
            let view = triples(store.graph(), AUTH_GRAPH);
            if (12..=18).contains(&op) {
                let bridged = oracle(&mut live);
                let want: Triples = statics[usize::from(around.acp)]
                    .union(&bridged)
                    .cloned()
                    .collect();
                assert_eq!(view, want, "{case}");
                assert_eq!(
                    mirror(store.graph()),
                    bridged,
                    "{case}"
                );
            } else {
                let mut denying = live.iter().filter(|l| l.is_deny()).cloned().collect();
                assert!(
                    oracle(&mut denying).is_subset(&view),
                    "{case}: a live deny is missing"
                );
            }
        }
        store.refresh_odrl_grants().unwrap();
        assert_decisions(&store, around, &live, &format!("seed {seed}"));
    }
    assert!(
        denies >= 300 && allows >= 50 && withdrawals >= 100 && kept >= 10,
        "{denies} denies, {allows} allows, {withdrawals} withdrawals, {kept} kept"
    );
}
