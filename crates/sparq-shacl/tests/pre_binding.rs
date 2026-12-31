//! "Pre-binding of Variables in SPARQL Queries" in SHACL 1.2 SPARQL Extensions, for the
//! queries that the W3C `sparql/pre-binding` tests leave out: node expressions, targets,
//! validators that read their shape, and SPARQL rules.

use sparq_core::Graph;
use sparq_shacl::{validate, validate_strict, validate_strict_shacl10, ValidationReport};

const PREFIXES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <urn:ex:> .\n";

const DATA: &str = "ex:a a ex:P ; ex:v 1 , 2 . ex:b a ex:P ; ex:v 3 .";

fn graph(turtle: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{turtle}"), "turtle").unwrap()
}

/// The lenient report, after checking that strict validation accepts the shapes graph and
/// finds the same results.
#[track_caller]
fn report(data: &str, shapes: &str) -> ValidationReport {
    let (data, shapes) = (graph(data), graph(shapes));
    let report = validate(&data, &shapes);
    assert_eq!(report.diagnostics.len(), 0, "{:?}", report.diagnostics);
    let strict = validate_strict(&data, &shapes).unwrap();
    assert_eq!(strict.results.len(), report.results.len());
    report
}

/// The focus nodes of the violations, sorted.
fn focus_nodes(report: &ValidationReport) -> Vec<String> {
    let mut nodes: Vec<_> = report
        .results
        .iter()
        .map(|r| r.focus_node.to_string())
        .collect();
    nodes.sort();
    nodes
}

/// Strict validation fails, and lenient validation leaves the query out and says so.
#[track_caller]
fn assert_rejected(shapes: &str, message: &str) {
    let (data, shapes) = (graph(DATA), graph(shapes));
    for strict in [
        validate_strict(&data, &shapes),
        validate_strict_shacl10(&data, &shapes),
    ] {
        let failure = strict.expect_err(message);
        assert_eq!(failure.pre_binding.len(), 1, "{failure}");
        assert_eq!(failure.ill_formed.len(), 0, "{failure}");
        assert!(
            failure.pre_binding[0].message.contains(message),
            "{failure}"
        );
    }
    let report = validate(&data, &shapes);
    assert!(report.conforms, "{:?}", report.results);
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("{message}: {:?}", report.diagnostics)
    };
    assert_eq!(
        diagnostic.source_component,
        "http://www.w3.org/ns/shacl#failure"
    );
    assert!(diagnostic.message.contains(message), "{diagnostic:?}");
}

/// The queries that break one rule each, and a part of the message.
const REJECTED: [(&str, &str); 3] = [
    ("$this ex:v ?x MINUS { $this ex:w ?x }", "MINUS"),
    ("VALUES ?this { ex:a } $this ex:v ?x", "VALUES"),
    ("?y ex:v ?x BIND (ex:b AS ?this)", "BIND"),
];

/// SHACL 1.0 allows no `VALUES` anywhere in a query. SHACL 1.2 allows it for other variables.
#[test]
fn shacl_1_0_finds_values_in_every_part_of_a_query() {
    let values = "VALUES ?x { 1 }";
    for (body, legacy) in [
        ("$this ex:v ?x", true),
        ("$this ex:v ?x FILTER EXISTS { PART }", false),
        (
            "$this ex:v ?x FILTER (EXISTS { PART } && EXISTS { ?y ex:v ?x })",
            false,
        ),
        (
            "$this ex:v ?x FILTER (EXISTS { ?y ex:v ?x } && EXISTS { PART })",
            false,
        ),
        (
            "$this ex:v ?x FILTER (EXISTS { PART } && EXISTS { PART })",
            false,
        ),
        ("{ $this ex:v ?x PART } UNION { $this ex:v ?x }", false),
        ("{ $this ex:v ?x } UNION { $this ex:v ?x PART }", false),
        ("$this ex:v ?x OPTIONAL { PART }", false),
        ("GRAPH ?g { $this ex:v ?x PART }", false),
    ] {
        let body = expand(&body.replace("PART", values));
        let shapes = graph(&format!(
            "ex:S a sh:NodeShape ; sh:targetNode ex:a ; sh:sparql [ sh:select \"SELECT $this {{ {body} }}\" ] ."
        ));
        let data = graph(DATA);
        assert!(validate_strict(&data, &shapes).is_ok(), "{body}");
        let strict = validate_strict_shacl10(&data, &shapes);
        assert_eq!(strict.is_ok(), legacy, "{body}");
    }
}

/// SPARQL text with the `ex:` names written out.
fn expand(query: &str) -> String {
    let mut out = String::new();
    let mut rest = query;
    while let Some(start) = rest.find("ex:") {
        let name = &rest[start + 3..];
        let end = name
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(name.len());
        out.push_str(&rest[..start]);
        out.push_str(&format!("<urn:ex:{}>", &name[..end]));
        rest = &name[end..];
    }
    out + rest
}

/// SHACL 1.2 Core evaluates a target's node expression with the shape as its focus node.
#[test]
fn a_target_query_reads_the_shape_as_this() {
    let target = |shape: &str| {
        let query = expand("SELECT ?x { $this ex:targets ?class . ?x a ?class }");
        format!(
            r#"{shape} a sh:NodeShape ; sh:nodeKind sh:Literal ;
               sh:targetNode [ sh:select "{query}" ] ."#
        )
    };
    let data = format!("{DATA} ex:c a ex:Q . ex:S ex:targets ex:P . ex:T ex:targets ex:Q .");
    let report = report(&data, &(target("ex:S") + &target("ex:T") + &target("ex:U")));
    let mut found: Vec<_> = report
        .results
        .iter()
        .map(|r| (r.source_shape.to_string(), r.focus_node.to_string()))
        .collect();
    found.sort();
    let expected = [("S", "a"), ("S", "b"), ("T", "c")]
        .map(|(shape, node)| (format!("<urn:ex:{shape}>"), format!("<urn:ex:{node}>")));
    assert_eq!(found, expected);
}

#[test]
fn node_expression_queries_follow_the_pre_binding_rules() {
    for (body, message) in REJECTED {
        let query = expand(&format!("SELECT ?x {{ {body} }}"));
        for shape in [
            format!(
                "a sh:PropertyShape ; sh:path ex:none ; sh:maxCount 0 ; \
                 sh:targetNode ex:a ; sh:values [ sh:select \"{query}\" ]"
            ),
            // The query is not a target in place of its results either.
            format!(
                "a sh:NodeShape ; sh:nodeKind sh:Literal ; sh:targetNode [ sh:select \"{query}\" ]"
            ),
        ] {
            assert_rejected(&format!("ex:S {shape} ."), message);
        }
    }
}

/// A blank node in place of a target node is a node expression. One that cannot be read selects
/// nothing and is reported.
#[test]
fn a_malformed_target_query_selects_nothing() {
    let shapes = |target: &str| {
        graph(&format!(
            "ex:S a sh:NodeShape ; sh:nodeKind sh:Literal ; sh:targetNode {target} ."
        ))
    };
    for malformed in [r#"[ sh:select "SELECT" ]"#, "[ ex:v 1 ]"] {
        let malformed = shapes(malformed);
        let report = validate(&graph(DATA), &malformed);
        assert!(report.conforms, "{:?}", report.results);
        assert_eq!(report.diagnostics.len(), 1);
        assert!(validate_strict(&graph(DATA), &malformed).is_err());
    }
}

/// A component whose ASK or SELECT validator runs `query`, on `ex:a` with the value 1.
fn component(slot: &str, query: &str) -> String {
    let (class, key) = if query.starts_with("ASK") {
        ("SPARQLAskValidator", "ask")
    } else {
        ("SPARQLSelectValidator", "select")
    };
    let query = expand(query);
    format!(
        r#"ex:C a sh:ConstraintComponent ; sh:parameter [ sh:path ex:k ] ;
             {slot} [ a sh:{class} ; sh:{key} "{query}" ] .
           ex:S a sh:NodeShape ; sh:targetNode ex:a ; ex:k 1 ; ex:mark ex:Mark ."#
    )
}

#[test]
fn a_validator_reads_its_shape_and_the_shapes_graph() {
    for (test, holds) in [
        ("$currentShape = ex:S", true),
        ("$currentShape = ex:C", false),
        (
            "EXISTS { GRAPH $shapesGraph { $currentShape ex:mark ex:Mark } }",
            true,
        ),
        (
            "EXISTS { GRAPH $shapesGraph { $currentShape ex:mark ex:Other } }",
            false,
        ),
        // The default graph is still the data graph.
        ("EXISTS { $currentShape ex:mark ex:Mark }", false),
        ("EXISTS { GRAPH $shapesGraph { ?s ex:k $k } }", true),
    ] {
        let shapes = component("sh:validator", &format!("ASK {{ FILTER ({test}) }}"));
        assert_eq!(report(DATA, &shapes).conforms, holds, "{test}");
        let shapes = component(
            "sh:nodeValidator",
            &format!("SELECT $this {{ FILTER ({test}) }}"),
        );
        assert_eq!(report(DATA, &shapes).conforms, !holds, "{test}");
    }
}

#[test]
fn a_validator_must_not_bind_what_it_reads_about_its_shape() {
    for name in ["currentShape", "shapesGraph"] {
        for (body, message) in [
            (format!("BIND (ex:S AS ?{name})"), "BIND"),
            (format!("VALUES ?{name} {{ ex:S }}"), "VALUES"),
        ] {
            for form in ["ASK", "SELECT $this"] {
                let query = format!("{form} {{ {body} }}");
                assert_rejected(&component("sh:nodeValidator", &query), message);
            }
        }
    }
}

/// SHACL 1.2 doesn't reserve the two names, so a component can have such a parameter.
#[test]
fn a_parameter_takes_precedence_over_a_variable_about_the_shape() {
    for name in ["currentShape", "shapesGraph"] {
        let query = expand(&format!("ASK {{ FILTER (${name} = ex:Mine) }}"));
        let shapes = format!(
            r#"ex:C a sh:ConstraintComponent ; sh:parameter [ sh:path ex:{name} ] ;
                 sh:validator [ a sh:SPARQLAskValidator ; sh:ask "{query}" ] .
               ex:S a sh:NodeShape ; sh:targetNode ex:a ; ex:{name} ex:Mine .
               ex:T a sh:NodeShape ; sh:targetNode ex:b ; ex:{name} ex:Other ."#
        );
        assert_eq!(focus_nodes(&report(DATA, &shapes)), ["<urn:ex:b>"]);
        // Also when the value is a blank node, which a VALUES table can't hold.
        let shapes = shapes
            .replace(
                &format!("(${name} = <urn:ex:Mine>)"),
                &format!("(isBlank(${name}) && !EXISTS {{ GRAPH ${name} {{}} }})"),
            )
            .replace(&format!("ex:{name} ex:Mine"), &format!("ex:{name} []"));
        assert_eq!(focus_nodes(&report(DATA, &shapes)), ["<urn:ex:b>"]);
    }
}

#[cfg(feature = "shacl-af")]
mod rules {
    use super::*;
    use sparq_shacl::{apply_rules, validate_with_domain, FactDomain, Inference};

    fn infer(data: &str, target: &str, construct: &str) -> Inference {
        let construct = expand(construct);
        let shapes = graph(&format!(
            r#"ex:S a sh:NodeShape ; {target} ;
                 sh:rule [ a sh:SPARQLRule ; sh:construct "{construct}" ] ."#
        ));
        apply_rules(&graph(data), &shapes)
    }

    /// The inferred `ex:r` triples as `subject object`, sorted, without `urn:ex:` and datatypes.
    #[track_caller]
    fn inferred(construct: &str) -> Vec<String> {
        let inference = infer(DATA, "sh:targetClass ex:P", construct);
        assert_eq!(inference.failures.len(), 0, "{:?}", inference.failures);
        let short = |term: String| {
            let term = term.split("^^").next().unwrap();
            term.replace("urn:ex:", "").replace(['<', '>', '"'], "")
        };
        let mut found: Vec<_> = inference
            .triples
            .iter()
            .inspect(|t| assert_eq!(t.predicate.as_str(), "urn:ex:r"))
            .map(|t| {
                format!(
                    "{} {}",
                    short(t.subject.to_string()),
                    short(t.object.to_string())
                )
            })
            .collect();
        found.sort();
        found
    }

    #[test]
    fn this_is_bound_in_every_part_of_a_construct() {
        for (where_clause, expected) in [
            // Not in scope of a VALUES table at the end of the query.
            ("{ ?o ex:v ?x FILTER (?o != $this) }", &["a b", "b a"][..]),
            (
                "OPTIONAL { ?o ex:v ?x FILTER (?o != $this) }",
                &["a b", "b a"],
            ),
            (
                "{ ?o ex:v 1 } UNION { $this ex:v 3 . ?o ex:v 3 }",
                &["a a", "b a", "b b"],
            ),
            // One count for each focus node, not one over all of them.
            (
                "{ SELECT $this (COUNT(?x) AS ?o) { $this ex:v ?x } GROUP BY $this }",
                &["a 2", "b 1"],
            ),
        ] {
            let construct = format!("CONSTRUCT {{ $this ex:r ?o }} WHERE {{ {where_clause} }}");
            assert_eq!(inferred(&construct), expected, "{where_clause}");
        }
    }

    /// The count is over the focus node alone. The sub-SELECT hides `$this`, so only a
    /// template that does without it produces a triple.
    #[test]
    fn a_sub_select_that_hides_this_still_reads_it() {
        let count = "{ { SELECT (COUNT(?x) AS ?n) { $this ex:v ?x } } }";
        let construct = format!("CONSTRUCT {{ ex:s ex:r ?n }} WHERE {count}");
        assert_eq!(inferred(&construct), ["s 1", "s 2"]);
        let construct = format!("CONSTRUCT {{ $this ex:r ?n }} WHERE {count}");
        assert_eq!(inferred(&construct), [""; 0]);
    }

    /// The text after the last brace is no part of the pattern.
    #[test]
    fn a_construct_can_end_in_any_form() {
        for construct in [
            "CONSTRUCT { $this ex:r ?o } WHERE { $this ex:v ?o } # }",
            "CONSTRUCT { $this ex:r ?o } WHERE { $this ex:v ?o } ORDER BY ?o LIMIT 9 # }",
        ] {
            assert_eq!(inferred(construct), ["a 1", "a 2", "b 3"], "{construct}");
        }
    }

    #[test]
    fn a_blank_focus_node_is_bound() {
        let data = "[] a ex:P ; ex:v 1 . ex:other ex:v 2 .";
        let inference = infer(
            data,
            "sh:targetClass ex:P",
            "CONSTRUCT { $this ex:r ?o } WHERE { $this ex:v ?o }",
        );
        let [triple] = inference.triples.as_slice() else {
            panic!("{:?}", inference.triples)
        };
        assert!(triple.subject.is_blank_node());
        assert!(triple.object.to_string().starts_with("\"1\""));
    }

    #[test]
    fn a_target_query_reads_the_shape_as_this() {
        let query = expand("SELECT ?x { $this ex:targets ?x }");
        let data = format!("{DATA} ex:S ex:targets ex:a . ex:T ex:targets ex:b .");
        let inference = infer(
            &data,
            &format!(r#"sh:targetNode [ sh:select "{query}" ]"#),
            "CONSTRUCT { $this ex:r ex:done } WHERE { }",
        );
        let subjects: Vec<_> = inference
            .triples
            .iter()
            .map(|t| t.subject.to_string())
            .collect();
        assert_eq!(subjects, ["<urn:ex:a>"]);
    }

    #[test]
    fn a_rule_that_breaks_the_pre_binding_rules_is_reported() {
        for (body, message) in REJECTED {
            let construct = expand(&format!("CONSTRUCT {{ $this ex:r ?x }} WHERE {{ {body} }}"));
            let shapes = graph(&format!(
                r#"ex:S a sh:NodeShape ; sh:targetClass ex:P ;
                     sh:rule ex:bad , [ a sh:TripleRule ; sh:subject sh:this ;
                       sh:predicate ex:r ; sh:object ex:o ] .
                   ex:bad a sh:SPARQLRule ; sh:construct "{construct}" ."#
            ));
            let data = graph(DATA);
            let inference = apply_rules(&data, &shapes);
            // The other rule still runs.
            assert_eq!(inference.triples.len(), 2, "{message}");
            let [failure] = inference.failures.as_slice() else {
                panic!("{message}: {:?}", inference.failures)
            };
            assert_eq!(failure.node.to_string(), "<urn:ex:bad>");
            assert!(failure.message.contains(message), "{failure:?}");

            let report = validate_with_domain(&data, &shapes, FactDomain::AssertedPlusInferred);
            let [diagnostic] = report.diagnostics.as_slice() else {
                panic!("{message}: {:?}", report.diagnostics)
            };
            assert_eq!(diagnostic.source_shape, failure.node);
            assert_eq!(diagnostic.message, failure.message);
        }
    }

    /// Without any other rule, the failure is still in the result.
    #[test]
    fn a_failure_is_reported_when_no_rule_runs() {
        let inference = infer(
            DATA,
            "sh:targetClass ex:P",
            "CONSTRUCT { $this ex:r ?x } WHERE { $this ex:v ?x MINUS { $this ex:w ?x } }",
        );
        assert_eq!(inference.triples.len(), 0);
        assert_eq!(inference.failures.len(), 1);
    }
}
