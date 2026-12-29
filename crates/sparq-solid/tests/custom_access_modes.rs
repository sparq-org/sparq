//! Issue #5580: an access mode outside `acl:Read`/`Write`/`Append`/`Control`.
//!
//! ACP leaves the set of modes open (section 5.2), and [`Mode`] is the closed set of four.
//! The supported behaviour is that any other mode IRI is inert: a policy or authorization
//! that names one grants and denies nothing through it, and says exactly what it would say
//! without it about the four. The one exception is a mode in the `acl:` or `acp:` namespace: an
//! `.acr` that names one uses a term the view does not evaluate, so the whole document is
//! rejected and grants nothing. See `research/solid-vocab-gaps-design.md` section 3.

use sparq_core::Graph;
use sparq_solid::{Mode, PodStore, Session};

const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const ACP: &str = "http://www.w3.org/ns/solid/acp#";
const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const R: &str = "https://pod.ex/r";
const ALICE: &str = "https://alice.ex/card#me";
const BOB: &str = "https://bob.ex/card#me";
const MODES: [Mode; 4] = [Mode::Read, Mode::Write, Mode::Append, Mode::Control];
const KNOWN: [&str; 4] = ["Read", "Write", "Append", "Control"];

/// A mode the control document itself defines, as a subclass of every known mode.
const LOCAL: &str = "#Delete";
/// Modes of other vocabularies, and spellings close to the four.
const CUSTOM: [&str; 10] = [
    LOCAL,
    "https://ex.example/Delete",
    "http://www.w3.org/ns/auth/acl#Access",
    "http://www.w3.org/ns/auth/acl#read",
    "http://www.w3.org/ns/auth/acl#ReadWrite",
    "http://www.w3.org/ns/solid/acp#Delete",
    "http://www.w3.org/ns/solid/acp#allow",
    "https://www.w3.org/ns/auth/acl#Read",
    "https://sparq.dev/ns/auth#read",
    "https://sparq.dev/ns/auth#denyRead",
];

/// Whether an `.acr` that names `mode` is rejected as a whole.
fn rejects_acr(mode: &str) -> bool {
    mode.starts_with(ACL) || mode.starts_with(ACP)
}

/// What each requester may do to the resource and to its control document.
fn decisions(store: &PodStore, control: &str) -> Vec<bool> {
    let mut out = Vec::new();
    for agent in [None, Some(ALICE), Some(BOB)] {
        for client in [None, Some("https://app.ex")] {
            let s = Session {
                agent,
                client,
                ..Session::default()
            };
            for r in [R, control] {
                out.extend(MODES.map(|m| store.decide(&s, r, m).allow));
                out.extend(MODES.map(|m| store.accessible(&s, m).iter().any(|g| g.as_str() == r)));
            }
        }
    }
    out
}

/// A pod with the control document `doc`, in which a mode name starting with `#` is local.
fn store(doc: &str, triples: &[(&str, &str, String)]) -> PodStore {
    let mut nq = format!("<{R}> <https://ex.example/p> \"v\" <{R}> .\n");
    for (s, p, o) in triples {
        let base = if o.starts_with('#') { doc } else { "" };
        nq += &format!("<{s}> <{p}> <{base}{o}> <{doc}> .\n");
    }
    for known in KNOWN {
        let sub = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
        nq += &format!("<{doc}{LOCAL}> <{sub}> <{ACL}{known}> <{doc}> .\n");
    }
    PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture loads"))
}

/// Two policies for everyone but Bob (when `except`): one with `allow`, one with `deny`.
fn acp(allow: &[&str], deny: &[&str], except: bool) -> Vec<bool> {
    let doc = format!("{R}.acr");
    let node = |n: &str| format!("{doc}#{n}");
    let p = |local: &str| format!("{ACP}{local}");
    let (control, m, bob) = (node("c"), node("m"), node("bob"));
    let mut t = vec![
        (doc.clone(), p("accessControl"), control.clone()),
        (m.clone(), p("agent"), p("PublicAgent")),
        (bob.clone(), p("agent"), BOB.to_owned()),
    ];
    for (name, effect, modes) in [("allow", "allow", allow), ("deny", "deny", deny)] {
        let policy = node(name);
        t.push((control.clone(), p("apply"), policy.clone()));
        t.push((policy.clone(), p("anyOf"), m.clone()));
        if except {
            t.push((policy.clone(), p("noneOf"), bob.clone()));
        }
        t.extend(
            modes
                .iter()
                .map(|mode| (policy.clone(), p(effect), (*mode).to_owned())),
        );
    }
    let t: Vec<_> = t
        .iter()
        .map(|(s, p, o)| (s.as_str(), p.as_str(), o.clone()))
        .collect();
    let mut store = store(&doc, &t);
    store.materialize_acp().expect("materializes");
    decisions(&store, &doc)
}

fn wac(modes: &[&str]) -> Vec<bool> {
    let (doc, auth) = (format!("{R}.acl"), format!("{R}.acl#a"));
    let (to, agent, mode) = (
        format!("{ACL}accessTo"),
        format!("{ACL}agent"),
        format!("{ACL}mode"),
    );
    let mut t = vec![
        (auth.as_str(), TYPE, format!("{ACL}Authorization")),
        (&auth, &to, R.to_owned()),
        (&auth, &agent, ALICE.to_owned()),
    ];
    t.extend(
        modes
            .iter()
            .map(|m| (auth.as_str(), mode.as_str(), (*m).to_owned())),
    );
    let mut store = store(&doc, &t);
    store.materialize_wac().expect("materializes");
    decisions(&store, &doc)
}

#[test]
fn an_unknown_mode_changes_no_known_decision() {
    let known: Vec<String> = KNOWN.iter().map(|m| format!("{ACL}{m}")).collect();
    let none = wac(&[]);
    assert!(none.iter().all(|allow| !allow), "no mode grants nothing");
    for custom in CUSTOM {
        assert_eq!(wac(&[custom]), none, "WAC {custom}");
        for except in [false, true] {
            assert_eq!(acp(&[custom], &[], except), none, "ACP allow {custom}");
        }
        for k in &known {
            let k = k.as_str();
            let plain = wac(&[k]);
            assert!(plain.contains(&true), "WAC {k} grants something to compare");
            assert_eq!(wac(&[custom, k]), plain, "WAC {custom} with {k}");
            for except in [false, true] {
                let plain = acp(&[k], &[], except);
                assert!(plain.contains(&true), "ACP {k} grants something to compare");
                let expected = |view: Vec<bool>| if rejects_acr(custom) { none.clone() } else { view };
                // Beside a known mode, in either effect, and against a known grant.
                assert_eq!(
                    acp(&[custom, k], &[], except),
                    expected(plain.clone()),
                    "allow {custom} with {k}"
                );
                assert_eq!(
                    acp(&[k], &[custom], except),
                    expected(plain),
                    "deny {custom} against {k}"
                );
                assert_eq!(
                    acp(&[k, custom], &[custom, k], except),
                    expected(acp(&[k], &[k], except))
                );
            }
        }
    }
}
