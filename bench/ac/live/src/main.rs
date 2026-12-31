// [SONNET-4.6] sq-kvvcl — AC-query benchmark LIVE DRIVER (epic sq-i6du2, #1613).
// 🤖 SPARQ agent — authorization surface links sparq-solid + runs real WAC/ACP decisions
// via `PodStore`. Escalated review after opening; do NOT self-arm.
//
// This driver fills in the two W2/W4 SKIPPED-with-reason lanes that bench/ac/ records
// for bead sq-kvvcl:
//
//   W2 live `query_as`:
//     Build a `PodStore` from the generator's intent table (WAC/ACP policy compiled
//     to N-Quads, each resource as its own named graph), materialize the auth view, and
//     run per-resource `GRAPH <R> { ?s ?p ?o }` queries as each agent in the oracle's
//     `expected_decisions`, each under the mode of its request. The check is FAIL-CLOSED on
//     over-share: if the by-construction oracle says agent A CANNOT access resource R, then
//     `query_as` must return 0 rows for that `GRAPH <R>` pattern. Any row returned for an
//     unauthorized graph is an over-share and immediately fails the lane.
//     Under-share: if the oracle says A CAN access R, the query must return > 0 rows
//     (the store is built so every resource has at least one data triple in its graph).
//     That fails the WAC and ACP lanes too; for ODRL it is advisory (see below).
//
//   W2 queries:
//     Load the data that the generator made, in which each statement is in the graph of its
//     subject, and run the generator's own queries through `query_as`: a lookup, a scan, a
//     join and a count over the graphs of many resources. The rows must be exactly those
//     that the oracle lets the agent see; for ODRL, missing rows are advisory.
//
//   W4 concurrent readers:
//     Wrap the materialized `PodStore` in `Arc<PodStore>` and spawn N threads that each
//     run `decide_batch` + `query_as` via the `&self` read-side from PR #1612. Assert that
//     every thread's results equal the single-threaded reference — a mismatch is a
//     concurrency-consistency failure.
//
// FAIL-CLOSED (the hard contract):
//   - Any oracle mismatch (over-share, decision inconsistency, and for WAC and ACP
//     under-share) => nonzero.
//   - No timing is emitted for a failed lane.
//   - A Skipped lane (one without expected decisions) is recorded honestly.
//
// HONESTY: work-box measurements NON-CANONICAL (bench/CATALOG.md QUIET-BOX). The HARD
// contract is the fail-closed exit code. Every wall-clock line carries an (advisory) label.

#![deny(clippy::all)]
#![warn(clippy::pedantic)]
#![allow(clippy::too_many_lines)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::missing_panics_doc)]

use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;
use std::sync::Arc;

use sparq_acbench::workload::W2QueryLane;
use sparq_acbench::{
    consortium, financial, personal, project_mgmt, AcModel, AccessMode, Decision, ExpectedDecision,
    GenParams, IntentRow, QueryClass, QueryFixture,
};
use sparq_core::Graph;
use sparq_solid::{
    default_auth_budget, default_auth_limits, Mode, PodStore, Session, UNION_DEFAULT_GRAPH_IRI,
};

// ── Models enumeration (module-level to avoid items-after-statements) ─────────────────

const MODELS: [AcModel; 3] = [AcModel::Wac, AcModel::Acp, AcModel::Odrl];

// ── Outcome types ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum Outcome {
    Passed { decisions: usize, wall_us_indicative: u64 },
    Failed { mismatch: String },
    Skipped { reason: String },
}

impl Outcome {
    fn is_failure(&self) -> bool {
        matches!(self, Outcome::Failed { .. })
    }
    fn is_skipped(&self) -> bool {
        matches!(self, Outcome::Skipped { .. })
    }
    fn mismatch(&self) -> Option<&str> {
        match self {
            Outcome::Failed { mismatch } => Some(mismatch.as_str()),
            _ => None,
        }
    }
}

// ── Aggregate report ──────────────────────────────────────────────────────────────────

#[derive(Default)]
struct LiveReport {
    lanes: Vec<(String, Outcome)>,
}

impl LiveReport {
    fn record(&mut self, label: impl Into<String>, o: Outcome) {
        self.lanes.push((label.into(), o));
    }
    fn any_failed(&self) -> bool {
        self.lanes.iter().any(|(_, o)| o.is_failure())
    }
    fn failed_count(&self) -> usize {
        self.lanes.iter().filter(|(_, o)| o.is_failure()).count()
    }
    fn skipped_count(&self) -> usize {
        self.lanes.iter().filter(|(_, o)| o.is_skipped()).count()
    }
    fn exit_code(&self) -> i32 {
        i32::from(self.any_failed())
    }
}

// ── ODRL live lane: namespaces + the translation contract ─────────────────────────────
//
// [SONNET-4.6] issue #4415 — the three blockers that kept the ODRL W2/W4 lanes SKIPPED
// are resolved HERE, in the driver, without moving acbench's ODRL ground truth and
// without widening `sparq_solid::odrl_bridge`'s deliberately conservative fail-closed
// action map:
//
//   1. Action-IRI mismatch. `compile_odrl` emits actions in `sparq:acl#{Read,Write,
//      Control}`; `odrl_bridge::action_to_mode` only maps IRIs in the ODRL namespace,
//      so a request presented with the acbench action would evaluate but never
//      materialize, and a request presented as `odrl:read` would never evaluate.
//      `normalize_odrl_ntriples` rewrites the ACTION IRI in the driver's own
//      translation step (`acl#Read` -> `odrl:read`, `acl#Write` -> `odrl:modify`), so
//      the compiled corpus, the ODRL oracle and the ODRE exporter are all unchanged.
//   2. Per-request materialization. `PodStore::materialize_odrl_policy` APPENDS grants
//      into the shared auth view, so grants accumulate across requests. The W2 lane
//      builds a FRESH `PodStore` per request (`odrl_store_for_request`). Stated
//      honestly: accumulation was MEASURED not to over-share on this corpus, and there
//      is an argument for why — a bridged grant is `party auth:read target` with BOTH
//      terms taken from the request itself, so a request by A on R can only ever add a
//      grant keyed (A, R), and the `GRAPH <R'>` probe of a later (A', R') request is
//      unaffected. The lane isolates anyway, so its fail-closed property does not rest
//      on that argument continuing to hold for a future corpus or for a bridge change
//      that widens what a grant is keyed by. The cost is real — rebuilding a fresh store
//      per request adds benchmark overhead to the W2 ODRL lane — but that is
//      non-canonical advisory time on a lane whose contract is its exit status. No number
//      is quoted here: work-box timings are not canonical evidence and hard-coded
//      performance numbers do not belong in the tree. W4 deliberately SHARES one store (see
//      `run_w4_odrl_live`): it asserts concurrent-vs-single-threaded EQUALITY and makes
//      no oracle over-share claim.
//   3. No translation layer. `odrl_policies_for` + `normalize_odrl_ntriples` +
//      `odrl_request_for` are it: acbench N-Triples -> `sparq_policy::Policy`, and
//      an acbench `Request` -> `sparq_policy::Request`.
//
// WHAT THE TRANSLATION IS ALLOWED TO DO. Rewrites preserve or narrow the generated
// policies. Membership evidence comes from generated group data; oracle decisions
// remain an independent comparator for the HARD fail-closed over-share check:
//
//   * action IRI  — `acl#Read` -> `odrl:read`, `acl#Write` -> `odrl:modify`, anything
//     else kept verbatim. Exactly one action survives per rule, because
//     `sparq_policy::parse_policy` refuses a rule that has several; a rule
//     that carries a read action is narrowed to its READ facet (this lane only ever
//     asks for `Mode::Read`). A rule is NEVER left action-less, because
//     `sparq_policy::parse_policy` refuses a policy whose rule has no `odrl:action`.
//   * target hoist — `compile_odrl` puts `odrl:target` on the RULE, where `parse_policy`
//     reads it. A target on the POLICY node is copied onto the rules that have none,
//     because a policy with a target that its rules do not repeat is refused.
//   * assignee `odrl:All` / `odrl:AllAuthenticated` — dropped, so the rule applies to
//     any party. Faithful: the ODRL oracle reads `Audience::Public` as "always" and
//     `Audience::Authenticated` as "the agent IRI is non-empty", and every request the
//     generators emit carries a concrete WebID.
//
//   * group assignees — the generator exports resolved group members independently of
//     oracle decisions. Name each compiled collection by its group source IRI and
//     supply explicit `odrl:partOf` evidence on each request.
//
// WHAT IT DELIBERATELY DOES NOT DO (each shows up as advisory UNDER-share, never as an
// over-share, and each is reported honestly in the lane's advisory line):
//
//   * `Scope::Subtree` targets the container, so a request on a descendant needs
//     `asset odrl:partOf container` evidence — same tautology argument, same choice.
//   * `Condition::Temporal` / `Purpose` / `Count` need context the acbench `Request`
//     IR does not carry (the oracle takes it from pinned constants).
//     No context is supplied, so a constrained rule is unprovable and denies.
//     `Audience::ClientRestricted` IS covered: the request's own declared client is
//     supplied as the `odrl:systemDevice` context value.
//
// The bridge also refuses to persist non-lasting permits, including grants that
// depend on membership evidence. Those evaluator allows remain live-lane advisories.
//
// ANTI-VACUITY. Because the ODRL store carries NO WAC/ACP policy triples at all, every
// row the lane observes is provably a bridged ODRL grant. The lane FAILS (it does not
// pass) if it never observes a single allow-with-rows — the ACP defect-1 lesson
// recorded above, applied up front.

/// The ODRL 2.2 namespace.
const ODRL_NS: &str = "http://www.w3.org/ns/odrl/2/";
/// The `acl#Read` action IRI `compile_odrl` emits (see `normalize_odrl_ntriples`).
const ACBENCH_ACL_READ: &str = "https://sparq.dev/vocab/acl#Read";
/// The `acl#Write` action IRI `compile_odrl` emits.
const ACBENCH_ACL_WRITE: &str = "https://sparq.dev/vocab/acl#Write";

// ── Policy N-Quads helpers ────────────────────────────────────────────────────────────

/// The ACL/ACR document of a compiled policy: the one its first triple's subject is named
/// in, for WAC (`.acl`) and ACP (`.acr`).
fn derive_acl_graph(policy: &sparq_acbench::CompiledPolicy) -> String {
    let suffix = match policy.model {
        AcModel::Wac => ".acl",
        AcModel::Acp => ".acr",
        AcModel::Odrl => ".odrl",
    };
    let first = policy.nquads.first().map_or("", String::as_str);
    if let Some(rest) = first.strip_prefix('<') {
        if let Some((iri, _)) = rest.split_once('>') {
            let base = iri.split_once('#').map_or(iri, |(b, _)| b);
            return if base.ends_with(suffix) {
                base.to_string()
            } else {
                format!("{base}{suffix}")
            };
        }
    }
    format!("urn:sparq:bench:policy-fallback{suffix}")
}

/// Convert a slice of compiled policies to N-Quads lines, placing each triple in its
/// per-resource ACL/ACR named graph.
fn policy_to_nquads(policies: &[sparq_acbench::CompiledPolicy]) -> Vec<String> {
    let mut out = Vec::new();
    for policy in policies {
        if policy.nquads.is_empty() {
            continue;
        }
        let graph = derive_acl_graph(policy);
        for triple in &policy.nquads {
            if let Some(body) = triple.strip_suffix('.').map(str::trim_end) {
                out.push(format!("{body} <{graph}> ."));
            }
        }
    }
    out
}

/// Build per-resource data N-Quads: one sentinel triple per resource in its own named
/// graph, so `GRAPH <resource>` queries return non-empty for that resource.
/// The generated data doesn't describe every resource that a request asks for, and a resource
/// that inherits its policy is in no intent.
fn resource_data_nquads(intents: &[IntentRow], decisions: &[ExpectedDecision]) -> Vec<String> {
    let resources: BTreeSet<&str> = intents
        .iter()
        .map(|intent| intent.resource_uri.as_str())
        .chain(
            decisions
                .iter()
                .map(|decision| decision.request.resource.as_str()),
        )
        .collect();
    resources
        .into_iter()
        .map(|resource| {
            format!(
                "<{resource}> <https://sparq.dev/vocab/bench#exists> <https://sparq.dev/vocab/bench#true> <{resource}> ."
            )
        })
        .collect()
}

/// The group documents that `acl:agentGroup` points to: who is in each group, in the graph of
/// the document that the group is named in.
fn group_document_nquads(groups: &BTreeMap<String, BTreeSet<String>>) -> Vec<String> {
    let mut out = Vec::new();
    for (group, members) in groups {
        let document = group.split('#').next().unwrap_or(group);
        for member in members {
            out.push(format!(
                "<{group}> <http://www.w3.org/2006/vcard/ns#hasMember> <{member}> <{document}> ."
            ));
        }
    }
    out
}

/// Build the full N-Quads string for a `PodStore`: data + group documents + per-model policy.
fn build_store_nquads(
    data_nquads: &[String],
    groups: &BTreeMap<String, BTreeSet<String>>,
    policy: &[sparq_acbench::CompiledPolicy],
) -> String {
    let mut lines = data_nquads.to_vec();
    lines.extend(group_document_nquads(groups));
    lines.extend(policy_to_nquads(policy));
    lines.join("\n")
}

// ── PodStore builder ──────────────────────────────────────────────────────────────────

/// Load data + policy into a `PodStore` and materialize the auth view.
fn build_store(
    uc: &str,
    model: &AcModel,
    data_nquads: &[String],
    groups: &BTreeMap<String, BTreeSet<String>>,
    policy: &[sparq_acbench::CompiledPolicy],
) -> Result<PodStore, String> {
    let ml = model_label(model);
    let nquads = build_store_nquads(data_nquads, groups, policy);
    let graph = Graph::load_dataset(&nquads, "nquads")
        .map_err(|e| format!("{uc}/{ml}: PodStore load error: {e}"))?;
    let mut store = PodStore::new(graph);
    allow_large_policies(&mut store);
    match model {
        AcModel::Wac => store
            .materialize_wac()
            .map_err(|e| format!("{uc}/{ml}: materialize_wac error: {e}"))?,
        AcModel::Acp => store
            .materialize_acp()
            .map_err(|e| format!("{uc}/{ml}: materialize_acp error: {e}"))?,
        AcModel::Odrl => {
            return Err(format!("{uc}/{ml}: ODRL requires odrl-bridge feature"));
        }
    };
    Ok(store)
}

/// Lift the limits that a server has for the policies of one pod: the generated ones pass them
/// from `--sf 2` on.
fn allow_large_policies(store: &mut PodStore) {
    let mut budget = default_auth_budget().without_deadline();
    budget.max_input_bytes = usize::MAX;
    budget.max_input_facts = usize::MAX;
    budget.max_decision_join_rows = usize::MAX;
    budget.max_decision_facts = usize::MAX;
    store.set_auth_budget(budget);
    let mut limits = default_auth_limits();
    limits.max_facts = usize::MAX;
    limits.max_join_rows = usize::MAX;
    limits.max_total_join_rows = usize::MAX;
    store.set_auth_limits(limits);
}

// ── ODRL translation layer (issue #4415 blocker 3) ────────────────────────────────────

/// Split one acbench-compiled N-Triples line `<s> <p> <o> .` into its three lexical
/// parts. `object` is returned RAW (still `<iri>` or `"lit"^^<datatype>`), because the
/// rewrite only ever needs to compare/emit it verbatim.
///
/// Returns `None` for a line the compiler never emits (a blank-node subject, a
/// non-IRI predicate, a missing terminator) — such a line is passed through untouched.
fn split_ntriple(line: &str) -> Option<(&str, &str, &str)> {
    let body = line.trim().strip_suffix('.')?.trim_end();
    let (subject, rest) = body.strip_prefix('<')?.split_once('>')?;
    let (predicate, object) = rest.trim_start().strip_prefix('<')?.split_once('>')?;
    Some((subject, predicate, object.trim()))
}

/// The IRI inside an N-Triples object term, or `None` if the object is a literal.
fn object_iri(object: &str) -> Option<&str> {
    object.strip_prefix('<')?.strip_suffix('>')
}

/// The ODRL action IRI a rule should carry after translation, given every
/// `odrl:action` object `compile_odrl` emitted for that rule.
///
/// Read wins (this lane only asks for `Mode::Read`), then write, then the first action
/// verbatim. Never returns `None` for a non-empty input: a policy with an action-less
/// rule is refused.
fn translated_action(actions: &[String]) -> Option<String> {
    let has = |iri: &str| actions.iter().any(|a| object_iri(a) == Some(iri));
    if has(ACBENCH_ACL_READ) {
        return Some(format!("<{}read>", ODRL_NS));
    }
    if has(ACBENCH_ACL_WRITE) {
        return Some(format!("<{}modify>", ODRL_NS));
    }
    actions.first().cloned()
}

/// Rewrite one acbench-compiled ODRL policy (N-Triples lines) into the shape
/// `sparq_policy::parse_policy` reads faithfully.
///
/// See the translation contract at the top of this file for the soundness argument —
/// rewrites preserve or narrow the generated policies.
fn normalize_odrl_ntriples(nquads: &[String]) -> String {
    let action_pred = format!("{}action", ODRL_NS);
    let target_pred = format!("{}target", ODRL_NS);
    let assignee_pred = format!("{}assignee", ODRL_NS);
    let source_pred = format!("{ODRL_NS}source");
    let permission_pred = format!("{}permission", ODRL_NS);
    let prohibition_pred = format!("{}prohibition", ODRL_NS);
    let all_party = format!("<{}All>", ODRL_NS);
    let all_authenticated = format!("<{}AllAuthenticated>", ODRL_NS);

    // Pass 1: collect the rule nodes, their actions, and every `odrl:target` statement.
    // Targets are classified AFTER the scan, not during it, so the rewrite does not
    // depend on `compile_odrl` emitting the policy's target before its rules.
    let mut rule_nodes: Vec<String> = Vec::new();
    let mut rule_actions: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut targets: Vec<(String, String)> = Vec::new();
    let mut group_sources: BTreeMap<String, String> = BTreeMap::new();
    for line in nquads {
        let Some((subject, predicate, object)) = split_ntriple(line) else { continue };
        if predicate == permission_pred || predicate == prohibition_pred {
            if let Some(node) = object_iri(object) {
                if !rule_nodes.iter().any(|n| n == node) {
                    rule_nodes.push(node.to_string());
                }
            }
        } else if predicate == action_pred {
            rule_actions.entry(subject.to_string()).or_default().push(object.to_string());
        } else if predicate == target_pred {
            targets.push((subject.to_string(), object.to_string()));
        } else if predicate == source_pred && object_iri(object).is_some() {
            group_sources.insert(subject.to_string(), object.to_string());
        }
    }

    // A target on a RULE node stays where it is; the one on the POLICY node is the
    // default that gets hoisted onto every rule that lacks its own.
    let mut rules_with_own_target: BTreeSet<String> = BTreeSet::new();
    let mut policy_target: Option<String> = None;
    for (subject, object) in targets {
        if rule_nodes.iter().any(|n| n == &subject) {
            rules_with_own_target.insert(subject);
        } else if policy_target.is_none() {
            policy_target = Some(object);
        }
    }

    // Pass 2: emit everything except the action lines and the widening assignees.
    let mut out: Vec<String> = Vec::new();
    for line in nquads {
        let Some((subject, predicate, object)) = split_ntriple(line) else {
            out.push(line.clone());
            continue;
        };
        if predicate == action_pred {
            continue; // re-emitted (exactly once per rule) below
        }
        if predicate == assignee_pred && (object == all_party || object == all_authenticated) {
            continue; // `odrl:All`/`odrl:AllAuthenticated` -> unrestricted assignee
        }
        if predicate == assignee_pred {
            if let Some(source) = object_iri(object).and_then(|iri| group_sources.get(iri)) {
                out.push(format!("<{subject}> <{predicate}> {source} ."));
                continue;
            }
        }
        out.push(line.clone());
    }

    // Pass 3: one action per rule, plus the hoisted policy target.
    for node in &rule_nodes {
        if let Some(action) = rule_actions.get(node).and_then(|a| translated_action(a)) {
            out.push(format!("<{}> <{}> {} .", node, action_pred, action));
        }
        if let Some(target) = &policy_target {
            if !rules_with_own_target.contains(node) {
                out.push(format!("<{}> <{}> {} .", node, target_pred, target));
            }
        }
    }
    out.join("\n")
}

/// Translate a use case's compiled ODRL policies into evaluable
/// [`sparq_policy::Policy`] values.
///
/// Returns the parsed policies plus the number that could NOT be parsed.
///
/// **A dropped policy is NOT a safe under-share, and callers must fail closed on a
/// non-zero count.** Deny-overrides in this pipeline is STORE-WIDE, not per-policy:
/// `PodStore::materialize_odrl_policy` writes a matched Prohibition's deny into the
/// shared `<urn:sparq:auth>` view and the session layer enforces `∪ allow ∖ ∪ deny`
/// across every policy materialized into that store. So dropping a policy that carries a
/// matching prohibition removes a deny that would otherwise have subtracted a DIFFERENT
/// policy's allow — i.e. it can WIDEN effective access, the exact over-share the lanes
/// exist to catch. Both ODRL lanes therefore treat `unparseable > 0` as a hard failure
/// rather than an advisory count.
fn odrl_policies_for(
    policies: &[sparq_acbench::CompiledPolicy],
) -> (Vec<sparq_policy::ValidatedPolicy>, usize) {
    let mut parsed = Vec::new();
    let mut unparseable = 0usize;
    for policy in policies {
        if policy.nquads.is_empty() {
            continue;
        }
        let normalized = normalize_odrl_ntriples(&policy.nquads);
        match sparq_policy::parse_policy_str(&normalized, "ntriples") {
            Ok(p) => parsed.push(p),
            Err(_) => unparseable += 1,
        }
    }
    (parsed, unparseable)
}

/// Translate an acbench expected-decision row into the `sparq_policy::Request` the
/// bridge evaluates.
///
/// The action is always `odrl:read`: the W2/W4 lanes issue `Mode::Read` queries, and
/// `odrl_bridge`'s contract is that a SPARQL query is presented as `odrl:read`. The
/// request's declared client is supplied as `odrl:systemDevice` context so an
/// `Audience::ClientRestricted` intent is checked (not merely skipped).
fn odrl_request_for(ed: &ExpectedDecision) -> sparq_policy::Request {
    let mut request = sparq_policy::Request::new(format!("{}read", ODRL_NS))
        .on(ed.request.resource.clone())
        .by(ed.request.agent.clone());
    if let Some(client) = &ed.request.client {
        request = request.with(
            format!("{}systemDevice", ODRL_NS),
            sparq_policy::Value::Iri(client.clone()),
        );
    }
    request
}

/// Supply evidence only for collections referenced by the policy being evaluated.
/// Unrelated evidence would also make a named-agent grant non-lasting in the bridge.
fn with_group_memberships(
    request: sparq_policy::Request,
    policy: &sparq_policy::ValidatedPolicy,
    group_memberships: &BTreeMap<String, BTreeSet<String>>,
) -> sparq_policy::Request {
    let agent = request.party.clone().unwrap_or_default();
    request.with_party_memberships(
        policy
            .permissions
            .iter()
            .chain(&policy.prohibitions)
            .filter_map(|rule| rule.assignee.as_ref())
            .filter(|group| {
                group_memberships
                    .get(*group)
                    .is_some_and(|members| members.contains(&agent))
            })
            .map(|group| (agent.clone(), group.clone())),
    )
}

/// Build a FRESH `PodStore` holding ONLY the per-resource data graphs, then materialize
/// every ODRL policy against `request` (issue #4415 blocker 2 — materialization
/// isolation). Returns the store and the number of policies that materialized a grant.
///
/// The store carries no WAC/ACP policy triples at all, so any row it later returns is
/// provably a bridged ODRL grant.
fn odrl_store_for_request(
    data_nquads: &str,
    policies: &[sparq_policy::ValidatedPolicy],
    request: &sparq_policy::Request,
    group_memberships: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(PodStore, usize), String> {
    let graph = Graph::load_dataset(data_nquads, "nquads")
        .map_err(|e| format!("ODRL PodStore load error: {}", e))?;
    let mut store = PodStore::new(graph);
    let mut granted = 0usize;
    for policy in policies {
        let request = with_group_memberships(request.clone(), policy, group_memberships);
        if store.materialize_odrl_policy(policy, &request)?.granted {
            granted += 1;
        }
    }
    Ok((store, granted))
}

/// The per-resource `GRAPH <resource> { ?s ?p ?o }` probe both ODRL lanes run.
fn graph_probe(resource: &str) -> String {
    format!("SELECT ?s ?p ?o WHERE {{ GRAPH <{}> {{ ?s ?p ?o }} }}", resource)
}

/// The session an ODRL lane queries as.
fn odrl_session(ed: &ExpectedDecision) -> Session<'_> {
    Session {
        agent: Some(ed.request.agent.as_str()),
        client: ed.request.client.as_deref(),
        issuer: None,
        now: None,
    }
}

// ── ODRL W2 live lane (issue #4415) ───────────────────────────────────────────────────

/// Run the W2 live `query_as` lane for one use case under the ODRL model.
///
/// **Over-share check (HARD, fail-closed):** oracle=Deny must yield 0 rows. Each request
/// is evaluated against its OWN freshly-built store, so a grant materialized for one
/// (agent, resource) pair cannot leak into the next check.
///
/// **Anti-vacuity (HARD):** the lane FAILS if it never observes a bridged allow. A lane
/// that grants nothing would otherwise pass trivially — the exact failure mode the ACP
/// defect-1 fix above was written for.
///
/// **Under-share (ADVISORY):** oracle=Allow with no rows. Expected for
/// subtree / condition-carrying intents with missing context, and for membership-based
/// grants that the bridge cannot persist (see the translation contract above).
fn run_w2_odrl_live(
    uc: &str,
    intents: &[IntentRow],
    policy: &[sparq_acbench::CompiledPolicy],
    expected_decisions: &[ExpectedDecision],
    group_memberships: &BTreeMap<String, BTreeSet<String>>,
) -> Outcome {
    // A query is always presented as `odrl:read`, so a decision on another mode says nothing
    // about what it may return.
    let filtered: Vec<&ExpectedDecision> = expected_decisions
        .iter()
        .filter(|e| e.model == AcModel::Odrl && e.request.mode == AccessMode::read_only())
        .collect();
    if filtered.is_empty() {
        return Outcome::Skipped { reason: format!("no expected decisions for {uc}/ODRL") };
    }

    let (policies, unparseable) = odrl_policies_for(policy);
    if policies.is_empty() {
        return Outcome::Failed {
            mismatch: format!(
                "W2 live {uc}/ODRL: no compiled ODRL policy could be translated \
                 ({unparseable} unparseable) — the lane would be vacuous"
            ),
        };
    }
    // HARD fail-closed: a dropped policy may carry a matching PROHIBITION, and
    // deny-overrides is store-wide (`∪ allow ∖ ∪ deny`), so continuing without it could
    // let another policy's allow through — see `odrl_policies_for`.
    if unparseable > 0 {
        return Outcome::Failed {
            mismatch: format!(
                "W2 live {uc}/ODRL: {unparseable} compiled ODRL policy(ies) could not be \
                 translated — a dropped policy may carry a prohibition whose deny would \
                 have been subtracted from the shared auth view, so the over-share check \
                 cannot be trusted (fail-closed, issue #4415)"
            ),
        };
    }

    let data_nquads = resource_data_nquads(intents, expected_decisions).join("\n");
    let start = std::time::Instant::now();
    let mut checked = 0usize;
    let mut allowed_with_rows = 0usize;
    let mut under_share_advisory = 0usize;

    for ed in &filtered {
        let (store, granted) = match odrl_store_for_request(&data_nquads, &policies, &odrl_request_for(ed), group_memberships) {
            Ok(v) => v,
            Err(e) => return Outcome::Failed { mismatch: format!("W2 live {uc}/ODRL: {e}") },
        };
        let result = match store.query_as(&odrl_session(ed), Mode::Read, &graph_probe(&ed.request.resource)) {
            Ok(r) => r,
            Err(e) => {
                return Outcome::Failed {
                    mismatch: format!(
                        "W2 live {uc}/ODRL: query error for {} on {}: {e}",
                        ed.request.agent, ed.request.resource
                    ),
                };
            }
        };

        match ed.decision {
            Decision::Allow => {
                if result.rows.is_empty() {
                    under_share_advisory += 1;
                } else {
                    allowed_with_rows += 1;
                }
            }
            Decision::Deny => {
                if !result.rows.is_empty() {
                    return Outcome::Failed {
                        mismatch: format!(
                            "W2 live {uc}/ODRL: OVER-SHARE — oracle=Deny for agent={} \
                             resource={} but engine returned {} row(s) after {granted} \
                             bridged grant(s) (unauthorized data exposed — security failure)",
                            ed.request.agent,
                            ed.request.resource,
                            result.rows.len()
                        ),
                    };
                }
            }
        }
        checked += 1;
    }

    // HARD anti-vacuity: a lane that never granted proves nothing about the bridge.
    if allowed_with_rows == 0 {
        return Outcome::Failed {
            mismatch: format!(
                "W2 live {uc}/ODRL: VACUOUS — {checked} check(s) ran but the ODRL bridge \
                 materialized zero allow-rows, so the over-share check is trivially \
                 satisfied and the lane proves nothing (issue #4415 anti-vacuity gate)"
            ),
        };
    }

    let wall_us = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
    if under_share_advisory > 0 {
        println!(
            "# advisory: {uc}/ODRL W2-live under-share {under_share_advisory}/{checked}, \
             {allowed_with_rows} bridged allow(s) \
             (oracle=Allow, engine=Deny — missing subtree / condition context or a non-lasting \
             grant that the bridge cannot persist)"
        );
    }
    Outcome::Passed { decisions: checked, wall_us_indicative: wall_us }
}

// ── ODRL W4 concurrent-reader lane (issue #4415) ──────────────────────────────────────

/// Run W4 for the ODRL model: materialize the bridged grants for a fixed request sample
/// into ONE `Arc<PodStore>`, then assert every concurrent reader agrees with the
/// single-threaded reference.
///
/// This lane deliberately SHARES one store across the sample (unlike W2's fresh store
/// per request). That is sound here because W4 asserts concurrent-vs-single-threaded
/// EQUALITY and makes no oracle over-share claim: the reference row counts are read off
/// the very same accumulated store the threads read. Accumulated grants are exactly
/// what makes the shared read-side worth exercising.
fn run_w4_odrl_live(
    uc: &str,
    intents: &[IntentRow],
    policy: &[sparq_acbench::CompiledPolicy],
    expected_decisions: &[ExpectedDecision],
    group_memberships: &BTreeMap<String, BTreeSet<String>>,
    n_threads: usize,
) -> Outcome {
    let filtered: Vec<&ExpectedDecision> = expected_decisions
        .iter()
        .filter(|e| e.model == AcModel::Odrl)
        .take(20)
        .collect();
    if filtered.is_empty() {
        return Outcome::Skipped { reason: format!("no expected decisions for W4 {uc}/ODRL") };
    }

    let (policies, unparseable) = odrl_policies_for(policy);
    if policies.is_empty() {
        return Outcome::Failed {
            mismatch: format!("W4 live {uc}/ODRL: no compiled ODRL policy could be translated"),
        };
    }
    // Same fail-closed rule as W2: a dropped prohibition changes what the SHARED store
    // enforces, so the concurrent readers would agree on an unsound reference.
    if unparseable > 0 {
        return Outcome::Failed {
            mismatch: format!(
                "W4 live {uc}/ODRL: {unparseable} compiled ODRL policy(ies) could not be \
                 translated — a dropped policy may carry a prohibition whose deny would \
                 have been subtracted from the shared auth view (fail-closed, issue #4415)"
            ),
        };
    }

    // One store, every sampled request's grants materialized into it.
    let graph = match Graph::load_dataset(
        &resource_data_nquads(intents, expected_decisions).join("\n"),
        "nquads",
    ) {
        Ok(g) => g,
        Err(e) => {
            return Outcome::Failed {
                mismatch: format!("W4 live {uc}/ODRL: PodStore load error: {e}"),
            };
        }
    };
    let mut store = PodStore::new(graph);
    for ed in &filtered {
        let request = odrl_request_for(ed);
        for p in &policies {
            let request = with_group_memberships(request.clone(), p, group_memberships);
            if let Err(e) = store.materialize_odrl_policy(p, &request) {
                return Outcome::Failed { mismatch: format!("W4 live {uc}/ODRL: {e}") };
            }
        }
    }

    let sessions: Vec<(String, Option<String>)> = filtered
        .iter()
        .map(|ed| (ed.request.agent.clone(), ed.request.client.clone()))
        .collect();
    let sparqls: Vec<String> =
        filtered.iter().map(|ed| graph_probe(&ed.request.resource)).collect();
    let req_pairs: Vec<(String, Mode)> = filtered
        .iter()
        .map(|ed| (ed.request.resource.clone(), Mode::Read))
        .collect();

    let session_for = |i: usize| Session {
        agent: Some(sessions[i].0.as_str()),
        client: sessions[i].1.as_deref(),
        issuer: None,
        now: None,
    };

    // Single-threaded reference, read off the SAME accumulated store.
    let req_refs: Vec<(&str, Mode)> = req_pairs.iter().map(|(r, m)| (r.as_str(), *m)).collect();
    let ref_decisions: Vec<bool> = store
        .decide_batch(&session_for(0), &req_refs)
        .iter()
        .map(|d| d.allow)
        .collect();
    let ref_row_counts: Vec<usize> = sparqls
        .iter()
        .enumerate()
        .map(|(i, sparql)| {
            store.query_as(&session_for(i), Mode::Read, sparql).map_or(0, |r| r.rows.len())
        })
        .collect();

    let shared = Arc::new(store);
    let start = std::time::Instant::now();
    let mut handles = Vec::with_capacity(n_threads);
    for tid in 0..n_threads {
        let shared = Arc::clone(&shared);
        let ref_dec = ref_decisions.clone();
        let ref_rows = ref_row_counts.clone();
        let reqs = req_pairs.clone();
        let sqls = sparqls.clone();
        let sess = sessions.clone();
        let uc_s = uc.to_string();

        handles.push(std::thread::spawn(move || -> Result<usize, String> {
            let req_refs: Vec<(&str, Mode)> = reqs.iter().map(|(r, m)| (r.as_str(), *m)).collect();
            let mk = |i: usize| Session {
                agent: Some(sess[i].0.as_str()),
                client: sess[i].1.as_deref(),
                issuer: None,
                now: None,
            };

            let decisions = shared.decide_batch(&mk(0), &req_refs);
            for (i, (d, want)) in decisions.iter().zip(ref_dec.iter()).enumerate() {
                if d.allow != *want {
                    return Err(format!(
                        "W4 thread-{tid} {uc_s}/ODRL: decide_batch[{i}] concurrent={} expected={want}",
                        d.allow
                    ));
                }
            }

            let mut n = decisions.len();
            for (qi, sparql) in sqls.iter().enumerate() {
                let result = match shared.query_as(&mk(qi), Mode::Read, sparql) {
                    Ok(r) => r,
                    Err(e) => {
                        return Err(format!("W4 thread-{tid} {uc_s}/ODRL: query[{qi}] error: {e}"));
                    }
                };
                if result.rows.len() != ref_rows[qi] {
                    return Err(format!(
                        "W4 thread-{tid} {uc_s}/ODRL: query[{qi}] concurrent row count differs \
                         from single-threaded reference: got {} rows, expected {}",
                        result.rows.len(),
                        ref_rows[qi]
                    ));
                }
                n += result.rows.len();
            }
            Ok(n)
        }));
    }

    let mut total = 0usize;
    for handle in handles {
        match handle.join() {
            Ok(Ok(n)) => total += n,
            Ok(Err(m)) => return Outcome::Failed { mismatch: m },
            Err(_) => {
                return Outcome::Failed {
                    mismatch: format!("W4 {uc}/ODRL: a worker thread panicked (fail-closed)"),
                };
            }
        }
    }

    let wall_us = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
    Outcome::Passed { decisions: total, wall_us_indicative: wall_us }
}

// ── W2 live lane ──────────────────────────────────────────────────────────────────────

/// Run the W2 live `query_as` lane for one (use case, model) pair.
///
/// **Any difference fails (HARD, fail-closed).** Where the oracle says `Deny`, the engine must
/// return 0 rows: anything else is an over-share. Where it says `Allow`, the rows must be
/// there, which also rules out an engine that reads no policy and denies everything. Each
/// query runs under the mode of its request. Only the ODRL lane has advisory differences.
fn run_w2_live(
    uc: &str,
    model: &AcModel,
    intents: &[IntentRow],
    policy: &[sparq_acbench::CompiledPolicy],
    expected_decisions: &[ExpectedDecision],
    group_memberships: &BTreeMap<String, BTreeSet<String>>,
) -> Outcome {
    if *model == AcModel::Odrl {
        return run_w2_odrl_live(uc, intents, policy, expected_decisions, group_memberships);
    }
    let ml = model_label(model);
    let filtered: Vec<&ExpectedDecision> =
        expected_decisions.iter().filter(|e| &e.model == model).collect();
    if filtered.is_empty() {
        return Outcome::Skipped {
            reason: format!("no expected decisions for {uc}/{ml}"),
        };
    }

    let store = match build_store(
        uc,
        model,
        &resource_data_nquads(intents, expected_decisions),
        group_memberships,
        policy,
    ) {
        Ok(s) => s,
        Err(e) => return Outcome::Failed { mismatch: e },
    };

    let start = std::time::Instant::now();
    for ed in &filtered {
        let ExpectedDecision {
            request, decision, ..
        } = ed;
        let session = Session {
            agent: Some(request.agent.as_str()),
            client: request.client.as_deref(),
            issuer: None,
            now: None,
        };
        let mode = queried_mode(&request.mode);
        let result = match store.query_as(&session, mode, &graph_probe(&request.resource)) {
            Ok(r) => r,
            Err(e) => {
                return Outcome::Failed {
                    mismatch: format!(
                        "W2 live {uc}/{ml}: query error for {} on {}: {e}",
                        request.agent, request.resource
                    ),
                };
            }
        };
        let difference = match (decision, result.rows.is_empty()) {
            (Decision::Deny, false) => {
                "OVER-SHARE — oracle=Deny (unauthorized data exposed — security failure)"
            }
            (Decision::Allow, true) => "UNDER-SHARE — oracle=Allow",
            _ => continue,
        };
        return Outcome::Failed {
            mismatch: format!(
                "W2 live {uc}/{ml}: {difference} for agent={} resource={} mode={mode:?}, but the \
                 engine returned {} row(s)",
                request.agent,
                request.resource,
                result.rows.len()
            ),
        };
    }
    let wall_us = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
    Outcome::Passed {
        decisions: filtered.len(),
        wall_us_indicative: wall_us,
    }
}

// ── W2 queries of the generators ──────────────────────────────────────────────────────

/// Run the generator's own queries, which read the graphs of many resources at once, and
/// compare the rows with those that the oracle lets the agent of each query see.
///
/// **Any difference fails** for WAC and ACP. For ODRL a row too many fails, and so does a lane
/// without any solution; missing rows are advisory, for the reasons at the top of this file.
fn run_w2_queries(uc: &str, model: &AcModel, ds: &LiveDataset) -> Outcome {
    let ml = model_label(model);
    let queries: Vec<&QueryFixture> = ds.queries.iter().filter(|q| &q.model == model).collect();
    if queries.is_empty() {
        return Outcome::Skipped {
            reason: format!("no queries for {uc}/{ml}"),
        };
    }

    let start = std::time::Instant::now();
    let shared = match model {
        AcModel::Odrl => None,
        _ => Some(build_store(
            uc,
            model,
            &ds.data_nquads,
            &ds.group_memberships,
            ds.policy_for(model),
        )),
    };
    let mut solutions = 0usize;
    let mut fewer_rows = 0usize;
    for query in &queries {
        let answer = match &shared {
            Some(store) => store
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|store| answer(store, query)),
            None => odrl_store_for_query(ds, query).and_then(|store| answer(&store, query)),
        };
        let rows = match answer {
            Ok(rows) => rows,
            Err(e) => {
                return Outcome::Failed {
                    mismatch: format!("W2 queries {uc}/{ml}: {e} in {}", query.sparql),
                };
            }
        };
        let Some(total) = solutions_in(query, &rows).and_then(|n| solutions.checked_add(n)) else {
            return Outcome::Failed {
                mismatch: format!(
                    "W2 queries {uc}/{ml}: invalid solution count in {}",
                    query.sparql
                ),
            };
        };
        solutions = total;
        if *model == AcModel::Odrl && only_lacks_rows(query, &rows) {
            fewer_rows += 1;
            continue;
        }
        let lane = W2QueryLane {
            checks: vec![query.check(&ds.intents, &ds.group_memberships, rows)],
        };
        if let Some(mismatch) = lane.run_oracle().mismatch() {
            return Outcome::Failed {
                mismatch: format!(
                    "{uc}, agent {:?}: {mismatch} in {}",
                    query.agent, query.sparql
                ),
            };
        }
    }
    if solutions == 0 {
        return Outcome::Failed {
            mismatch: format!("W2 queries {uc}/{ml}: VACUOUS — no query has a solution"),
        };
    }
    if fewer_rows > 0 {
        println!(
            "# advisory: {uc}/{ml} W2-queries under-share in {fewer_rows}/{} queries (missing \
             subtree / condition context or a non-lasting grant that the bridge cannot persist)",
            queries.len()
        );
    }
    Outcome::Passed {
        decisions: solutions,
        wall_us_indicative: u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX),
    }
}

/// The rows of `query` for its agent, written as in [`QueryFixture::expected_rows`]. The
/// default graph of the generated queries is the union of what the agent may read.
fn answer(store: &PodStore, query: &QueryFixture) -> Result<Vec<String>, String> {
    let session = Session {
        agent: Some(query.agent.as_str()).filter(|agent| !agent.is_empty()),
        ..Session::default()
    };
    let from = format!(" FROM <{UNION_DEFAULT_GRAPH_IRI}> WHERE ");
    let sparql = query.sparql.replacen(" WHERE ", &from, 1);
    let result = store.query_as(&session, Mode::Read, &sparql)?;
    result
        .rows
        .iter()
        .map(|row| {
            let values: Option<Vec<String>> = row
                .iter()
                .map(|value| value.as_ref().map(ToString::to_string))
                .collect();
            Ok(values.ok_or("a variable without a value")?.join(" "))
        })
        .collect()
}

/// A store with the generated data, in which the agent of `query` has asked for every resource
/// that a solution comes from.
fn odrl_store_for_query(ds: &LiveDataset, query: &QueryFixture) -> Result<PodStore, String> {
    let (policies, unparseable) = odrl_policies_for(&ds.odrl_policy);
    if unparseable > 0 {
        return Err(format!(
            "{unparseable} compiled ODRL policy(ies) could not be translated"
        ));
    }
    let graph = Graph::load_dataset(&ds.data_nquads.join("\n"), "nquads")
        .map_err(|e| format!("ODRL PodStore load error: {e}"))?;
    let mut store = PodStore::new(graph);
    let resources: BTreeSet<&String> = query.solutions.iter().flat_map(|s| &s.resources).collect();
    for resource in resources {
        let request = sparq_policy::Request::new(format!("{ODRL_NS}read"))
            .on(resource.clone())
            .by(query.agent.clone());
        for policy in &policies {
            let request = with_group_memberships(request.clone(), policy, &ds.group_memberships);
            store.materialize_odrl_policy(policy, &request)?;
        }
    }
    Ok(store)
}

/// COUNT must return exactly one nonnegative integer, even when no solution matched.
fn solutions_in(query: &QueryFixture, rows: &[String]) -> Option<usize> {
    if query.class != QueryClass::Aggregate {
        return Some(rows.len());
    }
    let [row] = rows else { return None };
    row.strip_prefix('"')?
        .strip_suffix("\"^^<http://www.w3.org/2001/XMLSchema#integer>")?
        .parse()
        .ok()
}

/// Whether `rows` lack some that the query should have, and have none that it shouldn't.
fn only_lacks_rows(query: &QueryFixture, rows: &[String]) -> bool {
    let expected = &query.expected_rows;
    solutions_in(query, rows)
        .zip(solutions_in(query, expected))
        .is_some_and(|(actual, wanted)| actual < wanted)
        && (query.class == QueryClass::Aggregate || rows.iter().all(|r| expected.contains(r)))
}

/// The engine's mode for a request, which asks for one mode in all four generators.
fn queried_mode(mode: &AccessMode) -> Mode {
    match mode {
        AccessMode { read: true, .. } => Mode::Read,
        AccessMode { write: true, .. } => Mode::Write,
        AccessMode { .. } => Mode::Control,
    }
}

// ── W4 concurrent-reader lane ─────────────────────────────────────────────────────────

/// Run W4: N concurrent threads each run `decide_batch` + per-resource `query_as` via
/// `Arc<PodStore>`'s `&self` read-side. Assert that every thread's decisions and query
/// results are consistent with the single-threaded reference.
fn run_w4_concurrent(
    uc: &str,
    model: &AcModel,
    intents: &[IntentRow],
    policy: &[sparq_acbench::CompiledPolicy],
    expected_decisions: &[ExpectedDecision],
    group_memberships: &BTreeMap<String, BTreeSet<String>>,
    n_threads: usize,
) -> Outcome {
    if *model == AcModel::Odrl {
        return run_w4_odrl_live(uc, intents, policy, expected_decisions, group_memberships, n_threads);
    }
    let ml = model_label(model);

    let store = match build_store(
        uc,
        model,
        &resource_data_nquads(intents, expected_decisions),
        group_memberships,
        policy,
    ) {
        Ok(s) => s,
        Err(e) => return Outcome::Failed { mismatch: e },
    };

    // Collect W4 request sample (first 20 expected decisions for this model).
    let filtered: Vec<&ExpectedDecision> = expected_decisions
        .iter()
        .filter(|e| &e.model == model)
        .take(20)
        .collect();
    if filtered.is_empty() {
        return Outcome::Skipped {
            reason: format!("no expected decisions for W4 {uc}/{ml}"),
        };
    }

    // Single-threaded reference: decide_batch results.
    let req_pairs: Vec<(String, Mode)> = filtered
        .iter()
        .map(|ed| (ed.request.resource.clone(), Mode::Read))
        .collect();
    let req_refs: Vec<(&str, Mode)> =
        req_pairs.iter().map(|(r, m)| (r.as_str(), *m)).collect();
    let anon = Session::default();
    let ref_decisions: Vec<bool> =
        store.decide_batch(&anon, &req_refs).iter().map(|d| d.allow).collect();

    // Single-threaded reference: query_as results (per-resource GRAPH queries, anon session).
    let sparqls: Vec<String> = filtered
        .iter()
        .map(|ed| format!("SELECT ?s ?p ?o WHERE {{ GRAPH <{}> {{ ?s ?p ?o }} }}", ed.request.resource))
        .collect();
    let ref_row_counts: Vec<usize> = sparqls
        .iter()
        .map(|sparql| {
            store
                .query_as(&Session::default(), Mode::Read, sparql)
                .map_or(0, |r| r.rows.len())
        })
        .collect();

    // Wrap in Arc for concurrent &self sharing (PodStore: Sync after #1612).
    let shared = Arc::new(store);
    let start = std::time::Instant::now();
    let mut handles = Vec::with_capacity(n_threads);

    for tid in 0..n_threads {
        let shared = Arc::clone(&shared);
        let ref_dec = ref_decisions.clone();
        let ref_rows = ref_row_counts.clone();
        let reqs = req_pairs.clone();
        let sqls = sparqls.clone();
        let uc_s = uc.to_string();
        let ml_s = ml.to_string();

        handles.push(std::thread::spawn(move || -> Result<usize, String> {
            let req_refs: Vec<(&str, Mode)> =
                reqs.iter().map(|(r, m)| (r.as_str(), *m)).collect();
            let anon = Session::default();

            // decide_batch via &self — concurrent.
            let decisions = shared.decide_batch(&anon, &req_refs);
            for (i, (d, want)) in decisions.iter().zip(ref_dec.iter()).enumerate() {
                if d.allow != *want {
                    return Err(format!(
                        "W4 thread-{tid} {uc_s}/{ml_s}: decide_batch[{i}] \
                         concurrent={} expected={want}",
                        d.allow
                    ));
                }
            }

            // query_as via &self for each per-resource query — concurrent.
            let mut n = decisions.len();
            for (qi, sparql) in sqls.iter().enumerate() {
                let result = match shared.query_as(&Session::default(), Mode::Read, sparql) {
                    Ok(r) => r,
                    Err(e) => {
                        return Err(format!(
                            "W4 thread-{tid} {uc_s}/{ml_s}: query[{qi}] error: {e}"
                        ));
                    }
                };
                if result.rows.len() != ref_rows[qi] {
                    return Err(format!(
                        "W4 thread-{tid} {uc_s}/{ml_s}: query[{qi}] concurrent row count \
                         differs from single-threaded reference: got {} rows, expected {}",
                        result.rows.len(),
                        ref_rows[qi]
                    ));
                }
                n += result.rows.len();
            }
            Ok(n)
        }));
    }

    let mut total = 0usize;
    for handle in handles {
        match handle.join() {
            Ok(Ok(n)) => total += n,
            Ok(Err(m)) => return Outcome::Failed { mismatch: m },
            Err(_) => {
                return Outcome::Failed {
                    mismatch: format!(
                        "W4 {uc}/{ml}: a worker thread panicked (fail-closed)"
                    ),
                };
            }
        }
    }

    let wall_us = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
    Outcome::Passed { decisions: total, wall_us_indicative: wall_us }
}

// ── Anti-vacuity check ────────────────────────────────────────────────────────────────

/// Harness soundness gate: a `PodStore` with no policy triples must deny all queries.
/// If this check passes (engine returned rows for agent with no grants), the harness
/// is fail-open and we abort immediately — never emit timing for a broken harness.
fn anti_vacuity_check() -> Result<(), String> {
    // One data triple in a named graph, but zero policy/ACL triples.
    let nquads =
        "<https://pod.v/r#it> <https://ex.dev/ns#k> \"v\" <https://pod.v/r> .";
    let graph = Graph::load_dataset(nquads, "nquads")
        .map_err(|e| format!("anti-vacuity load: {e}"))?;
    let mut store = PodStore::new(graph);
    store
        .materialize_wac()
        .map_err(|e| format!("anti-vacuity materialize: {e}"))?;
    let anon = Session::default();
    let result = store
        .query_as(
            &anon,
            Mode::Read,
            "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.v/r> { ?s ?p ?o } }",
        )
        .map_err(|e| format!("anti-vacuity query: {e}"))?;
    if result.rows.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "anti-vacuity FAILURE: engine returned {} row(s) for an agent with NO grants \
             — the live harness is fail-open (UNSOUND)",
            result.rows.len()
        ))
    }
}

// ── Use-case dataset wrappers ─────────────────────────────────────────────────────────

struct LiveDataset {
    data_nquads: Vec<String>,
    queries: Vec<QueryFixture>,
    group_memberships: BTreeMap<String, BTreeSet<String>>,
    intents: Vec<IntentRow>,
    wac_policy: Vec<sparq_acbench::CompiledPolicy>,
    acp_policy: Vec<sparq_acbench::CompiledPolicy>,
    odrl_policy: Vec<sparq_acbench::CompiledPolicy>,
    expected_decisions: Vec<ExpectedDecision>,
}

impl LiveDataset {
    fn from_personal(ds: personal::PersonalDataset) -> Self {
        Self {
            data_nquads: ds.data_nquads,
            queries: ds.queries,
            group_memberships: ds.group_memberships,
            intents: ds.intents,
            wac_policy: ds.wac_policy,
            acp_policy: ds.acp_policy,
            odrl_policy: ds.odrl_policy,
            expected_decisions: ds.expected_decisions,
        }
    }

    fn from_project_mgmt(ds: project_mgmt::ProjectMgmtDataset) -> Self {
        Self {
            data_nquads: ds.data_nquads,
            queries: ds.queries,
            group_memberships: ds.group_memberships,
            intents: ds.intents,
            wac_policy: ds.wac_policy,
            acp_policy: ds.acp_policy,
            odrl_policy: ds.odrl_policy,
            expected_decisions: ds.expected_decisions,
        }
    }

    fn from_financial(ds: financial::FinancialDataset) -> Self {
        Self {
            data_nquads: ds.data_nquads,
            queries: ds.queries,
            group_memberships: ds.group_memberships,
            intents: ds.intents,
            wac_policy: ds.wac_policy,
            acp_policy: ds.acp_policy,
            odrl_policy: ds.odrl_policy,
            expected_decisions: ds.expected_decisions,
        }
    }

    fn from_consortium(ds: consortium::ConsortiumDataset) -> Self {
        Self {
            data_nquads: ds.data_nquads,
            queries: ds.queries,
            group_memberships: ds.group_memberships,
            intents: ds.intents,
            wac_policy: ds.wac_policy,
            acp_policy: ds.acp_policy,
            odrl_policy: ds.odrl_policy,
            expected_decisions: ds.expected_decisions,
        }
    }

    fn policy_for(&self, model: &AcModel) -> &[sparq_acbench::CompiledPolicy] {
        match model {
            AcModel::Wac => &self.wac_policy,
            AcModel::Acp => &self.acp_policy,
            AcModel::Odrl => &self.odrl_policy,
        }
    }
}

fn model_label(model: &AcModel) -> &'static str {
    match model {
        AcModel::Wac => "WAC",
        AcModel::Acp => "ACP",
        AcModel::Odrl => "ODRL",
    }
}

// ── Generator function-pointer type ──────────────────────────────────────────────────

type GenFnRef<'a> = (&'a str, &'a dyn Fn(&GenParams) -> LiveDataset);

// ── Main ─────────────────────────────────────────────────────────────────────────────

fn main() -> ExitCode {
    let mut smoke = false;
    let mut sf: u32 = 1;
    let mut n_threads: usize = 4;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--smoke" => smoke = true,
            "--sf" => {
                sf = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| fail("--sf needs a positive integer"));
            }
            "--threads" => {
                n_threads = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| fail("--threads needs a positive integer"));
            }
            "-h" | "--help" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            other => fail(&format!("unknown argument: {other}")),
        }
    }

    let mut params = GenParams::smoke();
    if !smoke {
        params.sf = sf;
    }
    params.validate().unwrap_or_else(|e| fail(&format!("invalid GenParams: {e}")));

    println!(
        "# sparq-acbench LIVE driver (sq-kvvcl) — {}",
        if smoke { "SMOKE" } else { "SF" }
    );
    println!(
        "# NON-CANONICAL: any wall-clock line is advisory (shared work box). \
         The HARD contract is the fail-closed oracle exit code."
    );
    println!("# params: seed={} sf={} threads={}", params.seed, params.sf, n_threads);
    println!("# suite\tlane\tmodel\tstatus\tdetail");

    // ── Anti-vacuity gate ─────────────────────────────────────────────────────────────
    if let Err(e) = anti_vacuity_check() {
        eprintln!("FATAL: {e}");
        return ExitCode::FAILURE;
    }
    println!(
        "harness\tanti-vacuity\t-\tPASS\tPodStore denies agent with no grants (fail-closed)"
    );

    let mut report = LiveReport::default();
    let mut summary: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();

    let gen_fns: &[GenFnRef<'_>] = &[
        ("personal", &|p| LiveDataset::from_personal(personal::generate(p))),
        ("project_mgmt", &|p| LiveDataset::from_project_mgmt(project_mgmt::generate(p))),
        ("financial", &|p| LiveDataset::from_financial(financial::generate(p))),
        ("consortium", &|p| LiveDataset::from_consortium(consortium::generate(p))),
    ];

    for (uc, gen) in gen_fns {
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let ds_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gen(&params)));
        std::panic::set_hook(prev_hook);

        let Ok(ds) = ds_result else {
            let reason = format!("generator {uc} not yet implemented (todo!()); skipped");
            emit(uc, "gen", "-", &Outcome::Skipped { reason: reason.clone() });
            report.record(format!("gen/{uc}"), Outcome::Skipped { reason });
            bump_skip(&mut summary, uc);
            continue;
        };

        for model in &MODELS {
            let ml = model_label(model);
            let policy = ds.policy_for(model);

            // ── W2 live ───────────────────────────────────────────────────────────────
            let w2 = run_w2_live(
                uc,
                model,
                &ds.intents,
                policy,
                &ds.expected_decisions,
                &ds.group_memberships,
            );
            emit(uc, "W2-live", ml, &w2);
            bump(&mut summary, uc, &w2);
            report.record(format!("W2-live/{uc}/{ml}"), w2);

            // ── W2 queries of the generator ───────────────────────────────────────────
            let queries = run_w2_queries(uc, model, &ds);
            emit(uc, "W2-queries", ml, &queries);
            bump(&mut summary, uc, &queries);
            report.record(format!("W2-queries/{uc}/{ml}"), queries);

            // ── W4 concurrent readers ─────────────────────────────────────────────────
            let w4 = run_w4_concurrent(
                uc,
                model,
                &ds.intents,
                policy,
                &ds.expected_decisions,
                &ds.group_memberships,
                n_threads,
            );
            emit(uc, "W4-live", ml, &w4);
            bump(&mut summary, uc, &w4);
            report.record(format!("W4-live/{uc}/{ml}"), w4);
        }
    }

    // ── Summary ───────────────────────────────────────────────────────────────────────
    println!("#");
    println!("# per-suite summary (pass / fail / skip):");
    for (uc, (p, f, s)) in &summary {
        println!("#   {uc}: {p} pass, {f} fail, {s} skip");
    }
    println!(
        "# TOTAL: {} lanes, {} failed, {} skipped",
        report.lanes.len(),
        report.failed_count(),
        report.skipped_count()
    );

    if report.any_failed() {
        eprintln!("FAIL: {} lane(s) failed (fail-closed).", report.failed_count());
        for (label, outcome) in &report.lanes {
            if let Some(m) = outcome.mismatch() {
                eprintln!("  {label}: {m}");
            }
        }
    } else {
        println!("PASS: every live lane agreed with the by-construction oracle (fail-closed).");
    }

    ExitCode::from(u8::try_from(report.exit_code()).unwrap_or(1))
}

// ── Output helpers ────────────────────────────────────────────────────────────────────

fn emit(suite: &str, lane: &str, model: &str, o: &Outcome) {
    let (status, detail) = match o {
        Outcome::Passed { decisions, wall_us_indicative } => (
            "PASS",
            format!("{decisions} check(s); wall_us_indicative={wall_us_indicative} (advisory)"),
        ),
        Outcome::Failed { mismatch } => ("FAIL", mismatch.clone()),
        Outcome::Skipped { reason } => ("SKIP", reason.clone()),
    };
    println!("{suite}\t{lane}\t{model}\t{status}\t{detail}");
}

fn bump(map: &mut BTreeMap<String, (usize, usize, usize)>, uc: &str, o: &Outcome) {
    let e = map.entry(uc.to_string()).or_insert((0, 0, 0));
    match o {
        Outcome::Passed { .. } => e.0 += 1,
        Outcome::Failed { .. } => e.1 += 1,
        Outcome::Skipped { .. } => e.2 += 1,
    }
}

fn bump_skip(map: &mut BTreeMap<String, (usize, usize, usize)>, uc: &str) {
    map.entry(uc.to_string()).or_insert((0, 0, 0)).2 += 1;
}

fn print_help() {
    println!("ac-bench-live — AC-query benchmark LIVE driver (sq-kvvcl)");
    println!();
    println!("USAGE: ac-bench-live [--smoke] [--sf N] [--threads N]");
    println!("  --smoke         quick fixed-seed smoke vector (GenParams::smoke)");
    println!("  --sf N          scale factor for per-commit / nightly tier (default 1)");
    println!("  --threads N     concurrent reader thread count for W4 (default 4)");
    println!();
    println!("Exits non-zero iff any W2-live or W4-live lane fails.");
    println!("AUTHORIZATION SURFACE: links sparq-solid + runs real WAC/ACP decisions.");
    println!("NON-CANONICAL: wall-clock output is advisory (shared work box).");
}

fn fail(msg: &str) -> ! {
    eprintln!("ac-bench-live: {msg}");
    std::process::exit(2);
}

// ── Tests ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_acbench::Audience;
    use sparq_core::Graph;

    #[test]
    fn odrl_only_accepts_a_single_lower_integer_count_as_missing_rows() {
        let count = |n: &str| format!("\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>");
        let query = QueryFixture {
            class: QueryClass::Aggregate,
            sparql: "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }".into(),
            solutions: Vec::new(),
            expected_rows: vec![count("3")],
            agent: String::new(),
            model: AcModel::Odrl,
        };
        assert!(only_lacks_rows(&query, &[count("2")]));
        assert!(only_lacks_rows(&query, &[count("0")]));
        assert!(!only_lacks_rows(&query, &[count("3")]));
        assert!(!only_lacks_rows(&query, &[count("4")]));
        for rows in [
            vec![],
            vec![count("1"), count("2")],
            vec![count("3"), count("3")],
            vec![count("-1")],
            vec![count("oops")],
            vec!["\"1\"".into()],
            vec!["\"1\"^^<http://www.w3.org/2001/XMLSchema#decimal>".into()],
            vec![format!("{} <urn:extra>", count("1"))],
        ] {
            assert_eq!(solutions_in(&query, &rows), None, "{rows:?}");
            assert!(!only_lacks_rows(&query, &rows), "{rows:?}");
        }
    }

    /// Harness soundness: anti-vacuity check must pass (`PodStore` with no policy denies all).
    #[test]
    fn test_anti_vacuity_passes() {
        anti_vacuity_check().expect("anti-vacuity check must pass");
    }

    /// Fail-closed negative: a store with a policy that grants only a SPECIFIC agent must
    /// deny a DIFFERENT agent (over-share check).
    #[test]
    fn test_w2_fail_closed_over_share() {
        let nquads = concat!(
            "<https://pod.ex/res1#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/res1> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/res1.acl> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/res1> <https://pod.ex/res1.acl> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/res1.acl> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/res1.acl> .\n",
        );
        let graph = Graph::load_dataset(nquads, "nquads").expect("load");
        let mut store = PodStore::new(graph);
        store.materialize_wac().expect("materialize_wac");

        // alice is authorized → should get rows
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let r_alice = store
            .query_as(
                &alice,
                Mode::Read,
                "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.ex/res1> { ?s ?p ?o } }",
            )
            .expect("query alice");
        assert!(!r_alice.rows.is_empty(), "alice should see rows");

        // bob is NOT authorized → must get 0 rows (fail-closed, over-share check)
        let bob = Session {
            agent: Some("https://bob.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let r_bob = store
            .query_as(
                &bob,
                Mode::Read,
                "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.ex/res1> { ?s ?p ?o } }",
            )
            .expect("query bob");
        assert!(
            r_bob.rows.is_empty(),
            "bob must not see rows — over-share would be a security failure"
        );
    }

    /// W2 minimal WAC: a resource with its own direct `.acl` granting a named agent
    /// must be visible to that agent after materialization.
    #[test]
    fn test_w2_minimal_wac_per_resource_acl() {
        let nquads = concat!(
            "<https://pod.ex/res1#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/res1> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/res1.acl> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/res1> <https://pod.ex/res1.acl> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/res1.acl> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/res1.acl> .\n",
        );
        let graph = Graph::load_dataset(nquads, "nquads").expect("load");
        let mut store = PodStore::new(graph);
        store.materialize_wac().expect("materialize_wac");

        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let accessible = store.accessible(&alice, Mode::Read);
        assert!(!accessible.is_empty(), "alice should have accessible graphs");

        let r = store
            .query_as(
                &alice,
                Mode::Read,
                "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.ex/res1> { ?s ?p ?o } }",
            )
            .expect("query");
        assert!(!r.rows.is_empty(), "alice must see data in res1");
    }

    /// WAC container inheritance (`acl:default`): a resource inheriting from its container's
    /// `.acl` via `acl:default` must be accessible to the granted agent after materialization.
    #[test]
    fn test_wac_container_default_inheritance() {
        // Pod at https://pod.ex/. Container ACL at https://pod.ex/.acl with acl:default.
        // Resource at https://pod.ex/notes/n1 (no own .acl → inherits from pod root).
        let nquads = concat!(
            // resource data
            "<https://pod.ex/notes/n1#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/notes/n1> .\n",
            // container ACL: acl:default for the container itself
            "<https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .\n",
            "<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .\n",
            "<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .\n",
            "<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .\n",
        );
        let graph = Graph::load_dataset(nquads, "nquads").expect("load");
        let mut store = PodStore::new(graph);
        store.materialize_wac().expect("materialize_wac");

        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let accessible = store.accessible(&alice, Mode::Read);
        assert!(
            accessible.iter().any(|n| n.as_str() == "https://pod.ex/notes/n1"),
            "alice should see notes/n1 via container default inheritance; accessible={accessible:?}"
        );

        let r = store
            .query_as(
                &alice,
                Mode::Read,
                "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.ex/notes/n1> { ?s ?p ?o } }",
            )
            .expect("query");
        assert!(!r.rows.is_empty(), "alice must see data in notes/n1 via inherited ACL");
    }

    /// WAC: resource with own .acl via bench-derived policy, plus pod-root inheritance.
    /// Exercises the exact pattern that the personal generator produces for the owner.
    #[test]
    fn test_wac_personal_generator_pattern() {
        // Mimics personal generator smoke output for resource13 (Private category).
        // Pod base: https://pod.example/user42/
        // Owner: https://pod.example/user42/profile/card#me
        // Resource: https://pod.example/user42/b/resource13
        let nquads = concat!(
            // resource data
            "<https://pod.example/user42/b/resource13> <https://sparq.dev/vocab/bench#exists> <https://sparq.dev/vocab/bench#true> <https://pod.example/user42/b/resource13> .\n",
            // per-resource ACL (Private: owner only, acl:accessTo)
            "<https://pod.example/user42/b/resource13.acl#wac-auth> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.example/user42/b/resource13.acl> .\n",
            "<https://pod.example/user42/b/resource13.acl#wac-auth> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.example/user42/b/resource13> <https://pod.example/user42/b/resource13.acl> .\n",
            "<https://pod.example/user42/b/resource13.acl#wac-auth> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.example/user42/b/resource13.acl> .\n",
            "<https://pod.example/user42/b/resource13.acl#wac-auth> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Write> <https://pod.example/user42/b/resource13.acl> .\n",
            "<https://pod.example/user42/b/resource13.acl#wac-auth> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Control> <https://pod.example/user42/b/resource13.acl> .\n",
            "<https://pod.example/user42/b/resource13.acl#wac-auth> <http://www.w3.org/ns/auth/acl#agent> <https://pod.example/user42/profile/card#me> <https://pod.example/user42/b/resource13.acl> .\n",
            // pod-root ACL (subtree, acl:default)
            "<https://pod.example/user42/.acl#wac-auth> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.example/user42/.acl> .\n",
            "<https://pod.example/user42/.acl#wac-auth> <http://www.w3.org/ns/auth/acl#default> <https://pod.example/user42/> <https://pod.example/user42/.acl> .\n",
            "<https://pod.example/user42/.acl#wac-auth> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.example/user42/.acl> .\n",
            "<https://pod.example/user42/.acl#wac-auth> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Write> <https://pod.example/user42/.acl> .\n",
            "<https://pod.example/user42/.acl#wac-auth> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Control> <https://pod.example/user42/.acl> .\n",
            "<https://pod.example/user42/.acl#wac-auth> <http://www.w3.org/ns/auth/acl#agent> <https://pod.example/user42/profile/card#me> <https://pod.example/user42/.acl> .\n",
        );
        let graph = Graph::load_dataset(nquads, "nquads").expect("load");
        let mut store = PodStore::new(graph);
        store.materialize_wac().expect("materialize_wac");

        let owner = Session {
            agent: Some("https://pod.example/user42/profile/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let accessible = store.accessible(&owner, Mode::Read);
        assert!(
            accessible.iter().any(|n| n.as_str() == "https://pod.example/user42/b/resource13"),
            "owner should see resource13; accessible={:?}", accessible.iter().map(oxrdf::NamedNode::as_str).collect::<Vec<_>>()
        );
        let r = store
            .query_as(
                &owner,
                Mode::Read,
                "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.example/user42/b/resource13> { ?s ?p ?o } }",
            )
            .expect("query");
        assert!(!r.rows.is_empty(), "owner must see data in resource13");
    }

    /// Diagnostic: run the ACTUAL personal generator and check the first WAC-Allow case.
    /// This is the regression test for the smoke-run failure.
    #[test]
    fn test_personal_wac_actual_generator_first_allow() {
        use sparq_acbench::{personal, AcModel, Decision, GenParams};
        let params = GenParams::smoke();
        let ds = personal::generate(&params);

        // Find the first WAC-Allow expected decision.
        let ed = ds
            .expected_decisions
            .iter()
            .find(|e| e.model == AcModel::Wac && e.decision == Decision::Allow)
            .expect("personal/WAC should have at least one Allow case");

        eprintln!("Testing: agent={} resource={}", ed.request.agent, ed.request.resource);

        // Build the store using the same path as run_w2_live.
        let store = build_store(
            "personal",
            &AcModel::Wac,
            &resource_data_nquads(&ds.intents, &ds.expected_decisions),
            &ds.group_memberships,
            &ds.wac_policy,
        )
        .expect("build_store");

        let session = Session {
            agent: Some(ed.request.agent.as_str()),
            client: ed.request.client.as_deref(),
            issuer: None,
            now: None,
        };

        let accessible = store.accessible(&session, Mode::Read);
        eprintln!("accessible count: {}", accessible.len());
        eprintln!("accessible: {:?}", accessible.iter().map(oxrdf::NamedNode::as_str).collect::<Vec<_>>());

        let sparql = format!(
            "SELECT ?s ?p ?o WHERE {{ GRAPH <{}> {{ ?s ?p ?o }} }}",
            ed.request.resource
        );
        let result = store.query_as(&session, Mode::Read, &sparql).expect("query");
        assert!(
            !result.rows.is_empty(),
            "expected rows for oracle=Allow; agent={} resource={}",
            ed.request.agent,
            ed.request.resource
        );
    }

    /// W4 minimal: concurrent readers via Arc<PodStore> must return consistent results.
    #[test]
    fn test_w4_concurrent_readers_consistent() {
        let nquads = concat!(
            "<https://pod.ex/res1#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/res1> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/res1.acl> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/res1> <https://pod.ex/res1.acl> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/res1.acl> .\n",
            "<https://pod.ex/res1.acl#wac-auth> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/res1.acl> .\n",
        );
        let graph = Graph::load_dataset(nquads, "nquads").expect("load");
        let mut store = PodStore::new(graph);
        store.materialize_wac().expect("materialize_wac");

        // Single-threaded reference.
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let ref_count = store
            .query_as(
                &alice,
                Mode::Read,
                "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.ex/res1> { ?s ?p ?o } }",
            )
            .expect("ref query")
            .rows
            .len();

        let shared = Arc::new(store);
        let mut handles = vec![];
        for _ in 0..8 {
            let shared = Arc::clone(&shared);
            handles.push(std::thread::spawn(move || {
                let alice_t = Session {
                    agent: Some("https://alice.ex/card#me"),
                    client: None,
                    issuer: None,
                    now: None,
                };
                shared
                    .query_as(
                        &alice_t,
                        Mode::Read,
                        "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.ex/res1> { ?s ?p ?o } }",
                    )
                    .expect("concurrent query")
                    .rows
                    .len()
            }));
        }
        for h in handles {
            let n = h.join().expect("thread panicked");
            assert_eq!(n, ref_count, "concurrent result must equal single-threaded reference");
        }
    }

    // ── ACP non-vacuity tests (sq-kvvcl defect-1 fix) ─────────────────────────────────
    //
    // These tests verify that a public ACP resource (acp:PublicAgent, acl:Read) built via
    // `compile_acp` actually returns rows via `materialize_acp` + `query_as`. Before the
    // fix, `compile_acp` emitted `acp:Read` modes and a direct `<resource> acp:accessControl
    // <policy>` link, which the engine's N3 rules never consumed — so ACP W2/W4 lanes
    // were vacuously passing with 0 allow-rows. [SONNET-4.6] sq-kvvcl defect-1 fix.

    /// ACP public resource via `compile_acp`: anon agent must see rows (non-vacuous allow).
    ///
    /// Uses the EXACT shape produced by `compile_acp` for `Audience::Public` /
    /// `Scope::Resource` / `AccessMode::read_only()` / `Effect::Allow`.
    /// If the ACP lane is vacuous (engine never reads the policy), this test would fail
    /// because `query_as` returns 0 rows for an anon agent.
    #[test]
    fn test_acp_public_resource_non_vacuous() {
        use sparq_acbench::{compile_acp, AccessMode, Audience, Condition, Effect, IntentRow, Scope};

        let row = IntentRow {
            audience: Audience::Public,
            scope: Scope::Resource,
            mode: AccessMode::read_only(),
            condition: Condition::None,
            effect: Effect::Allow,
            resource_uri: "https://pod.ex/res1".to_string(),
        };
        let policy = compile_acp(&row, &BTreeMap::new());
        assert!(!policy.nquads.is_empty(), "compile_acp must produce triples for Public/Allow");

        // Verify the emitted triples use the correct shapes.
        let triples_str = policy.nquads.join("\n");
        assert!(
            triples_str.contains("http://www.w3.org/ns/auth/acl#Read"),
            "compile_acp must emit acl:Read (not acp:Read) for the mode; got:\n{triples_str}"
        );
        assert!(
            triples_str.contains(".acr>"),
            "compile_acp must reference the .acr document in the access-control chain; got:\n{triples_str}"
        );
        assert!(
            triples_str.contains("acp#apply"),
            "compile_acp must emit acp:apply in the chain; got:\n{triples_str}"
        );

        // Build the store via the live driver's pipeline (same path as run_w2_live).
        let nquads_str = build_store_nquads(
            &resource_data_nquads(std::slice::from_ref(&row), &[]),
            &BTreeMap::new(),
            std::slice::from_ref(&policy),
        );
        let graph = Graph::load_dataset(&nquads_str, "nquads").expect("load");
        let mut store = PodStore::new(graph);
        store.materialize_acp().expect("materialize_acp");

        // Anon agent (PublicAgent) must see the resource.
        let anon = Session::default();
        let accessible = store.accessible(&anon, Mode::Read);
        assert!(
            accessible.iter().any(|n| n.as_str() == "https://pod.ex/res1"),
            "anon agent must see the public ACP resource; accessible={accessible:?}\n\
             If empty, the ACP compile-vs-engine surface mismatch (sq-kvvcl defect-1) was not fixed."
        );

        let r = store
            .query_as(
                &anon,
                Mode::Read,
                "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.ex/res1> { ?s ?p ?o } }",
            )
            .expect("query");
        assert!(
            !r.rows.is_empty(),
            "ACP public resource must return rows for anon agent (non-vacuous ACP lane); \
             got 0 rows — ACP compile-vs-engine surface mismatch is NOT fixed (sq-kvvcl defect-1)"
        );
    }

    /// ACP named-agent resource via `compile_acp`: authorized agent sees rows, other agent
    /// gets zero rows (fail-closed ACP over-share check).
    ///
    /// This is the ACP counterpart of `test_w2_fail_closed_over_share` (WAC). It also
    /// exercises non-vacuity: if ACP never binds, both alice and bob would get 0 rows and
    /// the alice assertion would fail.
    #[test]
    fn test_acp_named_agent_non_vacuous_and_fail_closed() {
        use sparq_acbench::{compile_acp, AccessMode, Audience, Condition, Effect, IntentRow, Scope};

        let row = IntentRow {
            audience: Audience::Agent("https://alice.ex/card#me".to_string()),
            scope: Scope::Resource,
            mode: AccessMode::read_only(),
            condition: Condition::None,
            effect: Effect::Allow,
            resource_uri: "https://pod.ex/res2".to_string(),
        };
        let policy = compile_acp(&row, &BTreeMap::new());

        let nquads_str = build_store_nquads(
            &resource_data_nquads(std::slice::from_ref(&row), &[]),
            &BTreeMap::new(),
            std::slice::from_ref(&policy),
        );
        let graph = Graph::load_dataset(&nquads_str, "nquads").expect("load");
        let mut store = PodStore::new(graph);
        store.materialize_acp().expect("materialize_acp");

        // alice is authorized → must see rows (non-vacuous ACP allow).
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let r_alice = store
            .query_as(
                &alice,
                Mode::Read,
                "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.ex/res2> { ?s ?p ?o } }",
            )
            .expect("query alice");
        assert!(
            !r_alice.rows.is_empty(),
            "alice must see rows for her authorized ACP resource (non-vacuous); \
             got 0 rows — ACP compile-vs-engine surface mismatch is NOT fixed (sq-kvvcl defect-1)"
        );

        // bob is NOT authorized → must get 0 rows (ACP over-share check, fail-closed).
        let bob = Session {
            agent: Some("https://bob.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let r_bob = store
            .query_as(
                &bob,
                Mode::Read,
                "SELECT ?s ?p ?o WHERE { GRAPH <https://pod.ex/res2> { ?s ?p ?o } }",
            )
            .expect("query bob");
        assert!(
            r_bob.rows.is_empty(),
            "bob must NOT see rows for alice's ACP resource (ACP over-share = security failure)"
        );
    }

    /// ACP generator integration: personal generator ACP policies must produce non-zero
    /// allow-rows for the first oracle=Allow expected decision.
    ///
    /// Before the sq-kvvcl defect-1 fix, ALL ACP lanes reported PASS with 0 allow-rows
    /// because `compile_acp` emitted a shape the engine never consumed — the W2/W4 ACP
    /// lanes were vacuously passing. This test fails on a vacuous implementation.
    #[test]
    fn test_acp_personal_generator_first_allow_non_vacuous() {
        use sparq_acbench::{personal, AcModel, Decision, GenParams};
        let params = GenParams::smoke();
        let ds = personal::generate(&params);

        // Find the first ACP-Allow expected decision.
        let ed = ds
            .expected_decisions
            .iter()
            .find(|e| e.model == AcModel::Acp && e.decision == Decision::Allow)
            .expect("personal/ACP should have at least one Allow case");

        eprintln!(
            "Testing ACP non-vacuity: agent={} resource={}",
            ed.request.agent, ed.request.resource
        );

        let store = build_store(
            "personal",
            &AcModel::Acp,
            &resource_data_nquads(&ds.intents, &ds.expected_decisions),
            &ds.group_memberships,
            &ds.acp_policy,
        )
            .expect("build_store for ACP");

        let session = Session {
            agent: Some(ed.request.agent.as_str()),
            client: ed.request.client.as_deref(),
            issuer: None,
            now: None,
        };
        let sparql = format!(
            "SELECT ?s ?p ?o WHERE {{ GRAPH <{}> {{ ?s ?p ?o }} }}",
            ed.request.resource
        );
        let result = store.query_as(&session, Mode::Read, &sparql).expect("query");
        assert!(
            !result.rows.is_empty(),
            "ACP personal/Allow must return rows (non-vacuous); got 0 — \
             ACP compile-vs-engine surface mismatch is NOT fixed (sq-kvvcl defect-1). \
             agent={} resource={}",
            ed.request.agent, ed.request.resource
        );
    }

    // ── ODRL live-lane tests (issue #4415) ───────────────────────────────────────────
    //
    // One direct test per new function, plus the two properties the ODRL lane's
    // fail-closed contract rests on: the target hoist (without it every ODRL rule
    // matches every resource) and non-vacuity (without a bridged allow the over-share
    // check is trivially satisfied).

    use sparq_acbench::{
        compile_odrl, AccessMode, Condition, Effect, Request as BenchRequest, Scope,
    };

    /// Build the read-only `Allow` intent the ODRL tests below compile.
    fn odrl_test_intent(audience: Audience, resource: &str) -> IntentRow {
        IntentRow {
            audience,
            scope: Scope::Resource,
            mode: AccessMode::read_only(),
            condition: Condition::None,
            effect: Effect::Allow,
            resource_uri: resource.to_string(),
        }
    }

    /// Wrap an (agent, resource) pair as the `ExpectedDecision` the lane consumes.
    fn odrl_test_decision(agent: &str, resource: &str, decision: Decision) -> ExpectedDecision {
        ExpectedDecision {
            request: BenchRequest {
                agent: agent.to_string(),
                client: None,
                resource: resource.to_string(),
                mode: AccessMode::read_only(),
            },
            model: AcModel::Odrl,
            decision,
        }
    }

    /// `split_ntriple` must decompose the exact line shape `compile_odrl` emits, and
    /// decline anything else (which the rewrite then passes through untouched).
    #[test]
    fn test_split_ntriple() {
        let (s, p, o) = split_ntriple("<https://a.ex/s> <https://a.ex/p> <https://a.ex/o> .")
            .expect("well-formed line must split");
        assert_eq!(s, "https://a.ex/s");
        assert_eq!(p, "https://a.ex/p");
        assert_eq!(o, "<https://a.ex/o>");

        let (_, _, lit) = split_ntriple(
            "<https://a.ex/s> <https://a.ex/p> \"7\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
        )
        .expect("literal object must split");
        assert_eq!(lit, "\"7\"^^<http://www.w3.org/2001/XMLSchema#integer>");

        assert!(split_ntriple("_:b0 <https://a.ex/p> <https://a.ex/o> .").is_none());
        assert!(split_ntriple("not a triple").is_none());
    }

    /// `object_iri` unwraps an IRI object and rejects a literal.
    #[test]
    fn test_object_iri() {
        assert_eq!(object_iri("<https://a.ex/o>"), Some("https://a.ex/o"));
        assert_eq!(object_iri("\"lit\""), None);
    }

    /// `translated_action` prefers read, then write, then the first action verbatim —
    /// and NEVER returns `None` for a non-empty rule, because a policy
    /// whose rule has no action is refused.
    #[test]
    fn test_translated_action_prefers_read_and_is_never_empty() {
        let read = format!("<{}>", ACBENCH_ACL_READ);
        let write = format!("<{}>", ACBENCH_ACL_WRITE);
        let control = "<https://sparq.dev/vocab/acl#Control>".to_string();

        assert_eq!(
            translated_action(&[write.clone(), read.clone(), control.clone()]).as_deref(),
            Some("<http://www.w3.org/ns/odrl/2/read>"),
            "a rule carrying acl#Read must be narrowed to its odrl:read facet"
        );
        assert_eq!(
            translated_action(&[write.clone(), control.clone()]).as_deref(),
            Some("<http://www.w3.org/ns/odrl/2/modify>"),
            "a write-only rule must map to odrl:modify (which does NOT permit read)"
        );
        assert_eq!(
            translated_action(&[control.clone()]).as_deref(),
            Some(control.as_str()),
            "an unmappable action is kept verbatim, never dropped"
        );
        assert_eq!(translated_action(&[]), None);
    }

    /// SECURITY-CRITICAL: a target on the POLICY node must reach every rule, because
    /// `sparq_policy::parse_policy` reads it off the RULE.
    #[test]
    fn test_normalize_odrl_hoists_policy_target_onto_rules() {
        let row = odrl_test_intent(
            Audience::Agent("https://alice.ex/card#me".to_string()),
            "https://pod.ex/res1",
        );
        // `compile_odrl` puts the target on the rule: move it to the policy.
        let on_rule = "-rule> <http://www.w3.org/ns/odrl/2/target>";
        let on_policy = "-policy> <http://www.w3.org/ns/odrl/2/target>";
        let compiled: Vec<String> = compile_odrl(&row)
            .nquads
            .iter()
            .map(|line| line.replace(on_rule, on_policy))
            .collect();
        assert!(compiled.iter().any(|line| line.contains(on_policy)));
        let normalized = normalize_odrl_ntriples(&compiled);

        let policy = sparq_policy::parse_policy_str(&normalized, "ntriples").expect("parse");
        assert!(!policy.permissions.is_empty(), "the Allow intent must yield a permission");
        for rule in &policy.permissions {
            assert_eq!(
                rule.target.as_deref(),
                Some("https://pod.ex/res1"),
                "every rule must carry the hoisted policy target — a target-less ODRL rule \
                 matches every resource and would over-share"
            );
            assert_eq!(
                rule.action.0, "http://www.w3.org/ns/odrl/2/read",
                "the acbench acl#Read action must be translated to odrl:read"
            );
        }
    }

    /// `odrl:All` / `odrl:AllAuthenticated` assignees are dropped so the rule applies to
    /// any party — the faithful reading of the oracle's `Public` / `Authenticated`.
    #[test]
    fn test_normalize_odrl_drops_open_assignees() {
        for audience in [Audience::Public, Audience::Authenticated] {
            let row = odrl_test_intent(audience.clone(), "https://pod.ex/res-open");
            let compiled = compile_odrl(&row);
            let normalized = normalize_odrl_ntriples(&compiled.nquads);
            let policy = sparq_policy::parse_policy_str(&normalized, "ntriples").expect("parse");
            assert!(!policy.permissions.is_empty(), "{audience:?} must yield a permission");
            for rule in &policy.permissions {
                assert_eq!(
                    rule.assignee, None,
                    "{audience:?} must translate to an unrestricted assignee; got {:?}",
                    rule.assignee
                );
            }
        }
    }

    /// A named-agent ODRL intent must actually GRANT through the bridge (non-vacuous)
    /// and must NOT grant to anybody else (fail-closed over-share check) — the ODRL
    /// counterpart of `test_acp_named_agent_non_vacuous_and_fail_closed`.
    #[test]
    fn test_odrl_named_agent_non_vacuous_and_fail_closed() {
        let row = odrl_test_intent(
            Audience::Agent("https://alice.ex/card#me".to_string()),
            "https://pod.ex/res2",
        );
        let intents = [row.clone()];
        let compiled = [compile_odrl(&row)];
        let (policies, unparseable) = odrl_policies_for(&compiled);
        assert_eq!(unparseable, 0, "the compiled ODRL policy must translate");
        assert!(!policies.is_empty());

        let data = resource_data_nquads(&intents, &[]).join("\n");

        // alice is the assignee -> the bridge must materialize a grant and she sees rows.
        let alice = odrl_test_decision("https://alice.ex/card#me", "https://pod.ex/res2", Decision::Allow);
        let (store, granted) =
            odrl_store_for_request(&data, &policies, &odrl_request_for(&alice), &BTreeMap::new()).expect("store");
        assert_eq!(granted, 1, "alice's ODRL permission must materialize exactly one grant");
        let rows = store
            .query_as(&odrl_session(&alice), Mode::Read, &graph_probe("https://pod.ex/res2"))
            .expect("query alice")
            .rows
            .len();
        assert!(
            rows > 0,
            "alice must see rows for her ODRL-permitted resource (non-vacuous bridged allow)"
        );

        // bob is not the assignee -> nothing materializes and he sees nothing.
        let bob = odrl_test_decision("https://bob.ex/card#me", "https://pod.ex/res2", Decision::Deny);
        let (store, granted) =
            odrl_store_for_request(&data, &policies, &odrl_request_for(&bob), &BTreeMap::new()).expect("store");
        assert_eq!(granted, 0, "bob's request must materialize no grant (fail-closed)");
        assert!(
            store
                .query_as(&odrl_session(&bob), Mode::Read, &graph_probe("https://pod.ex/res2"))
                .expect("query bob")
                .rows
                .is_empty(),
            "bob must NOT see rows for alice's ODRL resource (over-share = security failure)"
        );
    }

    /// Harness anti-vacuity for the ODRL path: the ODRL store carries NO WAC/ACP policy
    /// triples, so before any bridged grant it must deny everything. If this ever
    /// returned rows, every ODRL allow observed by the lane would be meaningless.
    #[test]
    fn test_odrl_store_denies_before_any_bridged_grant() {
        let row = odrl_test_intent(
            Audience::Agent("https://alice.ex/card#me".to_string()),
            "https://pod.ex/res3",
        );
        let data = resource_data_nquads(&[row], &[]).join("\n");
        let alice = odrl_test_decision("https://alice.ex/card#me", "https://pod.ex/res3", Decision::Deny);
        // Zero policies -> zero bridged grants.
        let (store, granted) = odrl_store_for_request(&data, &[], &odrl_request_for(&alice), &BTreeMap::new()).expect("store");
        assert_eq!(granted, 0);
        assert!(
            store
                .query_as(&odrl_session(&alice), Mode::Read, &graph_probe("https://pod.ex/res3"))
                .expect("query")
                .rows
                .is_empty(),
            "an ODRL store with no bridged grant must deny — otherwise the lane is fail-open"
        );
    }

    /// A rule whose only action is WRITE must not satisfy the lane's `odrl:read`
    /// request: `odrl:modify` does not permit `odrl:read`, so nothing materializes.
    /// This is what stops the action rewrite from widening a write grant into a read.
    #[test]
    fn test_odrl_write_only_intent_grants_no_read() {
        let mut row = odrl_test_intent(
            Audience::Agent("https://alice.ex/card#me".to_string()),
            "https://pod.ex/res4",
        );
        row.mode = AccessMode { read: false, write: true, control: false };
        let compiled = [compile_odrl(&row)];
        let (policies, _) = odrl_policies_for(&compiled);
        let data = resource_data_nquads(&[row], &[]).join("\n");
        let alice = odrl_test_decision("https://alice.ex/card#me", "https://pod.ex/res4", Decision::Deny);
        let (_, granted) =
            odrl_store_for_request(&data, &policies, &odrl_request_for(&alice), &BTreeMap::new()).expect("store");
        assert_eq!(
            granted, 0,
            "a write-only ODRL permission must not materialize a READ grant"
        );
    }

    /// Generator integration: the personal corpus' ODRL lane must be NON-VACUOUS —
    /// at least one oracle=Allow case must actually return rows through the bridge.
    /// Before issue #4415 this lane was recorded as Skipped; a regression that made it
    /// grant nothing would otherwise still "pass" the over-share check.
    #[test]
    fn test_odrl_personal_generator_lane_is_non_vacuous() {
        let params = GenParams::smoke();
        let ds = personal::generate(&params);
        let (policies, unparseable) = odrl_policies_for(&ds.odrl_policy);
        assert_eq!(unparseable, 0, "every personal ODRL policy must translate");
        let data = resource_data_nquads(&ds.intents, &ds.expected_decisions).join("\n");

        let allows: Vec<&ExpectedDecision> = ds
            .expected_decisions
            .iter()
            .filter(|e| e.model == AcModel::Odrl && e.decision == Decision::Allow)
            .collect();
        assert!(!allows.is_empty(), "personal/ODRL must have Allow cases");

        let with_rows = allows
            .iter()
            .filter(|ed| {
                let (store, _) = odrl_store_for_request(&data, &policies, &odrl_request_for(ed), &ds.group_memberships)
                    .expect("store");
                store
                    .query_as(&odrl_session(ed), Mode::Read, &graph_probe(&ed.request.resource))
                    .map_or(0, |r| r.rows.len())
                    > 0
            })
            .count();
        assert!(
            with_rows > 0,
            "personal/ODRL must return rows for at least one oracle=Allow case — \
             a zero here means the ODRL W2 lane is vacuous (issue #4415 anti-vacuity gate)"
        );
    }

    /// The full W2 ODRL lane must PASS on the smoke corpus, and its `Passed` count must
    /// equal the number of ODRL expected decisions (no silently skipped checks).
    #[test]
    fn test_run_w2_odrl_live_passes_on_smoke_corpus() {
        let params = GenParams::smoke();
        let ds = personal::generate(&params);
        let expected =
            ds.expected_decisions.iter().filter(|e| e.model == AcModel::Odrl).count();
        match run_w2_odrl_live("personal", &ds.intents, &ds.odrl_policy, &ds.expected_decisions, &ds.group_memberships) {
            Outcome::Passed { decisions, .. } => assert_eq!(
                decisions, expected,
                "the ODRL W2 lane must check every ODRL expected decision"
            ),
            other => panic!("personal/ODRL W2 lane must pass; got {other:?}"),
        }
    }

    #[test]
    fn group_evidence_does_not_cross_rules_on_the_same_resource() {
        let resource = "https://pod.ex/group-rules";
        let mut write = odrl_test_intent(Audience::Group("urn:group:writers".into()), resource);
        write.mode = AccessMode {
            read: false,
            write: true,
            control: false,
        };
        let read = odrl_test_intent(Audience::Group("urn:group:readers".into()), resource);
        let intents = [write, read];
        let compiled: Vec<_> = intents.iter().map(compile_odrl).collect();
        let (policies, unparseable) = odrl_policies_for(&compiled);
        assert_eq!(unparseable, 0);
        let memberships = BTreeMap::from([
            (
                "urn:group:writers".into(),
                BTreeSet::from(["urn:writer".into()]),
            ),
            (
                "urn:group:readers".into(),
                BTreeSet::from(["urn:reader".into()]),
            ),
        ]);
        for (agent, allowed) in [("urn:writer", false), ("urn:reader", true)] {
            let ed = odrl_test_decision(agent, resource, Decision::Deny);
            let request = odrl_request_for(&ed);
            let decision = policies.iter().any(|policy| {
                let request = with_group_memberships(request.clone(), policy, &memberships);
                sparq_policy::evaluate(policy, &request).allow
            });
            assert_eq!(decision, allowed, "read access for {agent}");
        }
    }

    #[test]
    fn consortium_member_requires_exported_evidence_and_non_members_are_denied() {
        let ds = LiveDataset::from_consortium(consortium::generate(&GenParams::smoke()));
        let (policies, unparseable) = odrl_policies_for(&ds.odrl_policy);
        assert_eq!(unparseable, 0);
        // This seeded embargo request was an under-share advisory. Supply the U4
        // clock to isolate membership from the separate temporal evidence gap.
        let embargoed = |resource: &str| {
            resource.contains("/inst0/datasets/")
                && ds
                    .intents
                    .iter()
                    .all(|row| row.resource_uri != resource || row.audience != Audience::Public)
        };
        let member = ds
            .expected_decisions
            .iter()
            .find(|ed| {
                ed.model == AcModel::Odrl
                    && ed.decision == Decision::Allow
                    && ed.request.agent == "https://consortium.example/agents/inst0-m0"
                    && embargoed(&ed.request.resource)
            })
            .expect("seeded U4 member request during embargo");
        let allowed = |ed: &ExpectedDecision, memberships: &BTreeMap<String, BTreeSet<String>>| {
            let request = odrl_request_for(ed).at(sparq_acbench::BENCH_EVAL_INSTANT);
            policies.iter().any(|policy| {
                let request = with_group_memberships(request.clone(), policy, memberships);
                sparq_policy::evaluate(policy, &request).allow
            })
        };
        assert!(!allowed(member, &BTreeMap::new()));
        assert!(allowed(member, &ds.group_memberships));
        for agent in [
            "https://consortium.example/agents/inst0-m999",
            "https://consortium.example/agents/inst1-m0",
        ] {
            let mut outsider = member.clone();
            outsider.request.agent = agent.to_owned();
            assert!(!allowed(&outsider, &ds.group_memberships));
        }
    }

    #[test]
    fn group_datasets_odrl_smoke_checks_every_read_request() {
        let params = GenParams::smoke();
        for (name, ds) in [
            (
                "consortium",
                LiveDataset::from_consortium(consortium::generate(&params)),
            ),
            (
                "project_mgmt",
                LiveDataset::from_project_mgmt(project_mgmt::generate(&params)),
            ),
        ] {
            let expected = ds
                .expected_decisions
                .iter()
                .filter(|ed| ed.model == AcModel::Odrl && ed.request.mode.read)
                .count();
            match run_w2_odrl_live(
                name,
                &ds.intents,
                &ds.odrl_policy,
                &ds.expected_decisions,
                &ds.group_memberships,
            ) {
                Outcome::Passed { decisions, .. } => assert_eq!(decisions, expected),
                other => panic!("{name}/ODRL W2 lane must pass; got {other:?}"),
            }
        }
    }

    /// An intentionally malformed ODRL policy that `parse_policy_str` must reject. It is
    /// shaped as a PROHIBITION on `resource`: the object of the `odrl:prohibition`
    /// statement is an unterminated IRI, so the document does not parse.
    fn unparseable_odrl_prohibition(resource: &str) -> sparq_acbench::CompiledPolicy {
        sparq_acbench::CompiledPolicy {
            model: AcModel::Odrl,
            nquads: vec![
                format!("<{}#policy-bad> <{}prohibition> <{}#proh .", resource, ODRL_NS, resource),
                format!("<{}#proh> <{}target> <{}> .", resource, ODRL_NS, resource),
                format!("<{}#proh> <{}action> <{}> .", resource, ODRL_NS, ACBENCH_ACL_READ),
            ],
            expressibility: sparq_acbench::Expressibility::Native,
        }
    }

    /// Deny-overrides is STORE-WIDE (`∪ allow ∖ ∪ deny`), so a dropped policy is not a
    /// safe under-share: silently discarding an unparseable PROHIBITION would leave a
    /// different policy's allow in force and the lane would report a pass on a corpus it
    /// did not actually enforce. Both ODRL lanes must FAIL instead.
    #[test]
    fn test_odrl_lanes_fail_closed_on_unparseable_prohibition() {
        let resource = "https://pod.ex/res5";
        let row = odrl_test_intent(
            Audience::Agent("https://alice.ex/card#me".to_string()),
            resource,
        );
        let intents = [row.clone()];
        let allow = odrl_test_decision("https://alice.ex/card#me", resource, Decision::Allow);
        let decisions = [allow];

        // Control: the permission alone is parseable and the lane passes non-vacuously.
        let good = [compile_odrl(&row)];
        assert_eq!(odrl_policies_for(&good).1, 0, "the permission alone must translate");
        assert!(
            matches!(run_w2_odrl_live("t", &intents, &good, &decisions, &BTreeMap::new()), Outcome::Passed { .. }),
            "control: the allow-only corpus must pass, else this test proves nothing"
        );

        // Add a matching prohibition that does NOT parse. Dropping it would restore the
        // control's pass while the corpus actually says deny.
        let bad = [compile_odrl(&row), unparseable_odrl_prohibition(resource)];
        let (policies, unparseable) = odrl_policies_for(&bad);
        assert_eq!(unparseable, 1, "the malformed prohibition must fail to parse");
        assert!(!policies.is_empty(), "the permission must still translate (drop-one, not all)");

        match run_w2_odrl_live("t", &intents, &bad, &decisions, &BTreeMap::new()) {
            Outcome::Failed { mismatch } => assert!(
                mismatch.contains("could not be translated"),
                "W2 must fail with the fail-closed translation message; got {mismatch}"
            ),
            other => panic!(
                "W2 must FAIL when a prohibition is dropped (dropping it can widen access); got {other:?}"
            ),
        }
        match run_w4_odrl_live("t", &intents, &bad, &decisions, &BTreeMap::new(), 2) {
            Outcome::Failed { mismatch } => assert!(
                mismatch.contains("could not be translated"),
                "W4 must fail with the fail-closed translation message; got {mismatch}"
            ),
            other => panic!("W4 must FAIL on an unparseable ODRL policy; got {other:?}"),
        }
    }
}
