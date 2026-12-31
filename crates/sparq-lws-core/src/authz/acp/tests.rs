//! The decisions over a [`Store`], held against `sparq-solid` over the same documents.

use bytes::Bytes;

use super::*;
use crate::authz::system::AccessControl;
use crate::ldp::handler::LdpState;
use crate::store::{CompositeStore, InMemoryBlobStore, InMemorySparqClient};

const BASE: &str = "https://pod.example";
const ALICE: &str = "https://alice.example/#me";
const BOB: &str = "https://bob.example/#me";
const PREFIXES: &str = "@prefix acp: <http://www.w3.org/ns/solid/acp#>.\n\
                        @prefix acl: <http://www.w3.org/ns/auth/acl#>.\n";

type State = LdpState<CompositeStore<InMemorySparqClient, InMemoryBlobStore>>;

fn state() -> State {
    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    let mut state = LdpState::new(store, BASE);
    state.set_access_control(AccessControl::from_setting("acp", 64, 300).unwrap());
    state
}

async fn put(state: &State, iri: &str, body: &str) {
    let body = Bytes::from(format!("{PREFIXES}{body}"));
    state.store.write(iri, body, "text/turtle").await.unwrap();
}

fn agent(web_id: &str) -> Caller<'_> {
    Caller {
        web_id: Some(web_id),
        ..Default::default()
    }
}

/// The modes `caller` holds on `target`, by asking for each.
async fn modes(state: &State, target: &str, caller: &Caller<'_>) -> BTreeSet<AccessMode> {
    let mut held = BTreeSet::new();
    for mode in [
        AccessMode::Read,
        AccessMode::Write,
        AccessMode::Append,
        AccessMode::Control,
    ] {
        if let Decision::Allow(all) = state.decide(target, mode, caller).await.unwrap() {
            assert!(all.contains(&mode));
            held.insert(mode);
        }
    }
    held
}

/// A small repeatable generator: a failing tree can be rebuilt from its number.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    fn of<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

const RESOURCES: [&str; 7] = ["/", "/c/", "/c/r", "/c/d/", "/c/d/r", "/c/d/s", "/t"];
const CLIENTS: [&str; 2] = ["https://app.example/id", "https://other.example/id"];
const ISSUERS: [&str; 2] = ["https://idp.example/", "https://other-idp.example/"];

/// The ACR of `resource`: up to three policies, each with matchers of its own, some of them used
/// from the ACR of another resource, which may or may not exist.
fn random_acr(random: &mut Random, resource: &str) -> String {
    let mut out = format!("<> acp:resource <{BASE}{resource}>.\n");
    for i in 0..1 + random.below(3) {
        let property = random.of(&["accessControl", "memberAccessControl"]);
        let policy = if random.one_in(8) {
            format!("<{BASE}{}.acr#p0>", random.of(&RESOURCES))
        } else {
            format!("<#p{i}>")
        };
        out += &format!("<> acp:{property} <#c{i}>. <#c{i}> acp:apply {policy}.\n");
        for _ in 0..1 + random.below(3) {
            let effect = random.of(&["allow", "allow", "allow", "deny"]);
            let mode = random.of(&["Read", "Read", "Write", "Append", "Control"]);
            out += &format!("<#p{i}> acp:{effect} acl:{mode}.\n");
        }
        for m in 0..1 + random.below(2) {
            let combine = random.of(&["anyOf", "anyOf", "allOf", "noneOf"]);
            let matcher = if random.one_in(8) {
                format!("<{BASE}{}.acr#p0m0>", random.of(&RESOURCES))
            } else {
                format!("<#p{i}m{m}>")
            };
            out += &format!("<#p{i}> acp:{combine} {matcher}.\n");
            let agent = random.of(&[
                "<https://alice.example/#me>",
                "<https://bob.example/#me>",
                "acp:PublicAgent",
                "acp:AuthenticatedAgent",
            ]);
            out += &format!("<#p{i}m{m}> acp:agent {agent}.\n");
            if random.one_in(4) {
                out += &format!("<#p{i}m{m}> acp:client <{}>.\n", random.of(&CLIENTS));
            }
            if random.one_in(4) {
                out += &format!("<#p{i}m{m}> acp:issuer <{}>.\n", random.of(&ISSUERS));
            }
        }
    }
    out
}

/// What `sparq-solid` decides with every document of the pod loaded at once.
fn whole_pod(documents: &[(String, String)]) -> PodStore {
    let mut loaded = Loaded::default();
    for (iri, body) in documents {
        loaded.add_parsed(
            iri,
            None,
            "text/turtle",
            format!("{PREFIXES}{body}").as_bytes(),
        );
    }
    let mut nquads = loaded.nquads();
    for resource in RESOURCES {
        let iri = format!("{BASE}{resource}");
        nquads += &format!("<{iri}> <{RDF_TYPE}> <{RDFS}Resource> <{iri}> .\n");
    }
    let mut pod = PodStore::new(Graph::load_dataset(&nquads, "nquads").unwrap());
    pod.materialize_acp().unwrap();
    pod
}

#[tokio::test]
async fn random_trees_decide_as_the_engine_does_over_the_whole_pod() {
    let mut callers = vec![Caller::default()];
    for web_id in [ALICE, BOB] {
        callers.push(agent(web_id));
        for (client, issuer) in CLIENTS.into_iter().zip(ISSUERS) {
            callers.push(Caller {
                web_id: Some(web_id),
                client: Some(client),
                issuer: Some(issuer),
                origin: None,
            });
        }
    }
    let (mut granted, mut refused, mut append_kept_from_a_writer) = (0, 0, 0);
    for tree in 1..=60u64 {
        let mut random = Random(tree.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let state = state();
        let mut documents = Vec::new();
        for resource in RESOURCES {
            if random.one_in(3) {
                continue;
            }
            let acr = format!("{BASE}{resource}.acr");
            let body = random_acr(&mut random, resource);
            put(&state, &acr, &body).await;
            documents.push((acr, body));
        }
        let pod = whole_pod(&documents);
        for resource in RESOURCES {
            let target = format!("{BASE}{resource}");
            for caller in &callers {
                let session = Session {
                    agent: caller.web_id,
                    client: caller.client,
                    issuer: caller.issuer,
                    now: None,
                };
                let holds = |mode| pod.decide(&session, &target, mode).allow;
                let expected = [
                    (AccessMode::Read, holds(Mode::Read)),
                    (AccessMode::Write, holds(Mode::Write)),
                    (AccessMode::Control, holds(Mode::Control)),
                ];
                let held = modes(&state, &target, caller).await;
                for (mode, expected) in expected {
                    assert_eq!(
                        held.contains(&mode),
                        expected,
                        "tree {tree}: {mode:?} on {target} for {caller:?}\n{documents:#?}"
                    );
                    *(if expected { &mut granted } else { &mut refused }) += 1;
                }
                // Append is held where the engine grants it, and besides only by a writer.
                let appends = held.contains(&AccessMode::Append);
                assert!(appends || !holds(Mode::Append), "tree {tree}: {target}");
                assert!(
                    !appends || holds(Mode::Append) || holds(Mode::Write),
                    "tree {tree}: {target}"
                );
                let denied_to_some = documents
                    .iter()
                    .any(|(_, body)| body.contains("acp:deny acl:Append"));
                assert!(
                    appends || denied_to_some || !holds(Mode::Write),
                    "tree {tree}: {target}"
                );
                append_kept_from_a_writer += usize::from(!appends && holds(Mode::Write));
            }
        }
    }
    // The trees must exercise both answers, and the one where Write does not bring Append.
    assert!(granted > 200, "{granted} grants");
    assert!(refused > 200, "{refused} refusals");
    assert!(append_kept_from_a_writer > 0);
}

#[tokio::test]
async fn the_conformance_seed_gives_owners_their_pod_and_everyone_their_card() {
    let state = state();
    let issuer = "https://idp.example/";
    crate::seed::seed_conformance(&state.store, BASE, issuer)
        .await
        .unwrap();
    crate::seed::seed_conformance_acrs(&state.store, BASE, None)
        .await
        .unwrap();
    let card = format!("{BASE}/alice/profile/card");
    let webid = format!("{card}#me");
    let owner = agent(&webid);
    for target in ["/alice/", "/alice/test/new", "/alice/profile/card"] {
        let held = modes(&state, &format!("{BASE}{target}"), &owner).await;
        assert_eq!(held.len(), 4, "{target}: {held:?}");
    }
    let read_only = BTreeSet::from([AccessMode::Read]);
    assert_eq!(modes(&state, &card, &Caller::default()).await, read_only);
    assert_eq!(modes(&state, &card, &agent(BOB)).await, read_only);
    let elsewhere = format!("{BASE}/bob/test/");
    assert!(modes(&state, &elsewhere, &owner).await.is_empty());
}

/// An ACR may name policies in others, and those in others again: past the bound nothing more is
/// read, and nothing is granted.
#[tokio::test]
async fn the_documents_one_decision_reads_are_bounded() {
    let state = state();
    let policy = format!(
        "<#p> acp:allow acl:Read; acp:anyOf <#m>. <#m> acp:agent <{ALICE}>.\n\
         <> acp:accessControl <#c>. <#c> acp:apply <#p>"
    );
    let last = MAX_REFERENCED_DOCUMENTS + 1;
    for i in 0..=last {
        let next = if i < last {
            format!(", <{BASE}/n{}.acr#p>.", i + 1)
        } else {
            ".".to_string()
        };
        put(
            &state,
            &format!("{BASE}/n{i}.acr"),
            &(policy.clone() + &next),
        )
        .await;
    }
    let caller = agent(ALICE);
    let held = |i| {
        let (state, caller) = (&state, &caller);
        async move { modes(state, &format!("{BASE}/n{i}"), caller).await }
    };
    assert_eq!(held(1).await, BTreeSet::from([AccessMode::Read]));
    assert!(held(0).await.is_empty());
}

/// Another server on the same store writes without telling this one.
#[tokio::test]
async fn a_document_changed_behind_the_server_is_read_again() {
    let state = state();
    let shared = format!("{BASE}/shared.acr");
    let policy = |web_id: &str| {
        format!("<#p> acp:allow acl:Read; acp:anyOf <#m>. <#m> acp:agent <{web_id}>.")
    };
    let uses = format!("<> acp:accessControl <#c>. <#c> acp:apply <{shared}#p>.");
    put(&state, &format!("{BASE}/note.acr"), &uses).await;
    let note = format!("{BASE}/note");
    let readers = || async {
        let mut readers = Vec::new();
        for web_id in [ALICE, BOB] {
            if !modes(&state, &note, &agent(web_id)).await.is_empty() {
                readers.push(web_id);
            }
        }
        readers
    };
    assert!(readers().await.is_empty());
    put(&state, &shared, &policy(ALICE)).await;
    assert_eq!(readers().await, [ALICE]);
    put(&state, &shared, &policy(BOB)).await;
    assert_eq!(readers().await, [BOB]);
    state.store.delete(&shared, None).await.unwrap();
    assert!(readers().await.is_empty());
}

/// `required_mode` turns every operation on a control document into one that needs Control, and
/// only there: under WAC an `.acr` is a resource like any other.
#[test]
fn the_mode_a_name_requires_depends_on_the_system() {
    let acp = state();
    let mut wac = state();
    wac.set_access_control(AccessControl::Wac);
    for mode in [AccessMode::Read, AccessMode::Write, AccessMode::Append] {
        for (name, under_acp, under_wac) in [
            ("/r", mode, mode),
            ("/c/", mode, mode),
            ("/r.acr", AccessMode::Control, mode),
            ("/c/.acr", AccessMode::Control, mode),
            ("/r.acl", AccessMode::Control, AccessMode::Control),
        ] {
            let iri = format!("{BASE}{name}");
            assert_eq!(acp.required_mode(&iri, mode), under_acp, "{name}");
            assert_eq!(wac.required_mode(&iri, mode), under_wac, "{name}");
        }
    }
}

#[test]
fn kept_views_are_bounded_in_number_and_in_size() {
    let views = AcpViews::new(3, 300);
    let keep = |subject: &str, bytes: usize| {
        let documents = vec![(format!("{subject}.acr"), None)];
        views.insert(subject.into(), documents, bytes, Arc::new(View::Withheld));
    };
    let kept = || {
        let entries = views.entries.lock().unwrap();
        let sum: usize = entries.by_subject.values().map(|e| e.bytes).sum();
        assert_eq!(entries.bytes, sum);
        let mut kept: Vec<_> = entries.by_subject.keys().cloned().collect();
        kept.sort();
        kept.concat()
    };
    for subject in ["a", "b", "c"] {
        keep(subject, 1);
    }
    assert!(views.get("a").is_some());
    keep("d", 1);
    assert_eq!(kept(), "acd", "the longest unused one goes");
    keep("e", 3 * BYTES_PER_VIEW - 1);
    assert_eq!(kept(), "de", "as many go as the new one needs room for");
    keep("f", 3 * BYTES_PER_VIEW + 1);
    assert_eq!(kept(), "de", "one that never fits is not kept");
    keep("e", 1);
    assert_eq!(kept(), "de", "a view replaces the one it is newer than");
    views.invalidate("d.acr");
    assert_eq!(kept(), "e");
}
