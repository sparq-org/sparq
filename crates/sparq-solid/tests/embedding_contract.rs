//! Issue #3213: the contract of an in-process caller, as the access-control skill's
//! "Embedding contract" section states it. Each test names the clause it pins.

use sparq_core::Graph;
use sparq_solid::{AclStatus, Mode, PodStore, Session};
use std::collections::BTreeSet;

const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const ALICE: Session<'static> = Session {
    agent: Some("https://alice.ex/card#me"),
    client: None,
    issuer: None,
    now: None,
};
const BOB: Session<'static> = Session {
    agent: Some("https://bob.ex/card#me"),
    client: None,
    issuer: None,
    now: None,
};

/// The statement `o` about `s`, stored in document `doc`.
fn says(doc: &str, s: &str, o: &str) -> String {
    format!("<{s}> <https://ex.example/says> \"{o}\" <{doc}> .\n")
}

/// An authorization in `doc`; `link` is `accessTo` or `default`.
fn grant(doc: &str, id: &str, link: &str, target: &str, who: Session, modes: &[&str]) -> String {
    let mut nq = format!("<{doc}#{id}> <{TYPE}> <{ACL}Authorization> <{doc}> .\n");
    nq += &format!("<{doc}#{id}> <{ACL}{link}> <{target}> <{doc}> .\n");
    nq += &format!(
        "<{doc}#{id}> <{ACL}agent> <{}> <{doc}> .\n",
        who.agent.unwrap()
    );
    for m in modes {
        nq += &format!("<{doc}#{id}> <{ACL}mode> <{ACL}{m}> <{doc}> .\n");
    }
    nq
}

/// Alice controls what the root ACL governs, and reads `shared/own` by its own ACL. Bob
/// reads and appends to `shared/` and the rest of what is in it.
fn pod() -> PodStore {
    let root = "https://pod.ex/.acl";
    let shared = "https://pod.ex/shared/.acl";
    let own = "https://pod.ex/shared/own.acl";
    let mut nq = String::new();
    for (id, link) in [("a", "accessTo"), ("b", "default")] {
        let modes = ["Read", "Write", "Control"];
        nq += &grant(root, id, link, "https://pod.ex/", ALICE, &modes);
    }
    for (id, link) in [("a", "accessTo"), ("b", "default")] {
        nq += &grant(
            shared,
            id,
            link,
            "https://pod.ex/shared/",
            BOB,
            &["Read", "Append"],
        );
    }
    nq += &grant(
        own,
        "a",
        "accessTo",
        "https://pod.ex/shared/own",
        ALICE,
        &["Read", "Write"],
    );
    nq += &says(
        "https://pod.ex/private",
        "https://pod.ex/private",
        "private",
    );
    nq += &says(
        "https://pod.ex/shared/own",
        "https://pod.ex/shared/own",
        "own",
    );
    // A readable document that talks about an unreadable one, and claims to contain it.
    nq += &says(
        "https://pod.ex/shared/n",
        "https://pod.ex/private",
        "hearsay",
    );
    nq += "<https://pod.ex/shared/> <http://www.w3.org/ns/ldp#contains> \
           <https://pod.ex/private> <https://pod.ex/shared/n> .\n";
    // Statements outside every document.
    nq += "<https://pod.ex/private> <https://ex.example/says> \"default graph\" .\n";
    nq += "<https://pod.ex/private> <https://ex.example/says> \"blank graph\" _:g .\n";
    PodStore::new(Graph::load_dataset(&nq, "nquads").expect("the pod loads"))
}

/// What `s` reads through `query_as`, over every graph and in the default graph.
fn said(store: &PodStore, s: &Session) -> BTreeSet<String> {
    ["GRAPH ?g { ?s ?p ?o }", "?s ?p ?o"]
        .iter()
        .flat_map(|body| {
            let q = format!("SELECT ?o WHERE {{ {body} FILTER(?p = <https://ex.example/says>) }}");
            store
                .query_as(s, Mode::Read, &q)
                .expect("a valid query")
                .rows
        })
        .map(|row| match &row[0] {
            Some(oxrdf::Term::Literal(l)) => l.value().to_owned(),
            other => panic!("not a literal: {other:?}"),
        })
        .collect()
}

fn names(store: &PodStore, s: &Session, mode: Mode) -> Vec<String> {
    store
        .accessible(s, mode)
        .iter()
        .map(|g| g.as_str().to_owned())
        .collect()
}

/// Clause 1: a document is the named graph with its IRI, and access follows the graph a
/// statement is stored in, not what the statement is about. Clause 2: the containers of a
/// document are the prefixes of its IRI, whatever `ldp:contains` says.
#[test]
fn access_follows_the_graph_name() {
    let mut store = pod();
    store.materialize_wac().unwrap();
    assert_eq!(said(&store, &BOB), BTreeSet::from(["hearsay".to_owned()]));
    // The container of a stored document is a resource too, though it has no graph here.
    let readable = ["https://pod.ex/shared/", "https://pod.ex/shared/n"];
    assert_eq!(names(&store, &BOB, Mode::Read), readable);
    assert!(
        !store
            .decide(&BOB, "https://pod.ex/private", Mode::Read)
            .allow
    );
    // Statements in the default graph or in a blank-node graph are in no document: Alice,
    // who reads what they are about, does not read them.
    assert_eq!(
        said(&store, &ALICE),
        BTreeSet::from(["own", "private"].map(str::to_owned))
    );
}

/// Clause 3: `<R>.acl` governs `<R>` in place of what `R` inherits, and is itself read and
/// written with Control on `<R>`. Control on `<R>` gives nothing on `<R>.acr`.
#[test]
fn a_control_document_is_named_by_its_resource() {
    let mut store = pod();
    store.materialize_wac().unwrap();
    let governing = |r: &str| store.resolve_acl(r).unwrap().acl.into_string();
    assert_eq!(
        governing("https://pod.ex/shared/own"),
        "https://pod.ex/shared/own.acl"
    );
    assert_eq!(
        governing("https://pod.ex/shared/n"),
        "https://pod.ex/shared/.acl"
    );
    assert_eq!(governing("https://pod.ex/private"), "https://pod.ex/.acl");
    // Bob reads the rest of `shared/`, and not `own`.
    assert!(
        !store
            .decide(&BOB, "https://pod.ex/shared/own", Mode::Read)
            .allow
    );
    // Alice holds on `own` what its own ACL gives, and not the Control the root ACL gives.
    let own = store.decide(&ALICE, "https://pod.ex/shared/own", Mode::Read);
    assert_eq!(own.granted_modes, [Mode::Read, Mode::Write]);
    let own_acl = store.decide(&ALICE, "https://pod.ex/shared/own.acl", Mode::Read);
    assert!(own_acl.granted_modes.is_empty(), "Write is not Control");
    let control = |store: &PodStore, doc| {
        let held = |r| store.decide(&ALICE, r, Mode::Read).granted_modes;
        assert!(held("https://pod.ex/").contains(&Mode::Control));
        held(doc)
    };
    assert_eq!(
        control(&store, "https://pod.ex/.acl"),
        [Mode::Read, Mode::Write]
    );
    assert!(!names(&store, &BOB, Mode::Read)
        .iter()
        .any(|g| g.ends_with(".acl")));

    let doc = "https://pod.ex/.acr";
    let mut nq = says("https://pod.ex/", "https://pod.ex/", "root");
    for (s, p, o) in [
        ("", "accessControl", "#c"),
        ("#c", "apply", "#p"),
        ("#p", "allow", "http://www.w3.org/ns/auth/acl#Control"),
        ("#p", "anyOf", "#m"),
        ("#m", "agent", ALICE.agent.unwrap()),
    ] {
        let o = if o.starts_with('#') {
            format!("{doc}{o}")
        } else {
            o.to_owned()
        };
        nq += &format!("<{doc}{s}> <http://www.w3.org/ns/solid/acp#{p}> <{o}> <{doc}> .\n");
    }
    let mut acp = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("loads"));
    acp.materialize_acp().unwrap();
    assert!(control(&acp, doc).is_empty());
}

/// Clause 4: nothing is granted before a `materialize_*` call, and the refusal says so.
#[test]
fn an_unmaterialized_store_grants_nothing() {
    let store = pod();
    assert!(said(&store, &ALICE).is_empty());
    assert!(store.accessible(&ALICE, Mode::Read).is_empty());
    let d = store.decide(&ALICE, "https://pod.ex/private", Mode::Read);
    assert!(!d.allow && d.status == AclStatus::Unloaded);
}

/// Clause 6: `query_as`, `accessible` and `decide` give one answer for every stored graph.
#[test]
fn the_entry_points_agree() {
    let mut store = pod();
    store.materialize_wac().unwrap();
    let stored: Vec<String> = (store.graph().named().iter())
        .filter_map(|(name, _)| match name {
            oxrdf::Term::NamedNode(n) => Some(n.as_str().to_owned()),
            _ => None,
        })
        .collect();
    assert!(stored.len() > 5);
    let mut granted = 0;
    for s in [ALICE, BOB, Session::default()] {
        for mode in [Mode::Read, Mode::Write, Mode::Append, Mode::Control] {
            let listed = names(&store, &s, mode);
            for g in &stored {
                let ask = format!("ASK {{ GRAPH <{g}> {{ ?s ?p ?o }} }}");
                let visible = store.ask_as(&s, mode, &ask).unwrap();
                assert_eq!(visible, listed.contains(g), "{s:?} {mode:?} {g}");
                assert_eq!(
                    visible,
                    store.decide(&s, g, mode).allow,
                    "{s:?} {mode:?} {g}"
                );
                granted += usize::from(visible);
            }
        }
    }
    assert!(granted > 5);
}

/// Clause 6, the exception: without an ACL on any container, `decide` denies a resource's own
/// ACL document, which the other two show to a session with Control.
#[test]
fn an_acl_document_without_a_container_acl_is_denied_by_decide() {
    let (r, doc) = ("https://pod.ex/r", "https://pod.ex/r.acl");
    let nq = says(r, r, "r") + &grant(doc, "a", "accessTo", r, ALICE, &["Read", "Control"]);
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("loads"));
    store.materialize_wac().unwrap();
    assert!(store.decide(&ALICE, r, Mode::Read).allow);
    assert_eq!(names(&store, &ALICE, Mode::Read), [r, doc]);
    let d = store.decide(&ALICE, doc, Mode::Read);
    assert!(!d.allow && d.status == AclStatus::NoAcl);
}

/// Clause 5: a direct edit changes the answers at the next rebuild, a store entry point at once.
#[test]
fn an_edit_past_the_store_waits_for_the_rebuild() {
    let own = "https://pod.ex/shared/own";
    let reads = |store: &PodStore| store.decide(&BOB, own, Mode::Read).allow;
    let mut store = pod();
    store.materialize_wac().unwrap();
    let drop_acl = format!("DROP GRAPH <{own}.acl>");
    sparq_engine::update_in_place(store.graph_unchecked_mut(), &drop_acl).unwrap();
    assert!(!reads(&store));
    store.materialize_wac().unwrap();
    assert!(reads(&store));

    let mut store = pod();
    store.materialize_wac().unwrap();
    store.delete_acl(&format!("{own}.acl")).unwrap();
    assert!(reads(&store));
}

/// Clause 7: a resource that is not stored is refused, also where its container would give
/// the mode. A creation is asked of the container, and Append and Write are asked apart.
/// `decide_removal` answers for the resource alone.
#[test]
fn creation_and_removal_involve_the_container() {
    let mut store = pod();
    store.materialize_wac().unwrap();
    assert!(
        !store
            .decide(&BOB, "https://pod.ex/shared/new", Mode::Read)
            .allow
    );
    let create = |s, name, mode| {
        store
            .decide_create(s, "https://pod.ex/shared/", name, mode)
            .allow
    };
    assert!(create(&BOB, "new", Mode::Append));
    assert!(!create(&BOB, "new", Mode::Write));
    assert!(!create(&BOB, "new.acl", Mode::Append));
    assert!(!create(&Session::default(), "new", Mode::Append));

    let own = "https://pod.ex/shared/own";
    assert!(store.decide_removal(&ALICE, own).allow);
    assert!(
        !store
            .decide(&ALICE, "https://pod.ex/shared/", Mode::Write)
            .allow
    );
    assert!(!store.decide_removal(&BOB, "https://pod.ex/shared/n").allow);
}
