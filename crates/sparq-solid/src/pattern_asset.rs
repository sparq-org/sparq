//! Pattern assets: an ODRL target that is part of a named graph (issue #2730).
//!
//! ```turtle
//! @prefix odrl:  <http://www.w3.org/ns/odrl/2/> .
//! @prefix sparq: <https://sparq.dev/ns/odrl-pattern-profile#> .
//!
//! <urn:ex:phones> a sparq:PatternAsset ;
//!     sparq:sourceGraph <https://pod.ex/contacts> ;
//!     sparq:pattern [ sparq:predicate <https://ex.dev/ns#phone> ] .
//!
//! <urn:ex:policy> a odrl:Set ;
//!     odrl:prohibition [ odrl:action odrl:read ; odrl:target <urn:ex:phones> ] .
//! ```
//!
//! The asset denotes the triples of `sparq:sourceGraph` that match at least one
//! `sparq:pattern`. A pattern names any of `sparq:subject`, `sparq:predicate` and
//! `sparq:object`; a component it leaves out matches anything.
//! [`crate::PodStore::attach_odrl_policy_graph`] reads the assets from the policy document
//! and evaluates the rules targeting them for each request.
//!
//! # Refusals
//!
//! A malformed asset refuses the whole document, and nothing is attached. Skipping only the
//! rule would be safe for a permission but would drop a prohibition, and reading a broken
//! pattern as a broader one would do the reverse. An asset is malformed when:
//!
//! - it is not an IRI, or is not typed `sparq:PatternAsset`;
//! - it does not have exactly one `sparq:sourceGraph`, that being an IRI of an ordinary
//!   graph: not an access-control document, a reserved graph or another pattern asset;
//! - it has no `sparq:pattern`;
//! - a pattern has no component (target the graph itself instead), a component given twice, a
//!   component that is not a concrete term in that position (a blank node names nothing
//!   outside its document), or any other property (a misspelt component would otherwise
//!   widen the pattern).
//!
//! So is a document that names an asset in any ODRL statement but the `odrl:target` of a
//! permission or prohibition and `odrl:partOf`, and one with a rule that states several
//! targets, actions or assignees: write one rule for each.

use crate::odrl_enforce::OdrlEnforcement;
use crate::pattern_scope::ScopePattern;
use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// The namespace of the pattern-asset vocabulary.
pub const PATTERN_ASSET_NS: &str = "https://sparq.dev/ns/odrl-pattern-profile#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const COMPONENTS: [&str; 3] = ["subject", "predicate", "object"];

/// One pattern asset: the triples of `source` matching any of `patterns`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PatternAsset {
    pub(crate) iri: String,
    pub(crate) source: String,
    pub(crate) patterns: Vec<ScopePattern>,
}

/// The pattern assets attached policies may target, found by the graph they are part of.
#[derive(Debug, Clone, Default)]
pub(crate) struct PatternAssets {
    by_iri: HashMap<String, Arc<PatternAsset>>,
    by_source: BTreeMap<String, Vec<Arc<PatternAsset>>>,
}

impl PatternAssets {
    /// The assets of `source`.
    pub(crate) fn of(&self, source: &str) -> &[Arc<PatternAsset>] {
        self.by_source.get(source).map_or(&[], Vec::as_slice)
    }

    /// The graphs some asset is part of.
    pub(crate) fn sources(&self) -> impl Iterator<Item = &str> {
        self.by_source.keys().map(String::as_str)
    }

    pub(crate) fn contains(&self, iri: &str) -> bool {
        self.by_iri.contains_key(iri)
    }

    /// Both sets of assets. Refused when they define one IRI differently, or when one's
    /// source graph is an asset of the other: an IRI denotes one thing for every policy.
    pub(crate) fn merged(&self, new: PatternAssets) -> Result<PatternAssets, String> {
        let mut out = self.clone();
        for (iri, asset) in new.by_iri {
            match out.by_iri.get(&iri) {
                Some(known) if known.same_triples(&asset) => {}
                Some(_) => {
                    return Err(format!(
                        "pattern asset <{iri}> is already defined differently"
                    ))
                }
                None => {
                    out.by_source
                        .entry(asset.source.clone())
                        .or_default()
                        .push(Arc::clone(&asset));
                    out.by_iri.insert(iri, asset);
                }
            }
        }
        match out.by_source.keys().find(|s| out.contains(s)) {
            Some(s) => Err(format!(
                "the source graph <{s}> of a pattern asset is itself a pattern asset"
            )),
            None => Ok(out),
        }
    }

    /// Read every pattern asset the policy document `graph` states (its default graph).
    pub(crate) fn parse(graph: &Graph) -> Result<PatternAssets, String> {
        let term = |local: &str| format!("{PATTERN_ASSET_NS}{local}");
        let typed: BTreeSet<Id> = edges(graph, RDF_TYPE)
            .filter(|(_, o)| is_iri(graph, *o, &term("PatternAsset")))
            .map(|(s, _)| s)
            .collect();
        let mut sources: BTreeMap<Id, Vec<Id>> = typed.iter().map(|a| (*a, Vec::new())).collect();
        let mut patterns = sources.clone();
        // An untyped node stating either property is an asset too, and refused below.
        for (into, local) in [(&mut sources, "sourceGraph"), (&mut patterns, "pattern")] {
            for (s, o) in edges(graph, &term(local)) {
                into.entry(s).or_default().push(o);
            }
        }
        let assets: BTreeSet<Id> = sources.keys().chain(patterns.keys()).copied().collect();
        let mut out = PatternAssets::default();
        for a in assets {
            let bad = |why: &str| Err(format!("pattern asset {}: {why}", graph.dict().term(a)));
            let Term::NamedNode(iri) = graph.dict().term(a) else {
                return bad("a pattern asset must be an IRI");
            };
            if !typed.contains(&a) {
                return bad("not typed sparq:PatternAsset");
            }
            let source = match sources.get(&a).map_or(&[][..], Vec::as_slice) {
                [one] => match graph.dict().term(*one) {
                    Term::NamedNode(g) => g.into_string(),
                    _ => return bad("sparq:sourceGraph must be an IRI"),
                },
                other => {
                    return bad(&format!(
                        "exactly one sparq:sourceGraph is needed, not {}",
                        other.len()
                    ))
                }
            };
            if !OdrlEnforcement::governs(&source) {
                return bad("the source graph is an access-control document or a reserved graph");
            }
            let mut parsed = Vec::new();
            for node in patterns.get(&a).into_iter().flatten() {
                match parse_pattern(graph, *node) {
                    Ok(p) => parsed.push(p),
                    Err(why) => return bad(&why),
                }
            }
            if parsed.is_empty() {
                return bad("at least one sparq:pattern is needed");
            }
            let iri = iri.into_string();
            let asset = Arc::new(PatternAsset {
                iri: iri.clone(),
                source,
                patterns: parsed,
            });
            out.by_source
                .entry(asset.source.clone())
                .or_default()
                .push(Arc::clone(&asset));
            out.by_iri.insert(iri, asset);
        }
        out.check_rules(graph)?;
        PatternAssets::default().merged(out)
    }

    /// Refuse a document that names an asset other than as the one `odrl:target` of a
    /// permission or prohibition (or a member of a collection), or whose rules are not each
    /// about one target, one action and one assignee: every statement about an asset must
    /// reach the rule it belongs to, or nothing is attached.
    fn check_rules(&self, graph: &Graph) -> Result<(), String> {
        let term = |id: Id| graph.dict().term(id);
        let odrl = |local: &str| format!("{}{local}", sparq_policy::ODRL_NS);
        let rules: BTreeSet<Id> = ["permission", "prohibition"]
            .iter()
            .flat_map(|kind| edges(graph, &odrl(kind)).map(|(_, rule)| rule))
            .collect();
        for property in ["target", "action", "assignee"] {
            let mut stated = BTreeSet::new();
            for (rule, _) in edges(graph, &odrl(property)) {
                if rules.contains(&rule) && !stated.insert(rule) {
                    return Err(format!(
                        "the rule {} has several odrl:{property}",
                        term(rule)
                    ));
                }
            }
        }
        for [s, p, o] in graph.iter_ids() {
            let Term::NamedNode(property) = term(p) else {
                continue;
            };
            let Some(local) = property.as_str().strip_prefix(sparq_policy::ODRL_NS) else {
                continue;
            };
            let names =
                |id: Id| matches!(term(id), Term::NamedNode(n) if self.contains(n.as_str()));
            let is_target = local == "target" && rules.contains(&s);
            if (names(o) && !is_target) || (names(s) && local != "partOf") {
                return Err(format!(
                    "odrl:{local} names a pattern asset; one can only be the odrl:target of a \
                     permission or prohibition, or odrl:partOf a collection"
                ));
            }
        }
        Ok(())
    }
}

impl PatternAsset {
    /// Whether both denote the same triples of the same graph (pattern order aside).
    fn same_triples(&self, other: &PatternAsset) -> bool {
        self.source == other.source
            && self.patterns.iter().all(|p| other.patterns.contains(p))
            && other.patterns.iter().all(|p| self.patterns.contains(p))
    }
}

type Id = sparq_core::dict::Id;

/// The `(subject, object)` pairs `graph` states for `predicate`.
fn edges<'g>(graph: &'g Graph, predicate: &str) -> impl Iterator<Item = (Id, Id)> + 'g {
    let p = graph.id_of(&Term::NamedNode(NamedNode::new_unchecked(predicate)));
    let scan = p.map(|p| graph.store().scan(&[None, Some(p), None]));
    let pairs: Vec<(Id, Id)> = scan
        .iter()
        .flat_map(|scan| scan.rows.iter().map(|row| scan.to_spo(row)))
        .map(|[s, _, o]| (s, o))
        .collect();
    pairs.into_iter()
}

fn is_iri(graph: &Graph, id: Id, iri: &str) -> bool {
    matches!(graph.dict().term(id), Term::NamedNode(n) if n.as_str() == iri)
}

fn parse_pattern(graph: &Graph, node: Id) -> Result<ScopePattern, String> {
    let scan = graph.store().scan(&[Some(node), None, None]);
    let mut found: [Option<Term>; 3] = [None, None, None];
    for row in scan.rows.iter() {
        let [_, p, o] = scan.to_spo(row);
        let property = graph.dict().term(p);
        let at = match &property {
            Term::NamedNode(p) => p
                .as_str()
                .strip_prefix(PATTERN_ASSET_NS)
                .and_then(|local| COMPONENTS.iter().position(|c| *c == local)),
            _ => None,
        };
        let Some(at) = at else {
            return Err(format!("a pattern has the unknown property {property}"));
        };
        let value = graph.dict().term(o);
        let concrete = match &value {
            Term::NamedNode(_) => true,
            Term::Literal(_) => at == 2,
            _ => false,
        };
        if !concrete {
            return Err(format!(
                "{value} is not a concrete term for sparq:{}",
                COMPONENTS[at]
            ));
        }
        if found[at].replace(value).is_some() {
            return Err(format!("a pattern gives sparq:{} twice", COMPONENTS[at]));
        }
    }
    if found.iter().all(Option::is_none) {
        return Err("a pattern has no component; target the graph itself for all of it".to_owned());
    }
    let [s, p, o] = found;
    Ok(ScopePattern::new(s, p, o))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(asset: &str) -> Result<PatternAssets, String> {
        let doc = format!(
            "@prefix sparq: <{PATTERN_ASSET_NS}> .\n@prefix odrl: <{}> .\n{asset}",
            sparq_policy::ODRL_NS
        );
        PatternAssets::parse(&Graph::load_str(&doc, "turtle").unwrap())
    }

    fn body(rest: &str) -> String {
        format!("<urn:a> a sparq:PatternAsset ; {rest} .")
    }

    #[test]
    fn a_well_formed_asset_parses_to_its_patterns() {
        let got = parse(&body(
            "sparq:sourceGraph <https://pod.ex/g> ; \
             sparq:pattern [ sparq:predicate <urn:p> ], [ sparq:subject <urn:s> ; sparq:object \"v\" ]",
        ))
        .unwrap();
        let [asset] = got.of("https://pod.ex/g") else {
            panic!("one asset")
        };
        let iri = |s: &str| Term::NamedNode(NamedNode::new(s).unwrap());
        let v = Term::Literal(oxrdf::Literal::new_simple_literal("v"));
        assert_eq!(asset.iri, "urn:a");
        assert_eq!(asset.patterns.len(), 2);
        assert!(asset
            .patterns
            .contains(&ScopePattern::new(None, Some(iri("urn:p")), None)));
        assert!(asset
            .patterns
            .contains(&ScopePattern::new(Some(iri("urn:s")), None, Some(v))));
    }

    #[test]
    fn a_document_without_assets_has_none() {
        assert_eq!(
            parse("<urn:x> odrl:target <urn:y> .")
                .unwrap()
                .sources()
                .count(),
            0
        );
    }

    #[test]
    fn malformed_assets_are_refused() {
        let g = "sparq:sourceGraph <https://pod.ex/g>";
        let p = "sparq:pattern [ sparq:predicate <urn:p> ]";
        let rule = |r: &str| {
            format!(
                "{} <urn:policy> odrl:prohibition [ {r} ] .",
                body(&format!("{g} ; {p}"))
            )
        };
        assert!(parse(&rule("odrl:target <urn:a> ; odrl:action odrl:read")).is_ok());
        let cases = [
            body(g),
            body(p),
            body(&format!("{g}, <https://pod.ex/h> ; {p}")),
            body(&format!("sparq:sourceGraph \"https://pod.ex/g\" ; {p}")),
            body(&format!("sparq:sourceGraph [] ; {p}")),
            body(&format!("sparq:sourceGraph <https://pod.ex/.acl> ; {p}")),
            body(&format!("sparq:sourceGraph <urn:sparq:auth> ; {p}")),
            body(&format!("sparq:sourceGraph <urn:a> ; {p}")),
            body(&format!("{g} ; sparq:pattern []")),
            body(&format!("{g} ; sparq:pattern \"p\"")),
            body(&format!(
                "{g} ; {p}, [ sparq:predicat <urn:q> ; sparq:subject <urn:s> ]"
            )),
            body(&format!(
                "{g} ; sparq:pattern [ sparq:predicate <urn:p>, <urn:q> ]"
            )),
            body(&format!("{g} ; sparq:pattern [ sparq:predicate \"p\" ]")),
            body(&format!("{g} ; sparq:pattern [ sparq:subject \"s\" ]")),
            body(&format!("{g} ; sparq:pattern [ sparq:object [] ]")),
            // Not typed, and not an IRI.
            format!("<urn:a> {g} ; {p} ."),
            format!("[] a sparq:PatternAsset ; {g} ; {p} ."),
            // One asset part of another.
            format!(
                "{} <urn:b> a sparq:PatternAsset ; sparq:sourceGraph <urn:a> ; {p} .",
                body(&format!("{g} ; {p}"))
            ),
            // A rule about several things, and an asset named where no rule targets it.
            rule("odrl:target <urn:a>, <https://pod.ex/h> ; odrl:action odrl:read"),
            rule("odrl:target <urn:a> ; odrl:action odrl:modify, odrl:read"),
            rule("odrl:target <urn:a> ; odrl:action odrl:read ; odrl:assignee <urn:x>, <urn:y>"),
            rule("odrl:target [ odrl:source <urn:a> ] ; odrl:action odrl:read"),
            format!(
                "{} <urn:policy> odrl:target <urn:a> .",
                rule("odrl:action odrl:read")
            ),
            format!(
                "{} <urn:a> odrl:hasPolicy <urn:policy> .",
                rule("odrl:action odrl:read")
            ),
        ];
        for case in &cases {
            assert!(parse(case).is_err(), "accepted: {case}");
        }
    }

    #[test]
    fn one_iri_denotes_one_asset() {
        let asset = |p: &str| {
            parse(&body(&format!(
                "sparq:sourceGraph <https://pod.ex/g> ; sparq:pattern [ sparq:predicate <{p}> ]"
            )))
            .unwrap()
        };
        let known = asset("urn:p");
        assert_eq!(
            known
                .merged(asset("urn:p"))
                .unwrap()
                .of("https://pod.ex/g")
                .len(),
            1
        );
        assert!(known.merged(asset("urn:q")).is_err());
        let part = "<urn:b> a sparq:PatternAsset ; sparq:sourceGraph <urn:a> ; \
                    sparq:pattern [ sparq:predicate <urn:p> ] .";
        assert!(known.merged(parse(part).unwrap()).is_err());
    }
}
