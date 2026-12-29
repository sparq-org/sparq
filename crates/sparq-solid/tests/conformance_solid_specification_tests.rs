//! Issue #5581: the upstream Solid WAC test material, run at the decision level.
//!
//! Two pinned upstream suites are read as data and asked of `PodStore`:
//!
//! - `solid-contrib/specification-tests` `web-access-control/`: the Karate feature files,
//!   vendored verbatim. This runner reads their `Examples:` tables and access-builder
//!   calls, so a re-vendored file changes what runs.
//! - `solid-contrib/web-access-control-tests` `test/surface/`: the older jest suite. It
//!   varies the modes of a container and its member independently, which the Karate tables
//!   do not. `cases.json` is a recording of it (see its `PROVENANCE.md`).
//!
//! Both drive a server over HTTP. What is checked here is the decision under each request:
//! the access modes WAC section 5.3.1 maps the method to, against the ACLs the test sets up.
//! Each case is run as WAC and again as ACP, with the ACRs the upstream harness writes for
//! an ACP server. A case that no access decision can answer is listed in [`INAPPLICABLE`]
//! with its reason, and the counts are exact, so a case can neither pass by being skipped
//! nor disappear.

use sparq_core::Graph;
use sparq_solid::{Mode, PodStore, Session};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/conformance");
const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const ACP: &str = "http://www.w3.org/ns/solid/acp#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const ROOT: &str = "https://pod.example/";
const ALICE: &str = "https://alice.example/card#me";
const BOB: &str = "https://bob.example/card#me";

/// Why a case has no access-decision answer, with the number of cases per model.
/// `(reason, WAC cases, ACP cases)`.
const INAPPLICABLE: &[(&str, usize, usize)] = &[
    (ACL_DOCUMENT_BODY, 8, 8),
    (ADVERTISED_HEADER, 3, 3),
    (HIDDEN_TARGET, 6, 6),
    (NO_CONTROL_IN_ACP, 0, 16),
    (NO_OWNER_IN_ACP, 0, 8),
    (SKIPPED_UPSTREAM, 2, 2),
    (SUPERSEDED, 2, 2),
];
const ACL_DOCUMENT_BODY: &str =
    "reads the status and body of an ACL document to check the test's own set-up";
const ADVERTISED_HEADER: &str =
    "checks that a response carries a header (`WAC-Allow` present, `Link: rel=acl` target)";
const HIDDEN_TARGET: &str =
    "DELETE of an absent target or of a container, with Write on it and on its parent but \
     without Read: WAC's modes for DELETE are held, and the expected status depends on the \
     target's state, which an access decision does not report";
const NO_CONTROL_IN_ACP: &str =
    "needs Control: the harness writes it for ACP as an `acp:access` policy, a property the \
     ACP draft no longer defines";
const NO_OWNER_IN_ACP: &str =
    "checks the owner's modes: the harness writes no owner access for ACP and relies on the \
     server's defaults";
const SKIPPED_UPSTREAM: &str = "marked `it.skip` upstream";
const SUPERSEDED: &str =
    "the older suite asks for Write on a resource that a PATCH creates by inserting; WAC \
     section 5.3.1 and the newer suite's `PATCH fictive A inherited` rows accept Append";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Model {
    Wac,
    Acp,
}

/// One access rule, as the upstream harness's `AccessRule`.
#[derive(Clone)]
struct Rule {
    /// `acl:agent` WebID, or the agent class as a prefixed name.
    who: String,
    /// `acl:default` / `acp:memberAccessControl` rather than `acl:accessTo` / `acp:accessControl`.
    inherit: bool,
    modes: Vec<Mode>,
}

/// A test's server state: the stored resources and the ACL of each governed one.
#[derive(Clone, Default)]
struct World {
    stored: BTreeSet<String>,
    acls: BTreeMap<String, Vec<Rule>>,
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Read => "Read",
        Mode::Write => "Write",
        Mode::Append => "Append",
        Mode::Control => "Control",
    }
}

fn mode(name: &str) -> Mode {
    match name.to_ascii_lowercase().as_str() {
        "read" => Mode::Read,
        "write" => Mode::Write,
        "append" => Mode::Append,
        "control" => Mode::Control,
        other => panic!("unknown access mode {other:?}"),
    }
}

fn owner(inherit: bool) -> Rule {
    Rule {
        who: ALICE.into(),
        inherit,
        modes: vec![Mode::Read, Mode::Write, Mode::Control],
    }
}

impl World {
    /// The test pod: a root whose ACL names only its owner.
    fn new() -> World {
        let mut w = World::default();
        w.govern(ROOT, Vec::new());
        w
    }

    /// Set `target`'s ACL. As the harness does, the owner keeps access to it.
    fn govern(&mut self, target: &str, mut rules: Vec<Rule>) {
        rules.push(owner(false));
        if target.ends_with('/') {
            rules.push(owner(true));
        }
        self.stored.insert(target.to_owned());
        self.acls.insert(target.to_owned(), rules);
    }

    fn exists(&self, iri: &str) -> bool {
        self.stored
            .iter()
            .any(|s| s == iri || (iri.ends_with('/') && s.starts_with(iri)))
    }

    /// The same server state with `target` stored too, for the modes a request needs on
    /// the resource it creates.
    fn with(&self, target: &str) -> World {
        let mut w = self.clone();
        w.stored.insert(target.to_owned());
        w
    }

    fn open(&self, model: Model) -> PodStore {
        let mut nq = String::new();
        for r in &self.stored {
            nq += &format!("<{r}> <https://ex.example/p> \"v\" <{r}> .\n");
        }
        for (target, rules) in &self.acls {
            for (i, rule) in rules.iter().enumerate() {
                match model {
                    Model::Wac => wac_quads(&mut nq, target, i, rule),
                    Model::Acp => acp_quads(&mut nq, target, i, rule),
                }
            }
        }
        let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture loads"));
        match model {
            Model::Wac => store.materialize_wac(),
            Model::Acp => store.materialize_acp(),
        }
        .expect("materialize");
        store
    }
}

/// The harness's `AccessDatasetWac`: one `acl:Authorization` per rule.
fn wac_quads(nq: &mut String, target: &str, i: usize, rule: &Rule) {
    let doc = format!("{target}.acl");
    let mut add = |p: &str, o: &str| *nq += &format!("<{doc}#r{i}> <{p}> <{o}> <{doc}> .\n");
    add(RDF_TYPE, &format!("{ACL}Authorization"));
    add(
        &format!("{ACL}{}", if rule.inherit { "default" } else { "accessTo" }),
        target,
    );
    match rule.who.as_str() {
        "foaf:Agent" => add(
            &format!("{ACL}agentClass"),
            "http://xmlns.com/foaf/0.1/Agent",
        ),
        "acl:AuthenticatedAgent" => add(
            &format!("{ACL}agentClass"),
            &format!("{ACL}AuthenticatedAgent"),
        ),
        webid => add(&format!("{ACL}agent"), webid),
    }
    for m in &rule.modes {
        add(&format!("{ACL}mode"), &format!("{ACL}{}", mode_name(*m)));
    }
}

/// The harness's `AccessDatasetAcp`: one access control, policy and matcher per rule, with
/// no owner access and without Control (see [`NO_CONTROL_IN_ACP`]).
fn acp_quads(nq: &mut String, target: &str, i: usize, rule: &Rule) {
    if rule.who == ALICE {
        return;
    }
    let doc = format!("{target}.acr");
    let node = |kind: &str| format!("{doc}#{kind}{i}");
    let (control, policy, matcher) = (node("accessControl"), node("policy"), node("matcher"));
    let mut add = |s: &str, p: &str, o: &str| *nq += &format!("<{s}> <{p}> <{o}> <{doc}> .\n");
    let link = if rule.inherit {
        "memberAccessControl"
    } else {
        "accessControl"
    };
    add(&doc, &format!("{ACP}{link}"), &control);
    add(&control, RDF_TYPE, &format!("{ACP}AccessControl"));
    add(&control, &format!("{ACP}apply"), &policy);
    add(&policy, RDF_TYPE, &format!("{ACP}Policy"));
    add(&policy, &format!("{ACP}allOf"), &matcher);
    add(&matcher, RDF_TYPE, &format!("{ACP}Matcher"));
    let who = match rule.who.as_str() {
        "foaf:Agent" => format!("{ACP}PublicAgent"),
        "acl:AuthenticatedAgent" => format!("{ACP}AuthenticatedAgent"),
        webid => webid.to_owned(),
    };
    add(&matcher, &format!("{ACP}agent"), &who);
    for m in rule.modes.iter().filter(|m| **m != Mode::Control) {
        add(
            &policy,
            &format!("{ACP}allow"),
            &format!("{ACL}{}", mode_name(*m)),
        );
    }
}

fn session(agent: &str) -> Session<'static> {
    let agent = match agent.to_ascii_lowercase().as_str() {
        "alice" => Some(ALICE),
        "bob" => Some(BOB),
        "public" => None,
        other => panic!("unknown agent {other:?}"),
    };
    Session {
        agent,
        ..Session::default()
    }
}

/// The access decision under one HTTP request, by WAC section 5.3.1's method mapping.
/// `inserts_only` is about a PATCH body.
fn allowed(
    w: &World,
    model: Model,
    s: &Session,
    method: &str,
    target: &str,
    inserts_only: bool,
) -> bool {
    let before = w.open(model);
    let any = |store: &PodStore, r: &str, modes: &[Mode]| {
        modes.iter().any(|m| store.decide(s, r, *m).allow)
    };
    const ADD: &[Mode] = &[Mode::Append, Mode::Write];
    if target.ends_with(".acl") {
        // An ACL document takes the modes that Control on its resource gives.
        return any(
            &before,
            target,
            &[if method == "GET" {
                Mode::Read
            } else {
                Mode::Write
            }],
        );
    }
    let exists = w.exists(target);
    if !exists {
        // The view has no entry for a resource that is not stored.
        for m in [Mode::Read, Mode::Write, Mode::Append, Mode::Control] {
            assert!(!before.decide(s, target, m).allow, "{target} is not stored");
        }
    }
    let after = if exists {
        w.open(model)
    } else {
        w.with(target).open(model)
    };
    // Creating a resource also adds a member to every container that gains one: the nearest
    // stored ancestor, then each container the request creates on the way.
    let may_create = || {
        let mut child = target;
        loop {
            let cut = child
                .trim_end_matches('/')
                .rfind('/')
                .expect("the root is stored")
                + 1;
            let (parent, name) = child.split_at(cut);
            let stored = w.exists(parent);
            let store = if stored { &before } else { &after };
            if !ADD
                .iter()
                .any(|m| store.decide_create(s, parent, name, *m).allow)
            {
                return false;
            }
            if stored {
                return true;
            }
            child = parent;
        }
    };
    match method {
        "GET" | "HEAD" => any(&after, target, &[Mode::Read]),
        "PUT" => any(&after, target, &[Mode::Write]) && (exists || may_create()),
        "PATCH" if inserts_only => any(&after, target, ADD) && (exists || may_create()),
        "PATCH" => any(&after, target, &[Mode::Write]),
        "POST" if target.ends_with('/') => ADD
            .iter()
            .any(|m| before.decide_create(s, target, "new", *m).allow),
        "POST" => any(&after, target, ADD),
        "DELETE" => {
            let cut = target.trim_end_matches('/').rfind('/').expect("a member") + 1;
            after.decide_removal(s, target).allow && any(&after, &target[..cut], &[Mode::Write])
        }
        other => panic!("unmapped method {other}"),
    }
}

/// The `user` and `public` modes of `PodStore::wac_allow`.
fn advertised(store: &PodStore, s: &Session, target: &str) -> [BTreeSet<String>; 2] {
    let value = store.wac_allow(s, &oxrdf::NamedNode::new(target).unwrap());
    ["user=\"", "public=\""].map(|key| {
        let rest = &value[value.find(key).expect("both groups are present") + key.len()..];
        rest[..rest.find('"').unwrap()]
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    })
}

/// The tally of one model's run. A failure names its case.
struct Tally {
    model: Model,
    ran: usize,
    failed: Vec<String>,
    inapplicable: BTreeMap<&'static str, usize>,
}

impl Tally {
    fn check(&mut self, id: &str, ok: bool) {
        self.ran += 1;
        if !ok {
            self.failed.push(id.to_owned());
        }
    }

    fn skip(&mut self, reason: &'static str) {
        *self.inapplicable.entry(reason).or_default() += 1;
    }
}

fn read(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

// ---- the Karate feature files ---------------------------------------------------------

struct Scenario {
    title: String,
    text: String,
    examples: Vec<BTreeMap<String, String>>,
}

struct Feature {
    background: String,
    scenarios: Vec<Scenario>,
}

/// The rows of the first table in `lines`, keyed by its header row.
fn table<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<BTreeMap<String, String>> {
    let mut rows = lines
        .map(str::trim)
        .take_while(|l| l.starts_with('|'))
        .map(|l| {
            l.trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_owned())
                .collect::<Vec<_>>()
        });
    let header = rows.next().expect("a table has a header");
    rows.map(|row| {
        assert_eq!(row.len(), header.len(), "ragged table row {row:?}");
        header.iter().cloned().zip(row).collect()
    })
    .collect()
}

fn feature(text: &str) -> Feature {
    let mut parts = vec![String::new()];
    for line in text.lines() {
        if line.trim_start().starts_with("Scenario") {
            parts.push(String::new());
        }
        let part = parts.last_mut().unwrap();
        *part += line;
        part.push('\n');
    }
    let background = parts.remove(0);
    let scenarios = parts
        .into_iter()
        .map(|text| {
            let mut examples = Vec::new();
            for (i, _) in text.match_indices("Examples:") {
                examples.extend(table(text[i..].lines().skip(1)));
            }
            let title = text.lines().next().unwrap().trim().to_owned();
            Scenario {
                title,
                text,
                examples,
            }
        })
        .collect();
    Feature {
        background,
        scenarios,
    }
}

/// The access-builder calls in a script, as rules. `modes` stands for a `modes` variable.
fn builder_rules(script: &str, modes: &[Mode]) -> Vec<Rule> {
    let mut rules = Vec::new();
    for call in script.split(".set").skip(1) {
        let Some((name, rest)) = call.split_once("Access(") else {
            continue;
        };
        let args = &rest[..rest.find(')').expect("a closed call")];
        let (inherit, subject) = match name.strip_prefix("Inheritable") {
            Some(subject) => (true, subject),
            None => (false, name),
        };
        let who = match subject {
            "Agent" => {
                assert!(args.contains("webIds.bob"), "{args}");
                BOB
            }
            "Public" => "foaf:Agent",
            other => panic!("unread builder call set{other}Access"),
        };
        let modes = match args.find('[') {
            Some(i) => quoted(&args[i..]).map(mode).collect(),
            None => {
                assert!(args.ends_with(", modes"), "{args}");
                modes.to_vec()
            }
        };
        rules.push(Rule {
            who: who.into(),
            inherit,
            modes,
        });
    }
    rules
}

/// The single-quoted strings in `s`.
fn quoted(s: &str) -> impl Iterator<Item = &str> {
    s.split('\'').skip(1).step_by(2)
}

/// `common.feature`'s `createResource`: the server state and target of one table row.
fn protected_world(subject: &str, row: &BTreeMap<String, String>) -> (World, String) {
    let letters = |cell: &str| -> Option<Vec<Mode>> {
        let all = [
            ('R', Mode::Read),
            ('W', Mode::Write),
            ('A', Mode::Append),
            ('C', Mode::Control),
        ];
        (cell != "no" && cell != "inherited").then(|| {
            all.iter()
                .filter(|(l, _)| cell.contains(*l))
                .map(|(_, m)| *m)
                .collect()
        })
    };
    let rule = |inherit, modes: Vec<Mode>| Rule {
        who: subject.to_owned(),
        inherit,
        modes,
    };
    let container = format!("{ROOT}test/");
    let target = match row["type"].as_str() {
        "plain" | "fictive" => format!("{container}r.txt"),
        "rdf" => format!("{container}r.ttl"),
        "container" => format!("{container}r/"),
        other => panic!("unknown resource type {other}"),
    };
    let inherited = row["resource"] == "inherited";
    let mut w = World::new();
    let mut rules = Vec::new();
    if let Some(modes) = letters(&row["container"]) {
        rules.push(rule(false, modes.clone()));
        if inherited {
            rules.push(rule(true, modes));
        }
    }
    w.govern(&container, rules);
    if row["type"] != "fictive" {
        if inherited {
            w.stored.insert(target.clone());
        } else {
            let own = letters(&row["resource"]).map(|m| rule(false, m));
            w.govern(&target, own.into_iter().collect());
        }
    }
    (w, target)
}

/// The expected decision of a row, from its `result` column, checked against its statuses:
/// a refusal is a 401 or a 403, and an allowed request of an absent target is a 404.
fn expected(row: &BTreeMap<String, String>, status_column: &str) -> bool {
    let can = match row["result"].as_str() {
        "can" => true,
        "cannot" => false,
        other => panic!("unknown result {other}"),
    };
    let status = &row[status_column];
    assert_eq!(
        can,
        !status.contains("401") && !status.contains("403"),
        "{row:?}"
    );
    can
}

fn protected_operation(t: &mut Tally, file: &str, f: &Feature) {
    let subject = ["'agent', agent: webIds.bob", "'authenticated'", "'public'"]
        .iter()
        .position(|s| f.background.contains(&format!("subject: {s}")))
        .map(|i| [BOB, "acl:AuthenticatedAgent", "foaf:Agent"][i])
        .expect("the background names its subject");
    for sc in &f.scenarios {
        assert!(!sc.examples.is_empty(), "{file}: {}", sc.title);
        for row in &sc.examples {
            let id = format!("{file}: {row:?}");
            let (w, target) = protected_world(subject, row);
            let s = session(&row["agent"]);
            let method = row["method"].as_str();
            let status = if row.contains_key("status") {
                "status"
            } else {
                "writeStatus"
            };
            let want = expected(row, status);
            let got = allowed(&w, t.model, &s, method, &target, true);
            let hidden = method == "DELETE"
                && !want
                && (row["type"] == "fictive" || row["type"] == "container")
                && row["resource"] == "inherited"
                && row["container"] == "W"
                && row["agent"]
                    == if subject == "foaf:Agent" {
                        "Public"
                    } else {
                        "Bob"
                    };
            if hidden {
                // The reason must hold: the modes are held and Read is not.
                assert!(
                    got && !allowed(&w, t.model, &s, "GET", &target, true),
                    "{id}"
                );
                t.skip(HIDDEN_TARGET);
                continue;
            }
            // `readStatus` is a second request, for the resource just written.
            let read_ok = row.get("readStatus").is_none_or(|read| {
                assert!(["401", "403"].contains(&read.as_str()), "{id}");
                !allowed(&w, t.model, &s, "GET", &target, true)
            });
            t.check(&id, got == want && read_ok);
        }
    }
}

fn acl_object(t: &mut Tally, file: &str, f: &Feature) {
    let mut w = World::new();
    let container = format!("{ROOT}test/");
    w.govern(&container, builder_rules(&f.background, &[]));
    let intermediate = format!("{container}i/");
    let resource = format!("{intermediate}r.txt");
    w.stored.insert(resource.clone());
    for sc in &f.scenarios {
        let target = [
            ("Given url test.containerUrl", &container),
            ("Given url test.intermediateContainerUrl", &intermediate),
            ("Given url test.resourceUrl", &resource),
        ]
        .into_iter()
        .find(|(given, _)| sc.text.contains(given))
        .map(|(_, target)| target)
        .expect("a known target");
        assert!(sc.text.contains("clients.bob") && sc.text.contains("When method GET"));
        let want = match (
            sc.text.contains("Then status 200"),
            sc.text.contains("Then status 403"),
        ) {
            (true, false) => true,
            (false, true) => false,
            _ => panic!("{file}: {}", sc.title),
        };
        let got = allowed(&w, t.model, &session("bob"), "GET", target, true);
        t.check(&format!("{file}: {}", sc.title), got == want);
    }
}

/// One scenario of four requests, with the container's ACL set after the first.
fn acl_propagation(t: &mut Tally, file: &str, f: &Feature) {
    let [sc] = f.scenarios.as_slice() else {
        panic!("{file} has one scenario")
    };
    let steps: Vec<_> = sc
        .text
        .lines()
        .map(str::trim)
        .filter(|l| l.contains("tatus "))
        .collect();
    assert_eq!(
        steps,
        [
            "Then status 403",
            "Then status 201",
            "Then status 200",
            "Then status 200"
        ]
    );
    let container = format!("{ROOT}test/");
    let (old, new) = (format!("{container}r.ttl"), format!("{container}r2.txt"));
    let bob = session("bob");
    let mut w = World::new();
    w.stored.insert(old.clone());
    let mut ok = !allowed(&w, t.model, &bob, "GET", &old, true);
    w.govern(&container, builder_rules(&sc.text, &[]));
    ok &= allowed(&w, t.model, &bob, "PUT", &new, true);
    w.stored.insert(new.clone());
    ok &= allowed(&w, t.model, &bob, "GET", &new, true);
    ok &= allowed(&w, t.model, &bob, "GET", &old, true);
    t.check(&format!("{file}: {}", sc.title), ok);
}

fn wac_allow(t: &mut Tally, file: &str, f: &Feature) {
    let setup = f
        .scenarios
        .iter()
        .find(|s| s.text.contains("* table testModes"))
        .expect("cases");
    let at = setup.text.find("* table testModes").unwrap();
    let cases = table(setup.text[at..].lines().skip(1));
    let direct = f.background.contains("resource.accessDatasetBuilder");
    let world = |modes: &[Mode]| {
        let mut w = World::new();
        let (container, target) = (format!("{ROOT}test/"), format!("{ROOT}test/r.ttl"));
        w.stored.insert(target.clone());
        let rules = builder_rules(&f.background, modes);
        assert_eq!(rules.len(), 1);
        w.govern(if direct { &target } else { &container }, rules);
        (w, target)
    };
    let set = |modes: &[Mode]| -> BTreeSet<String> {
        modes.iter().map(|m| mode_name(*m).to_lowercase()).collect()
    };
    for sc in &f.scenarios {
        if std::ptr::eq(sc, setup) {
            continue;
        }
        if sc.text.contains("aclUrl") {
            t.skip(ACL_DOCUMENT_BODY);
            continue;
        }
        assert!(sc.text.contains("WAC-Allow != null") && sc.text.contains("Then status 200"));
        if sc.title.contains("Alice") {
            if t.model == Model::Acp {
                t.skip(NO_OWNER_IN_ACP);
                continue;
            }
            assert!(sc
                .text
                .contains("match result.user contains ['read', 'write', 'control']"));
            let (w, target) = world(&[Mode::Read]);
            let store = w.open(t.model);
            let [user, public] = advertised(&store, &session("alice"), &target);
            let ok = set(&[Mode::Read, Mode::Write, Mode::Control]).is_subset(&user)
                && (!sc.text.contains("match result.public == []") || public.is_empty());
            t.check(&format!("{file}: {}", sc.title), ok);
            continue;
        }
        let agent = if sc.text.contains("clients.bob") {
            "bob"
        } else {
            "public"
        };
        for case in &cases {
            let modes: Vec<Mode> = quoted(&case["modes"]).map(mode).collect();
            if t.model == Model::Acp && modes.contains(&Mode::Control) {
                t.skip(NO_CONTROL_IN_ACP);
                continue;
            }
            let (w, target) = world(&modes);
            let store = w.open(t.model);
            let [user, public] = advertised(&store, &session(agent), &target);
            let contains = |got: &BTreeSet<String>| match case["check"].as_str() {
                "'only'" => *got == set(&modes),
                "''" => set(&modes).is_subset(got),
                other => panic!("unknown check {other}"),
            };
            assert!(sc
                .text
                .contains("match result.user contains <check> <modes>"));
            let public_ok = if sc
                .text
                .contains("match result.public contains <check> <modes>")
            {
                contains(&public)
            } else {
                assert!(sc.text.contains("match result.public == []"));
                public.is_empty()
            };
            let readable = store.decide(&session(agent), &target, Mode::Read).allow;
            t.check(
                &format!("{file}: {} {}", sc.title, case["test"]),
                readable && public_ok && contains(&user),
            );
        }
    }
}

fn feature_files(t: &mut Tally) {
    let dir = format!("{DIR}/solid-specification-tests/web-access-control");
    // The upstream manifest is the list of test scripts, so none is left out.
    let manifest = read(format!("{dir}/web-access-control-test-manifest.ttl"));
    let scripts: BTreeSet<&str> = manifest
        .split("/web-access-control/")
        .skip(1)
        .map(|s| &s[..s.find('>').unwrap()])
        .collect();
    assert_eq!(scripts.len(), 16);
    for file in scripts {
        let f = feature(&read(format!("{dir}/{file}")));
        match file.split_once('/').unwrap() {
            ("acl-object", _) => acl_object(t, file, &f),
            ("protected-operation", "acl-propagation.feature") => acl_propagation(t, file, &f),
            ("protected-operation", _) => protected_operation(t, file, &f),
            ("wac-allow", "header-exists.feature") => {
                f.scenarios.iter().for_each(|_| t.skip(ADVERTISED_HEADER))
            }
            ("wac-allow", _) => wac_allow(t, file, &f),
            _ => panic!("unread upstream script {file}"),
        }
    }
}

// ---- the recorded jest suite ----------------------------------------------------------

fn surface_cases(t: &mut Tally) {
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(&read(format!("{DIR}/solid-wac-surface/cases.json"))).unwrap();
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        if case["skipped"] == true {
            t.skip(SKIPPED_UPSTREAM);
            continue;
        }
        let request = &case["request"];
        let target = format!("{ROOT}{}", request["target"].as_str().unwrap());
        if t.model == Model::Acp && target.ends_with(".acl") {
            t.skip(NO_CONTROL_IN_ACP);
            continue;
        }
        let mut w = World::new();
        for r in case["stored"].as_array().unwrap() {
            w.stored.insert(format!("{ROOT}{}", r.as_str().unwrap()));
        }
        for (governed, rules) in case["acls"].as_object().unwrap() {
            let mut parsed = Vec::new();
            for r in rules.as_array().unwrap() {
                let modes: Vec<Mode> = r["modes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| mode(m.as_str().unwrap()))
                    .collect();
                let who = match r["who"].as_str().unwrap() {
                    "alice" => continue, // the owner rule every ACL here has
                    "bob" => BOB,
                    class => class,
                };
                for (key, inherit) in [("accessTo", false), ("default", true)] {
                    if let Some(target) = r[key].as_str() {
                        assert_eq!(target, governed, "{id}");
                        parsed.push(Rule {
                            who: who.into(),
                            inherit,
                            modes: modes.clone(),
                        });
                    }
                }
            }
            w.govern(&format!("{ROOT}{governed}"), parsed);
        }
        let s = session(request["agent"].as_str().unwrap());
        let modes = |v: &serde_json::Value| -> BTreeSet<String> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|m| m.as_str().unwrap().to_owned())
                .collect()
        };
        match &case["expect"] {
            serde_json::Value::Object(e) => {
                let got = advertised(&w.open(t.model), &s, &target);
                t.check(id, got == [modes(&e["user"]), modes(&e["public"])]);
            }
            e if e == "Link: rel=acl" => t.skip(ADVERTISED_HEADER),
            e => {
                let want = match e {
                    e if e == "2xx" => true,
                    e if e == 403 || e == "4xx" => false,
                    other => panic!("{id}: unread expectation {other}"),
                };
                let method = request["method"].as_str().unwrap();
                let inserts_only = request["patch"] != "delete";
                let got = allowed(&w, t.model, &s, method, &target, inserts_only);
                if id.contains("Using PATCH in") && id.ends_with("disallowed without Write on c/r")
                {
                    // The reason must hold: Append is what allows it.
                    let stored = w.with(&target).open(t.model);
                    let held = stored.decide(&s, &target, Mode::Append).granted_modes;
                    assert!(got && !held.contains(&Mode::Write), "{id}");
                    t.skip(SUPERSEDED);
                    continue;
                }
                t.check(id, got == want);
            }
        }
    }
}

fn run(model: Model, floor: usize) {
    let mut t = Tally {
        model,
        ran: 0,
        failed: Vec::new(),
        inapplicable: BTreeMap::new(),
    };
    feature_files(&mut t);
    surface_cases(&mut t);
    println!(
        "{model:?} upstream WAC cases: {} decided, {} differ (floor {floor})",
        t.ran,
        t.failed.len()
    );
    for (reason, n) in &t.inapplicable {
        println!("  not a decision, {n}: {reason}");
    }
    assert!(
        t.failed.is_empty(),
        "{} case(s) differ:\n{}",
        t.failed.len(),
        t.failed.join("\n")
    );
    assert_eq!(t.ran, floor, "the number of decided cases changed");
    let recorded: BTreeMap<_, _> = INAPPLICABLE
        .iter()
        .map(|(reason, wac, acp)| (*reason, if model == Model::Wac { *wac } else { *acp }))
        .filter(|(_, n)| *n > 0)
        .collect();
    assert_eq!(
        t.inapplicable, recorded,
        "the recorded inapplicable cases changed"
    );
}

#[test]
fn upstream_wac_cases_as_wac() {
    run(
        Model::Wac,
        sparq_conformance_floors::solid::UPSTREAM_WAC_FLOOR,
    );
}

#[test]
fn upstream_wac_cases_as_acp() {
    run(
        Model::Acp,
        sparq_conformance_floors::solid::UPSTREAM_WAC_AS_ACP_FLOOR,
    );
}
