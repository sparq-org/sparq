//! The [`sparq_policy`] ODRL evaluator for JavaScript: parse a policy, build a request, get the
//! fail-closed decision. This crate only carries values across the boundary; every rule about what
//! a policy means is in `sparq-policy`.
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
use sparq_policy::{Containment, Overlap, PolicyPreview, Value, MAX_PREVIEW_BYTES};
use wasm_bindgen::prelude::*;

const MAX_FORMAT_BYTES: usize = 64;
const MAX_QUERY_BYTES: usize = 64 * 1024;

fn parse(rdf: &str, format: &str) -> Result<Policy, String> {
    if format.len() > MAX_FORMAT_BYTES {
        return Err(format!("Format exceeds {MAX_FORMAT_BYTES} bytes"));
    }
    // A longer text is refused below without a parse.
    if rdf.len() <= MAX_PREVIEW_BYTES {
        sparq_core::untrusted::check_untrusted(rdf.as_bytes(), format, None)?;
    }
    PolicyPreview::parse(rdf, format)
        .map(Policy)
        .map_err(|e| e.to_string())
}

/// Apply the desktop preview's default-graph semantics to a query on an already filtered store.
/// Throws if the query exceeds 64 KiB or the rewrite fails.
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
pub struct Policy(PolicyPreview);

#[wasm_bindgen]
impl Policy {
    /// Parses an ODRL policy from an RDF document. `format` is `"turtle"`, `"ntriples"`,
    /// `"nquads"` or `"trig"`. Named graphs are folded into the default graph. Throws on
    /// invalid RDF, ambiguous or malformed policies, or exceeded limits. Limits include
    /// 256 KiB of RDF, 64 bytes for `format`, 96 rules and 4096 bytes per rule ID, action
    /// or target. A policy without rules denies everything.
    #[wasm_bindgen(constructor)]
    pub fn new(rdf: &str, format: &str) -> Result<Policy, JsError> {
        parse(rdf, format).map_err(|e| JsError::new(&e))
    }

    /// The IRI to which a new rule can be attached, if the policy has one.
    #[wasm_bindgen(getter)]
    pub fn iri(&self) -> Option<String> {
        self.0.policy().iri.clone()
    }

    /// Rule summaries as JSON. The rule ids also identify the two sides of a conflict.
    pub fn rules(&self) -> String {
        let mut rows = Vec::new();
        for (kind, rules) in [
            ("permission", &self.0.policy().permissions),
            ("prohibition", &self.0.policy().prohibitions),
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
        let conflicts = sparq_policy::detect_conflicts(self.0.policy())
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
        sparq_policy::conflict_admissibility(self.0.policy()).err()
    }

    /// Returns `"contains"` if this policy allows everything the other allows, `"notContained"`
    /// if it does not, or `"unknown"` if the comparison is inconclusive.
    pub fn contains(&self, other: &Policy) -> String {
        match sparq_policy::contains(self.0.policy(), other.0.policy()) {
            Containment::Contains => "contains",
            Containment::NotContained => "notContained",
            Containment::Unknown => "unknown",
        }
        .into()
    }

    /// Evaluates `request` against this policy.
    pub fn evaluate(&self, request: &Request) -> Decision {
        sparq_policy::evaluate(self.0.policy(), &request.0).into()
    }

    /// Decides `action` on `target` for `party` using the stated asset memberships.
    /// Denies if the result depends on party membership, the policy names more than four
    /// party collections or the graph mentions a pattern asset.
    pub fn preview(&self, action: &str, target: &str, party: &str) -> Decision {
        self.0.decide(action, target, party).into()
    }

    /// Decides whether `party` may see the named graph `graph`: as `preview` for `odrl:read`,
    /// with additional checks for prohibitions on display, present, print and play.
    /// Always denies graph names ending in `.acl` or `.acr`.
    #[wasm_bindgen(js_name = previewGraph)]
    pub fn preview_graph(&self, graph: &str, party: &str) -> Decision {
        self.0.decide_graph(graph, party).into()
    }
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
    /// `"number"` or `"dateTime"`. Throws on unknown kinds or numbers that do not parse
    /// as finite `f64` values. Replaces any earlier value for the same operand.
    pub fn with(&mut self, left_operand: &str, kind: &str, value: &str) -> Result<(), JsError> {
        let value = evidence(kind, value).map_err(|e| JsError::new(&e))?;
        self.update(|r| r.with(left_operand, value));
        Ok(())
    }

    /// States that a duty, named by its action IRI, has been carried out.
    pub fn discharge(&mut self, duty_action: &str) {
        self.update(|r| r.discharge(duty_action));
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
    /// IDs of matched rules. A denial can have no IDs, even for a graph preview
    /// blocked by a prohibition on another action.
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
