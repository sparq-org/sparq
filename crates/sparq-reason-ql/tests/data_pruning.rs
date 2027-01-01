//! Each proof must preserve the evaluated answers, including an empty union.
#![cfg(feature = "experimental")]

use oxrdf::{TermRef, Triple};
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;
use sparq_engine::{ask_prepared, query_prepared, PreparedQuery};
use sparq_reason_ql::{
    rewrite_production, rewrite_with_data, Basic, DataFacts, RewriteReport, Role, TBox,
};

struct Unknown;
impl DataFacts for Unknown {}

#[derive(Default)]
struct Known {
    concepts: Vec<(Basic, Basic)>,
    roles: Vec<(Role, Role)>,
    consistent: bool,
}

impl DataFacts for Known {
    fn concept_included(&self, sub: &Basic, sup: &Basic) -> bool {
        self.concepts.iter().any(|(a, b)| a == sub && b == sup)
    }

    fn role_included(&self, sub: &Role, sup: &Role) -> bool {
        self.roles.iter().any(|(a, b)| a == sub && b == sup)
    }

    fn is_consistent(&self) -> bool {
        self.consistent
    }
}

fn role(name: &str) -> Role {
    Role::named(format!("urn:ex:{name}"))
}

fn class(name: &str) -> Basic {
    Basic::Class(format!("urn:ex:{name}"))
}

struct Assertions(Vec<Triple>);
impl DataFacts for Assertions {
    fn may_match(&self, s: Option<TermRef<'_>>, p: &str, o: Option<TermRef<'_>>) -> bool {
        self.0.iter().any(|t| {
            t.predicate.as_str() == p
                && s.is_none_or(|v| v == TermRef::from(t.subject.as_ref()))
                && o.is_none_or(|v| v == t.object.as_ref())
        })
    }
}

fn answers(graph: &Graph, q: &Query) -> Vec<String> {
    let prepared = PreparedQuery::from(q.clone());
    if matches!(q, Query::Ask { .. }) {
        return vec![ask_prepared(graph, &prepared).unwrap().to_string()];
    }
    let mut rows: Vec<_> = query_prepared(graph, &prepared)
        .unwrap()
        .rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|v| v.expect("unbound answer").to_string())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    rows.sort();
    rows
}

fn check(
    data: &str,
    query: &str,
    facts: Option<&dyn DataFacts>,
    expected: &[&str],
) -> RewriteReport {
    let doc = format!(
        "
        @prefix : <urn:ex:> .
        @prefix owl: <http://www.w3.org/2002/07/owl#> .
        @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        {data}"
    );
    let graph = Graph::load_str(&doc, "turtle").unwrap();
    let assertions = Assertions(
        oxttl::TurtleParser::new()
            .for_slice(doc.as_bytes())
            .collect::<Result<_, _>>()
            .unwrap(),
    );
    let tbox = TBox::extract(&assertions.0);
    let q = SparqlParser::new()
        .parse_query(&format!("PREFIX : <urn:ex:> {query}"))
        .unwrap();
    let unpruned = rewrite_production(&q, &assertions.0).unwrap();
    let unknown = rewrite_with_data(&q, &tbox, &Unknown).unwrap();
    assert_eq!(unknown.report, unpruned.report);
    assert_eq!(unknown.query, unpruned.query);
    assert_eq!(answers(&graph, &unpruned.query), expected);
    let pruned = rewrite_with_data(&q, &tbox, facts.unwrap_or(&assertions)).unwrap();
    let text = pruned.query.to_string();
    assert_eq!(answers(&graph, &pruned.query), expected, "{text}");
    let reparsed = SparqlParser::new().parse_query(&text).unwrap();
    assert_eq!(answers(&graph, &reparsed), expected, "{text}");
    let r = pruned.report;
    assert_eq!(
        unpruned.report.disjuncts,
        r.disjuncts + r.pruned_empty + r.pruned_disjoint + r.pruned_inclusion
    );
    r
}

#[test]
fn absence_checks_both_ends_literals_and_class_objects() {
    let r = check(
        ":a :p \"a\"@en . :b :p :x . :a a :A .",
        "SELECT ?x WHERE {
            { ?x a :Z } UNION { ?x :missing :x } UNION { :c :p ?x }
            UNION { ?x :p \"a\"@fr } UNION { ?x :p :z } UNION { ?x :p \"a\"@en }
        }",
        None,
        &["<urn:ex:a>"],
    );
    assert_eq!((r.disjuncts, r.pruned_empty), (1, 5));
}

#[test]
fn empty_union_is_false_even_with_values() {
    for (q, rows) in [
        ("ASK { ?x a :Missing }", &["false"][..]),
        (
            "SELECT ?x WHERE { ?x a :Missing VALUES ?x { :a } }",
            &[][..],
        ),
    ] {
        let r = check(":a a :A .", q, None, rows);
        assert_eq!((r.disjuncts, r.pruned_empty), (0, 1));
    }
}

#[test]
fn only_declared_logical_subproperties_of_annotations_count_as_skipped() {
    for (declaration, value, skipped) in [
        ("", ":v", 0),
        (":myName a owl:AnnotationProperty .", ":v", 0),
        (":myName a owl:ObjectProperty .", ":v", 1),
        (":myName a owl:DatatypeProperty .", "\"name\"", 1),
    ] {
        let r = check(
            &format!(
                ":myName rdfs:subPropertyOf :pref . :pref a owl:AnnotationProperty .
                 :a :myName {value} . :b :pref {value} . {declaration}"
            ),
            "SELECT ?x { ?x :pref ?value }",
            None,
            &["<urn:ex:b>"],
        );
        assert_eq!(r.skipped_axioms, skipped, "{declaration}");
    }
}

#[test]
fn unsupported_restriction_field_blocks_the_existential() {
    let r = check(
        "[ owl:onProperty :p ; owl:someValuesFrom owl:Thing ; owl:allValuesFrom :B ]
         rdfs:subClassOf :A . :a :p :b .",
        "SELECT ?x { ?x a :A }",
        None,
        &[],
    );
    assert_eq!(r.skipped_axioms, 1);
}

#[test]
fn ontology_inclusion_is_not_a_store_dependency() {
    let r = check(
        ":A rdfs:subClassOf :B . :a a :A . :b a :B .",
        "SELECT ?x { ?x a :B }",
        None,
        &["<urn:ex:a>", "<urn:ex:b>"],
    );
    assert_eq!(r.disjuncts, 2);
}

#[test]
fn equal_extensions_keep_one_live_alternative() {
    let facts = Known {
        concepts: vec![(class("A"), class("B")), (class("B"), class("A"))],
        ..Known::default()
    };
    let r = check(
        ":a a :A, :B .",
        "SELECT ?x { { ?x a :A } UNION { ?x a :B } }",
        Some(&facts),
        &["<urn:ex:a>"],
    );
    assert_eq!((r.disjuncts, r.pruned_inclusion), (1, 1));
}

#[test]
fn close_role_then_inverse_domain_before_containment() {
    let facts = Known {
        roles: vec![(role("p").inv(), role("q"))],
        concepts: vec![(Basic::Exists(role("q").inv()), class("A"))],
        ..Known::default()
    };
    let r = check(
        ":a :p :b ; a :A . :b :q :a . :c a :A .",
        "SELECT ?x { { ?x :p ?z } UNION { :b :q ?x } UNION { ?x a :A } }",
        Some(&facts),
        &["<urn:ex:a>", "<urn:ex:c>"],
    );
    assert_eq!((r.disjuncts, r.pruned_inclusion), (1, 2));
}

#[test]
fn existential_inclusion_supplies_a_fresh_predecessor() {
    let facts = Known {
        concepts: vec![(class("A"), Basic::Exists(role("p").inv()))],
        ..Known::default()
    };
    let r = check(
        ":a a :A . :b :p :a, :c .",
        "SELECT ?x { { ?x a :A } UNION { ?z :p ?x } }",
        Some(&facts),
        &["<urn:ex:a>", "<urn:ex:c>"],
    );
    assert_eq!((r.disjuncts, r.pruned_inclusion), (1, 1));
}

#[test]
fn separate_existentials_cannot_prove_a_shared_join() {
    let facts = Known {
        concepts: vec![
            (class("A"), Basic::Exists(role("p"))),
            (class("A"), Basic::Exists(role("q"))),
        ],
        ..Known::default()
    };
    let r = check(
        ":a a :A ; :p :b ; :q :c .",
        "SELECT ?x { { ?x a :A } UNION { ?x :p _:w . ?x :q _:w } }",
        Some(&facts),
        &["<urn:ex:a>"],
    );
    assert_eq!(r.disjuncts, 2);
}

#[test]
fn disjointness_requires_consistency_and_identical_witnesses() {
    let data = ":A owl:disjointWith :B, [ owl:onProperty :r ; owl:someValuesFrom owl:Thing ] .
        :p owl:propertyDisjointWith :q .
        :a a :A ; :p :b ; :q :c . :b a :B ; :r :c .";
    let query = "SELECT ?x {
        { ?x a :A, :B } UNION { ?x a :A ; :r ?z }
        UNION { ?x :p ?z ; :q ?z } UNION { ?x :p ?y ; :q ?z }
    }";
    for consistent in [false, true] {
        let facts = Known {
            consistent,
            ..Known::default()
        };
        let r = check(data, query, Some(&facts), &["<urn:ex:a>"]);
        // The shared pair is already contained in the independent-pair disjunct.
        assert_eq!(r.pruned_disjoint, if consistent { 2 } else { 0 });
        let r = check(data, "ASK { ?x :p ?z ; :q ?z }", Some(&facts), &["false"]);
        assert_eq!(r.pruned_disjoint, usize::from(consistent));
    }
}

#[test]
fn cyclic_dependency_budget_keeps_the_candidate() {
    let facts = Known {
        concepts: vec![(Basic::Exists(role("p").inv()), Basic::Exists(role("p")))],
        roles: vec![(role("p"), role("q"))],
        ..Known::default()
    };
    let r = check(
        ":a :p :a ; :q :a .",
        "SELECT ?x { { ?x :p ?z } UNION { ?x :q ?z } }",
        Some(&facts),
        &["<urn:ex:a>"],
    );
    assert_eq!(r.disjuncts, 2);
}

#[test]
fn disjoint_classes_can_have_different_members() {
    let known = Known {
        consistent: true,
        ..Known::default()
    };
    let report = check(
        ":A owl:disjointWith :B . :a a :A . :b a :B .",
        "SELECT ?x ?y { ?x a :A . ?y a :B }",
        Some(&known),
        &["<urn:ex:a> <urn:ex:b>"],
    );
    assert_eq!(report.pruned_disjoint, 0);
}

#[test]
fn disjointness_after_inclusion_is_counted_once() {
    let facts = Known {
        concepts: vec![(class("A"), class("B")), (class("D"), class("C"))],
        consistent: true,
        ..Known::default()
    };
    let report = check(
        ":B owl:disjointWith :C . :x a :A, :B . :y a :C, :D .",
        "SELECT ?x { { ?x a :A, :C } UNION { ?x a :B, :D } }",
        Some(&facts),
        &[],
    );
    // Inclusion pruning stops when only one alternative remains.
    assert_eq!((report.pruned_disjoint, report.disjuncts), (1, 1));
}

#[test]
fn role_inclusion_alone_can_cover_a_branch() {
    let facts = Known {
        roles: vec![(role("p"), role("q"))],
        ..Known::default()
    };
    let report = check(
        ":x :p :y ; :q :y, :z .",
        "SELECT ?x ?y { { ?x :p ?y } UNION { ?x :q ?y } }",
        Some(&facts),
        &["<urn:ex:x> <urn:ex:y>", "<urn:ex:x> <urn:ex:z>"],
    );
    assert_eq!(report.pruned_inclusion, 1);
}

fn pruning_report(body: &str, schema: &TBox, facts: &dyn DataFacts) -> RewriteReport {
    let q = SparqlParser::new()
        .parse_query(&format!("PREFIX : <urn:ex:> ASK {{ {body} }}"))
        .unwrap();
    rewrite_with_data(&q, schema, facts).unwrap().report
}

#[test]
fn a_single_branch_needs_no_dependency_probes() {
    struct NoProbes;
    impl DataFacts for NoProbes {
        fn concept_included(&self, _: &Basic, _: &Basic) -> bool {
            panic!("no competing disjunct");
        }
    }
    let report = pruning_report("?x a :A, :B", &TBox::default(), &NoProbes);
    assert_eq!(report.disjuncts, 1);
}

fn disjoint_pairs(n: usize) -> TBox {
    let triples = (0..n)
        .map(|i| {
            format!("<urn:ex:A> <http://www.w3.org/2002/07/owl#disjointWith> <urn:ex:C{i}> .")
                .parse()
                .unwrap()
        })
        .collect::<Vec<_>>();
    TBox::extract(&triples)
}

#[test]
fn expensive_disjointness_checks_keep_the_branch() {
    let facts = Known {
        consistent: true,
        ..Known::default()
    };
    for (atoms, pairs, pruned) in [(128, 1, 1), (129, 1, 0), (128, 13, 0)] {
        let classes = (0..atoms - 1)
            .map(|i| format!(", :C{i}"))
            .collect::<String>();
        let report = pruning_report(
            &format!("?x a :A {classes}"),
            &disjoint_pairs(pairs),
            &facts,
        );
        assert_eq!(report.pruned_disjoint, pruned, "{atoms}, {pairs}");
    }
}

#[test]
fn inclusion_requires_a_complete_probe_and_closure() {
    let facts = Known {
        concepts: vec![(class("B"), class("A"))],
        ..Known::default()
    };
    for (count, distinct_classes, pruned) in [
        (64, true, 1),
        (65, true, 0),
        (128, false, 1),
        (129, false, 0),
    ] {
        // Vary vocabulary size independently of the number of inferred atoms.
        let extra = (2..count)
            .map(|i| {
                if distinct_classes {
                    format!(":s a :C{i} . ")
                } else {
                    format!(":s{i} a :C . ")
                }
            })
            .collect::<String>();
        let body = format!("{{ ?x a :A }} UNION {{ ?x a :B . {extra} }}");
        let report = pruning_report(&body, &TBox::default(), &facts);
        assert_eq!(report.pruned_inclusion, pruned, "{count}");
    }
}

#[test]
fn large_unrelated_branches_share_the_pruning_budget() {
    let facts = Known {
        concepts: vec![
            (class("B"), class("A")),
            (class("Y"), class("Z")),
            (class("Z"), class("Y")),
        ],
        consistent: true,
        ..Known::default()
    };
    // Each large branch already contains both sides of the dependency.
    // Rechecking disjointness on unchanged bodies would exhaust the budget.
    for (branches, pairs, pruned) in [(5, 1, 1), (13, 0, 0)] {
        let mut body = "{ ?x a :A } UNION { ?x a :B }".to_string();
        for j in 0..branches {
            body.push_str(" UNION { ");
            for i in 0..64 {
                body.push_str(&format!(":s{j}_{i} a :Y, :Z . "));
            }
            body.push('}');
        }
        let report = pruning_report(&body, &disjoint_pairs(pairs), &facts);
        assert_eq!(report.pruned_inclusion, pruned, "{branches}");
    }
}
