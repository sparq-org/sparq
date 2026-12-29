//! sq-tmsd6 — the **SolidLab ODRL-Test-Suite** wired as a conformance
//! RATCHET, mirroring the crate-local Solid WAC/ACP decision-parity ratchets in
//! `sparq-solid` (a `cargo test` runner + a pinned pass-count FLOOR that may only
//! RISE, registered in the central `sparq_conformance::scoreboard::SUITES`, which
//! shares the floor const via `sparq-conformance-floors` — sq-z1xv8).
//!
//! ## The suite
//!
//! `github.com/SolidLabResearch/ODRL-Test-Suite` (MIT, `LICENSE.md`), pinned in
//! `scripts/fetch-odrl-suite.sh`. The suite ships 68 self-describing Turtle test
//! cases under `data/test_cases/*.ttl`, each of which references — BY UUID — a
//! policy (`data/policies/*.ttl`), a request (`data/requests/*.ttl`), a
//! state-of-the-world (`data/sotw/*.ttl`) and an *expected compliance report*.
//! The data is FETCHED, never committed (gitignored under `/tests/odrl-test-suite/`,
//! like the W3C suites under `tests/w3c/`). When the fetched dir is ABSENT this
//! runner SELF-SKIPS cleanly so `cargo test` is green offline; the CI lane
//! (`odrl-conformance`) does the fetch and enforces the floor.
//!
//! ## What fragment is exercised
//!
//! Every policy in the suite is an `odrl:Set` of `odrl:permission` /
//! `odrl:prohibition` rules carrying `odrl:action` / `odrl:target` /
//! `odrl:assignee` and optional `odrl:constraint` blocks over `odrl:dateTime`
//! (`odrl:eq|lt|lteq|gt|gteq`) plus `odrl:duty` obligations. The
//! constraint-matching batch (sq-euhr3 / sq-k7itg / sq-a0zef) extended
//! the supported fragment to also cover: compound `odrl:LogicalConstraint`
//! (`odrl:and`/`odrl:or`/`odrl:xone`, incl. nesting), `odrl:PartyCollection` /
//! `odrl:AssetCollection` membership (`odrl:partOf` evidence from the sotw), and the
//! `odrl:use` action hierarchy (`use` subsumes its sub-actions but not the
//! ownership-`transfer` subtree). The runner loads each policy FILE through the
//! REAL parse path (`sparq_policy::parse_policy_str`), derives a real
//! `sparq_policy::Request` from the request + sotw files (including the membership
//! edges), and evaluates it through the REAL `sparq_policy::evaluate` — this is a
//! genuine differential oracle, not a mock.
//!
//! ## The oracle (load-bearing invariant)
//!
//! Each test case's expected report names ONE rule report (`report:ruleReport`):
//!
//! * `report:PermissionReport` + `report:activationState report:Active` ⇒ ALLOW.
//! * `report:ProhibitionReport` + `report:activationState report:Active` ⇒ DENY
//!   (the prohibition fires).
//! * `report:activationState report:Inactive` (either kind) ⇒ DENY.
//!
//! A case PASSES iff `sparq_policy::evaluate(&policy, &request).allow` equals that
//! expected boolean. The floor `ODRL_SUITE_FLOOR` is the ACTUAL current pass count
//! at the pinned revision; it may only RISE.
//!
//! The suite reads a duty that is not reported violated as no obstacle, which `evaluate`
//! does not: it is fail-closed. So each case is also decided with
//! `DutyMode::UnlessViolated`, and there every case must pass. That run gates, but the
//! floor, the EARL outcomes and the results table report the default evaluation only.
//!
//! ## Feature states
//!
//! `sparq-policy`'s ODRL evaluator is the crate's DEFAULT surface (not
//! feature-gated), so this lane needs NO new cargo feature. The crate's only
//! feature is `count-enforcement` (stateful `odrl:count`), which the ODRL suite
//! does not exercise — so this runner passes IDENTICALLY in both states:
//! `cargo test -p sparq-policy --test odrl_test_suite` (default) and
//! `… --features count-enforcement`.

use sparq_core::Graph;
use sparq_policy::{decide_with_duties, evaluate, parse_policy_str, DutyMode, Request};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[allow(dead_code)]
#[path = "../../sparq-conformance/tests/support/earl.rs"]
mod earl;
#[path = "../../sparq-conformance/tests/support/earl_fixture.rs"]
mod earl_fixture;

// ---- The RATCHET floor. The ACTUAL current pass count at the pinned suite
// revision (scripts/fetch-odrl-suite.sh); it may only RISE. sq-z1xv8:
// the VALUE lives in the shared `sparq-conformance-floors` crate, which the central
// scoreboard row (sparq_conformance::scoreboard::SUITES) imports too — one const on
// both sides, so no mirroring and no textual re-read of this file.
//
/// Pass-count floor for the SolidLab ODRL Test Suite. RATCHET: may only RISE.
/// At the pinned revision 67 of the 68 self-describing cases pass through the
/// real `parse_policy_str` + `evaluate` path. The ODRL constraint-matching
/// conformance batch (sq-euhr3 / sq-k7itg / sq-a0zef) raised this
/// from 59 to 67 by implementing, through the real evaluate path: `odrl:LogicalConstraint`
/// (`odrl:and`/`odrl:or`/`odrl:xone`) compound constraints (cases 048/062/065, sq-a0zef);
/// `odrl:PartyCollection`/`odrl:AssetCollection` membership matching (cases 051/053/055,
/// sq-k7itg); and the `odrl:use` action hierarchy (cases 007/008/009 Active vs 010/017
/// Inactive — `use` subsumes its sub-actions but not the transfer subtree, sq-euhr3).
/// The single remaining NOT-IMPLEMENTED case (059) is a duty whose discharge state is
/// unknown/`report:NonSet`: the default evaluation is fail-closed, SolidLab treats a
/// not-violated duty as active. It passes under the opt-in `DutyMode::UnlessViolated`,
/// which this floor does not count.
/// sq-z1xv8 — the VALUE now lives once in the zero-dependency
/// `sparq-conformance-floors` crate, which `sparq-conformance`'s central
/// `scoreboard::SUITES` reads too, so the enforced floor and the reported floor are
/// ONE `const` and cannot drift (replacing the old textual re-read of this file).
/// Raise it THERE; the measurement narrative stays here.
pub const ODRL_SUITE_FLOOR: usize = sparq_conformance_floors::policy::ODRL_SUITE_FLOOR;

/// The size of the documented not-implemented bucket at the pinned revision. The
/// runner pins it so the bucket cannot silently GROW (a new regression hidden as
/// "not-implemented") — it must SHRINK as the fragment grows. Shrunk from 9 to 1
/// by the constraint-matching batch (sq-euhr3 / sq-k7itg / sq-a0zef).
const NOT_IMPLEMENTED_CEILING: usize = 1;

const ODRL_NS: &str = "http://www.w3.org/ns/odrl/2/";
const REPORT_NS: &str = "https://w3id.org/force/compliance-report#";
const DCT_NS: &str = "http://purl.org/dc/terms/";

/// Workspace-root-relative location of the fetched suite (gitignored), discovered
/// from this crate's manifest dir (`crates/sparq-policy`; workspace root is two up).
fn suite_data_root() -> PathBuf {
    std::env::var_os("ODRL_TESTS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/odrl-test-suite/data")
        })
}

/// The expected decision an expected-report rule-report encodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    Allow,
    Deny,
}

#[derive(Default)]
struct Score {
    pass: usize,
    fail: usize,
    /// Cases whose decision matches under [`DutyMode::UnlessViolated`].
    unless_violated: usize,
    /// Cases whose ODRL construct is outside sparq-policy's supported fragment
    /// — recorded honestly, NOT counted as a failure and NOT gating.
    not_implemented: usize,
    failures: Vec<String>,
}

/// Read every `*.ttl` in `dir`, returning a `subject-UUID → file-text` index.
/// Each policy/request/sotw file declares ITS subject (the UUID a test case
/// references) via the typed subject `?s a <wanted_type>`; we index by that
/// subject IRI so a test case's UUID resolves to the right file regardless of
/// filename.
fn index_by_subject(dir: &Path, wanted_type_iri: &str) -> BTreeMap<String, String> {
    let mut idx = BTreeMap::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return idx,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("ttl") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(graph) = Graph::load_str(&text, "turtle") else {
            continue;
        };
        // The typed subject is the file's "primary" node (the policy/request/sotw).
        let q = format!("SELECT ?s WHERE {{ ?s a <{}> }}", wanted_type_iri);
        if let Ok(res) = sparq_engine::query(&graph, &q) {
            for row in res.rows {
                if let Some(Some(oxrdf::Term::NamedNode(n))) = row.into_iter().next() {
                    idx.insert(n.into_string(), text.clone());
                    break;
                }
            }
        }
    }
    idx
}

/// First IRI object of `?subject <predicate> ?o` in `graph`.
fn first_iri_object(graph: &Graph, subject: &str, predicate: &str) -> Option<String> {
    let q = format!(
        "SELECT ?o WHERE {{ <{}> <{}> ?o }}",
        subject.trim_start_matches('<').trim_end_matches('>'),
        predicate
    );
    let res = sparq_engine::query(graph, &q).ok()?;
    for row in res.rows {
        if let Some(Some(oxrdf::Term::NamedNode(n))) = row.into_iter().next() {
            return Some(n.into_string());
        }
    }
    None
}

/// First literal lexical value of `?subject <predicate> ?o`.
fn first_literal_object(graph: &Graph, subject: &str, predicate: &str) -> Option<String> {
    let q = format!(
        "SELECT ?o WHERE {{ <{}> <{}> ?o }}",
        subject.trim_start_matches('<').trim_end_matches('>'),
        predicate
    );
    let res = sparq_engine::query(graph, &q).ok()?;
    for row in res.rows {
        if let Some(Some(oxrdf::Term::Literal(l))) = row.into_iter().next() {
            return Some(l.value().to_owned());
        }
    }
    None
}

/// Derive the EXPECTED decision from a test-case graph's expected report.
///
/// Returns `Err` if the report shape is not the
/// PermissionReport/ProhibitionReport + activationState form the oracle covers
/// (so an unsupported report shape lands in the not-implemented bucket rather
/// than being silently scored).
fn expected_decision(graph: &Graph, expected_report: &str) -> Result<Expected, String> {
    let rule_report = first_iri_object(graph, expected_report, &format!("{REPORT_NS}ruleReport"))
        .ok_or("expected report has no report:ruleReport")?;
    let kind = first_iri_object(
        graph,
        &rule_report,
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
    )
    .ok_or("rule report has no rdf:type")?;
    let activation = first_iri_object(graph, &rule_report, &format!("{REPORT_NS}activationState"))
        .ok_or("rule report has no report:activationState")?;

    let active = activation == format!("{REPORT_NS}Active");
    let inactive = activation == format!("{REPORT_NS}Inactive");
    if !active && !inactive {
        return Err(format!("unrecognized activationState {activation}"));
    }
    if !active {
        // Inactive (either kind) ⇒ DENY.
        return Ok(Expected::Deny);
    }
    if kind == format!("{REPORT_NS}PermissionReport") {
        Ok(Expected::Allow)
    } else if kind == format!("{REPORT_NS}ProhibitionReport") {
        // An ACTIVE prohibition fires ⇒ DENY.
        Ok(Expected::Deny)
    } else {
        Err(format!("unrecognized rule report kind {kind}"))
    }
}

/// Build a `sparq_policy::Request` from the request file + the sotw file.
///
/// Request file: `a odrl:Request ; odrl:permission [ odrl:assignee P ;
/// odrl:action A ; odrl:target T ]`. sotw file: `temp:currentTime dct:issued
/// "…"^^xsd:dateTime` (the evaluation instant) and, for duty cases, a
/// `report:deonticState` of `report:Fulfilled` or `report:Violated`.
fn build_request(
    request_ttl: &str,
    sotw_ttl: &str,
    policy: &sparq_policy::Policy,
) -> Result<Request, String> {
    let rgraph = Graph::load_str(request_ttl, "turtle").map_err(|e| e.to_string())?;
    // The request's inner permission node (object of odrl:permission on the Request).
    let req_subj = {
        let q = format!("SELECT ?s WHERE {{ ?s a <{ODRL_NS}Request> }}");
        let res = sparq_engine::query(&rgraph, &q).map_err(|e| e.to_string())?;
        res.rows
            .into_iter()
            .next()
            .and_then(|r| r.into_iter().next().flatten())
            .and_then(|t| match t {
                oxrdf::Term::NamedNode(n) => Some(n.into_string()),
                _ => None,
            })
            .ok_or("request file has no odrl:Request subject")?
    };
    let perm = first_iri_object(&rgraph, &req_subj, &format!("{ODRL_NS}permission"))
        .ok_or("request has no odrl:permission")?;
    let action = first_iri_object(&rgraph, &perm, &format!("{ODRL_NS}action"))
        .ok_or("request permission has no odrl:action")?;
    // The `odrl:use` umbrella now follows the ODRL 2.2 action hierarchy — it subsumes
    // its sub-actions (read/write/…) but NOT the ownership-transfer subtree (sell/give),
    // matching the SolidLab oracle (cases 007/008/009 Active; 010/017 Inactive). No
    // evaluation mode needed. sq-euhr3.
    let mut req = Request::new(action);
    if let Some(target) = first_iri_object(&rgraph, &perm, &format!("{ODRL_NS}target")) {
        req = req.on(target);
    }
    if let Some(assignee) = first_iri_object(&rgraph, &perm, &format!("{ODRL_NS}assignee")) {
        req = req.by(assignee);
    }

    // sotw: evaluation instant (temp:currentTime dct:issued "…") + duty discharge +
    // collection membership (party/asset odrl:partOf collection — sq-k7itg).
    let sgraph = Graph::load_str(sotw_ttl, "turtle").map_err(|e| e.to_string())?;
    if let Some(instant) = first_literal_object(
        &sgraph,
        "http://example.com/request/currentTime",
        &format!("{DCT_NS}issued"),
    ) {
        req = req.at(instant);
    }
    // Collection membership: every `<member> odrl:partOf <collection>` edge the sotw
    // asserts becomes membership evidence. The request's own party is supplied as a
    // PARTY membership edge and its target as an ASSET membership edge (the same IRI
    // can only be one of the two for a given request, so feeding both channels the
    // full edge set is harmless — only the matching channel is consulted).
    // sq-k7itg.
    {
        let q = format!("SELECT ?m ?c WHERE {{ ?m <{ODRL_NS}partOf> ?c }}");
        if let Ok(res) = sparq_engine::query(&sgraph, &q) {
            for row in res.rows {
                let mut it = row.into_iter();
                let (Some(Some(oxrdf::Term::NamedNode(m))), Some(Some(oxrdf::Term::NamedNode(c)))) =
                    (it.next(), it.next())
                else {
                    continue;
                };
                let (m, c) = (m.into_string(), c.into_string());
                req = req
                    .with_party_membership(m.clone(), c.clone())
                    .with_asset_membership(m, c);
            }
        }
    }
    // If the sotw asserts ANY duty fulfilled (or violated), report every duty action
    // named in the policy's permissions so (the suite's duty cases have a single duty).
    let duty_is = |state: &str| {
        // ASK is returned as zero variables + one (empty) row iff the pattern
        // matches (see sparq-engine), so a non-empty result row set ⇒ true.
        let q = format!("ASK {{ ?s <{REPORT_NS}deonticState> <{REPORT_NS}{state}> }}");
        sparq_engine::query(&sgraph, &q)
            .map(|r| !r.rows.is_empty())
            .unwrap_or(false)
    };
    let (fulfilled, violated) = (duty_is("Fulfilled"), duty_is("Violated"));
    for duty in policy.permissions.iter().flat_map(|rule| &rule.duties) {
        if fulfilled {
            req = req.discharge(duty.action.0.clone());
        }
        if violated {
            req = req.violate(duty.action.0.clone());
        }
    }
    Ok(req)
}

/// The principled reason a test case's ODRL construct is OUTSIDE sparq-policy's
/// supported single-node base fragment, if any. Detected from the policy graph
/// (and the request action / sotw duty state). A case routes to the
/// not-implemented bucket ONLY when it both mismatches the oracle AND carries one
/// of these — so an UNEXPLAINED mismatch is a genuine FAIL that gates (no silent
/// "mismatch ⇒ not-implemented").
fn unsupported_construct(
    policy_graph: &Graph,
    _request_action: &str,
    duty_state_unknown: bool,
) -> Option<&'static str> {
    let ask = |q: &str| {
        sparq_engine::query(policy_graph, q)
            .map(|r| !r.rows.is_empty())
            .unwrap_or(false)
    };
    // The previously-not-implemented constructs are now SUPPORTED and so
    // are NO LONGER excused here (they must PASS, not route to the bucket):
    //   * `odrl:LogicalConstraint` (`odrl:and`/`odrl:or`/`odrl:xone`) — sq-a0zef.
    //   * `odrl:PartyCollection` / `odrl:AssetCollection` membership — sq-k7itg.
    //   * the `odrl:use` umbrella-action vs exact-match divergence — sq-euhr3 (the
    //     runner now evaluates in exact-action-match mode, mirroring the oracle).
    // The bucket retains ONLY the genuine semantic divergence below; if any of the
    // now-supported cases regress it surfaces as a real, gating FAIL.
    //
    // A duty whose discharge state is UNKNOWN/NonSet. The default evaluation is
    // fail-closed (a duty must be explicitly discharged); the SolidLab oracle treats a
    // not-VIOLATED (unknown) duty as active, as `DutyMode::UnlessViolated` does.
    if duty_state_unknown && ask(&format!("ASK {{ ?perm <{ODRL_NS}duty> ?d }}")) {
        return Some("duty discharge unknown/NonSet (fail-closed vs not-violated divergence)");
    }
    None
}

/// A case's outcome, and whether it matches the oracle under [`DutyMode::UnlessViolated`].
struct CaseResult {
    outcome: Outcome,
    unless_violated: bool,
}

/// The outcome of running one test case.
enum Outcome {
    Pass,
    /// A genuine FAILURE (mismatch with no unsupported-construct explanation) —
    /// this GATES.
    Fail,
    /// Outside the supported fragment (a documented divergence / unsupported
    /// construct) — recorded honestly, does NOT count as a failure, does NOT gate.
    NotImplemented(&'static str),
}

/// Run one test-case file through the real `parse_policy_str` + `evaluate` path
/// and compare against the expected-report oracle.
fn run_case(
    graph: &Graph,
    case_subj: &str,
    policies: &BTreeMap<String, String>,
    requests: &BTreeMap<String, String>,
    sotws: &BTreeMap<String, String>,
) -> Result<CaseResult, String> {
    let policy_uuid = first_iri_object(graph, case_subj, "http://example.org/policy")
        .ok_or("test case has no ex:policy")?;
    let request_uuid = first_iri_object(graph, case_subj, "http://example.org/request")
        .ok_or("test case has no ex:request")?;
    let sotw_uuid = first_iri_object(graph, case_subj, "http://example.org/sotw")
        .ok_or("test case has no ex:sotw")?;
    let expected_report = first_iri_object(graph, case_subj, "http://example.org/expectedReport")
        .ok_or("test case has no ex:expectedReport")?;

    let policy_ttl = policies
        .get(&policy_uuid)
        .ok_or_else(|| format!("no policy file for {policy_uuid}"))?;
    let request_ttl = requests
        .get(&request_uuid)
        .ok_or_else(|| format!("no request file for {request_uuid}"))?;
    let sotw_ttl = sotws
        .get(&sotw_uuid)
        .ok_or_else(|| format!("no sotw file for {sotw_uuid}"))?;

    let expected = expected_decision(graph, &expected_report)?;
    let policy = parse_policy_str(policy_ttl, "turtle")?;
    let request = build_request(request_ttl, sotw_ttl, &policy)?;
    let matches = |allow: bool| allow == (expected == Expected::Allow);
    let result = |outcome| CaseResult {
        outcome,
        unless_violated: matches(
            decide_with_duties(&policy, &request, DutyMode::UnlessViolated).allow,
        ),
    };
    if matches(evaluate(&policy, &request).allow) {
        return Ok(result(Outcome::Pass));
    }

    // Mismatch: route to the not-implemented bucket ONLY when the case carries a
    // construct outside the supported fragment; otherwise it is a genuine FAIL.
    let policy_graph = Graph::load_str(policy_ttl, "turtle").map_err(|e| e.to_string())?;
    let request_action = request.action.clone();
    let duty_state_unknown = {
        let sgraph = Graph::load_str(sotw_ttl, "turtle").map_err(|e| e.to_string())?;
        // The sotw asserts a duty whose deonticState is NOT Fulfilled (Unknown /
        // NonSet) — sparq-policy is fail-closed; SolidLab treats it as active.
        let has_duty_report =
            sparq_engine::query(&sgraph, &format!("ASK {{ ?s a <{REPORT_NS}DutyReport> }}"))
                .map(|r| !r.rows.is_empty())
                .unwrap_or(false);
        let fulfilled = sparq_engine::query(
            &sgraph,
            &format!("ASK {{ ?s <{REPORT_NS}deonticState> <{REPORT_NS}Fulfilled> }}"),
        )
        .map(|r| !r.rows.is_empty())
        .unwrap_or(false);
        has_duty_report && !fulfilled
    };
    match unsupported_construct(&policy_graph, &request_action, duty_state_unknown) {
        Some(reason) => Ok(result(Outcome::NotImplemented(reason))),
        None => Ok(result(Outcome::Fail)),
    }
}

fn case_iri(graph: &Graph) -> Result<String, String> {
    let res = sparq_engine::query(
        graph,
        "SELECT ?s WHERE { ?s a <http://example.org/TestCase> }",
    )
    .map_err(|e| e.to_string())?;
    if res.rows.len() != 1 {
        return Err("expected exactly one ex:TestCase subject".into());
    }
    match res
        .rows
        .into_iter()
        .next()
        .unwrap()
        .into_iter()
        .next()
        .flatten()
    {
        Some(oxrdf::Term::NamedNode(n)) => Ok(n.into_string()),
        _ => Err("test case subject must be an IRI".into()),
    }
}

fn markdown_cell(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace(['\r', '\n'], " ")
}

#[test]
fn odrl_test_suite_decision_parity() {
    let data = suite_data_root();
    if !data.join("test_cases").is_dir() {
        // Off/no-fixture state: SELF-SKIP cleanly so `cargo test` is
        // green without the fetch (the off state is the lean default). The CI
        // lane runs scripts/fetch-odrl-suite.sh first, then enforces the floor.
        eprintln!(
            "SKIP: SolidLab ODRL Test Suite not present at {} — run scripts/fetch-odrl-suite.sh",
            data.display()
        );
        return;
    }

    let policies = index_by_subject(&data.join("policies"), &format!("{ODRL_NS}Set"));
    let requests = index_by_subject(&data.join("requests"), &format!("{ODRL_NS}Request"));
    let sotws = index_by_subject(&data.join("sotw"), "http://example.org/Sotw");

    let mut case_files: Vec<PathBuf> = std::fs::read_dir(data.join("test_cases"))
        .expect("read test_cases dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("ttl"))
        .collect();
    case_files.sort();

    let mut score = Score::default();
    let mut outcomes = Vec::new();
    let mut table = String::from(
        "# Result of the test suite\n\nEngine: sparq-policy\n\n\
         Comparison metric: expected rule activation projected to an allow/deny decision. \
         This does not compare full compliance-report graphs. Unsupported cases and \
         harness errors are EARL failures. Support means the runner can evaluate the case; \
         it does not claim support for every ODRL construct.\n\n\
         | Number | Test case ID | Scenario | Comparison status | ODRL Evaluator Support |\n\
         | --- | --- | --- | --- | --- |\n",
    );
    for path in &case_files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("?")
            .to_owned();
        // Without the manifest identity, a report cannot truthfully label this case.
        // Abort before the completion marker rather than inventing a filename IRI.
        let text = std::fs::read_to_string(path).expect("read test case");
        let graph = Graph::load_str(&text, "turtle").expect("parse test case");
        let id = case_iri(&graph).expect("test case IRI");
        assert!(
            !outcomes.iter().any(|(seen, _)| seen == &id),
            "duplicate test case IRI {id}"
        );
        let title = first_literal_object(&graph, &id, &format!("{DCT_NS}title"))
            .unwrap_or_else(|| name.clone());
        let result = run_case(&graph, &id, &policies, &requests, &sotws).map(|case| {
            score.unless_violated += usize::from(case.unless_violated);
            case.outcome
        });
        let passed = matches!(result, Ok(Outcome::Pass));
        let supported = matches!(result, Ok(Outcome::Pass | Outcome::Fail));
        use std::fmt::Write;
        writeln!(
            table,
            "| {} | {} | {} | {passed} | {supported} |",
            markdown_cell(
                name.trim_start_matches("testcase-")
                    .split('-')
                    .next()
                    .unwrap_or(&name)
            ),
            markdown_cell(&id),
            markdown_cell(&title)
        )
        .unwrap();
        outcomes.push((id, passed));
        match result {
            Ok(Outcome::Pass) => score.pass += 1,
            // A GENUINE failure: a decision mismatch with NO unsupported-construct
            // explanation. This counts as a fail and GATES (a real regression).
            Ok(Outcome::Fail) => {
                score.fail += 1;
                score
                    .failures
                    .push(format!("{name}: decision mismatch vs expected report"));
            }
            // Outside the supported fragment → not-implemented bucket (does NOT
            // count as fail, does NOT gate). Each entry names the principled
            // reason (compound constraint / collection membership / documented
            // semantic divergence), so the bucket stays honest and shrinks as the
            // fragment grows.
            Ok(Outcome::NotImplemented(reason)) => {
                score.not_implemented += 1;
                score
                    .failures
                    .push(format!("{name}: NOT-IMPLEMENTED ({reason})"));
            }
            // A harness error (a malformed case / missing referenced file) is a
            // real problem with the suite wiring — surface it as a failure.
            Err(why) => {
                score.fail += 1;
                score
                    .failures
                    .push(format!("{name}: HARNESS ERROR ({why})"));
            }
        }
    }

    earl::emit(outcomes.iter().map(|(id, passed)| (id.as_str(), *passed)));
    if let Some(path) = std::env::var_os("SPARQ_ODRL_TABLE_OUT") {
        std::fs::write(path, table).expect("write SPARQ_ODRL_TABLE_OUT");
    }
    println!("EARL complete odrl {}", outcomes.len());

    // CI-greppable summary line (mirrors the Solid `WAC scenarios pass N / fail M`
    // shape). KEEP this exact format — the CI grep gate matches
    // `ODRL suite scenarios pass [0-9]+`.
    println!(
        "ODRL suite scenarios pass {} / fail {} / not-implemented {} (floor {})",
        score.pass, score.fail, score.not_implemented, ODRL_SUITE_FLOOR
    );
    println!(
        "ODRL suite scenarios with DutyMode::UnlessViolated: {} of {}",
        score.unless_violated,
        case_files.len()
    );
    if !score.failures.is_empty() {
        for f in &score.failures {
            println!("  - {}", f);
        }
    }

    assert_eq!(
        case_files.len(),
        68,
        "expected 68 ODRL test cases at the pinned revision, got {}",
        case_files.len()
    );
    assert_eq!(
        score.fail, 0,
        "ODRL conformance has genuine (unexplained) failures — these must be 0; \
         a mismatch is only tolerated when it carries a documented unsupported \
         construct (the not-implemented bucket)"
    );
    assert!(
        score.pass >= ODRL_SUITE_FLOOR,
        "ODRL conformance regressed: pass {} < floor {ODRL_SUITE_FLOOR} \
         (fail {}, not-implemented {})",
        score.pass,
        score.fail,
        score.not_implemented
    );
    assert!(
        score.not_implemented <= NOT_IMPLEMENTED_CEILING,
        "the not-implemented bucket GREW ({} > ceiling {NOT_IMPLEMENTED_CEILING}) — \
         a real regression must not hide as not-implemented; investigate before \
         raising the ceiling",
        score.not_implemented
    );
    assert_eq!(
        score.unless_violated,
        case_files.len(),
        "reading a duty as an obstacle only once violated matches the suite on every case"
    );
}

#[test]
fn earl_covers_pass_mismatch_unsupported_and_harness_error_before_ratchet() {
    let fixture = earl_fixture::Fixture::new();
    fixture.write(
        "policies/plain.ttl",
        format!(
            "@prefix odrl: <{ODRL_NS}>. <urn:policy> a odrl:Set; odrl:permission \
         <urn:permission>. <urn:permission> odrl:action odrl:read."
        ),
    );
    fixture.write(
        "policies/duty.ttl",
        format!(
            "@prefix odrl: <{ODRL_NS}>. <urn:duty-policy> a odrl:Set; odrl:permission \
         <urn:duty-permission>. <urn:duty-permission> odrl:action odrl:read; \
         odrl:duty [ odrl:action odrl:compensate ]."
        ),
    );
    fixture.write(
        "requests/request.ttl",
        format!(
            "@prefix odrl: <{ODRL_NS}>. <urn:request> a odrl:Request; odrl:permission \
         <urn:request-rule>. <urn:request-rule> odrl:action odrl:read."
        ),
    );
    fixture.write(
        "sotw/world.ttl",
        format!(
            "<urn:world> a <http://example.org/Sotw>. <urn:duty-report> a <{REPORT_NS}DutyReport>."
        ),
    );
    let mut expected = Vec::new();
    for (n, policy, active, passed) in [
        (1, "urn:policy", "Active", true),
        (2, "urn:policy", "Inactive", false),
        (3, "urn:duty-policy", "Active", false),
        (4, "urn:missing-policy", "Active", false),
    ] {
        let id = format!("urn:uuid:00000000-0000-0000-0000-{n:012}");
        fixture.write(
            &format!("test_cases/testcase-{n:03}-fixture.ttl"),
            format!(
                "@prefix ex: <http://example.org/>. @prefix report: <{REPORT_NS}>. \
             <{id}> a ex:TestCase; <{DCT_NS}title> \"A | scenario\"; \
             ex:policy <{policy}>; ex:request <urn:request>; ex:sotw <urn:world>; \
             ex:expectedReport <urn:report>. <urn:report> report:ruleReport <urn:rule-report>. \
             <urn:rule-report> a report:PermissionReport; report:activationState report:{active}."
            ),
        );
        expected.push((id, passed));
    }
    let table = fixture.root().join("results.md");
    let runner = match module_path!().split_once("::") {
        Some((_, module)) => format!("{module}::odrl_test_suite_decision_parity"),
        None => "odrl_test_suite_decision_parity".into(),
    };
    fixture.assert_report(
        &runner,
        "EARL complete odrl 4",
        &[
            ("ODRL_TESTS_DIR", fixture.root()),
            ("SPARQ_ODRL_TABLE_OUT", &table),
        ],
        &expected,
    );
    let table = std::fs::read_to_string(table).unwrap();
    assert!(table.contains("A \\| scenario"));
    for (id, verdict, supported) in [
        (&expected[0].0, "true", "true"),
        (&expected[1].0, "false", "true"),
        (&expected[2].0, "false", "false"),
        (&expected[3].0, "false", "false"),
    ] {
        assert!(
            table.contains(&format!(
                "{id} | A \\| scenario | {verdict} | {supported} |"
            )),
            "{table}"
        );
    }
}
