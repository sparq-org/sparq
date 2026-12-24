//! Issue #5581: upstream Access Control Policy cases, decided by `PodStore`.
//!
//! No ACP feature files exist upstream (the Solid harness replays the WAC ones, which
//! `conformance_solid_specification_tests.rs` covers). The two sources of ACP cases are
//! the reference implementation's unit tests and the ACP draft's own examples; both are
//! transcribed to JSON in `tests/conformance/solid-acp/` (see `PROVENANCE.md` there).
//!
//! Every case is a set of access controls, a request context and the modes it must be
//! granted. The names are upstream's, resolved against a test base IRI. A case that cannot
//! be put to `PodStore` is counted in [`INAPPLICABLE`] with its reason.

use serde_json::Value;
use sparq_core::Graph;
use sparq_solid::{AccessProvenance, Mode, PodStore, Session, VerifiedCredentials};
use std::collections::{BTreeMap, BTreeSet};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/conformance/solid-acp");
const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const ACP: &str = "http://www.w3.org/ns/solid/acp#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const BASE: &str = "https://acp.example/";
const RESOURCE: &str = "https://acp.example/pod/x/";

const SEVERAL_CREATORS: &str =
    "a resource with several creators or owners: `AccessProvenance` holds one of each";
/// `(reason, number of checks or examples)`.
const INAPPLICABLE: &[(&str, usize)] = &[
    (SEVERAL_CREATORS, 4),
    ("attribute extension: `ex:tag` is not an ACP attribute, and ACP leaves its matching to whoever defines it", 1),
    ("custom mode: `ex:Delete` is not one of the four modes a `Mode` can ask for (`tests/custom_access_modes.rs`)", 1),
    ("grant graph only: shows how a grant is written down, with no policy to resolve", 1),
];

/// A name from the JSON: a prefixed ACL/ACP term, or an upstream short name.
fn iri(name: &Value) -> String {
    let name = name.as_str().expect("a name");
    match name.split_once(':') {
        Some(("acl", local)) => format!("{ACL}{local}"),
        Some(("acp", local)) => format!("{ACP}{local}"),
        None => format!("{BASE}{name}"),
        _ => panic!("unknown prefix in {name}"),
    }
}

fn items(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// The `.acr` of [`RESOURCE`]: `[[policy]]` lists, one inner list per access control.
fn acr(own: &[Value], member: &[Value]) -> String {
    let doc = format!("{RESOURCE}.acr");
    let mut nq = String::new();
    let mut n = 0;
    let mut node = |kind: &str| {
        n += 1;
        format!("{doc}#{kind}{n}")
    };
    let mut add = |s: &str, p: &str, o: &str| {
        let p = if p == "a" {
            RDF_TYPE.to_owned()
        } else {
            format!("{ACP}{p}")
        };
        nq += &format!("<{s}> <{p}> <{o}> <{doc}> .\n");
    };
    for (link, controls) in [("accessControl", own), ("memberAccessControl", member)] {
        for policies in controls {
            let control = node("control");
            add(&doc, link, &control);
            for p in items(policies) {
                let policy = node("policy");
                add(&control, "apply", &policy);
                for effect in ["allow", "deny"] {
                    items(&p[effect])
                        .iter()
                        .for_each(|m| add(&policy, effect, &iri(m)));
                }
                for condition in ["allOf", "anyOf", "noneOf"] {
                    for m in items(&p[condition]) {
                        let matcher = node("matcher");
                        add(&policy, condition, &matcher);
                        // Typed, so that a matcher with no attribute is still described.
                        add(&matcher, "a", &format!("{ACP}Matcher"));
                        for (attribute, values) in m.as_object().unwrap() {
                            items(values)
                                .iter()
                                .for_each(|v| add(&matcher, attribute, &iri(v)));
                        }
                    }
                }
            }
        }
    }
    nq
}

/// The modes `context` is granted on `target`, or why it cannot be asked.
fn granted(acr: &str, target: &str, context: &Value) -> Result<BTreeSet<String>, &'static str> {
    let one = |key: &str| -> Result<Option<String>, &'static str> {
        match items(&context[key]) {
            [] => Ok(None),
            [who] => Ok(Some(iri(who))),
            _ => Err(SEVERAL_CREATORS),
        }
    };
    let mut provenance = AccessProvenance::new();
    if let Some(who) = one("creator")? {
        provenance.set_creator(target, who);
    }
    if let Some(who) = one("owner")? {
        provenance.set_owner(target, who);
    }
    let name = |key: &str| context.get(key).map(iri);
    let (mut agent, client, issuer) = (name("agent"), name("client"), name("issuer"));
    let mut credentials = VerifiedCredentials::new();
    for vc in items(&context["vc"]) {
        // Credentials are recorded per agent. A context that names none gets one that no
        // matcher names.
        let holder = agent.get_or_insert_with(|| format!("{BASE}holder"));
        credentials.hold(holder.as_str(), iri(vc));
    }
    let mut nq = acr.to_owned();
    for r in ["", "m/", "m/n"] {
        nq += &format!("<{RESOURCE}{r}> <{BASE}p> \"v\" <{RESOURCE}{r}> .\n");
    }
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture loads"));
    store
        .materialize_acp_with_credentials(&provenance, &credentials)
        .expect("materialize");
    let session = Session {
        agent: agent.as_deref(),
        client: client.as_deref(),
        issuer: issuer.as_deref(),
        now: None,
    };
    let modes = [
        (Mode::Read, "Read"),
        (Mode::Write, "Write"),
        (Mode::Append, "Append"),
        (Mode::Control, "Control"),
    ];
    Ok(modes
        .into_iter()
        .filter(|(m, _)| store.decide(&session, target, *m).allow)
        .map(|(_, name)| format!("{ACL}{name}"))
        .collect())
}

#[test]
fn upstream_acp_cases() {
    let floor = sparq_conformance_floors::solid::UPSTREAM_ACP_FLOOR;
    let load = |file: &str| -> Vec<Value> {
        let raw = std::fs::read_to_string(format!("{DIR}/{file}")).expect("the vendored cases");
        serde_json::from_str(&raw).expect("JSON")
    };
    let (mut ran, mut failed) = (0, Vec::new());
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    let mut check = |id: &str, acr: &str, target: &str, c: &Value| {
        let want: BTreeSet<String> = items(&c["grant"]).iter().map(iri).collect();
        match granted(acr, target, &c["context"]) {
            Err(reason) => *skipped.entry(reason.to_owned()).or_default() += 1,
            Ok(got) => {
                ran += 1;
                if got != want {
                    failed.push(format!("{id}: {c} got {got:?}"));
                }
            }
        }
    };
    for case in load("unit-tests.json") {
        let acr = acr(std::slice::from_ref(&case["policies"]), &[]);
        check(case["id"].as_str().unwrap(), &acr, RESOURCE, &case);
    }
    let mut listed = Vec::new();
    for example in load("spec-examples.json") {
        if let Some(reason) = example["inapplicable"].as_str() {
            listed.push(reason.to_owned());
            continue;
        }
        let acr = acr(
            items(&example["accessControl"]),
            items(&example["memberAccessControl"]),
        );
        for c in items(&example["checks"]) {
            let member = match c["on"].as_str().unwrap() {
                "X" => "",
                "member" => "m/",
                "member of a member" => "m/n",
                other => panic!("unknown resource {other}"),
            };
            check(
                example["id"].as_str().unwrap(),
                &acr,
                &format!("{RESOURCE}{member}"),
                c,
            );
        }
    }
    for short in listed {
        let reason = INAPPLICABLE
            .iter()
            .map(|(r, _)| *r)
            .find(|r| r.starts_with(&short));
        *skipped
            .entry(reason.expect("a recorded reason").to_owned())
            .or_default() += 1;
    }
    println!(
        "ACP upstream cases: {ran} decided, {} differ (floor {floor})",
        failed.len()
    );
    for (reason, n) in &skipped {
        println!("  not decided, {n}: {reason}");
    }
    assert!(
        failed.is_empty(),
        "{} case(s) differ:\n{}",
        failed.len(),
        failed.join("\n")
    );
    assert_eq!(ran, floor, "the number of decided cases changed");
    let recorded = INAPPLICABLE
        .iter()
        .map(|(r, n)| ((*r).to_owned(), *n))
        .collect();
    assert_eq!(skipped, recorded, "the recorded inapplicable cases changed");
}
