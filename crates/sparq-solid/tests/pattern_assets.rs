//! Issue #2730: ODRL rules that target part of a graph (a pattern asset) hold in every
//! query form, under whatever grants the rest of the graph; issue #3054: the cached
//! replicas behind them are never stale.
//!
//! The oracle never masks anything. The tests work out from the generated policy which
//! triples a session may see, load a store that holds only those, let everyone read it, and
//! require every query entry point of the masked store to answer as that store does.
#![cfg(all(feature = "pattern-scope", feature = "odrl-bridge"))]

#[path = "support/leakage.rs"]
mod leakage;

use leakage::{asks, battery, iri as node, object, pred, random_pattern, subject, Rng, N_PREDS, N_SUBJECTS};
use oxrdf::{NamedNode, Term};
use rustc_hash::FxHashMap;
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_solid::{AclBuilder, AcrBuilder, GraphScope, Mode, PodStore, Session};

const OWNER: &str = "https://owner.ex/card#me";
const ALICE: &str = "https://alice.ex/card#me";
const BOB: &str = "https://bob.ex/card#me";
const NOW: &str = "2025-06-01T00:00:00Z";
const LATER: &str = "2035-06-01T00:00:00Z";
const GRAPHS: [&str; 3] = ["https://pod.ex/g0", "https://pod.ex/g1", "https://pod.ex/g2"];
const ALL: &str = "SELECT ?g ?s ?p ?o WHERE { GRAPH ?g { ?s ?p ?o } } ORDER BY ?g ?s ?p ?o";

type Quad = (&'static str, [Term; 3]);

fn session<'a>(agent: Option<&'a str>, now: Option<&'a str>) -> Session<'a> {
    Session { agent, client: None, issuer: None, now }
}

fn wac(nq: &str) -> PodStore {
    let mut s = PodStore::new(Graph::load_dataset(nq, "nquads").unwrap());
    s.materialize_wac().unwrap();
    s
}

fn acp(nq: &str) -> PodStore {
    let mut s = PodStore::new(Graph::load_dataset(nq, "nquads").unwrap());
    s.materialize_acp().unwrap();
    s
}

fn nquads<'a>(quads: impl IntoIterator<Item = &'a Quad>) -> String {
    quads.into_iter().map(|(g, [s, p, o])| format!("{s} {p} {o} <{g}> .\n")).collect()
}

/// A store holding exactly `quads`, readable by everyone.
fn oracle<'a>(quads: impl IntoIterator<Item = &'a Quad>) -> PodStore {
    let mut acl = AclBuilder::new();
    acl.access_to_and_default("https://pod.ex/", |a| a.public().mode(Mode::Read));
    wac(&(nquads(quads) + &acl.into_nquads()))
}

/// A policy document: `body` after the prefixes.
fn document(body: &str) -> Graph {
    let ttl = format!(
        "@prefix odrl: <http://www.w3.org/ns/odrl/2/> .\n\
         @prefix sparq: <https://sparq.dev/ns/odrl-pattern-profile#> .\n\
         @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n{body}"
    );
    Graph::load_str(&ttl, "turtle").unwrap()
}

/// The asset `iri`: the triples of `source` matching any of `patterns`.
fn asset(iri: &str, source: &str, patterns: &[[Option<Term>; 3]]) -> String {
    let mut out = format!("<{iri}> a sparq:PatternAsset ; sparq:sourceGraph <{source}>");
    for p in patterns {
        let parts: Vec<String> = ["subject", "predicate", "object"]
            .iter()
            .zip(p)
            .filter_map(|(c, t)| t.as_ref().map(|t| format!("sparq:{c} {t}")))
            .collect();
        out += &format!(" ; sparq:pattern [ {} ]", parts.join(" ; "));
    }
    out + " .\n"
}

/// `store` answers `queries` for `s` through every entry point as `want` does.
fn assert_answers_as(
    store: &PodStore,
    want: &PodStore,
    s: &Session,
    mode: Mode,
    queries: &[(&str, String)],
    asks: &[(&str, String)],
    ctx: &str,
) {
    let scoped = store.scoped_dataset(s, mode, &FxHashMap::default());
    let (read, unlimited) = (Mode::Read, QueryBudget::unlimited());
    for (label, q) in queries {
        let json = want.query_json_as(s, read, q).unwrap();
        let rows = want.query_as(s, read, q).unwrap().rows;
        let at = format!("{label} ({ctx}): {q}");
        assert_eq!(store.query_json_as(s, mode, q).unwrap(), json, "query_json_as {at}");
        assert_eq!(
            store.query_json_as_with_budget(s, mode, q, &unlimited).unwrap(),
            json,
            "with_budget {at}"
        );
        assert_eq!(scoped.query_json(q).unwrap(), json, "scoped_dataset {at}");
        assert_eq!(store.query_as(s, mode, q).unwrap().rows, rows, "query_as {at}");
        // The rewrite path names its graphs itself and so takes no dataset clause.
        if !q.contains("FROM") {
            assert_eq!(store.query_as_rewrite(s, mode, q).unwrap().rows, rows, "rewrite {at}");
        }
    }
    for (label, q) in asks {
        let yes = want.ask_as(s, read, q).unwrap();
        assert_eq!(store.ask_as(s, mode, q).unwrap(), yes, "ask_as {label} ({ctx}): {q}");
        assert_eq!(scoped.ask(q).unwrap(), yes, "scoped ask {label} ({ctx}): {q}");
    }
}

// ---------------------------------------------------------------------------
// Randomized policies.
// ---------------------------------------------------------------------------

struct Rule {
    permission: bool,
    action: &'static str,
    target: usize,
    assignee: Option<&'static str>,
    /// Applies until 2030 only.
    until: bool,
}

/// What a rule can target: a graph, an asset, or a collection of some of them.
enum Target {
    Graph(&'static str),
    Asset(&'static str, Vec<[Option<Term>; 3]>),
    Collection(Vec<usize>),
}

struct Policy {
    targets: Vec<Target>,
    rules: Vec<Rule>,
}

impl Policy {
    fn random(rng: &mut Rng) -> Policy {
        let mut targets: Vec<Target> = GRAPHS.into_iter().map(Target::Graph).collect();
        for _ in 0..1 + rng.below(3) {
            let mut patterns: Vec<_> = (0..1 + rng.below(2)).map(|_| random_pattern(rng)).collect();
            for p in &mut patterns {
                if p.iter().all(Option::is_none) {
                    p[1] = Some(pred(rng.below(N_PREDS)));
                }
            }
            targets.push(Target::Asset(GRAPHS[rng.below(3) as usize], patterns));
        }
        let members = (0..targets.len()).filter(|_| rng.chance(1, 3)).collect();
        targets.push(Target::Collection(members));
        let rules = (0..1 + rng.below(3))
            .map(|_| {
                let permission = rng.chance(1, 2);
                let last = targets.len() as u64 - 1;
                Rule {
                    permission,
                    action: ["read", "use", "display", "modify"][rng.below(4) as usize],
                    // Mostly assets, sometimes a graph or the collection.
                    target: match rng.below(6) {
                        0 => rng.below(3),
                        1 => last,
                        _ => 3 + rng.below(last - 3),
                    } as usize,
                    assignee: rng.chance(1, 3).then_some(ALICE),
                    until: rng.chance(1, 4),
                }
            })
            .collect();
        Policy { targets, rules }
    }

    fn name(&self, id: u64, target: usize) -> String {
        match &self.targets[target] {
            Target::Graph(g) => (*g).to_owned(),
            _ => format!("urn:target:{id}:{target}"),
        }
    }

    fn turtle(&self, id: u64) -> String {
        let mut out = format!("<urn:policy:{id}> a odrl:Set .\n");
        for (i, t) in self.targets.iter().enumerate() {
            match t {
                Target::Graph(_) => {}
                Target::Asset(g, patterns) => out += &asset(&self.name(id, i), g, patterns),
                Target::Collection(members) => {
                    for m in members {
                        out += &format!(
                            "<{}> odrl:partOf <{}> .\n",
                            self.name(id, *m),
                            self.name(id, i)
                        );
                    }
                }
            }
        }
        for r in &self.rules {
            let kind = if r.permission { "permission" } else { "prohibition" };
            let mut rule =
                format!("odrl:action odrl:{} ; odrl:target <{}>", r.action, self.name(id, r.target));
            if let Some(a) = r.assignee {
                rule += &format!(" ; odrl:assignee <{a}>");
            }
            if r.until {
                rule += " ; odrl:constraint [ odrl:leftOperand odrl:dateTime ; odrl:operator \
                         odrl:lt ; odrl:rightOperand \"2030-01-01T00:00:00Z\"^^xsd:dateTime ]";
            }
            out += &format!("<urn:policy:{id}> odrl:{kind} [ {rule} ] .\n");
        }
        out
    }

    /// The targets of the rules of one kind that apply to a read by `s`, collections
    /// expanded. A prohibition applies when its time bound cannot be ruled out.
    fn applying(&self, permission: bool, s: &Session) -> Vec<&Target> {
        let actions: &[&str] = if permission { &["read", "use"] } else { &["read", "use", "display"] };
        self.rules
            .iter()
            .filter(|r| r.permission == permission && actions.contains(&r.action))
            .filter(|r| r.assignee.is_none() || r.assignee == s.agent)
            .filter(|r| !r.until || s.now.map_or(!permission, |now| now < "2030"))
            .flat_map(|r| match &self.targets[r.target] {
                Target::Collection(members) => members.iter().map(|m| &self.targets[*m]).collect(),
                t => vec![t],
            })
            .collect()
    }
}

fn hits(patterns: &[[Option<Term>; 3]], t: &[Term; 3]) -> bool {
    patterns.iter().any(|p| p.iter().zip(t).all(|(w, got)| w.as_ref().is_none_or(|w| w == got)))
}

/// What the static documents say about one agent and graph.
#[derive(Clone, Copy, PartialEq)]
enum Static {
    Silent,
    Allowed,
    Denied,
}

/// One graph's outcome for a session: does it get the whole graph, and which triples.
fn expected(
    policies: &[Policy],
    fixed: Static,
    s: &Session,
    graph: &str,
    data: &[Quad],
) -> (bool, Vec<Quad>) {
    let applying = |permission| policies.iter().flat_map(move |p| p.applying(permission, s));
    let whole = |t: &&Target| matches!(t, Target::Graph(g) if *g == graph);
    let patterns = |permission| {
        applying(permission)
            .filter_map(|t| match t {
                Target::Asset(g, ps) if *g == graph => Some(ps.as_slice()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    if applying(false).any(|t| whole(&t)) {
        return (false, Vec::new());
    }
    let all = fixed == Static::Allowed
        || (fixed == Static::Silent && applying(true).any(|t| whole(&t)));
    let (granted, denied) = (patterns(true), patterns(false));
    let sees = |t: &[Term; 3]| {
        (all || (fixed == Static::Silent && granted.iter().any(|ps| hits(ps, t))))
            && !denied.iter().any(|ps| hits(ps, t))
    };
    let visible = data.iter().filter(|(g, t)| *g == graph && sees(t)).cloned().collect();
    (all && denied.is_empty(), visible)
}

/// Every query form, entry point, session and clock under random policies over a WAC or an
/// ACP pod, against a store that holds only what the session may see.
#[test]
fn random_pattern_policies_answer_as_a_store_without_the_hidden_triples() {
    let (mut masked, mut widened) = (0, 0);
    for case in 0..48u64 {
        let mut rng = Rng::new(0x2730_0000 ^ case.wrapping_mul(0xA24B_AED4_963E_E407));
        let mut data: Vec<Quad> = Vec::new();
        for g in GRAPHS {
            for _ in 0..5 + rng.below(10) {
                let p = rng.below(N_PREDS);
                let quad = (g, [subject(rng.below(N_SUBJECTS)), pred(p), object(&mut rng, p)]);
                if !data.contains(&quad) {
                    data.push(quad);
                }
            }
        }
        // Every graph has an access-control document; alice and bob hold what is drawn.
        let under_acp = rng.chance(1, 2);
        let mut fixed: FxHashMap<(&str, &str), Static> = FxHashMap::default();
        let (mut acls, mut acrs) = (AclBuilder::new(), AcrBuilder::new());
        for g in GRAPHS {
            acls.access_to(g, |a| a.agent(OWNER).mode(Mode::Read));
            acrs.access_control(g, |p| p.allow(Mode::Read).any_of_agent(OWNER));
            for who in [ALICE, BOB] {
                let draw = match rng.below(if under_acp { 5 } else { 4 }) {
                    0 | 1 => Static::Allowed,
                    2 | 3 => Static::Silent,
                    _ => Static::Denied,
                };
                fixed.insert((g, who), draw);
                if draw != Static::Silent {
                    acls.access_to(g, |a| a.agent(who).mode(Mode::Read));
                    acrs.access_control(g, |p| p.allow(Mode::Read).any_of_agent(who));
                }
                if draw == Static::Denied {
                    acrs.access_control(g, |p| p.deny(Mode::Read).any_of_agent(who));
                }
            }
        }
        let mut store = if under_acp {
            acp(&(nquads(&data) + &acrs.into_nquads()))
        } else {
            wac(&(nquads(&data) + &acls.into_nquads()))
        };
        let policies: Vec<Policy> = (0..1 + rng.below(2)).map(|_| Policy::random(&mut rng)).collect();
        for (id, p) in policies.iter().enumerate() {
            store.attach_odrl_policy_graph(&document(&p.turtle(id as u64))).unwrap();
        }
        for agent in [Some(ALICE), Some(BOB), None] {
            let now = [None, Some(NOW), Some(LATER)][rng.below(3) as usize];
            let s = session(agent, now);
            let ctx = format!(
                "case {case} acp={under_acp} agent={agent:?} now={now:?}\n{}",
                policies.iter().zip(0..).map(|(p, id)| p.turtle(id)).collect::<String>()
            );
            let mut visible = Vec::new();
            for g in GRAPHS {
                let on = agent.map_or(Static::Silent, |a| fixed[&(g, a)]);
                let (whole, triples) = expected(&policies, on, &s, g, &data);
                assert_eq!(store.decide(&s, g, Mode::Read).allow, whole, "decide {g} in {ctx}");
                let listed = store.accessible(&s, Mode::Read).iter().any(|n| n.as_str() == g);
                assert_eq!(listed, whole, "accessible {g} in {ctx}");
                let total = data.iter().filter(|(d, _)| *d == g).count();
                masked += usize::from(on == Static::Allowed && triples.len() < total);
                widened += usize::from(on == Static::Silent && !whole && !triples.is_empty());
                visible.extend(triples);
            }
            let want = oracle(&visible);
            assert_answers_as(&store, &want, &s, Mode::Read, &battery(&mut rng), &asks(&mut rng), &ctx);
        }
    }
    assert!(masked > 20 && widened > 10, "generator drift: {masked} masked, {widened} widened");
}

// ---------------------------------------------------------------------------
// One pod, spelled out.
// ---------------------------------------------------------------------------

const CONTACTS: &str = "https://pod.ex/contacts";
const NOTES: &str = "https://pod.ex/notes";
const PHONES: &str = "urn:asset:phones";
const PHONE: &str = "https://ex.dev/ns#phone";
const NAME: &str = "https://ex.dev/ns#name";
const MODES: [Mode; 4] = [Mode::Read, Mode::Append, Mode::Write, Mode::Control];

/// Two contacts and a note; only the contacts have phones, and only if `phones`.
fn quads(phones: bool) -> String {
    let mut out = format!("<{NOTES}#n> <{NAME}> \"note\" <{NOTES}> .\n");
    for (who, n) in [("ada", 1), ("bo", 2)] {
        out += &format!("<{CONTACTS}#{who}> <{NAME}> \"{who}\" <{CONTACTS}> .\n");
        if phones {
            out += &format!("<{CONTACTS}#{who}> <{PHONE}> \"555-{n}\" <{CONTACTS}> .\n");
        }
    }
    out
}

/// Alice holds every mode on the pod through its root document.
fn pod(under_acp: bool, phones: bool) -> PodStore {
    let root = "https://pod.ex/";
    if under_acp {
        let mut b = AcrBuilder::new();
        b.member_access_control(root, |p| {
            MODES.into_iter().fold(p, |p, m| p.allow(m)).any_of_agent(ALICE)
        });
        acp(&(quads(phones) + &b.into_nquads()))
    } else {
        let mut b = AclBuilder::new();
        b.access_to_and_default(root, |a| MODES.into_iter().fold(a.agent(ALICE), |a, m| a.mode(m)));
        wac(&(quads(phones) + &b.into_nquads()))
    }
}

fn phones() -> String {
    asset(PHONES, CONTACTS, &[[None, Some(node(PHONE)), None]])
}

fn on_phones(kind: &str, action: &str) -> Graph {
    document(&format!(
        "{}<urn:p> a odrl:Set ; odrl:{kind} [ odrl:action odrl:{action} ; odrl:target <{PHONES}> ] .",
        phones()
    ))
}

fn dump(store: &PodStore) -> String {
    let mut lines: Vec<String> = Vec::new();
    for (name, g) in store.graph().named() {
        lines.extend(g.iter_ids().map(|t| {
            let [s, p, o] = t.map(|id| g.dict().term(id));
            format!("{s} {p} {o} {name} .\n")
        }));
    }
    lines.sort();
    lines.concat()
}

/// How many triples of the two documents a read by `s` finds.
fn rows(store: &PodStore, s: &Session) -> usize {
    let q = format!("SELECT ?s ?p ?o WHERE {{ VALUES ?g {{ <{CONTACTS}> <{NOTES}> }} GRAPH ?g {{ ?s ?p ?o }} }}");
    store.query_as(s, Mode::Read, &q).unwrap().rows.len()
}

/// A prohibition holds under a whole-graph allow, whichever rules or policy it comes from.
#[test]
fn a_pattern_prohibition_holds_under_every_source_of_a_whole_graph_allow() {
    let s = session(Some(ALICE), None);
    let queries = [("all", ALL.to_owned())];
    let has_phone = [("phone", format!("ASK {{ GRAPH ?g {{ ?s <{PHONE}> ?o }} }}"))];
    for under_acp in [false, true] {
        let mut store = pod(under_acp, true);
        assert!(store.ask_as(&s, Mode::Read, &has_phone[0].1).unwrap());
        store.attach_odrl_policy_graph(&on_phones("prohibition", "read")).unwrap();
        // A permission on the whole graph, in another policy.
        let whole = format!(
            "<urn:q> a odrl:Set ; odrl:permission [ odrl:action odrl:read ; odrl:target <{CONTACTS}> ] ."
        );
        store.attach_odrl_policy_graph(&document(&whole)).unwrap();
        let want = pod(under_acp, false);
        assert_answers_as(&store, &want, &s, Mode::Read, &queries, &has_phone, "read");
        assert_answers_as(&store, &want, &session(None, None), Mode::Read, &[], &has_phone, "anon");
    }
}

/// A caller told it may access the graph could serve or change all of it, so every
/// whole-graph decision says no; `Control`, over the access-control document, stays.
#[test]
fn whole_graph_decisions_refuse_a_partly_visible_graph() {
    let s = session(Some(ALICE), None);
    let contacts = NamedNode::new(CONTACTS).unwrap();
    for (action, gone) in [
        ("read", &[Mode::Read, Mode::Append, Mode::Write][..]),
        ("modify", &[Mode::Append, Mode::Write][..]),
    ] {
        let mut store = pod(false, true);
        store.attach_odrl_policy_graph(&on_phones("prohibition", action)).unwrap();
        let header = store.wac_allow(&s, &contacts);
        for mode in MODES {
            let yes = !gone.contains(&mode);
            let ctx = format!("{action} {mode:?}");
            assert_eq!(store.decide(&s, CONTACTS, mode).allow, yes, "{ctx}");
            assert_eq!(store.decide_batch(&s, &[(CONTACTS, mode)])[0].allow, yes, "{ctx}");
            assert_eq!(store.accessible(&s, mode).contains(&contacts), yes, "{ctx}");
            assert_eq!(store.accessible_set(&s, mode).contains(&node(CONTACTS)), yes, "{ctx}");
            let shown = yes && !(mode == Mode::Control && action == "read");
            assert_eq!(store.view_for(&s, mode).named.contains(&node(CONTACTS)), shown, "{ctx}");
            assert_eq!(header.contains(&format!("{mode:?}").to_lowercase()), yes, "{ctx}: {header}");
            assert!(store.decide(&s, NOTES, mode).allow, "notes {ctx}");
        }
        assert!(!store.decide_removal(&s, CONTACTS).allow);
    }
    // The visible part is what a server serves for the graph.
    let mut store = pod(false, true);
    store.attach_odrl_policy_graph(&on_phones("prohibition", "read")).unwrap();
    let served = store.scoped_dataset(&s, Mode::Read, &FxHashMap::default());
    let part = served.view().base.named_graph(&node(CONTACTS)).map(Graph::len);
    assert_eq!(part, Some(2));
}

/// A mode the caller queries in selects graphs, never what a mask hides.
#[test]
fn queries_in_control_mode_are_masked_too() {
    let s = session(Some(ALICE), None);
    let mut store = pod(false, true);
    let phone = format!("ASK {{ GRAPH <{CONTACTS}> {{ ?s <{PHONE}> ?o }} }}");
    let name = format!("ASK {{ GRAPH <{CONTACTS}> {{ ?s <{NAME}> ?o }} }}");
    assert!(store.ask_as(&s, Mode::Control, &phone).unwrap());
    store.attach_odrl_policy_graph(&on_phones("prohibition", "read")).unwrap();
    for mode in MODES {
        assert!(!store.ask_as(&s, mode, &phone).unwrap(), "{mode:?}");
    }
    assert!(store.ask_as(&s, Mode::Control, &name).unwrap());
}

/// A pattern permission shows its triples and nothing else, only where a whole-graph
/// permission could apply, and never makes a graph of the asset's own name readable.
#[test]
fn a_pattern_permission_shows_only_its_triples() {
    let s = session(Some(BOB), None);
    let mut store = pod(false, true);
    assert_eq!(rows(&store, &s), 0);
    store.attach_odrl_policy_graph(&on_phones("permission", "read")).unwrap();
    assert_eq!(rows(&store, &s), 2);
    for mode in MODES {
        assert!(!store.decide(&s, CONTACTS, mode).allow);
    }
    store.detach_odrl_policies();
    assert_eq!(rows(&store, &s), 0);
    // A caller's scopes only ever narrow it.
    store.attach_odrl_policy_graph(&on_phones("permission", "read")).unwrap();
    let narrowed = |scope| {
        let scopes = [(node(CONTACTS), scope), (node(NOTES), GraphScope::deny_within(vec![]))];
        let d = store.scoped_dataset(&s, Mode::Read, &scopes.into_iter().collect());
        d.query(ALL).unwrap().rows.len()
    };
    let ada = Some(node(&format!("{CONTACTS}#ada")));
    let ada = sparq_solid::ScopePattern::new(ada, None, None);
    assert_eq!(narrowed(GraphScope::deny_within(vec![])), 2);
    assert_eq!(narrowed(GraphScope::allow_only(vec![ada])), 1);

    // No access-control document covers the graph: nothing is granted on it.
    let mut bare = wac(&quads(true));
    bare.attach_odrl_policy_graph(&on_phones("permission", "read")).unwrap();
    assert_eq!(rows(&bare, &s), 0);

    // A stored graph with the asset's IRI, covered by the pod's root document.
    let shadow = "https://pod.ex/shadow";
    let doc = asset(shadow, CONTACTS, &[[None, Some(node(PHONE)), None]])
        + &format!("<urn:p> a odrl:Set ; odrl:permission [ odrl:action odrl:read ; odrl:target <{shadow}> ] .");
    let mut store = pod(false, true);
    store
        .graph_unchecked_mut()
        .add_named(node(shadow), Graph::load_str("<urn:s> <urn:p> <urn:o> .", "turtle").unwrap())
        .unwrap();
    store.materialize_wac().unwrap();
    store.attach_odrl_policy_graph(&document(&doc)).unwrap();
    assert!(!store.decide(&s, shadow, Mode::Read).allow);
    assert_eq!(rows(&store, &s), 2);
}

/// Membership evidence the caller records covers assets as it covers graphs.
#[test]
fn a_rule_on_a_collection_covers_the_pattern_assets_in_it() {
    let s = session(Some(ALICE), None);
    let mut store = pod(false, true);
    let doc = phones()
        + "<urn:p> a odrl:Set ; odrl:prohibition [ odrl:action odrl:read ; odrl:target <urn:private> ] .";
    store.attach_odrl_policy_graph(&document(&doc)).unwrap();
    assert_eq!(rows(&store, &s), 5);
    store.add_odrl_asset_membership(PHONES, "urn:private");
    assert_eq!(rows(&store, &s), 3);
}

/// Nothing of a refused document takes effect, and what was attached before stays.
#[test]
fn a_refused_document_attaches_nothing() {
    let s = session(Some(ALICE), None);
    let mut store = pod(false, true);
    let notes = format!("odrl:prohibition [ odrl:action odrl:read ; odrl:target <{NOTES}> ]");
    let hide = format!("odrl:prohibition [ odrl:action odrl:read ; odrl:target <{PHONES}> ]");
    let allow = "odrl:permission [ odrl:action odrl:read ; odrl:target <urn:x> ]";
    let broken = format!("<{PHONES}> a sparq:PatternAsset ; sparq:sourceGraph <{CONTACTS}> .\n");
    for body in [
        format!("{broken}<urn:p> a odrl:Set ; {notes} ."),
        format!("{broken}<urn:p> a odrl:Set ; {notes}, [ odrl:action odrl:read ; odrl:target <{PHONES}> ] ."),
        format!("{}<urn:p> a odrl:Set ; {notes} ; {hide} ; {allow} ; odrl:conflict odrl:invalid .", phones()),
    ] {
        assert!(store.attach_odrl_policy_graph(&document(&body)).is_err(), "{body}");
        assert_eq!(rows(&store, &s), 5, "{body}");
    }
    store.attach_odrl_policy_graph(&on_phones("prohibition", "read")).unwrap();
    // The same asset IRI for another pattern.
    let redefined = asset(PHONES, CONTACTS, &[[None, Some(node(NAME)), None]]);
    let body = format!("{redefined}<urn:q> a odrl:Set ; {notes} .");
    assert!(store.attach_odrl_policy_graph(&document(&body)).is_err());
    assert_eq!(rows(&store, &s), 3);
}

/// An update by a session that sees part of a graph can neither write that graph nor read
/// it, whatever the form, and the refusal does not depend on what is hidden.
#[test]
fn updates_that_touch_a_partly_visible_graph_are_refused() {
    let s = session(Some(ALICE), None);
    let c = CONTACTS;
    let refused = [
        format!("INSERT DATA {{ GRAPH <{c}> {{ <{c}#cy> <{PHONE}> \"555-1\" }} }}"),
        format!("INSERT DATA {{ GRAPH <{c}> {{ <{c}#cy> <{NAME}> \"cy\" }} }}"),
        format!("DELETE DATA {{ GRAPH <{c}> {{ <{c}#ada> <{PHONE}> \"555-1\" }} }}"),
        format!("DELETE DATA {{ GRAPH <{c}> {{ <{c}#ada> <{NAME}> \"ada\" }} }}"),
        format!("DELETE WHERE {{ GRAPH <{c}> {{ ?s <{PHONE}> ?o }} }}"),
        format!("DELETE {{ GRAPH <{c}> {{ ?s ?p ?o }} }} WHERE {{ GRAPH <{c}> {{ ?s ?p ?o }} }}"),
        format!("WITH <{c}> INSERT {{ ?s <{NAME}> \"x\" }} WHERE {{ ?s <{PHONE}> ?o }}"),
        // Reads it while writing a graph alice may write.
        format!("INSERT {{ GRAPH <{NOTES}> {{ ?s <{NAME}> ?o }} }} WHERE {{ GRAPH <{c}> {{ ?s <{PHONE}> ?o }} }}"),
        format!("INSERT {{ GRAPH <{NOTES}> {{ ?s <{NAME}> ?o }} }} WHERE {{ GRAPH ?g {{ ?s <{PHONE}> ?o }} }}"),
        format!("INSERT {{ GRAPH <{NOTES}> {{ ?s <{NAME}> \"x\" }} }} USING <{c}> WHERE {{ ?s <{PHONE}> ?o }}"),
        format!("INSERT {{ GRAPH <{NOTES}> {{ ?s <{NAME}> \"x\" }} }} USING NAMED <{c}> WHERE {{ GRAPH ?g {{ ?s <{PHONE}> ?o }} }}"),
        format!("INSERT {{ GRAPH <{NOTES}> {{ ?s <{NAME}> \"x\" }} }} WHERE {{ GRAPH <{NOTES}> {{ ?s ?p ?o }} FILTER NOT EXISTS {{ GRAPH <{c}> {{ ?x <{PHONE}> ?y }} }} }}"),
        format!("CLEAR GRAPH <{c}>"),
        format!("DROP GRAPH <{c}>"),
        "CLEAR NAMED".to_owned(),
        "DROP ALL".to_owned(),
        format!("COPY <{c}> TO <{NOTES}>"),
        format!("MOVE <{c}> TO <{NOTES}>"),
        format!("ADD <{c}> TO <{NOTES}>"),
        format!("ADD <{NOTES}> TO <{c}>"),
    ];
    for under_acp in [false, true] {
        let mut stores = [pod(under_acp, true), pod(under_acp, false)];
        for store in &mut stores {
            store.attach_odrl_policy_graph(&on_phones("prohibition", "read")).unwrap();
        }
        let apply = |store: &mut PodStore, q: &str| {
            if under_acp { store.update_as_acp(&s, q) } else { store.update_as(&s, q) }
        };
        for q in &refused {
            let answers = stores.each_mut().map(|store| {
                let before = dump(store);
                let err = apply(store, q).expect_err(q);
                assert_eq!(dump(store), before, "changed by {q}");
                err
            });
            assert_eq!(answers[0], answers[1], "the refusal depends on what is hidden: {q}");
        }
        // Another graph is written as before.
        let note = format!("INSERT DATA {{ GRAPH <{NOTES}> {{ <{NOTES}#m> <{NAME}> \"new\" }} }}");
        apply(&mut stores[0], &note).unwrap();
        // And without the policy the first of them succeeds.
        stores[0].detach_odrl_policies();
        apply(&mut stores[0], &refused[0]).unwrap();
    }
}

// ---------------------------------------------------------------------------
// Issue #3054: the cache is never stale.
// ---------------------------------------------------------------------------

/// Any interleaving of writes, policy changes and queries answers as a store freshly loaded
/// from the same quads, which has nothing cached.
#[test]
fn queries_after_any_write_answer_as_a_freshly_loaded_store() {
    let hide = |p: u64| {
        let iri = format!("urn:asset:{p}");
        let assets: String = GRAPHS
            .iter()
            .enumerate()
            .map(|(i, g)| asset(&format!("{iri}:{i}"), g, &[[None, Some(pred(p)), None]]))
            .collect();
        let rules: String = (0..GRAPHS.len())
            .map(|i| {
                format!("<urn:p{p}> odrl:prohibition [ odrl:action odrl:read ; odrl:target <{iri}:{i}> ; odrl:assignee <{ALICE}> ] .\n")
            })
            .collect();
        format!("{assets}<urn:p{p}> a odrl:Set .\n{rules}")
    };
    let (alice, bob, owner) =
        (session(Some(ALICE), None), session(Some(BOB), None), session(Some(OWNER), None));
    let root = |bob_reads: bool| {
        let mut b = AclBuilder::new();
        b.access_to_and_default("https://pod.ex/", |a| {
            a.agent(ALICE).mode(Mode::Read)
        });
        b.access_to_and_default("https://pod.ex/", |a| {
            [Mode::Read, Mode::Write, Mode::Control].into_iter().fold(a.agent(OWNER), |a, m| a.mode(m))
        });
        if bob_reads {
            b.access_to_and_default("https://pod.ex/", |a| a.agent(BOB).mode(Mode::Read));
        }
        b.into_nquads()
    };
    let quads = nquads(&GRAPHS.map(|g| (g, [subject(0), pred(1), subject(1)])));
    let mut changed = 0;
    for case in 0..6u64 {
        let mut rng = Rng::new(0x3054_0000 ^ case.wrapping_mul(0xA24B_AED4_963E_E407));
        let mut store = wac(&(quads.clone() + &root(true)));
        let mut attached = vec![0u64];
        store.attach_odrl_policy_graph(&document(&hide(0))).unwrap();
        let mut last = String::new();
        for step in 0..40 {
            let g = GRAPHS[rng.below(3) as usize];
            let p = rng.below(N_PREDS);
            let t = format!("{} {} {}", subject(rng.below(N_SUBJECTS)), pred(p), object(&mut rng, p));
            let op = rng.below(10);
            // The owner's updates may be refused while a graph they name does not exist.
            match op {
                0..=3 => drop(store.update_as(&owner, &format!("INSERT DATA {{ GRAPH <{g}> {{ {t} }} }}"))),
                4 => drop(store.update_as(
                    &owner,
                    &format!("DELETE WHERE {{ GRAPH <{g}> {{ ?s {} ?o }} }}", pred(p)),
                )),
                5 => drop(store.update_as(&owner, &format!("DROP SILENT GRAPH <{g}>"))),
                6 => {
                    let (a, b) = (GRAPHS[0], GRAPHS[1]);
                    drop(store.update_as(&owner, &format!("COPY SILENT <{a}> TO <{b}>")));
                }
                // Around every session check, straight into the store.
                7 => {
                    let ntriples = format!("{t} .");
                    let new = Graph::load_str(&ntriples, "ntriples").unwrap();
                    let graph = store.graph_unchecked_mut();
                    graph.remove_named(&node(g)).unwrap();
                    graph.add_named(node(g), new).unwrap();
                    store.materialize_wac().unwrap();
                }
                8 => {
                    let acl: String = root(rng.chance(1, 2))
                        .lines()
                        .map(|l| l.replace(" <https://pod.ex/.acl> .", " .\n"))
                        .collect();
                    store.put_acl("https://pod.ex/.acl", &acl, "ntriples").unwrap();
                }
                _ => {
                    let p = rng.below(N_PREDS);
                    if !attached.contains(&p) {
                        store.attach_odrl_policy_graph(&document(&hide(p))).unwrap();
                        attached.push(p);
                    }
                }
            }
            let quads: String =
                dump(&store).lines().filter(|l| !l.contains("urn:sparq:")).map(|l| format!("{l}\n")).collect();
            let mut fresh = wac(&quads);
            for p in &attached {
                fresh.attach_odrl_policy_graph(&document(&hide(*p))).unwrap();
            }
            for s in [&alice, &bob, &alice] {
                let got = store.query_json_as(s, Mode::Read, ALL).unwrap();
                let want = fresh.query_json_as(s, Mode::Read, ALL).unwrap();
                assert_eq!(got, want, "case {case} step {step} op {op}: {t}");
                if s.agent == Some(ALICE) && got != last {
                    changed += 1;
                    last = got;
                }
            }
        }
    }
    assert!(changed > 60, "the writes hardly change what is visible: {changed}");
}
