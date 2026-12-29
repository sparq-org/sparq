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

use sparq_policy::{ValidatedPolicy, Value};
use wasm_bindgen::prelude::*;

/// A parsed ODRL policy.
#[wasm_bindgen]
pub struct Policy(ValidatedPolicy);

#[wasm_bindgen]
impl Policy {
    /// Parses an ODRL policy from an RDF document. `format` is `"turtle"`, `"ntriples"`,
    /// `"nquads"` or `"trig"`. Throws if the RDF does not parse or the policy is refused as
    /// ambiguous or malformed. A document without ODRL rules is a policy that denies everything.
    #[wasm_bindgen(constructor)]
    pub fn new(rdf: &str, format: &str) -> Result<Policy, JsError> {
        sparq_policy::parse_policy_str(rdf, format)
            .map(Policy)
            .map_err(|e| JsError::new(&e))
    }

    /// Evaluates `request` against this policy.
    pub fn evaluate(&self, request: &Request) -> Decision {
        let decision = sparq_policy::evaluate(&self.0, &request.0);
        Decision {
            allow: decision.allow,
            matched_rules: decision.matched_rules,
            unmet_constraints: decision.unmet_constraints,
        }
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
}
