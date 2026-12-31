//! Fixture-independent behavioral guards for the SHACL 1.2 rule execution model.
#![cfg(feature = "shacl-af")]
use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_shacl::{rules12, view::GraphView};
const PREFIX: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <urn:ex:> . @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> . @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .";
fn graph(s: &str) -> Graph {
    Graph::load_str(&format!("{PREFIX}\n{s}"), "turtle").unwrap()
}
fn iri(local: &str) -> Term {
    NamedNode::new(format!("urn:ex:{local}")).unwrap().into()
}
fn run(data: &str, shapes: &str) -> Vec<oxrdf::Triple> {
    rules12::apply_rules(&graph(data), &graph(shapes), None)
        .unwrap()
        .triples
}
fn has(triples: &[oxrdf::Triple], s: &str, p: &str, o: &str) -> bool {
    triples.iter().any(|t| {
        t.subject.to_string() == format!("<urn:ex:{s}>")
            && t.predicate.as_str() == format!("urn:ex:{p}")
            && t.object.to_string() == format!("<urn:ex:{o}>")
    })
}
#[test]
fn global_rules_and_base_subtraction() {
    let out=run("ex:a ex:p ex:b . ex:b ex:p ex:a .", "ex:R a sh:SPARQLRule ; sh:construct 'CONSTRUCT {?y <urn:ex:p> ?x} WHERE {?x <urn:ex:p> ?y}' .");
    assert!(out.is_empty());
    let out=run("ex:a ex:p ex:b .", "ex:R a sh:SPARQLRule ; sh:construct 'CONSTRUCT {?y <urn:ex:p> ?x} WHERE {?x <urn:ex:p> ?y}' .");
    assert_eq!(out.len(), 1);
    assert!(has(&out, "b", "p", "a"));
}

#[test]
fn sparql_rules_can_join_asserted_base_with_current_inferences() {
    let out = run(
        "_:a ex:asserted ex:value .",
        r#"
        ex:First a sh:SPARQLRule; sh:runOnce true; sh:construct """
          CONSTRUCT { ?a <urn:ex:inferred> ?o } WHERE { ?a <urn:ex:asserted> ?o }
        """ .
        ex:Second a sh:SPARQLRule; sh:layer 1; sh:construct """
          CONSTRUCT { ?a <urn:ex:joined> ?o } WHERE {
            GRAPH <urn:graph:base> { ?a <urn:ex:asserted> ?o }
            ?a <urn:ex:inferred> ?o
            FILTER NOT EXISTS { GRAPH <urn:graph:base> { ?a <urn:ex:inferred> ?o } }
          }
        """ .
        "#,
    );
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].predicate.as_str(), "urn:ex:inferred");
    assert_eq!(out[1].predicate.as_str(), "urn:ex:joined");
    assert!(matches!(
        out[0].subject,
        oxrdf::NamedOrBlankNode::BlankNode(_)
    ));
    assert_eq!(out[0].subject, out[1].subject);
    assert_eq!(out[0].object, out[1].object);
}

#[test]
fn lower_order_visible_but_same_order_uses_snapshot() {
    let shapes="ex:R1 a sh:SPARQLRule ; sh:order 1 ; sh:construct 'CONSTRUCT {<urn:ex:a> <urn:ex:p> <urn:ex:b>} WHERE {}' . ex:R2 a sh:SPARQLRule ; sh:order 2 ; sh:construct 'CONSTRUCT {<urn:ex:a> <urn:ex:q> <urn:ex:b>} WHERE {FILTER NOT EXISTS {<urn:ex:a> <urn:ex:p> <urn:ex:b>}}' .";
    let ordered = run("", shapes);
    assert_eq!(ordered.len(), 1);
    let same = run("", &shapes.replace("sh:order 2", "sh:order 1"));
    assert_eq!(same.len(), 2);
    assert!(has(&same, "a", "q", "b"));
}
#[test]
fn layer_fixpoint_precedes_next_layer() {
    let out=run("ex:a ex:p ex:b . ex:b ex:p ex:c . ex:c ex:p ex:d .", "ex:R1 a sh:SPARQLRule ; sh:construct 'CONSTRUCT {?a <urn:ex:p> ?c} WHERE {?a <urn:ex:p> ?b . ?b <urn:ex:p> ?c}' . ex:R2 a sh:SPARQLRule ; sh:layer 1 ; sh:construct 'CONSTRUCT {<urn:ex:a> <urn:ex:q> <urn:ex:d>} WHERE {FILTER NOT EXISTS {<urn:ex:a> <urn:ex:p> <urn:ex:d>}}' .");
    assert!(has(&out, "a", "p", "d"));
    assert!(!has(&out, "a", "q", "d"));
    assert_eq!(out.len(), 3);
}
#[test]
fn run_once_shared_targets_and_deactivated_shape() {
    let shapes="ex:S1 sh:targetNode ex:a ; sh:rule ex:R . ex:S2 sh:targetNode ex:a ; sh:rule ex:R . ex:S3 sh:targetNode ex:b ; sh:rule ex:R ; sh:deactivated true . ex:R a sh:SPARQLRule ; sh:runOnce true ; sh:construct 'CONSTRUCT {$this <urn:ex:head> []} WHERE {}' .";
    let out = run("", shapes);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].subject.to_string(), "<urn:ex:a>");
    assert!(matches!(out[0].object, Term::BlankNode(_)));
}
#[test]
fn blank_focus_nested_limit_is_prebound() {
    let out=run("_:a a ex:T . _:b a ex:T .", "ex:S sh:targetClass ex:T ; sh:rule ex:R . ex:R a sh:SPARQLRule ; sh:construct 'CONSTRUCT {$this <urn:ex:ok> true} WHERE {{SELECT $this WHERE {} LIMIT 1}}' .");
    assert_eq!(out.len(), 2);
    assert_ne!(out[0].subject, out[1].subject);
    assert!(out
        .iter()
        .all(|t| matches!(t.subject, oxrdf::NamedOrBlankNode::BlankNode(_))));
}

#[test]
fn rule_select_uses_shared_custom_bodies_and_named_sparql_results() {
    let out = run(
        "",
        r#"
        ex:S sh:targetNode ex:a ; sh:rule [ a sh:TripleRule ;
            sh:predicate ex:label ;
            sh:object [ sh:select "SELECT (<urn:ex:wrapper>($this) AS ?value) WHERE {}" ] ] .
        ex:wrapper a sh:ListParameterExpressionFunction ;
            rdfs:subClassOf sh:ListParameterExpression ;
            sh:bodyExpression [ ex:format ([shnex:arg 0]) ] .
        ex:format a sh:SPARQLFunction ;
            sh:parameter [sh:path <urn:arg/input>] ;
            sh:select "SELECT ('ignored' AS ?noise) (STR($input) AS ?result) WHERE {}" .
        "#,
    );
    assert_eq!(
        out,
        vec![oxrdf::Triple::new(
            NamedNode::new("urn:ex:a").unwrap(),
            NamedNode::new("urn:ex:label").unwrap(),
            oxrdf::Literal::new_simple_literal("urn:ex:a"),
        )]
    );
}

#[test]
fn a_query_that_binds_this_is_refused() {
    let query = "SELECT ?x { VALUES ?this { <urn:ex:b> } BIND (1 AS ?x) }";
    let object = format!(r#"sh:predicate ex:p ; sh:object [ sh:select "{query}" ]"#);
    let shapes = graph(&format!(
        "ex:S sh:targetNode ex:a ; sh:rule [ a sh:TripleRule ; {object} ] ."
    ));
    let error = rules12::apply_rules(&graph(""), &shapes, None).unwrap_err();
    assert!(error.contains("VALUES"), "{error}");
    // Without a shape, the rule has no focus node, so `?this` is a variable like any other.
    let shapes = graph(&format!(
        "ex:R a sh:TripleRule ; sh:subject ex:a ; {object} ."
    ));
    let out = rules12::apply_rules(&graph(""), &shapes, None).unwrap();
    assert_eq!(out.triples.len(), 1);
}

#[test]
fn omitted_triple_operands_default_to_focus_and_global_empty() {
    let out = run(
        "",
        "ex:S sh:targetNode ex:a ; sh:rule ex:R . ex:R a sh:TripleRule ; sh:predicate ex:p .",
    );
    assert_eq!(out.len(), 1);
    assert!(has(&out, "a", "p", "a"));
    assert!(run(
        "",
        "ex:R a sh:TripleRule ; sh:predicate ex:p ; sh:object ex:b ."
    )
    .is_empty());
}
#[test]
fn expression_failure_is_not_an_empty_success() {
    let s=graph("ex:S sh:targetNode ex:a ; sh:rule [a sh:TripleRule ; sh:predicate ex:p ; sh:object [shnex:count [shnex:pathValues ex:q ; shnex:focusNode (ex:a ex:b)]]] .");
    let error = rules12::apply_rules(&graph(""), &s, None).unwrap_err();
    assert!(
        error.contains("Path focus must have at most one node"),
        "{error}"
    );
}
#[test]
fn template_optional_and_required_parameters() {
    let s="ex:Template a sh:SPARQLRuleTemplate ; rdfs:subClassOf sh:Rule ; sh:parameter [sh:path <urn:arg/p>] ; sh:parameter [sh:path <urn:arg/optional> ; sh:optional true] ; sh:construct 'CONSTRUCT {<urn:ex:a> $p ?v} WHERE {BIND(COALESCE($optional,<urn:ex:b>) AS ?v)}' . ex:R a ex:Template ; <urn:arg/p> ex:p .";
    let out = run("", s);
    assert_eq!(out.len(), 1);
    assert!(has(&out, "a", "p", "b"));
    assert!(rules12::apply_rules(
        &graph(""),
        &graph(&s.replace("; <urn:arg/p> ex:p", "")),
        None
    )
    .is_err());
}
#[test]
fn only_ill_formed_shapes_stop_rules() {
    let apply = |shapes: &str| {
        let shapes = graph(&format!(
            "ex:C a sh:ConstraintComponent ; sh:validator [ sh:ask 'ASK {{ }}' ] ;
               sh:parameter [ sh:path ex:one ; sh:minLength 2 ] , [ sh:path ex:two ] .
             ex:R a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object ex:b .
             {shapes}"
        ));
        // Every case breaks a syntax rule.
        assert!(sparq_shacl::validate_strict(&graph(""), &shapes).is_err());
        rules12::apply_rules(&graph(""), &shapes, None)
    };
    for parameter_rule in [
        "ex:C sh:parameter [ sh:path ex:message ] .",
        "ex:S a sh:NodeShape ; ex:one 11 ; ex:two 2, 3 .",
        "ex:S a sh:NodeShape ; ex:one 1 ; ex:two 2 .",
    ] {
        assert_eq!(apply(parameter_rule).unwrap().triples.len(), 1);
    }
    for unreliable in [
        "ex:S a sh:NodeShape ; sh:minLength 'two' .",
        "ex:C sh:parameter [ sh:path ex:value ] .",
        "ex:C sh:parameter [ sh:path ex:this ] .",
        "ex:C sh:parameter [ sh:path <http://o.org/one> ] .",
    ] {
        assert!(apply(unreliable).is_err(), "{unreliable}");
    }
}
/// A condition whose component breaks a declaration rule still gates its rule.
#[test]
fn a_broken_component_keeps_its_condition() {
    for paths in ["ex:lim", "ex:lim, 1", "ex:lim, ex:other"] {
        let shapes = graph(&format!(
            "ex:C a sh:ConstraintComponent ; sh:parameter [ sh:path {paths} ] ;
               sh:validator [ sh:ask 'ASK {{ FILTER (false) }}' ] .
             ex:Cond a sh:NodeShape ; ex:lim 1 ; ex:other 1 .
             ex:S sh:targetNode ex:a ;
               sh:rule [ a sh:TripleRule ; sh:condition ex:Cond ; sh:predicate ex:p ; sh:object ex:b ] ."
        ));
        let out = rules12::apply_rules(&graph(""), &shapes, None).unwrap();
        assert!(out.triples.is_empty(), "{paths}");
    }
}
#[test]
fn cyclic_rule_sets_select_only_members_and_reject_processors() {
    let s=graph("ex:A a sh:RuleSet ; sh:includesRuleSet ex:B . ex:B a sh:RuleSet ; sh:includesRuleSet ex:A ; sh:hasRule ex:R . ex:R a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object ex:b . ex:Other a sh:TripleRule ; sh:subject ex:x ; sh:predicate ex:p ; sh:object ex:y .");
    let set: Term = NamedNode::new_unchecked("urn:ex:A").into();
    let out = rules12::apply_rules(&graph(""), &s, Some(&set))
        .unwrap()
        .triples;
    assert_eq!(out.len(), 1);
    assert!(has(&out, "a", "p", "b"));
    let bad=graph("ex:A a sh:RuleSet ; sh:includesRuleSet ex:B . ex:B a sh:RuleSet ; sh:ruleProcessor 'unknown' .");
    assert!(rules12::apply_rules(&graph(""), &bad, Some(&set)).is_err());
}
#[test]
fn derived_values_frozen_per_layer_and_kept_only_if_inferred() {
    let s="ex:S sh:targetNode ex:a ; sh:property [sh:path ex:computed ; sh:values [shnex:count [shnex:pathValues ex:p]]] . ex:R1 a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object ex:b . ex:R2 a sh:SPARQLRule ; sh:expectedPredicate ex:computed ; sh:construct 'CONSTRUCT {<urn:ex:a> <urn:ex:n> ?n} WHERE {<urn:ex:a> <urn:ex:computed> ?n}' .";
    let out = run("", s);
    assert_eq!(out.len(), 2);
    assert!(out
        .iter()
        .any(|t| t.predicate.as_str() == "urn:ex:n" && t.object == oxrdf::Literal::from(0).into()));
    assert!(!out
        .iter()
        .any(|t| t.predicate.as_str() == "urn:ex:computed"));
    let s=format!("{s} ex:R3 a sh:SPARQLRule ; sh:expectedPredicate ex:computed ; sh:construct 'CONSTRUCT {{<urn:ex:a> <urn:ex:computed> ?n}} WHERE {{<urn:ex:a> <urn:ex:computed> ?n}}' .");
    assert!(run("", &s)
        .iter()
        .any(|t| t.predicate.as_str() == "urn:ex:computed"));
}
#[test]
fn temporary_triples_are_visible_then_removed() {
    let out=run("", "ex:R1 a sh:SPARQLRule ; sh:runOnce true ; sh:construct 'CONSTRUCT {<urn:ex:a> <urn:ex:p> <urn:ex:b> {| <http://www.w3.org/ns/shacl#tempTriple> true |}} WHERE {}' . ex:R2 a sh:SPARQLRule ; sh:layer 1 ; sh:construct 'CONSTRUCT {<urn:ex:a> <urn:ex:q> <urn:ex:b>} WHERE {<urn:ex:a> <urn:ex:p> <urn:ex:b>}' .");
    assert_eq!(out.len(), 1);
    assert!(has(&out, "a", "q", "b"));
}
#[test]
fn precise_decimal_ordering() {
    let out=run("", "ex:R1 a sh:TripleRule ; sh:layer 9007199254740992.1 ; sh:subject ex:a ; sh:predicate ex:p ; sh:object ex:b . ex:R2 a sh:SPARQLRule ; sh:layer 9007199254740992.2 ; sh:construct 'CONSTRUCT {<urn:ex:a> <urn:ex:q> <urn:ex:b>} WHERE {FILTER NOT EXISTS {<urn:ex:a> <urn:ex:p> <urn:ex:b>}}' .");
    assert_eq!(out.len(), 1);
    assert!(has(&out, "a", "p", "b"));
}
#[test]
fn entailment_changes_validation_and_propagates_failures() {
    let data = graph("");
    let s=graph("ex:G sh:entailment sh:RulesEntailment . ex:S sh:targetNode ex:a ; sh:property [sh:path ex:p ; sh:minCount 1] . ex:R a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object ex:b .");
    assert!(sparq_shacl::validate_strict(&data, &s).unwrap().conforms);
    assert!(GraphView::new(&data).triples(None, None, None).is_empty());
    let bad = graph("ex:G sh:entailment sh:RulesEntailment . ex:R a sh:Rule .");
    assert!(sparq_shacl::validate_strict(&data, &bad).is_err());
    assert!(sparq_shacl::validate(&data, &bad)
        .diagnostics
        .iter()
        .any(|d| d.source_component.ends_with("#failure")));
}
#[test]
fn conditions_include_superclasses_and_processing_failures() {
    let s="ex:Parent a sh:ShapeClass ; sh:property [sh:path ex:required ; sh:minCount 1] . ex:Child a sh:ShapeClass ; rdfs:subClassOf ex:Parent . ex:S sh:targetNode ex:a,ex:b ; sh:rule [a sh:TripleRule ; sh:condition ex:Child ; sh:predicate ex:p ; sh:object ex:ok] .";
    let out = run("ex:a ex:required true .", s);
    assert_eq!(out.len(), 1);
    assert!(has(&out, "a", "p", "ok"));
    let bad=graph("ex:S sh:targetNode ex:a ; sh:rule [a sh:TripleRule ; sh:condition [sh:sparql [sh:select 'SELECT $this ?failure WHERE {BIND(true AS ?failure)}']] ; sh:predicate ex:p ; sh:object ex:ok] .");
    assert!(rules12::apply_rules(&graph(""), &bad, None).is_err());
}

// Severity, shapes graph declaration, and whether Bob conforms under SHACL 1.2.
const SEVERITY_CASES: [(&str, &str, bool); 3] = [
    ("ex:Review", "", true),
    ("sh:Warning", "", false),
    (
        "ex:Review",
        "ex:Settings sh:conformanceDisallows ex:Review .",
        false,
    ),
];

#[test]
fn rule_conditions_apply_the_callers_severity_policy() {
    let data = graph("ex:alice a ex:Approved .");
    for (severity, declaration, includes_bob) in SEVERITY_CASES {
        let shapes = graph(&format!(
            "ex:S sh:targetNode ex:alice, ex:bob ; sh:rule [ a sh:TripleRule ;
                sh:condition ex:Condition ; sh:subject sh:this ;
                sh:predicate ex:eligible ; sh:object ex:yes ] .
             ex:Condition sh:node ex:ApprovedShape ; sh:severity {severity} .
             ex:ApprovedShape sh:class ex:Approved ; sh:severity {severity} .
             {declaration}"
        ));
        let legacy = sparq_shacl::apply_rules(&data, &shapes).triples;
        assert_eq!(legacy.len(), 1, "{severity} / {declaration}: {legacy:?}");
        assert!(has(&legacy, "alice", "eligible", "yes"));

        let current = rules12::apply_rules(&data, &shapes, None).unwrap().triples;
        assert_eq!(
            current.len(),
            1 + usize::from(includes_bob),
            "{severity} / {declaration}: {current:?}"
        );
        assert!(has(&current, "alice", "eligible", "yes"));
        assert_eq!(has(&current, "bob", "eligible", "yes"), includes_bob);
    }
}

#[test]
fn shape_conditions_only_gate_shacl12_validation_and_inference() {
    let data = graph("ex:alice a ex:Approved, ex:Employee . ex:carol a ex:Employee .");
    let shapes = graph(
        "ex:Eligibility sh:targetNode ex:alice, ex:bob, ex:carol ;
            sh:class ex:Approved ; sh:condition [ sh:class ex:Employee ] ;
            sh:rule [ a sh:TripleRule ; sh:condition ex:Eligibility ; sh:subject sh:this ;
                sh:predicate ex:eligible ; sh:object ex:yes ] .",
    );

    let legacy = sparq_shacl::validate_strict_shacl10(&data, &shapes).unwrap();
    let current = sparq_shacl::validate_strict(&data, &shapes).unwrap();
    for (report, expected) in [
        (legacy, vec![iri("bob"), iri("carol")]),
        (current, vec![iri("carol")]),
    ] {
        assert!(!report.conforms);
        let mut foci: Vec<_> = report.results.into_iter().map(|r| r.focus_node).collect();
        foci.sort_unstable_by_key(ToString::to_string);
        assert_eq!(foci, expected);
    }

    let legacy = sparq_shacl::apply_rules(&data, &shapes).triples;
    let current = rules12::apply_rules(&data, &shapes, None).unwrap().triples;
    for (triples, includes_bob) in [(legacy, false), (current, true)] {
        assert_eq!(triples.len(), 1 + usize::from(includes_bob), "{triples:?}");
        assert!(has(&triples, "alice", "eligible", "yes"));
        assert_eq!(has(&triples, "bob", "eligible", "yes"), includes_bob);
    }
}

#[test]
fn rule_filter_shapes_apply_the_callers_severity_policy() {
    let data = graph("ex:catalog ex:item ex:draft, ex:published . ex:published a ex:Published .");
    let shapes = graph(
        "ex:S sh:targetNode ex:catalog ;
            sh:property [ sh:path ex:visible ; sh:values _:filter ] ;
            sh:rule [ a sh:TripleRule ; sh:subject sh:this ;
                sh:predicate ex:listed ; sh:object _:filter ] .
         _:filter sh:filterShape ex:PublishedShape ; sh:nodes [ sh:path ex:item ] .
         ex:PublishedShape a sh:NodeShape ; sh:class ex:Published ; sh:severity ex:Review .",
    );
    let legacy = sparq_shacl::apply_rules(&data, &shapes).triples;
    assert_eq!(legacy.len(), 2, "{legacy:?}");
    assert!(has(&legacy, "catalog", "visible", "published"));
    assert!(has(&legacy, "catalog", "listed", "published"));

    let owner = NamedNode::new_unchecked("urn:ex:S").into();
    let view = GraphView::new(&shapes);
    let rule = view
        .object(&owner, "http://www.w3.org/ns/shacl#rule")
        .unwrap();
    let expr = view
        .object(&rule, "http://www.w3.org/ns/shacl#object")
        .unwrap();
    let focus = NamedNode::new_unchecked("urn:ex:catalog").into();
    let current = sparq_shacl::eval_node_expression(&data, &shapes, &expr, &focus).unwrap();
    assert_eq!(current.len(), 2, "{current:?}");
    for iri in ["urn:ex:draft", "urn:ex:published"] {
        assert!(current.contains(&NamedNode::new_unchecked(iri).into()));
    }
}

#[test]
fn rule_sparql_functions_inherit_the_callers_severity_policy() {
    let data = graph("ex:alice a ex:Approved .");
    let shapes = graph(
        r#"
        ex:S sh:targetNode ex:alice, ex:bob ; sh:rule [ a sh:SPARQLRule ;
            sh:construct """
                CONSTRUCT { $this <urn:ex:eligible> <urn:ex:yes> }
                WHERE { FILTER(<urn:ex:eligibleForRule>($this)) }
            """ ] .
        ex:eligibleForRule a sh:ListParameterExpressionFunction ;
            sh:bodyExpression [ shnex:conformsToShape ( [ shnex:arg 0 ] ex:ApprovedShape ) ] .
        ex:ApprovedShape a sh:NodeShape ; sh:class ex:Approved ; sh:severity ex:Review .
        "#,
    );
    let legacy = sparq_shacl::apply_rules(&data, &shapes).triples;
    assert_eq!(legacy.len(), 1, "{legacy:?}");
    assert!(has(&legacy, "alice", "eligible", "yes"));

    let current = rules12::apply_rules(&data, &shapes, None).unwrap().triples;
    assert_eq!(current.len(), 2, "{current:?}");
    assert!(has(&current, "alice", "eligible", "yes"));
    assert!(has(&current, "bob", "eligible", "yes"));
}

#[test]
fn validation_node_expressions_inherit_the_callers_severity_policy() {
    let data = graph("ex:alice a ex:Approved .");
    let shapes = graph(
        "ex:S sh:targetNode ex:alice, ex:bob ;
            sh:expression [ shnex:conformsToShape (sh:this ex:ApprovedShape) ] .
         ex:ApprovedShape a sh:NodeShape ; sh:class ex:Approved ; sh:severity ex:Review .",
    );
    let legacy = sparq_shacl::validate_strict_shacl10(&data, &shapes).unwrap();
    assert!(!legacy.conforms);
    assert_eq!(legacy.results.len(), 1);
    assert_eq!(legacy.results[0].focus_node.to_string(), "<urn:ex:bob>");
    assert!(legacy.results[0]
        .source_component
        .ends_with("#ExpressionConstraintComponent"));

    let current = sparq_shacl::validate_strict(&data, &shapes).unwrap();
    assert!(current.results.is_empty());
}

#[test]
fn standalone_conforms_rejects_results_at_any_severity() {
    let data = graph("ex:alice a ex:Approved .");
    for (severity, declaration, bob_conforms_shacl12) in SEVERITY_CASES {
        let shapes = graph(&format!(
            "ex:S a sh:NodeShape ; sh:class ex:Approved ; sh:severity {severity} .
             {declaration}"
        ));
        let legacy = sparq_shacl::conforms(&data, &shapes, &iri("S"));
        let current = sparq_shacl::conforms_shacl12(&data, &shapes, &iri("S"));
        assert!(legacy.holds(&iri("alice")), "{severity} / {declaration}");
        assert!(!legacy.holds(&iri("bob")), "{severity} / {declaration}");
        assert!(current.holds(&iri("alice")), "{severity} / {declaration}");
        assert_eq!(
            current.holds(&iri("bob")),
            bob_conforms_shacl12,
            "{severity} / {declaration}"
        );
    }
}

#[test]
fn standalone_shape_checks_use_the_validation_context() {
    let data = graph("");
    let shapes = graph(
        r#"
        ex:S sh:condition ex:Condition; sh:in (ex:a ex:b) .
        ex:Condition sh:sparql [ sh:select """
            SELECT $this (true AS ?failure) WHERE {
                GRAPH $shapesGraph { <urn:ex:S> ?p <urn:ex:Condition> }
                FILTER($this = <urn:ex:a>)
            }
        """ ] .
        "#,
    );
    // The failure is visible directly in both modes, and through the
    // shape-owned condition only in SHACL 1.2.
    assert!(sparq_shacl::conforms(&data, &shapes, &iri("S")).holds(&iri("a")));
    for check in [
        sparq_shacl::conforms(&data, &shapes, &iri("Condition")),
        sparq_shacl::conforms_shacl12(&data, &shapes, &iri("Condition")),
        sparq_shacl::conforms_shacl12(&data, &shapes, &iri("S")),
    ] {
        assert!(!check.holds(&iri("a")));
        assert!(check.holds(&iri("b")));
    }
}

#[test]
fn syntax_runtime_and_iteration_failures_are_errors() {
    for query in [
        "not sparql",
        "CONSTRUCT {?s ?p ?o} WHERE {SERVICE <urn:missing> {?s ?p ?o}}",
    ] {
        let s = graph(&format!("ex:R a sh:SPARQLRule ; sh:construct '{query}' ."));
        assert!(rules12::apply_rules(&graph(""), &s, None).is_err());
    }
    let s = graph("ex:R a sh:SPARQLRule ; sh:construct 'CONSTRUCT {[] <urn:p> true} WHERE {}' .");
    assert!(rules12::apply_rules(&graph(""), &s, None).is_err());
}

fn processor_failure(shapes: &str, owner: &str) {
    let shapes = graph(&format!(
        "ex:Selected a sh:RuleSet ; sh:hasRule ex:Good .
         ex:Good a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object ex:b .
         {shapes}"
    ));
    let selected = NamedNode::new_unchecked("urn:ex:Selected").into();
    for set in [None, Some(&selected)] {
        let error = rules12::apply_rules(&graph(""), &shapes, set).unwrap_err();
        assert_eq!(
            error,
            format!("Unsupported rule processor on <urn:ex:{owner}>")
        );
    }
}

#[test]
fn unknown_processor_on_a_rule_fails_before_selection_or_deactivation() {
    for declaration in [
        "ex:Bad a sh:TripleRule .",
        "ex:Bad a sh:SPARQLRule ; sh:deactivated true .",
        "ex:Template a sh:SPARQLRuleTemplate . ex:Bad a ex:Template .",
        "ex:Shape sh:rule ex:Bad .",
        "ex:Set sh:hasRule ex:Bad .",
    ] {
        processor_failure(
            &format!("{declaration} ex:Bad sh:ruleProcessor 'unsupported' ."),
            "Bad",
        );
    }
}

#[test]
fn unknown_processor_on_an_unselected_rule_set_fails() {
    processor_failure(
        "ex:Bad a sh:RuleSet ; sh:ruleProcessor 'unsupported' ; sh:hasRule ex:Good .",
        "Bad",
    );
    // Empty and subclassed sets are still encountered in the shapes graph.
    processor_failure(
        "ex:CustomSet rdfs:subClassOf sh:RuleSet .
         ex:Bad a ex:CustomSet ; sh:ruleProcessor ex:Unsupported .",
        "Bad",
    );
}

#[test]
fn unknown_processor_on_an_included_rule_set_fails() {
    processor_failure(
        "ex:Selected sh:includesRuleSet ex:Middle .
         ex:Middle a sh:RuleSet ; sh:includesRuleSet ex:Bad .
         ex:Bad a sh:RuleSet ; sh:includesRuleSet ex:Selected ; sh:ruleProcessor 'unsupported' .",
        "Bad",
    );
    processor_failure(
        "ex:Unselected a sh:RuleSet ; sh:includesRuleSet ex:Bad .
         ex:Bad sh:ruleProcessor 'unsupported' .",
        "Bad",
    );
    let shapes = graph(
        "ex:G sh:entailment ex:Selected .
         ex:Selected a sh:RuleSet ; sh:includesRuleSet ex:Bad .
         ex:Bad a sh:RuleSet ; sh:ruleProcessor 'unsupported' .",
    );
    let failure = sparq_shacl::validate_strict(&graph(""), &shapes).unwrap_err();
    assert!(failure.to_string().contains("Unsupported rule processor"));
}

#[test]
fn absent_processor_runs_default_selected_and_included_rules() {
    let shapes = graph(
        "ex:Selected a sh:RuleSet ; sh:includesRuleSet ex:Included .
         ex:Included a sh:RuleSet ; sh:hasRule ex:Good .
         ex:Good a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object ex:b .
         ex:Annotation sh:ruleProcessor 'unrelated annotation' .",
    );
    let selected = NamedNode::new_unchecked("urn:ex:Selected").into();
    for set in [None, Some(&selected)] {
        let out = rules12::apply_rules(&graph(""), &shapes, set)
            .unwrap()
            .triples;
        assert_eq!(out.len(), 1);
        assert!(has(&out, "a", "p", "b"));
    }
}

#[test]
fn rule_queries_share_now_and_keep_literal_text() {
    let out=run("", "ex:R1 a sh:SPARQLRule ; sh:runOnce true ; sh:construct 'CONSTRUCT {<urn:ex:a> <urn:ex:p> ?t . <urn:ex:a> <urn:ex:text> \"NOW()\"} WHERE {BIND(NOW() AS ?t)}' . ex:R2 a sh:SPARQLRule ; sh:layer 1 ; sh:runOnce true ; sh:construct 'CONSTRUCT {<urn:ex:a> <urn:ex:q> ?t} WHERE {BIND(NOW() AS ?t)}' .");
    assert_eq!(out.len(), 3);
    let get = |p: &str| {
        out.iter()
            .find(|t| t.predicate.as_str() == format!("urn:ex:{p}"))
            .unwrap()
            .object
            .clone()
    };
    assert_eq!(get("p"), get("q"));
    assert_eq!(
        get("text"),
        oxrdf::Literal::new_simple_literal("NOW()").into()
    );
}

#[test]
fn invalid_rule_syntax_is_rejected() {
    for s in [
        "ex:R a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p, ex:q ; sh:object ex:b .",
        "ex:R a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object ex:b ; sh:runOnce 'yes' .",
        "ex:R a sh:SPARQLRule ; sh:construct 'CONSTRUCT {} WHERE {}', 'CONSTRUCT {<urn:s> <urn:p> <urn:o>} WHERE {}' .",
    ] { assert!(rules12::apply_rules(&graph(""),&graph(s),None).is_err()); }
}

#[test]
fn nested_property_values_are_the_derived_focus_nodes() {
    let out=run("ex:a ex:child ex:b .", "ex:S sh:targetNode ex:a ; sh:property [sh:path ex:child ; sh:property [sh:path ex:derived ; sh:defaultValue ex:value]] . ex:R a sh:SPARQLRule ; sh:expectedPredicate ex:derived ; sh:construct 'CONSTRUCT {?s <urn:ex:p> ?v} WHERE {?s <urn:ex:derived> ?v}' .");
    assert_eq!(out.len(), 1);
    assert!(has(&out, "b", "p", "value"));
    let out = run(
        "ex:a sh:shape ex:S .",
        "ex:S sh:rule [a sh:TripleRule ; sh:predicate ex:p ; sh:object ex:value] .",
    );
    assert_eq!(out.len(), 1);
    assert!(has(&out, "a", "p", "value"));
}

#[test]
fn missing_focus_and_expression_errors_follow_the_draft() {
    for object in [
        "[shnex:pathValues ex:p]",
        "[shnex:var 'focusNode']",
        "[shnex:count sh:this]",
        "[shnex:instancesOf 42]",
        "[<http://www.w3.org/ns/sparql#multiply> ( [] (1 2) )]",
        "[<http://www.w3.org/ns/sparql#multiply> ( 'bad' 2 )]",
    ] {
        let shapes = graph(&format!(
            "ex:R a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object {object} ."
        ));
        assert!(rules12::apply_rules(&graph(""), &shapes, None).is_err());
    }
    let bad=graph("ex:S sh:targetNode ex:a ; sh:rule [a sh:TripleRule ; sh:predicate ex:p ; sh:object ex:b ; sh:condition [sh:sparql [sh:select 'SELECT $this WHERE {MINUS {?s ?p ?o}}']]] .");
    assert!(rules12::apply_rules(&graph(""), &bad, None).is_err());
}

/// The objects of the triples that a rule for `ex:a` with this `sh:object` infers.
fn objects(data: &str, object: &str) -> Result<Vec<String>, String> {
    let shapes = format!(
        "@prefix sparql: <http://www.w3.org/ns/sparql#> .
         ex:R a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object {object} ."
    );
    let out = rules12::apply_rules(&graph(data), &graph(&shapes), None)?;
    Ok(out.triples.iter().map(|t| t.object.to_string()).collect())
}

#[test]
fn rule_objects_can_be_instances_and_products() {
    let data = "ex:x a ex:T . ex:y a ex:U . ex:U rdfs:subClassOf ex:T . ex:z a ex:V .";
    let objects = |object: &str| objects(data, object);
    let integer = |n: i64| {
        vec![format!(
            "\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>"
        )]
    };
    assert_eq!(
        objects("[ shnex:instancesOf ex:T ]").unwrap(),
        ["<urn:ex:x>", "<urn:ex:y>"]
    );
    let both = objects("[ shnex:instancesOf (ex:T ex:V) ]").unwrap();
    assert_eq!(both, ["<urn:ex:x>", "<urn:ex:y>", "<urn:ex:z>"]);
    assert!(objects("[ shnex:instancesOf 'T' ]").is_err());
    assert_eq!(objects("[ sparql:multiply (6 7) ]").unwrap(), integer(42));
    assert_eq!(objects("[ sparql:multiply ([] 7) ]").unwrap(), [""; 0]);
    assert_eq!(objects("[ sparql:multiply (6 []) ]").unwrap(), [""; 0]);
    for arguments in ["(6)", "(6 7 8)", "((6 7) 8)", "(8 (6 7))", "((6 7) [])"] {
        let object = format!("[ sparql:multiply {arguments} ]");
        assert!(objects(&object).is_err(), "{arguments}");
    }
}

#[test]
fn rule_expressions_nest_to_a_fixed_depth() {
    let nested = |levels: usize| {
        let object = format!(
            "{}ex:b{}",
            "[ shnex:count ".repeat(levels),
            " ]".repeat(levels)
        );
        objects("", &object)
    };
    assert_eq!(nested(1).unwrap().len(), 1);
    assert_eq!(nested(63).unwrap().len(), 1);
    assert!(nested(64).is_err());
    assert!(nested(70).is_err());
}

#[test]
fn rule_order_and_layer_must_be_decimal_numbers() {
    let rule = |property: &str| {
        let shapes = format!(
            "@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
             ex:R a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object ex:b ;
               {property} ."
        );
        rules12::apply_rules(&graph(""), &graph(&shapes), None).map(|out| out.triples.len())
    };
    for name in ["order", "layer"] {
        for good in ["1", "-1.5", "'1'^^xsd:decimal"] {
            assert_eq!(rule(&format!("sh:{name} {good}")), Ok(1), "{name} {good}");
        }
        for bad in ["'1'", "1e0", "'one'^^xsd:integer", "'one'", "ex:one"] {
            assert!(rule(&format!("sh:{name} {bad}")).is_err(), "{name} {bad}");
        }
    }
}

/// `sh:entailment` can name rule sets. Validation then applies only their rules.
#[test]
fn entailment_by_a_rule_set_leaves_other_rules_out() {
    let conforms = |entailment: &str| {
        let shapes = graph(&format!(
            "ex:G sh:entailment {entailment} .
             ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:p ; sh:maxCount 1 ] ;
               sh:property [ sh:path ex:p ; sh:minCount 1 ] .
             ex:One a sh:RuleSet ; sh:hasRule ex:R1 . ex:Other a sh:RuleSet ; sh:hasRule ex:R2 .
             ex:R1 a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object 1 .
             ex:R2 a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:p ; sh:object 2 ."
        ));
        sparq_shacl::validate_strict(&graph(""), &shapes)
            .unwrap()
            .conforms
    };
    assert!(conforms("ex:One"));
    assert!(conforms("ex:Other"));
    assert!(!conforms("ex:One, ex:Other"));
    assert!(!conforms("sh:RulesEntailment"));
}

/// A rule of a shape gets its focus node as `$this`, so its query must not bind it. A rule
/// without a shape has no focus node.
#[test]
fn only_shape_rules_reserve_this() {
    let query = |body: &str| {
        let construct = "CONSTRUCT { ?this <urn:ex:p> <urn:ex:b> } WHERE";
        format!("a sh:SPARQLRule ; sh:construct '{construct} {{ {body} }}'")
    };
    let result = |shapes: String| {
        rules12::apply_rules(&graph("ex:x ex:q 1 ."), &graph(&shapes), None).map(|o| o.triples)
    };
    let of_shape = |body: &str| {
        result(format!(
            "ex:S sh:targetNode ex:a ; sh:rule ex:R . ex:R {} .",
            query(body)
        ))
    };
    let global = |body: &str| result(format!("ex:R {} .", query(body)));
    let binds = "BIND(<urn:ex:x> AS ?this)";
    assert!(has(&of_shape("").unwrap(), "a", "p", "b"));
    assert!(of_shape(binds).is_err());
    assert!(of_shape("VALUES ?this { <urn:ex:x> }").is_err());
    assert!(has(&global(binds).unwrap(), "x", "p", "b"));
    assert!(has(
        &global("VALUES ?this { <urn:ex:x> }").unwrap(),
        "x",
        "p",
        "b"
    ));
}

/// Every layer adds the rounds that it took.
#[test]
fn iterations_count_the_rounds_of_every_layer() {
    let rounds = |layers: usize| {
        let step = "CONSTRUCT { ?a <urn:ex:p> ?c } WHERE { ?a <urn:ex:p> ?b . ?b <urn:ex:p> ?c }";
        let rules: String = (0..layers)
            .map(|i| format!("ex:R{i} a sh:SPARQLRule ; sh:layer {i} ; sh:construct '{step}' .\n"))
            .collect();
        let data = graph("ex:a ex:p ex:b . ex:b ex:p ex:c . ex:c ex:p ex:d . ex:d ex:p ex:e .");
        rules12::apply_rules(&data, &graph(&rules), None)
            .unwrap()
            .iterations
    };
    // Paths of two and then of four steps, and a round that finds nothing.
    assert_eq!(rounds(1), 3);
    // The second layer finds nothing at once.
    assert_eq!(rounds(2), 4);
    assert_eq!(rounds(3), 5);
}
