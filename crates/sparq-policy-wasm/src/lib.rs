//! The [`sparq_policy`] ODRL evaluator for JavaScript: parse a policy, build a request, get the
//! fail-closed decision. This crate only carries values across the boundary; every rule about what
//! a policy means is in `sparq-policy`.
//!
//! The public JavaScript contract is `openOdrlPolicy` of the npm package `@sparq-org/sparq`
//! (`js/src/odrl-policy.ts`), which wraps these classes.
//!
//! ```js
//! import init, { Policy, Request } from "./sparq_policy_wasm.js";
//! await init();
//! const policy = new Policy(turtle, "turtle");
//! const request = new Request("http://www.w3.org/ns/odrl/2/read");
//! request.on("urn:asset/x");
//! request.with("http://www.w3.org/ns/odrl/2/dateTime", "dateTime", "2026-06-16T09:00:00Z");
//! const { allow, matchedRules, unmetConstraints } = policy.evaluate(request);
//! ```
#![forbid(unsafe_code)]

use serde_json::json;
use sparq_core::{dict::NO_ID, Graph};
use sparq_policy::{
    Containment, DateTimeMatch, Overlap, PolicyPreview, ProhibitionStatus, PurposeMatch,
    RecipientMatch, Rule, SpatialMatch, Value, MAX_PREVIEW_BYTES,
};
use std::collections::BTreeSet;
use wasm_bindgen::prelude::*;

const MAX_FORMAT_BYTES: usize = 64;
const MAX_QUERY_BYTES: usize = 64 * 1024;
/// The terms that make a node a pattern asset, a target that is part of a graph.
const PATTERN_PROFILE: &str = "https://sparq.dev/ns/odrl-pattern-profile#";
const PATTERN_ASSET_TERMS: [&str; 3] = ["PatternAsset", "sourceGraph", "pattern"];

fn parse(rdf: &str, format: &str) -> Result<Policy, String> {
    if format.len() > MAX_FORMAT_BYTES {
        return Err(format!("Format exceeds {MAX_FORMAT_BYTES} bytes"));
    }
    // A longer text is refused below without a parse.
    if rdf.len() <= MAX_PREVIEW_BYTES {
        sparq_core::untrusted::check_untrusted(rdf.as_bytes(), format, None)?;
    }
    let preview = PolicyPreview::parse(rdf, format).map_err(|e| e.to_string())?;
    let graph = Graph::load_str(rdf, format)?;
    Ok(Policy {
        asset_memberships: sparq_policy::target_memberships(preview.policy(), &graph)?,
        pattern_assets: PATTERN_ASSET_TERMS
            .iter()
            .any(|term| graph.dict().lookup_iri(&format!("{PATTERN_PROFILE}{term}")) != NO_ID),
        preview,
    })
}

/// Apply the desktop preview's default-graph semantics to a query on an already filtered store.
#[wasm_bindgen(js_name = wrapForView)]
pub fn wrap_for_view(query: &str) -> Result<String, JsError> {
    if query.len() > MAX_QUERY_BYTES {
        return Err(JsError::new(&format!(
            "Query exceeds {MAX_QUERY_BYTES} bytes"
        )));
    }
    sparq_solid::wrap_for_view_opt_in(query).map_err(|e| JsError::new(&e))
}

/// A parsed ODRL policy.
#[wasm_bindgen]
pub struct Policy {
    preview: PolicyPreview,
    /// The `(asset, collection)` pairs that the document states about its targets.
    asset_memberships: BTreeSet<(String, String)>,
    pattern_assets: bool,
}

#[wasm_bindgen]
impl Policy {
    /// Parses an ODRL policy from an RDF document. `format` is `"turtle"`, `"ntriples"`,
    /// `"nquads"` or `"trig"`. Throws if the RDF does not parse or the policy is refused as
    /// ambiguous or malformed. A document without ODRL rules is a policy that denies everything.
    #[wasm_bindgen(constructor)]
    pub fn new(rdf: &str, format: &str) -> Result<Policy, JsError> {
        parse(rdf, format).map_err(|e| JsError::new(&e))
    }

    /// The IRI to which a new rule can be attached, if the policy has one.
    #[wasm_bindgen(getter)]
    pub fn iri(&self) -> Option<String> {
        self.preview.policy().iri.clone()
    }

    /// The party collections that a rule names, as its assignee or as a recipient: those the
    /// document declares or gives a member with `odrl:partOf`, and the groups of ODRL itself. A
    /// request states all that its party is in, or that there are none.
    #[wasm_bindgen(getter, js_name = partyCollections)]
    pub fn party_collections(&self) -> Vec<String> {
        let policy = self.preview.policy();
        let named = |c: &&String| sparq_policy::names_party(policy, c);
        let collections = policy.party_collections.iter();
        collections.filter(named).cloned().collect()
    }

    /// Whether the document uses the terms for a target that is part of a graph
    /// (`sparq:PatternAsset`). `evaluate` compares IRIs, so its answer about the whole graph
    /// ignores such a target.
    #[wasm_bindgen(getter, js_name = patternAssets)]
    pub fn pattern_assets(&self) -> bool {
        self.pattern_assets
    }

    /// Rule summaries as JSON. The rule ids also identify the two sides of a conflict.
    pub fn rules(&self) -> String {
        let mut rows = Vec::new();
        for (kind, rules) in [
            ("permission", &self.preview.policy().permissions),
            ("prohibition", &self.preview.policy().prohibitions),
        ] {
            for rule in rules {
                rows.push(json!({
                    "kind": kind, "id": rule.id, "action": rule.action.0,
                    "target": rule.target, "assignee": rule.assignee, "assigner": rule.assigner,
                    "constraints": rule.constraints.len() + rule.logical_constraints.len(),
                    "duties": rule.duties.len(),
                }));
            }
        }
        serde_json::Value::Array(rows).to_string()
    }

    /// JSON pairs with their shared action, target and degree of overlap.
    #[wasm_bindgen(js_name = detectConflicts)]
    pub fn detect_conflicts(&self) -> String {
        let conflicts = sparq_policy::detect_conflicts(self.preview.policy())
            .into_iter()
            .map(|c| {
                json!({
                    "permission": c.permission_id, "prohibition": c.prohibition_id,
                    "action": c.action, "target": c.target,
                    "overlap": match c.overlap {
                        Overlap::Certain => "certain",
                        Overlap::Possible => "possible",
                    },
                })
            })
            .collect();
        serde_json::Value::Array(conflicts).to_string()
    }

    /// The evaluator's refusal reason, or undefined for an admissible strategy.
    #[wasm_bindgen(js_name = conflictAdmissibility)]
    pub fn conflict_admissibility(&self) -> Option<String> {
        sparq_policy::conflict_admissibility(self.preview.policy()).err()
    }

    /// Does this policy allow everything the other allows? The comparison compares IRIs, so the
    /// answer is unknown where the documents say different things about their targets.
    pub fn contains(&self, other: &Policy) -> String {
        let same = self.asset_memberships == other.asset_memberships;
        let parts = self.pattern_assets || other.pattern_assets;
        match sparq_policy::contains(self.preview.policy(), other.preview.policy()) {
            Containment::Contains if same && !parts => "contains",
            // Its counterexample is a request without the memberships that `evaluate` adds.
            Containment::NotContained if same && self.asset_memberships.is_empty() && !parts => {
                "notContained"
            }
            _ => "unknown",
        }
        .into()
    }

    /// Evaluates `request` against this policy. The asset memberships that the document states
    /// count as part of the request.
    pub fn evaluate(&self, request: &Request) -> Decision {
        sparq_policy::evaluate(self.preview.policy(), &self.with_document(request)).into()
    }

    /// How `request` stands against each part of the policy, as JSON: whether a prohibition
    /// applies, and per rule the state of the four dimensions `sparq-policy` reports on
    /// (`null` where the rule does not constrain one) and of its duties.
    pub fn audit(&self, request: &Request) -> String {
        let policy = self.preview.policy();
        let request = self.with_document(request);
        let rules = policy.permissions.iter().map(|r| ("permission", r));
        let rules = rules.chain(policy.prohibitions.iter().map(|r| ("prohibition", r)));
        let rules: Vec<_> = rules
            .map(|(kind, r)| audit_rule(kind, r, &request))
            .collect();
        json!({
            "prohibition": match sparq_policy::prohibition_status(policy, &request) {
                ProhibitionStatus::Applies => "applies",
                ProhibitionStatus::Ambiguous => "unknown",
                ProhibitionStatus::Withdrawn => "doesNotApply",
            },
            "rules": rules,
        })
        .to_string()
    }

    /// Decides `action` on `target` for `party` with the collection memberships that the policy
    /// document states. Denies where the outcome depends on an unknown membership of `party`,
    /// and where the document has rules for part of a graph.
    pub fn preview(&self, action: &str, target: &str, party: &str) -> Decision {
        self.preview.decide(action, target, party).into()
    }

    /// Decides whether `party` may see the named graph `graph`: as `preview` for `odrl:read`,
    /// and no prohibition applies to another action that shows the graph.
    #[wasm_bindgen(js_name = previewGraph)]
    pub fn preview_graph(&self, graph: &str, party: &str) -> Decision {
        self.preview.decide_graph(graph, party).into()
    }
}

impl Policy {
    fn with_document(&self, request: &Request) -> sparq_policy::Request {
        let stated = self.asset_memberships.iter().cloned();
        request.0.clone().with_asset_memberships(stated)
    }
}

/// The four status types of `sparq-policy` have the same variants.
macro_rules! state {
    ($kind:ident, $status:expr) => {
        match $status {
            $kind::NotConstrained => None,
            $kind::Satisfied => Some("satisfied"),
            $kind::Unprovable => Some("unknown"),
            $kind::DefinitelyUnsatisfied => Some("unsatisfied"),
        }
    };
}

fn audit_rule(kind: &str, rule: &Rule, request: &sparq_policy::Request) -> serde_json::Value {
    let duties: Vec<_> = rule
        .duties
        .iter()
        .map(|d| json!({"action": d.action.0, "discharged": sparq_policy::duty_discharged(d, request)}))
        .collect();
    json!({
        "kind": kind,
        "id": rule.id,
        "purpose": state!(PurposeMatch, sparq_policy::purpose_status(rule, request)),
        "recipient": state!(RecipientMatch, sparq_policy::recipient_status(rule, request)),
        "dateTime": state!(DateTimeMatch, sparq_policy::datetime_status(rule, request)),
        "spatial": state!(SpatialMatch, sparq_policy::spatial_status(rule, request)),
        "compound": rule.logical_constraints.len(),
        "duties": duties,
    })
}

/// An access request: who wants to do what, to what, and the evidence they bring.
#[wasm_bindgen]
pub struct Request(sparq_policy::Request);

#[wasm_bindgen]
impl Request {
    /// A request to do `action`, an action IRI such as `http://www.w3.org/ns/odrl/2/read`.
    #[wasm_bindgen(constructor)]
    pub fn new(action: &str) -> Request {
        Request(sparq_policy::Request::new(action))
    }

    /// Sets the asset IRI the action is on.
    pub fn on(&mut self, target: &str) {
        self.update(|r| r.on(target));
    }

    /// Sets the requesting party's IRI.
    pub fn by(&mut self, party: &str) {
        self.update(|r| r.by(party));
    }

    /// States a value for a constraint's left operand (an IRI such as
    /// `http://www.w3.org/ns/odrl/2/purpose`). `kind` says what `value` is: `"iri"`, `"string"`,
    /// `"number"` or `"dateTime"`. Throws on any other kind, and on a number that is not one.
    pub fn with(&mut self, left_operand: &str, kind: &str, value: &str) -> Result<(), JsError> {
        let value = evidence(kind, value).map_err(|e| JsError::new(&e))?;
        self.update(|r| r.with(left_operand, value));
        Ok(())
    }

    /// States that a duty, named by its action IRI, has been carried out.
    pub fn discharge(&mut self, duty_action: &str) {
        self.update(|r| r.discharge(duty_action));
    }

    /// States that `party` is a member of the party collection `collection`.
    #[wasm_bindgen(js_name = partyMembership)]
    pub fn party_membership(&mut self, party: &str, collection: &str) {
        self.update(|r| r.with_party_membership(party, collection));
    }

    /// States that the party is in no party collection. Unless a request states this or a
    /// membership, `evaluate` takes membership in the policy's collections as unknown.
    #[wasm_bindgen(js_name = noPartyMembership)]
    pub fn no_party_membership(&mut self) {
        self.update(|r| r.with_party_memberships::<String, String, _>([]));
    }

    /// States that `asset` is a member of the asset collection `collection`.
    #[wasm_bindgen(js_name = assetMembership)]
    pub fn asset_membership(&mut self, asset: &str, collection: &str) {
        self.update(|r| r.with_asset_membership(asset, collection));
    }

    /// States that one purpose or region falls under a broader one.
    pub fn subsumption(&mut self, narrower: &str, broader: &str) {
        self.update(|r| r.with_purpose_subsumption(narrower, broader));
    }
}

impl Request {
    fn update(&mut self, build: impl FnOnce(sparq_policy::Request) -> sparq_policy::Request) {
        self.0 = build(std::mem::take(&mut self.0));
    }
}

fn evidence(kind: &str, value: &str) -> Result<Value, String> {
    match kind {
        "iri" => Ok(Value::Iri(value.into())),
        "string" => Ok(Value::Str(value.into())),
        "dateTime" => Ok(Value::DateTime(value.into())),
        "number" => match value.trim().parse::<f64>() {
            Ok(n) if n.is_finite() => Ok(Value::Num(n)),
            _ => Err(format!("{value:?} is not a number")),
        },
        _ => Err(format!(
            "unknown value kind {kind:?}: use \"iri\", \"string\", \"number\" or \"dateTime\""
        )),
    }
}

/// The outcome: deny unless a permission grants the request.
#[wasm_bindgen(getter_with_clone, inspectable)]
pub struct Decision {
    /// Whether the request is allowed.
    #[wasm_bindgen(readonly)]
    pub allow: bool,
    /// The rules behind the outcome: the granting permission, or the prohibitions that apply.
    #[wasm_bindgen(readonly, js_name = matchedRules)]
    pub matched_rules: Vec<String>,
    /// Why the request was denied. Empty when it is allowed.
    #[wasm_bindgen(readonly, js_name = unmetConstraints)]
    pub unmet_constraints: Vec<String>,
}

impl From<sparq_policy::Decision> for Decision {
    fn from(decision: sparq_policy::Decision) -> Decision {
        Decision {
            allow: decision.allow,
            matched_rules: decision.matched_rules,
            unmet_constraints: decision.unmet_constraints,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_has_the_stated_kind() {
        assert_eq!(evidence("iri", "urn:p"), Ok(Value::Iri("urn:p".into())));
        assert_eq!(evidence("string", "1"), Ok(Value::Str("1".into())));
        assert_eq!(evidence("number", " 1.5 "), Ok(Value::Num(1.5)));
        assert_eq!(
            evidence("dateTime", "2026-06-16T09:00:00Z"),
            Ok(Value::DateTime("2026-06-16T09:00:00Z".into()))
        );
        for (kind, value) in [("number", "many"), ("number", "NaN"), ("integer", "1")] {
            assert!(evidence(kind, value).is_err(), "{kind} {value}");
        }
    }

    #[test]
    fn setters_add_to_one_request() {
        let mut request = Request::new("urn:act");
        request.on("urn:asset");
        request.by("urn:me");
        request.discharge("urn:duty");
        request.update(|r| r.with("urn:left", Value::Num(1.0)));
        let r = request.0;
        assert_eq!(r.action, "urn:act");
        assert_eq!(r.target.as_deref(), Some("urn:asset"));
        assert_eq!(r.party.as_deref(), Some("urn:me"));
        assert!(r.discharged_duties.contains("urn:duty"));
        assert_eq!(r.context["urn:left"], Value::Num(1.0));
    }

    const BOTH: &str = r#"
        @prefix odrl: <http://www.w3.org/ns/odrl/2/> .
        <urn:p> a odrl:Set ; odrl:conflict odrl:invalid ;
            odrl:permission <urn:may> ; odrl:prohibition <urn:no>, <urn:limited> .
        <urn:may> odrl:action odrl:read ; odrl:target <urn:x> .
        <urn:no> odrl:action odrl:read .
        <urn:limited> odrl:action odrl:read ; odrl:assignee <urn:a> .
    "#;

    #[test]
    fn rules_pairs_and_refusal_follow_the_evaluator() {
        let policy = parse(BOTH, "turtle").unwrap();
        let direct = sparq_policy::parse_policy_str(BOTH, "turtle").unwrap();
        assert_eq!(policy.iri(), direct.iri);
        let rows: serde_json::Value = serde_json::from_str(&policy.rules()).unwrap();
        assert_eq!(rows[0]["id"], direct.permissions[0].id);
        assert_eq!(rows[0]["kind"], "permission");
        assert_eq!(rows[0]["target"], "urn:x");
        assert_eq!(rows[1]["assignee"], "urn:a");
        assert_eq!(rows[2]["kind"], "prohibition");
        let pairs: Vec<serde_json::Value> =
            serde_json::from_str(&policy.detect_conflicts()).unwrap();
        let expected = sparq_policy::detect_conflicts(&direct);
        assert_eq!(pairs.len(), expected.len());
        assert_eq!(pairs.len(), 2);
        for (pair, c) in pairs.iter().zip(expected) {
            assert_eq!(pair["permission"], c.permission_id);
            assert_eq!(pair["prohibition"], c.prohibition_id);
            assert_eq!(pair["target"], c.target.unwrap());
            assert_eq!(pair["action"], c.action.unwrap());
        }
        assert_eq!(pairs[0]["overlap"], "possible");
        assert_eq!(pairs[1]["overlap"], "certain");
        let reason = sparq_policy::conflict_admissibility(&direct).unwrap_err();
        assert_eq!(policy.conflict_admissibility(), Some(reason));
    }

    #[test]
    fn three_containment_answers() {
        let broad = parse(
            r#"@prefix odrl: <http://www.w3.org/ns/odrl/2/> .
            <urn:p> odrl:permission [ odrl:action odrl:use ] ."#,
            "turtle",
        )
        .unwrap();
        let empty = parse("", "turtle").unwrap();
        let refused = parse(BOTH, "turtle").unwrap();
        assert_eq!(broad.contains(&empty), "contains");
        assert_eq!(empty.contains(&broad), "notContained");
        assert_eq!(broad.contains(&refused), "unknown");
        assert_eq!(broad.conflict_admissibility(), None);
    }

    #[test]
    fn containment_is_unknown_where_the_documents_place_assets() {
        let policy = |target: &str, more: &str| {
            let doc = format!(
                "@prefix odrl: <http://www.w3.org/ns/odrl/2/> .
                <urn:p> odrl:permission [ odrl:action odrl:read ; odrl:target <{target}> ] . {more}"
            );
            parse(&doc, "turtle").unwrap()
        };
        let member = "<urn:set> a odrl:AssetCollection . <urn:x> odrl:partOf <urn:set> .";
        let (set, with_x) = (policy("urn:set", ""), policy("urn:set", member));
        let read_x = || {
            let mut request = Request::new("http://www.w3.org/ns/odrl/2/read");
            request.on("urn:x");
            request
        };
        // Only the second one allows `urn:x`.
        assert!(!set.evaluate(&read_x()).allow && with_x.evaluate(&read_x()).allow);
        assert_eq!(set.contains(&with_x), "unknown");
        assert_eq!(with_x.contains(&policy("urn:x", "")), "unknown");
        assert_eq!(with_x.contains(&policy("urn:set", member)), "contains");
        assert_eq!(set.contains(&policy("urn:x", "")), "notContained");
        let part = |of: &str| {
            let source = format!("<urn:part> <{PATTERN_PROFILE}sourceGraph> <{of}> .");
            policy("urn:part", &source)
        };
        assert_eq!(part("urn:a").contains(&part("urn:b")), "unknown");
    }

    #[test]
    fn the_document_states_asset_memberships_and_pattern_assets() {
        let doc = |body: &str| {
            let head = "@prefix odrl: <http://www.w3.org/ns/odrl/2/> .
                <urn:p> odrl:permission [ odrl:action odrl:read ] ; odrl:prohibition <urn:no> .
                <urn:no> odrl:action odrl:read ; odrl:target <urn:set> .";
            parse(&format!("{head}{body}"), "turtle").unwrap()
        };
        let read = |asset: &str| {
            let mut request = Request::new("http://www.w3.org/ns/odrl/2/read");
            request.on(asset);
            request
        };
        let stated = doc("<urn:a> odrl:partOf <urn:set> .");
        assert!(!stated.evaluate(&read("urn:a")).allow);
        assert!(stated.evaluate(&read("urn:b")).allow);
        let mut member = read("urn:b");
        member.asset_membership("urn:b", "urn:set");
        assert!(!stated.evaluate(&member).allow);

        assert!(stated.party_collections().is_empty() && !stated.pattern_assets());
        for term in PATTERN_ASSET_TERMS {
            let body = format!("<urn:set> <{PATTERN_PROFILE}{term}> <urn:a> .");
            assert!(doc(&body).pattern_assets(), "{term}");
        }
        let staff = "<urn:staff> a odrl:PartyCollection .";
        assert!(doc(staff).party_collections().is_empty());
        let assigned = doc(&format!("{staff} <urn:no> odrl:assignee <urn:staff> ."));
        assert_eq!(assigned.party_collections(), ["urn:staff"]);

        let mut request = read("urn:set");
        request.by("urn:alice");
        assert!(!assigned.evaluate(&request).allow);
        request.no_party_membership();
        assert!(assigned.evaluate(&request).allow);
        request.party_membership("urn:alice", "urn:staff");
        assert!(!assigned.evaluate(&request).allow);
    }

    #[test]
    fn audit_reports_every_dimension_and_duty() {
        let policy = parse(
            r#"@prefix odrl: <http://www.w3.org/ns/odrl/2/> .
            <urn:p> odrl:permission <urn:may> ; odrl:prohibition <urn:no> .
            <urn:may> odrl:action odrl:read ; odrl:duty [ odrl:action odrl:inform ] ;
                odrl:constraint
                    [ odrl:leftOperand odrl:purpose ; odrl:operator odrl:eq ; odrl:rightOperand <urn:research> ] ,
                    [ odrl:leftOperand odrl:recipient ; odrl:operator odrl:eq ; odrl:rightOperand <urn:staff> ] ,
                    [ odrl:leftOperand odrl:spatial ; odrl:operator odrl:eq ; odrl:rightOperand <urn:EU> ] .
            <urn:no> odrl:action odrl:read ; odrl:assignee <urn:mallory> ; odrl:constraint
                [ odrl:leftOperand odrl:dateTime ; odrl:operator odrl:lt ;
                  odrl:rightOperand "2026-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTime> ] ,
                [ odrl:or [ odrl:leftOperand odrl:count ; odrl:operator odrl:gt ; odrl:rightOperand 3 ] ,
                          [ odrl:leftOperand odrl:count ; odrl:operator odrl:lt ; odrl:rightOperand 1 ] ] ."#,
            "turtle",
        )
        .unwrap();
        let audit = |request: &Request| -> serde_json::Value {
            serde_json::from_str(&policy.audit(request)).unwrap()
        };
        let odrl = |name: &str| format!("http://www.w3.org/ns/odrl/2/{name}");
        let mut request = Request::new(&odrl("read"));
        request.by("urn:mallory");
        let bare = audit(&request);
        assert_eq!(bare["prohibition"], "unknown");
        assert_eq!(
            bare["rules"][0],
            json!({
                "kind": "permission", "id": "urn:may", "purpose": "unknown",
                "recipient": "unsatisfied", "dateTime": null, "spatial": "unknown", "compound": 0,
                "duties": [{"action": odrl("inform"), "discharged": false}],
            })
        );
        assert_eq!(bare["rules"][1]["kind"], "prohibition");
        assert_eq!(bare["rules"][1]["dateTime"], "unknown");
        assert_eq!(bare["rules"][1]["compound"], 1);

        request.party_membership("urn:mallory", "urn:staff");
        request.subsumption("urn:trial", "urn:research");
        request.discharge(&odrl("inform"));
        let evidence = [
            ("purpose", Value::Iri("urn:trial".into())),
            ("spatial", Value::Iri("urn:US".into())),
            ("dateTime", Value::DateTime("2025-01-01T00:00:00Z".into())),
            ("count", Value::Num(5.0)),
        ];
        for (dimension, value) in evidence {
            request.update(|r| r.with(odrl(dimension), value));
        }
        let full = audit(&request);
        assert_eq!(full["prohibition"], "applies");
        assert_eq!(full["rules"][0]["purpose"], "satisfied");
        assert_eq!(full["rules"][0]["recipient"], "satisfied");
        assert_eq!(full["rules"][0]["spatial"], "unsatisfied");
        assert_eq!(full["rules"][0]["duties"][0]["discharged"], true);
        assert_eq!(full["rules"][1]["dateTime"], "satisfied");

        request.by("urn:alice");
        assert_eq!(audit(&request)["prohibition"], "doesNotApply");
    }

    #[test]
    fn refuses_oversized_inputs_before_comparing_rules() {
        assert!(parse(&" ".repeat(262_145), "turtle").is_err());
        assert!(parse("", &"x".repeat(65)).err().unwrap().contains("Format"));
        let head = "@prefix odrl: <http://www.w3.org/ns/odrl/2/> .";
        let many = "<urn:p> odrl:permission [ odrl:action odrl:read ] .".repeat(97);
        assert!(parse(&format!("{head}{many}"), "turtle")
            .err()
            .unwrap()
            .contains("rules"));
        let term = "a".repeat(4096);
        let long = format!("{head}<urn:p> odrl:permission [ odrl:action <urn:{term}> ] .");
        assert!(parse(&long, "turtle").err().unwrap().contains("action"));
    }
}
