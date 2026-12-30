//! Every public update entry point takes the one commit path: it authorizes what the update
//! actually wrote (not only what a static reading of the request predicted), commits it to
//! the store itself (a directory-backed store keeps it across a reopen), and keeps the auth
//! view consistent with the rules it leaves.

use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_solid::{Mode, PodStore, Session};

const ADMIN: &str = "https://admin.ex/card#me";
const ALICE: &str = "https://alice.ex/card#me";
const BOB: &str = "https://bob.ex/card#me";
const NOTE: &str = "https://pod.ex/notes/n1";

type Entry = fn(&mut PodStore, &Session, &str) -> Result<(), String>;

/// Every public update entry point, by name, with the access-control model it names (a
/// store's view is materialized under that model before the entry point is driven: an entry
/// point rebuilds under the model it names, and the store refuses the other one).
const ENTRY_POINTS: &[(&str, bool, Entry)] = &[
    ("update_as", false, |p, s, q| p.update_as(s, q)),
    ("update_as_acp", true, |p, s, q| p.update_as_acp(s, q)),
    ("update_as_with_budget", false, |p, s, q| {
        p.update_as_with_budget(s, q, &QueryBudget::unlimited())
    }),
    ("update_as_acp_with_budget", true, |p, s, q| {
        p.update_as_acp_with_budget(s, q, &QueryBudget::unlimited())
    }),
];

fn sess(agent: &str) -> Session<'_> {
    Session {
        agent: Some(agent),
        client: None,
        issuer: None,
        now: None,
    }
}

fn reads(store: &PodStore, agent: &str, graph: &str) -> bool {
    store
        .accessible(&sess(agent), Mode::Read)
        .iter()
        .any(|g| g == graph)
}

const ACL: &str = "http://www.w3.org/ns/auth/acl#";

fn fixture() -> String {
    let rule =
        |doc: &str, id: &str, p: &str, o: &str| format!("<{doc}#{id}> <{p}> <{o}> <{doc}> .\n");
    let mut nq = String::new();
    nq += &format!("<{NOTE}#it> <https://ex.dev/ns#title> \"hello\" <{NOTE}> .\n");
    nq += "<https://pod.ex/bob/b1#it> <https://ex.dev/ns#title> \"bob's\" <https://pod.ex/bob/b1> .\n";
    let root = "https://pod.ex/.acl";
    for (id, agent, modes) in [
        ("owner", ADMIN, &["Read", "Write", "Control"][..]),
        ("alice", ALICE, &["Read"][..]),
    ] {
        nq += &rule(
            root,
            id,
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
            &format!("{ACL}Authorization"),
        );
        nq += &rule(root, id, &format!("{ACL}accessTo"), "https://pod.ex/");
        nq += &rule(root, id, &format!("{ACL}default"), "https://pod.ex/");
        nq += &rule(root, id, &format!("{ACL}agent"), agent);
        for m in modes {
            nq += &rule(root, id, &format!("{ACL}mode"), &format!("{ACL}{m}"));
        }
    }
    let bob = "https://pod.ex/bob/.acl";
    nq += &rule(
        bob,
        "own",
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
        &format!("{ACL}Authorization"),
    );
    nq += &rule(bob, "own", &format!("{ACL}accessTo"), "https://pod.ex/bob/");
    nq += &rule(bob, "own", &format!("{ACL}default"), "https://pod.ex/bob/");
    nq += &rule(bob, "own", &format!("{ACL}agent"), BOB);
    for m in ["Read", "Write"] {
        nq += &rule(bob, "own", &format!("{ACL}mode"), &format!("{ACL}{m}"));
    }
    nq += &acrs();
    nq
}

const ACP: &str = "http://www.w3.org/ns/solid/acp#";

/// The same grants as the `.acl` documents above, stated as `.acr` documents, so one fixture
/// serves an entry point of either model.
fn acrs() -> String {
    let mut nq = String::new();
    for (acr, grants) in [
        (
            "https://pod.ex/.acr",
            &[(ADMIN, &["Read", "Write", "Control"][..]), (ALICE, &["Read"][..])][..],
        ),
        ("https://pod.ex/bob/.acr", &[(BOB, &["Read", "Write"][..])][..]),
    ] {
        nq += &format!("<{acr}> <{ACP}memberAccessControl> <{acr}#c> <{acr}> .\n");
        nq += &format!("<{acr}> <{ACP}accessControl> <{acr}#c> <{acr}> .\n");
        for (i, (agent, modes)) in grants.iter().enumerate() {
            nq += &format!("<{acr}#c> <{ACP}apply> <{acr}#p{i}> <{acr}> .\n");
            nq += &format!("<{acr}#p{i}> <{ACP}anyOf> <{acr}#m{i}> <{acr}> .\n");
            nq += &format!("<{acr}#m{i}> <{ACP}agent> <{agent}> <{acr}> .\n");
            for m in *modes {
                nq += &format!("<{acr}#p{i}> <{ACP}allow> <{ACL}{m}> <{acr}> .\n");
            }
        }
    }
    nq
}

fn store(acp: bool) -> PodStore {
    let mut s = PodStore::new(Graph::load_dataset(&fixture(), "nquads").expect("fixture loads"));
    if acp {
        s.materialize_acp().expect("acp materializes");
    } else {
        s.materialize_wac().expect("wac materializes");
    }
    s
}

#[cfg(not(target_arch = "wasm32"))]
fn tmp(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sparq_solid_entry_{tag}_{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    dir
}

fn graph_len(store: &PodStore, name: &str) -> usize {
    store
        .graph()
        .named()
        .iter()
        .find(|(n, _)| matches!(n, oxrdf::Term::NamedNode(n) if n.as_str() == name))
        .map_or(0, |(_, g)| g.len())
}

/// Review finding: a successful update replaced a directory-backed graph with an in-memory
/// fork, so what it wrote was lost at the next open. Every entry point commits to the store.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn every_entry_point_persists_what_it_writes() {
    for (i, (name, acp, entry)) in ENTRY_POINTS.iter().enumerate() {
        let dir = tmp(&format!("persist{i}"));
        Graph::load_dataset(&fixture(), "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        let triple = format!("<{NOTE}#it> <https://ex.dev/ns#via> \"{name}\"");
        let check_note = |store: &PodStore| {
            let note = store
                .graph()
                .named_graph(&oxrdf::NamedNode::new_unchecked(NOTE).into())
                .unwrap();
            let mut rows: Vec<_> = note
                .iter_ids()
                .map(|ids| ids.map(|id| note.dict().term(id).to_string()).join(" "))
                .collect();
            rows.sort();
            assert_eq!(
                rows,
                [
                    format!("<{NOTE}#it> <https://ex.dev/ns#title> \"hello\""),
                    format!("<{NOTE}#it> <https://ex.dev/ns#via> \"{name}\""),
                ],
                "{name}"
            );
        };
        {
            let mut store = PodStore::new(Graph::open(&dir).unwrap());
            if *acp {
                store.materialize_acp().unwrap();
            } else {
                store.materialize_wac().unwrap();
            }
            entry(
                &mut store,
                &sess(ADMIN),
                &format!(
                    "INSERT DATA {{ GRAPH <{NOTE}> {{ <urn:s> <urn:target> <{NOTE}> }} }} ; \
                     DELETE {{ GRAPH ?g {{ <urn:s> <urn:target> ?g }} }} \
                     INSERT {{ GRAPH ?g {{ {triple} }} }} \
                     WHERE {{ GRAPH <{NOTE}> {{ <urn:s> <urn:target> ?g }} }}"
                ),
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
            check_note(&store);
        }
        check_note(&PodStore::new(Graph::open(&dir).unwrap()));
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// Review finding: the static check resolved a `GRAPH ?g` target against the store before the
/// request, so a later operation could reach a graph an earlier one named: Bob, who may write
/// only his own container, changed the root ACL. Every entry point authorizes what the update
/// actually wrote, and refuses the whole request when any operation's target is not writable.
#[test]
fn every_entry_point_authorizes_what_the_update_wrote() {
    let attack = "INSERT DATA { GRAPH <https://pod.ex/bob/b1> { \
        <https://pod.ex/bob/b1#it> <https://ex.dev/ns#ptr> <https://pod.ex/.acl> } } ; \
        INSERT { GRAPH ?g { <https://pod.ex/.acl#alice> <http://www.w3.org/ns/auth/acl#agent> <https://bob.ex/card#me> } } \
        WHERE { GRAPH <https://pod.ex/bob/b1> { <https://pod.ex/bob/b1#it> <https://ex.dev/ns#ptr> ?g } }";
    for (name, acp, entry) in ENTRY_POINTS {
        let mut store = store(*acp);
        let rules = graph_len(&store, "https://pod.ex/.acl");
        let bobs = graph_len(&store, "https://pod.ex/bob/b1");
        let err = entry(&mut store, &sess(BOB), attack).expect_err(name);
        assert!(err.contains("denied"), "{name}: {err}");
        assert_eq!(graph_len(&store, "https://pod.ex/.acl"), rules, "{name}");
        // Nothing of the request was applied, its permitted first operation included.
        assert_eq!(graph_len(&store, "https://pod.ex/bob/b1"), bobs, "{name}");
        assert!(reads(&store, ALICE, NOTE), "{name}");
    }
}

/// Every WAC entry point that changes the rules leaves the view describing them: a
/// revocation takes effect at once.
#[test]
fn every_wac_entry_point_rebuilds_the_view_it_changes() {
    let revoke = "DELETE DATA { GRAPH <https://pod.ex/.acl> { \
        <https://pod.ex/.acl#alice> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> } }";
    for (name, acp, entry) in ENTRY_POINTS.iter().filter(|(n, _, _)| !n.contains("acp")) {
        let mut store = store(*acp);
        assert!(reads(&store, ALICE, NOTE), "{name}");
        entry(&mut store, &sess(ADMIN), revoke).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            !reads(&store, ALICE, NOTE),
            "{name}: the revocation did not take effect"
        );
        assert!(reads(&store, ADMIN, NOTE), "{name}");
    }
}

/// Rebuilding the authorization view preserves the root and every durable named slot.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn authorization_materialization_uses_logged_named_slots() {
    for acp in [false, true] {
        let dir = tmp(if acp { "auth-acp" } else { "auth-wac" });
        Graph::load_dataset(&fixture(), "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        let mut store = PodStore::new(Graph::open(&dir).unwrap());
        for _ in 0..2 {
            if acp {
                store.materialize_acp().unwrap();
            } else {
                store.materialize_wac().unwrap();
            }
            assert!(store.graph().is_directory_backed());
            assert!(store
                .graph()
                .named()
                .iter()
                .all(|(_, sub)| sub.is_directory_backed()));
            assert!(reads(&store, ALICE, NOTE));
        }
        let expected = graph_len(&store, sparq_solid::AUTH_GRAPH);
        assert!(expected > 0);
        let fresh = oxrdf::NamedNode::new("https://pod.ex/fresh")
            .unwrap()
            .into();
        store.graph_unchecked_mut().ensure_named(&fresh).unwrap();
        store.graph_unchecked_mut().compact().unwrap();
        drop(store);
        let graph = Graph::open(&dir).unwrap();
        let auth = oxrdf::NamedNode::new(sparq_solid::AUTH_GRAPH)
            .unwrap()
            .into();
        assert_eq!(graph.named_graph(&auth).unwrap().len(), expected);
        assert!(graph.named_graph(&fresh).is_some());
        assert!(graph
            .named_graph(&oxrdf::NamedNode::new(NOTE).unwrap().into())
            .is_some());
        let mut store = PodStore::new(graph);
        assert!(store.graph().is_directory_backed());
        if acp {
            store.materialize_acp().unwrap();
        } else {
            store.materialize_wac().unwrap();
        }
        assert!(reads(&store, ALICE, NOTE));
        assert!(reads(&store, ALICE, "https://pod.ex/fresh"));
        let graph = store.graph();
        assert!(graph
            .named()
            .iter()
            .all(|(_, sub)| sub.is_directory_backed()));
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Slot-based ACL replacement returns a refusal on durable input without adding a view.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn durable_acl_slot_replacement_returns_an_error() {
    let dir = tmp("acl-slot-refusal");
    Graph::load_dataset(&fixture(), "nquads")
        .unwrap()
        .save(&dir)
        .unwrap();
    let mut store = PodStore::new(Graph::open(&dir).unwrap());
    store.materialize_wac().unwrap();
    let error = store
        .put_acl("https://pod.ex/new/.acl", "", "turtle")
        .unwrap_err();
    assert!(error.contains("ensure_named"), "{error}");
    assert!(store.graph().is_directory_backed());
    drop(store);
    let graph = Graph::open(&dir).unwrap();
    let name = oxrdf::NamedNode::new("https://pod.ex/new/.acl")
        .unwrap()
        .into();
    assert!(graph.named_graph(&name).is_none());
    drop(graph);
    std::fs::remove_dir_all(dir).unwrap();
}
