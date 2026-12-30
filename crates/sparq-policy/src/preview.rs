//! Decisions for an interactive policy preview: what a policy document says about one party,
//! action and asset, with only the evidence that the document itself gives.

use crate::eval::{decide, matched_prohibition, Decision, Request};
use crate::parse::{parse_policy, target_memberships};
use crate::validate::ValidatedPolicy;
use sparq_core::dict::NO_ID;
use sparq_core::Graph;
use std::collections::BTreeSet;
use std::fmt;

/// The largest policy document a preview reads, in bytes.
pub const MAX_PREVIEW_BYTES: usize = 256 * 1024;
/// The most rules a preview reads. Conflict analysis compares every permission to every
/// prohibition.
pub const MAX_PREVIEW_RULES: usize = 96;
/// The longest term a previewed rule may have, in bytes.
pub const MAX_PREVIEW_TERM_BYTES: usize = 4096;
/// The most party collections for which every possible membership is decided.
const MAX_PARTY_COLLECTIONS: usize = 4;

const ODRL_READ: &str = "http://www.w3.org/ns/odrl/2/read";
/// The other actions that count as reading a graph: enforcement (`sparq-solid`'s
/// `READ_ACTIONS`) hides a graph where any of them is prohibited.
const OTHER_READ_ACTIONS: [&str; 4] = [
    "http://www.w3.org/ns/odrl/2/display",
    "http://www.w3.org/ns/odrl/2/present",
    "http://www.w3.org/ns/odrl/2/print",
    "http://www.w3.org/ns/odrl/2/play",
];

/// The IRIs that make a node a pattern asset, a target that is part of a graph.
const PATTERN_ASSET_TERMS: [&str; 3] = [
    "https://sparq.dev/ns/odrl-pattern-profile#PatternAsset",
    "https://sparq.dev/ns/odrl-pattern-profile#sourceGraph",
    "https://sparq.dev/ns/odrl-pattern-profile#pattern",
];

/// Why a document cannot be previewed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PreviewError {
    /// The document exceeds a limit of the preview. It may still be a valid policy.
    TooLarge(String),
    /// The document does not parse, or its policy is refused as ambiguous or malformed.
    Invalid(String),
}

impl fmt::Display for PreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PreviewError::TooLarge(limit) => write!(f, "Policy too large to preview: {limit}"),
            PreviewError::Invalid(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for PreviewError {}

/// A policy with the collection memberships its document states.
///
/// ```
/// use sparq_policy::PolicyPreview;
/// let preview = PolicyPreview::parse(
///     "@prefix odrl: <http://www.w3.org/ns/odrl/2/> .
///      <urn:p> odrl:permission [ odrl:action odrl:read ; odrl:target <urn:notes> ] .
///      <urn:notes> a odrl:AssetCollection . <urn:n1> odrl:partOf <urn:notes> .",
///     "turtle",
/// )?;
/// let read = "http://www.w3.org/ns/odrl/2/read";
/// assert!(preview.decide(read, "urn:n1", "urn:alice").allow);
/// assert!(!preview.decide(read, "urn:n2", "urn:alice").allow);
/// # Ok::<(), sparq_policy::PreviewError>(())
/// ```
#[derive(Debug, Clone)]
pub struct PolicyPreview {
    policy: ValidatedPolicy,
    memberships: BTreeSet<(String, String)>,
    pattern_assets: bool,
}

impl PolicyPreview {
    /// Parse the policy that `rdf` states, in an RDF `format` such as `"turtle"`.
    ///
    /// # Errors
    ///
    /// [`PreviewError::TooLarge`] above one of the limits of this module, and
    /// [`PreviewError::Invalid`] where [`crate::parse_policy_str`] fails.
    pub fn parse(rdf: &str, format: &str) -> Result<PolicyPreview, PreviewError> {
        if rdf.len() > MAX_PREVIEW_BYTES {
            return Err(PreviewError::TooLarge(format!(
                "it exceeds {MAX_PREVIEW_BYTES} bytes"
            )));
        }
        let graph = Graph::load_str(rdf, format).map_err(PreviewError::Invalid)?;
        let policy = parse_policy(&graph).map_err(PreviewError::Invalid)?;
        let memberships = target_memberships(&policy, &graph).map_err(PreviewError::Invalid)?;
        let rules = policy.permissions.iter().chain(&policy.prohibitions);
        if rules.clone().count() > MAX_PREVIEW_RULES {
            return Err(PreviewError::TooLarge(format!(
                "it exceeds {MAX_PREVIEW_RULES} rules"
            )));
        }
        for rule in rules {
            let terms = [Some(&rule.id), Some(&rule.action.0), rule.target.as_ref()];
            if terms
                .into_iter()
                .flatten()
                .any(|t| t.len() > MAX_PREVIEW_TERM_BYTES)
            {
                return Err(PreviewError::TooLarge(format!(
                    "a rule id, action or target exceeds {MAX_PREVIEW_TERM_BYTES} bytes"
                )));
            }
        }
        Ok(PolicyPreview {
            policy,
            memberships,
            pattern_assets: PATTERN_ASSET_TERMS
                .iter()
                .any(|iri| graph.dict().lookup_iri(iri) != NO_ID),
        })
    }

    /// The parsed policy.
    pub fn policy(&self) -> &ValidatedPolicy {
        &self.policy
    }

    /// Decide whether `party` may do `action` on `target` with [`decide`].
    ///
    /// The request carries the asset memberships that the document states. Party
    /// memberships are not evidence about who makes a request, so where the policy names
    /// party collections, the result is an allow only if every membership that `party`
    /// could have gives one. The decision is about the whole asset: a document that defines
    /// a target as part of a graph (`sparq:PatternAsset`) allows nothing here.
    pub fn decide(&self, action: &str, target: &str, party: &str) -> Decision {
        if self.pattern_assets {
            return Decision::deny(
                Vec::new(),
                vec![
                    "the policy has rules for part of a graph (sparq:PatternAsset), and this \
                      preview decides about whole graphs only"
                        .to_owned(),
                ],
            );
        }
        let collections = &self.policy.party_collections;
        if collections.len() > MAX_PARTY_COLLECTIONS {
            return Decision::deny(
                Vec::new(),
                vec![format!(
                    "the policy names more than {MAX_PARTY_COLLECTIONS} party collections"
                )],
            );
        }
        let (allows, denials): (Vec<_>, Vec<_>) = self
            .requests(action, target, party)
            .map(|request| decide(&self.policy, &request))
            .partition(|decision| decision.allow);
        match (allows.into_iter().next(), denials.into_iter().next()) {
            (Some(allow), None) => allow,
            (None, Some(denial)) => denial,
            (Some(_), Some(mut denial)) => {
                let names: Vec<&str> = collections.iter().map(String::as_str).collect();
                denial.unmet_constraints.push(format!(
                    "the result depends on whether the party belongs to <{}>, which is unknown",
                    names.join(">, <")
                ));
                denial
            }
            (None, None) => Decision::deny(Vec::new(), Vec::new()),
        }
    }

    /// Decide whether `party` may see the named graph `graph`.
    ///
    /// Beyond an allow of [`PolicyPreview::decide`] for `odrl:read`, no prohibition may apply
    /// to another action that shows the graph (display, present, print or play). A policy
    /// never grants an access-control document (`.acl` or `.acr`).
    pub fn decide_graph(&self, graph: &str, party: &str) -> Decision {
        if graph.ends_with(".acl") || graph.ends_with(".acr") {
            return Decision::deny(
                Vec::new(),
                vec!["a policy does not grant an access-control document".to_owned()],
            );
        }
        let read = self.decide(ODRL_READ, graph, party);
        if !read.allow {
            return read;
        }
        let prohibition = OTHER_READ_ACTIONS.iter().find_map(|action| {
            self.requests(action, graph, party)
                .find_map(|request| matched_prohibition(&self.policy, &request))
                .map(|rule| (action, rule))
        });
        match prohibition {
            None => read,
            Some((action, rule)) => Decision::deny(
                Vec::new(),
                vec![format!(
                    "rule {} prohibits <{action}>, which also shows the graph",
                    rule.id
                )],
            ),
        }
    }

    /// The request with every party membership that `party` could have, none first.
    fn requests<'a>(
        &'a self,
        action: &str,
        target: &str,
        party: &'a str,
    ) -> impl Iterator<Item = Request> + 'a {
        let collections = &self.policy.party_collections;
        let request = Request::new(action)
            .on(target)
            .by(party)
            .with_asset_memberships(self.memberships.iter().cloned());
        (0u32..1 << collections.len()).map(move |mask| {
            let member_of = collections
                .iter()
                .enumerate()
                .filter(move |(i, _)| mask & (1 << i) != 0)
                .map(|(_, c)| (party, c.as_str()));
            request.clone().with_party_memberships(member_of)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ: &str = "http://www.w3.org/ns/odrl/2/read";
    const ANYONE: &str = "<urn:p> odrl:permission [ odrl:action odrl:read ] .";

    fn parse(body: &str) -> Result<PolicyPreview, PreviewError> {
        let doc = format!(
            "@prefix odrl: <http://www.w3.org/ns/odrl/2/> .
             @prefix sparq: <https://sparq.dev/ns/odrl-pattern-profile#> . {body}"
        );
        PolicyPreview::parse(&doc, "turtle")
    }

    fn read(body: &str, target: &str) -> Decision {
        parse(body).unwrap().decide(READ, target, "urn:alice")
    }

    #[test]
    fn asset_memberships_come_from_the_document() {
        let kind = "<urn:set> a odrl:AssetCollection . <urn:a> odrl:partOf <urn:set> .";
        let allow = format!(
            "<urn:p> odrl:permission [ odrl:action odrl:read ; odrl:target <urn:set> ] . {kind}"
        );
        assert!(read(&allow, "urn:a").allow);
        assert!(!read(&allow, "urn:b").allow);
        let deny = format!(
            "{ANYONE} <urn:p> odrl:prohibition [ odrl:action odrl:read ; odrl:target <urn:set> ] . {kind}"
        );
        assert!(!read(&deny, "urn:a").allow);
        assert!(read(&deny, "urn:b").allow);
    }

    #[test]
    fn a_result_that_depends_on_a_party_collection_is_a_deny() {
        for rule in [
            "<urn:p> odrl:permission [ odrl:action odrl:read ; odrl:assignee <urn:staff> ] .".to_owned(),
            format!("{ANYONE} <urn:p> odrl:prohibition [ odrl:action odrl:read ; odrl:assignee <urn:staff> ] ."),
        ] {
            for stated in ["", "<urn:alice> odrl:partOf <urn:staff> ."] {
                let doc = format!("{rule} <urn:staff> a odrl:PartyCollection . {stated}");
                let d = read(&doc, "urn:a");
                assert!(!d.allow && d.permit.is_none(), "{doc}");
                assert!(d.unmet_constraints.iter().any(|c| c.contains("<urn:staff>")), "{d:?}");
            }
        }
        let unrelated = format!("{ANYONE} <urn:staff> a odrl:PartyCollection .");
        assert!(read(&unrelated, "urn:a").allow);
        let many: String = (0..5)
            .map(|i| format!("<urn:c{i}> a odrl:PartyCollection ."))
            .collect();
        assert!(!read(&format!("{ANYONE} {many}"), "urn:a").allow);
    }

    #[test]
    fn a_prohibition_on_any_way_of_reading_hides_the_graph() {
        let shows = |body: &str, graph: &str| parse(body).unwrap().decide_graph(graph, "urn:alice");
        assert!(shows(ANYONE, "urn:a").allow);
        let staff = "odrl:assignee <urn:staff>";
        let set = "<urn:staff> a odrl:PartyCollection .";
        for action in ["read", "display", "present", "print", "play"] {
            let rule = format!("{ANYONE} <urn:p> odrl:prohibition [ odrl:action odrl:{action} ; odrl:target <urn:a>");
            for doc in [format!("{rule} ] ."), format!("{rule} ; {staff} ] . {set}")] {
                let hidden = shows(&doc, "urn:a");
                assert!(!hidden.allow && hidden.permit.is_none(), "{doc}");
                assert!(shows(&doc, "urn:b").allow, "{doc}");
            }
        }
        let print = format!("{ANYONE} <urn:p> odrl:prohibition [ odrl:action odrl:print ] .");
        assert!(shows(&print, "urn:a").unmet_constraints[0].contains("print"));
        let modify = format!("{ANYONE} <urn:p> odrl:prohibition [ odrl:action odrl:modify ] .");
        assert!(shows(&modify, "urn:a").allow);
        for graph in ["urn:a.acl", "urn:a.acr"] {
            assert!(!shows(ANYONE, graph).allow);
        }
    }

    #[test]
    fn a_policy_for_part_of_a_graph_allows_nothing() {
        for asset in [
            "<urn:ph> a sparq:PatternAsset ; sparq:sourceGraph <urn:a> ; sparq:pattern [ sparq:predicate <urn:phone> ] .",
            "<urn:ph> sparq:sourceGraph <urn:a> .",
            "<urn:ph> sparq:pattern [ sparq:predicate <urn:phone> ] .",
        ] {
            let doc = format!(
                "{ANYONE} <urn:p> odrl:prohibition [ odrl:action odrl:read ; odrl:target <urn:ph> ] . {asset}"
            );
            let preview = parse(&doc).unwrap();
            let d = preview.decide(READ, "urn:a", "urn:alice");
            assert!(!d.allow && d.unmet_constraints[0].contains("PatternAsset"), "{asset}");
        }
        assert!(read(ANYONE, "urn:a").allow);
    }

    #[test]
    fn limits_and_broken_documents_are_told_apart() {
        let large = |body: &str| match parse(body) {
            Err(PreviewError::TooLarge(why)) => why,
            other => panic!("{other:?}"),
        };
        assert!(large(&" ".repeat(MAX_PREVIEW_BYTES)).contains("bytes"));
        assert!(large(&ANYONE.repeat(MAX_PREVIEW_RULES + 1)).contains("rules"));
        let iri = "a".repeat(MAX_PREVIEW_TERM_BYTES);
        let long = format!("<urn:p> odrl:permission [ odrl:action <urn:{iri}> ] .");
        assert!(large(&long).contains("action"));
        assert_eq!(
            parse(&ANYONE.repeat(MAX_PREVIEW_RULES))
                .unwrap()
                .policy()
                .permissions
                .len(),
            96
        );
        assert!(matches!(parse("<urn:x>"), Err(PreviewError::Invalid(_))));
    }
}
