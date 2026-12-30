//! Differential against a small forward chase. The oracle consumes the generated
//! rules directly, independent of TBox extraction, rewriting and containment.
#![cfg(feature = "experimental")]

use oxrdf::{vocab::rdf, TermRef, Triple};
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;
use sparq_engine::{ask_prepared, query_prepared, PreparedQuery};
use sparq_reason_ql::{
    rewrite, rewrite_production, rewrite_with_data, Basic, DataFacts, Role, TBox,
};
use std::collections::BTreeSet;
use std::fmt::Write;

const PREFIXES: &str = "
    @prefix : <urn:ex:> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
";
const NAMED: usize = 4;

#[derive(Clone, Copy)]
enum Rule {
    Subclass,
    Subrole,
    Inverse,
    Domain,
    Range,
    Generate,
    GenerateFromRole,
}

type Axiom = (Rule, usize, usize);

fn turtle((rule, a, b): Axiom) -> String {
    let some = |r: usize| format!("[ owl:onProperty :p{r} ; owl:someValuesFrom owl:Thing ]");
    match rule {
        Rule::Subclass => format!(":C{a} rdfs:subClassOf :C{b} ."),
        Rule::Subrole => format!(":p{a} rdfs:subPropertyOf :p{b} ."),
        Rule::Inverse => format!(":p{a} owl:inverseOf :p{b} ."),
        Rule::Domain => format!(":p{a} rdfs:domain :C{b} ."),
        Rule::Range => format!(":p{a} rdfs:range :C{b} ."),
        Rule::Generate => format!(":C{a} rdfs:subClassOf {} .", some(b)),
        Rule::GenerateFromRole => format!("{} rdfs:subClassOf {} .", some(a), some(b)),
    }
}

#[derive(Clone, Default)]
struct Instance {
    classes: BTreeSet<(usize, usize)>,
    edges: BTreeSet<(usize, usize, usize)>,
}

impl Instance {
    // A restricted chase needs a fresh successor only for an unsatisfied obligation.
    // Abandon an unfinished run. A partial chase cannot refute a certain answer.
    fn chase(&self, rules: &[Axiom]) -> Option<Self> {
        let mut model = self.clone();
        let mut fresh = NAMED;
        for _ in 0..12 {
            let old = model.clone();
            let individuals = fresh;
            for &(rule, a, b) in rules {
                match rule {
                    Rule::Subclass => {
                        for &(c, x) in &old.classes {
                            if c == a {
                                model.classes.insert((b, x));
                            }
                        }
                    }
                    Rule::Generate | Rule::GenerateFromRole => {
                        for x in 0..individuals {
                            let trigger = if matches!(rule, Rule::Generate) {
                                old.classes.contains(&(a, x))
                            } else {
                                old.edges.iter().any(|&(p, s, _)| p == a && s == x)
                            };
                            if trigger && !model.edges.iter().any(|&(p, s, _)| p == b && s == x) {
                                model.edges.insert((b, x, fresh));
                                fresh += 1;
                                if fresh > 32 {
                                    return None;
                                }
                            }
                        }
                    }
                    _ => {
                        for &(p, x, y) in &old.edges {
                            match rule {
                                Rule::Subrole if p == a => {
                                    model.edges.insert((b, x, y));
                                }
                                Rule::Inverse if p == a => {
                                    model.edges.insert((b, y, x));
                                }
                                Rule::Inverse if p == b => {
                                    model.edges.insert((a, y, x));
                                }
                                Rule::Domain if p == a => {
                                    model.classes.insert((b, x));
                                }
                                Rule::Range if p == a => {
                                    model.classes.insert((b, y));
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            if old.classes == model.classes && old.edges == model.edges {
                return Some(model);
            }
        }
        None
    }

    fn document(&self) -> String {
        let node = |x| {
            if x < NAMED {
                format!(":i{x}")
            } else {
                format!(":w{x}")
            }
        };
        let mut doc = PREFIXES.to_string();
        for &(c, x) in &self.classes {
            writeln!(doc, "{} a :C{c} .", node(x)).unwrap();
        }
        for &(p, x, y) in &self.edges {
            writeln!(doc, "{} :p{p} {} .", node(x), node(y)).unwrap();
        }
        doc
    }
}

struct Unknown;
impl DataFacts for Unknown {}

struct Assertions(Vec<Triple>);

impl Assertions {
    fn pairs(&self, role: &Role) -> BTreeSet<(String, String)> {
        self.0
            .iter()
            .filter(|t| t.predicate.as_str() == role.iri)
            .map(|t| {
                let (s, o) = (t.subject.to_string(), t.object.to_string());
                if role.inverse {
                    (o, s)
                } else {
                    (s, o)
                }
            })
            .collect()
    }

    fn members(&self, basic: &Basic) -> BTreeSet<String> {
        match basic {
            Basic::Class(c) => self
                .0
                .iter()
                .filter(|t| {
                    t.predicate == rdf::TYPE
                        && matches!(&t.object, oxrdf::Term::NamedNode(n) if n.as_str() == c)
                })
                .map(|t| t.subject.to_string())
                .collect(),
            Basic::Exists(r) => self.pairs(r).into_iter().map(|(x, _)| x).collect(),
        }
    }
}

impl DataFacts for Assertions {
    fn may_match(&self, s: Option<TermRef<'_>>, p: &str, o: Option<TermRef<'_>>) -> bool {
        self.0.iter().any(|t| {
            t.predicate.as_str() == p
                && s.is_none_or(|v| v == TermRef::from(t.subject.as_ref()))
                && o.is_none_or(|v| v == t.object.as_ref())
        })
    }

    fn concept_included(&self, sub: &Basic, sup: &Basic) -> bool {
        self.members(sub).is_subset(&self.members(sup))
    }

    fn role_included(&self, sub: &Role, sup: &Role) -> bool {
        self.pairs(sub).is_subset(&self.pairs(sup))
    }

    fn is_consistent(&self) -> bool {
        true // All generated rules are positive.
    }
}

fn answers(graph: &Graph, query: &Query, chased: bool) -> Vec<Vec<String>> {
    let prepared = PreparedQuery::from(query.clone());
    if matches!(query, Query::Ask { .. }) {
        return vec![vec![ask_prepared(graph, &prepared).unwrap().to_string()]];
    }
    let mut rows: Vec<Vec<_>> = query_prepared(graph, &prepared)
        .unwrap()
        .rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|t| t.expect("unbound answer").to_string())
                .collect()
        })
        .collect();
    if chased {
        rows.retain(|r| r.iter().all(|x| !x.starts_with("<urn:ex:w")));
    }
    rows.sort();
    if chased {
        rows.dedup();
    }
    rows
}

#[test]
fn random_rewrites_match_the_completed_chase_and_snapshot_pruning_preserves_rows() {
    use Rule::*;
    let mut seed = 0x51ad_8173_4e29_706bu64;
    let mut pick = |n| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut completed = 0;
    let mut absent = 0;
    let mut included = 0;
    let mut new_answers = 0;
    for case in 0..120 {
        let mut rules = vec![(Generate, 0, 0)];
        for _ in 0..1 + pick(5) {
            let rule = [
                Subclass,
                Subrole,
                Inverse,
                Domain,
                Range,
                Generate,
                GenerateFromRole,
            ][pick(7)];
            rules.push((rule, pick(3), pick(3)));
        }
        let mut data = Instance::default();
        data.classes.insert((0, 0));
        for _ in 0..pick(7) {
            data.classes.insert((pick(3), pick(NAMED)));
        }
        for _ in 0..pick(7) {
            data.edges.insert((pick(3), pick(NAMED), pick(NAMED)));
        }
        let Some(model) = data.chase(&rules) else {
            continue;
        };
        completed += 1;
        let mut doc = data.document();
        for &rule in &rules {
            writeln!(doc, "{}", turtle(rule)).unwrap();
        }
        let facts = Assertions(
            oxttl::TurtleParser::new()
                .for_slice(doc.as_bytes())
                .collect::<Result<_, _>>()
                .unwrap(),
        );
        let tbox = TBox::extract(&facts.0);
        assert!(tbox.fully_captured(), "{doc}");
        let graph = Graph::load_str(&doc, "turtle").unwrap();
        let chase = Graph::load_str(&model.document(), "turtle").unwrap();
        let (a, b, k) = (pick(3), pick(3), pick(NAMED));
        let body = match case % 12 {
            0 => "SELECT ?x ?y { ?x :p0 ?z . ?y :p0 ?z }".to_string(),
            1 => format!("SELECT ?x {{ ?x :p0 ?z . :i{k} :p0 ?z }}"),
            2 => format!("SELECT ?x ?y {{ ?x :p{a} ?z . ?y :p{b} ?z FILTER(?x = ?y) }}"),
            3 => format!("SELECT ?x {{ ?x :p{a} ?y . ?y a :C{b} }}"),
            4 => format!("SELECT ?x {{ {{ ?x a :C{a} }} UNION {{ ?x :p{b} ?z }} }}"),
            5 => format!("SELECT ?x {{ ?x :p{a} ?z . ?z :p{b} ?x }}"),
            6 => format!("ASK {{ :i{k} :p{a} ?z . ?z :p{b} ?v }}"),
            7 => format!("SELECT ?x ?y {{ ?z :p{a} ?x . ?z :p{b} ?y VALUES ?x {{ :i0 :i{k} }} }}"),
            8 => format!("SELECT ?x {{ ?x ^:p{a}/:p{b} :i{k} }}"),
            9 => format!("SELECT ?x {{ {{ ?x :p0 ?z . :i0 :p0 ?z FILTER(?x = :i0) }} UNION {{ ?x a :C{a} VALUES ?x {{ :i{k} }} }} }}"),
            10 => format!("SELECT ?x ?y {{ ?x :p{a} ?z . ?y :p{a} ?z . ?z a :C{b} }}"),
            _ => format!("SELECT ?x {{ ?x :p{a} ?x . ?x a :C{b} }}"),
        };
        let q = SparqlParser::new()
            .parse_query(&format!("PREFIX : <urn:ex:> {body}"))
            .unwrap();
        let expected = answers(&chase, &q, true);
        if expected != answers(&graph, &q, true) {
            new_answers += 1;
        }
        let baseline = rewrite(&q, &facts.0).unwrap();
        let production = rewrite_production(&q, &facts.0).unwrap();
        let unknown = rewrite_with_data(&q, &tbox, &Unknown).unwrap();
        let known = rewrite_with_data(&q, &tbox, &facts).unwrap();
        assert_eq!(production.query, unknown.query);
        assert_eq!(production.report, unknown.report);
        absent += known.report.pruned_empty;
        included += known.report.pruned_inclusion;
        for rewritten in [baseline, production, unknown, known] {
            assert_eq!(
                answers(&graph, &rewritten.query, false),
                expected,
                "case {case}\n{doc}\n{body}\n{}\n{:?}",
                rewritten.query,
                rewritten.report
            );
        }
    }
    assert!(completed >= 90, "only {completed} completed chases");
    assert!(
        new_answers > 0 && absent > 0 && included > 0,
        "inferred {new_answers}, absent {absent}, included {included}"
    );
}
