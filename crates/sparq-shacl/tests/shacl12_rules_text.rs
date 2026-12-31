//! Rules of the SHACL 1.2 Inference Rules text, each on a small rule set of its own.
#![cfg(feature = "shacl-af")]

use sparq_core::Graph;
use sparq_shacl::rules12::apply_rules;

fn graph(text: &str) -> Graph {
    let prefixes = "@prefix sh: <http://www.w3.org/ns/shacl#> .
        @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
        @prefix sparql: <http://www.w3.org/ns/sparql#> .
        @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
        @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        @prefix owl: <http://www.w3.org/2002/07/owl#> .
        @prefix ex: <http://example.org/> .\n";
    Graph::load_str(&format!("{prefixes}{text}"), "turtle").unwrap()
}

/// The inferred triples, without the namespace of the examples.
fn infer(data: &str, shapes: &str) -> Result<Vec<String>, String> {
    let inferred = apply_rules(&graph(data), &graph(shapes), None)?;
    let short = |t: &oxrdf::Triple| t.to_string().replace("http://example.org/", "");
    Ok(inferred.triples.iter().map(short).collect())
}

const DATA: &str = "ex:a ex:p 1, 2 ; ex:q 5 . ex:b ex:p 3 .";

/// Node expressions with their values for `ex:a` and `ex:b` in [`DATA`].
const EXPRESSIONS: [(&str, &[&str], &[&str]); 9] = [
    ("[ shnex:sum [ shnex:pathValues ex:p ] ]", &["3"], &["3"]),
    ("[ shnex:max [ shnex:pathValues ex:p ] ]", &["2"], &["3"]),
    (
        "[ shnex:if [ shnex:exists [ shnex:pathValues ex:q ] ] ; shnex:then 1 ; shnex:else 0 ]",
        &["1"],
        &["0"],
    ),
    (
        "[ shnex:nodes [ shnex:pathValues ex:p ] ; shnex:filterShape [ sh:minInclusive 2 ] ]",
        &["2"],
        &["3"],
    ),
    (
        "[ sparql:plus ( 1 [ shnex:pathValues ex:q ] ) ]",
        &["6"],
        &[],
    ),
    ("[ ex:twice ( [ shnex:pathValues ex:q ] ) ]", &["10"], &[]),
    ("( [ shnex:pathValues ex:q ] 7 )", &["5", "7"], &["7"]),
    ("[ shnex:var 'focusNode' ]", &["<a>"], &["<b>"]),
    (
        "[ sh:select 'SELECT ?q { $this <http://example.org/q> ?q }' ]",
        &["5"],
        &[],
    ),
];

const FUNCTION: &str = "ex:twice a sh:ListParameterExpressionFunction ;
    rdfs:subClassOf sh:ListParameterExpression ;
    sh:bodyExpression [ sparql:multiply ( 2 [ shnex:arg 0 ] ) ] .";

/// The expected triples with `ex:value`, one for each node.
fn values(a: &[&str], b: &[&str]) -> Vec<String> {
    let integer = "http://www.w3.org/2001/XMLSchema#integer";
    let node = |v: &str| match v.parse::<i64>() {
        Ok(_) => format!("\"{v}\"^^<{integer}>"),
        Err(_) => v.to_owned(),
    };
    let of = |s: &'static str, vs: &[&str]| -> Vec<String> {
        vs.iter()
            .map(|v| format!("<{s}> <value> {}", node(v)))
            .collect()
    };
    let mut all = [of("a", a), of("b", b)].concat();
    all.sort();
    all
}

#[test]
fn a_triple_rule_takes_every_node_expression() {
    for (expr, a, b) in EXPRESSIONS {
        let shapes = format!(
            "{FUNCTION} ex:S sh:targetNode ex:a, ex:b ; sh:rule [ a sh:TripleRule ;
               sh:predicate ex:value ; sh:object {expr} ] ."
        );
        assert_eq!(infer(DATA, &shapes), Ok(values(a, b)), "{expr}");
    }
    for expr in ["[ ex:unknown ( 1 ) ]", "[ shnex:sum 1 ; shnex:min 1 ]"] {
        let shapes = format!(
            "ex:S sh:targetNode ex:a ; sh:rule ex:R .
             ex:R a sh:TripleRule ; sh:predicate ex:value ; sh:object {expr} ."
        );
        let error = infer(DATA, &shapes).unwrap_err();
        assert!(
            error.contains("sh:object on <http://example.org/R>"),
            "{error}"
        );
    }
}

/// `ex:R` copies the derived values of `ex:computed` to `ex:value`.
const COPY: &str = "ex:R a sh:SPARQLRule ; sh:expectedPredicate ex:computed ; sh:construct '''
    PREFIX ex: <http://example.org/> CONSTRUCT { ?s ex:value ?o } WHERE { ?s ex:computed ?o }''' .";

#[test]
fn a_rule_can_expect_every_derived_value() {
    for (expr, a, b) in EXPRESSIONS {
        for property in ["sh:values", "sh:defaultValue"] {
            let shapes = format!(
                "{FUNCTION} {COPY} ex:S sh:targetNode ex:a, ex:b ;
                   sh:property [ sh:path ex:computed ; {property} {expr} ] ."
            );
            assert_eq!(infer(DATA, &shapes), Ok(values(a, b)), "{property} {expr}");
        }
    }
    // The default is for the node without a value.
    let defaults = |more: &str| {
        let property = format!("sh:path ex:computed ; sh:defaultValue 9 {more}");
        infer(
            "ex:a ex:computed 4 ; ex:q 5 .",
            &format!("{COPY} ex:S sh:targetNode ex:a, ex:b ; sh:property [ {property} ] ."),
        )
    };
    assert_eq!(defaults(""), Ok(values(&["4"], &["9"])));
    let computed = "; sh:values [ shnex:pathValues ex:q ]";
    assert_eq!(defaults(computed), Ok(values(&["4", "5"], &["9"])));
}

/// The derived values of a property shape are focus nodes of the shapes below it.
#[test]
fn derived_values_are_focus_nodes_of_nested_property_shapes() {
    for link in [
        "sh:values [ shnex:pathValues ex:q ]",
        "sh:defaultValue [ shnex:pathValues ex:q ]",
    ] {
        let shapes = format!(
            "{COPY} ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:linked ; {link} ;
               sh:property [ sh:path ex:computed ; sh:values [ shnex:sum [ shnex:pathValues ex:p ] ] ] ] ."
        );
        let sum = infer("ex:a ex:q ex:b . ex:b ex:p 1, 2 .", &shapes);
        assert_eq!(sum, Ok(values(&[], &["3"])), "{link}");
    }
}

/// `sh:deactivated` of a shape can be an expression, which is computed for each focus node.
#[test]
fn a_shape_that_is_deactivated_for_a_node_gives_it_no_rules() {
    let off = "sh:deactivated [ sh:sparqlExpr '$this = <http://example.org/a>' ]";
    let rule = "sh:rule [ a sh:TripleRule ; sh:predicate ex:value ; sh:object 1 ]";
    let shape = format!("ex:S sh:targetNode ex:a, ex:b ; {off} ; {rule} .");
    assert_eq!(infer("", &shape), Ok(values(&[], &["1"])));

    let property = "sh:path ex:computed ; sh:values 1";
    for shapes in [
        format!("ex:S sh:targetNode ex:a, ex:b ; {off} ; sh:property [ {property} ] ."),
        format!("ex:S sh:targetNode ex:a, ex:b ; sh:property [ {property} ; {off} ] ."),
    ] {
        let shapes = format!("{COPY} {shapes}");
        assert_eq!(infer("", &shapes), Ok(values(&[], &["1"])), "{shapes}");
    }
    let failing = "sh:deactivated [ shnex:sum ( 'one' ) ]";
    let shape = format!("ex:S sh:targetNode ex:a ; {failing} ; {rule} .");
    assert!(infer("", &shape).is_err());
}

/// At the end of a layer the derived triples go, with their annotations.
#[test]
fn annotations_of_derived_triples_are_dropped() {
    let annotate = |more: &str| {
        format!(
            "ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:computed ; sh:values 1, 2 ] .
             ex:R a sh:SPARQLRule ; sh:expectedPredicate ex:computed ; sh:construct '''
               PREFIX ex: <http://example.org/>
               PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
               CONSTRUCT {{ ex:note rdf:reifies ?t ; ex:by ex:R . ex:x ex:saw ?o . {more} }}
               WHERE {{ ?s ex:computed ?o BIND (TRIPLE(?s, ex:computed, ?o) AS ?t) }}''' ."
        )
    };
    let count = |data: &str, more: &str| infer(data, &annotate(more)).unwrap().len();
    // Only `ex:saw` is left.
    assert_eq!(count("", ""), 1);
    // A rule infers the triple as well, or it was there before.
    assert_eq!(count("", "?s ex:computed ?o ."), 4);
    assert_eq!(count("ex:a ex:computed 1, 2 .", ""), 5);
}

#[test]
fn a_template_can_be_a_subclass_of_sparql_rule() {
    for class in ["sh:Rule", "sh:SPARQLRule"] {
        let shapes = format!(
            "ex:T a sh:SPARQLRuleTemplate ; rdfs:subClassOf {class} ;
               sh:parameter [ sh:path ex:amount ] ;
               sh:construct 'CONSTRUCT {{ <http://example.org/a> <http://example.org/value> $amount }} {{ }}' .
             ex:R a ex:T ; ex:amount 1 ."
        );
        assert_eq!(infer("", &shapes), Ok(values(&["1"], &[])), "{class}");
    }
}

/// These rule sets are ill-formed, whatever the order of their triples.
#[test]
fn ill_formed_rules_are_refused() {
    let rule = "a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:value ; sh:object 1";
    assert_eq!(
        infer("", &format!("ex:R {rule} ; sh:deactivated false .")),
        Ok(values(&["1"], &[]))
    );
    for values in ["true, false", "false, true"] {
        let error = infer("", &format!("ex:R {rule} ; sh:deactivated {values} .")).unwrap_err();
        assert!(error.contains("sh:deactivated"), "{error}");
    }
    let query = |other: &str| {
        let shapes = format!(
            "ex:R a sh:SPARQLRule ; sh:prefixes ex:One, ex:Two ;
               sh:construct 'CONSTRUCT {{ e:a e:value 1 }} {{ }}' .
             ex:One sh:declare [ sh:prefix 'e' ; sh:namespace 'http://example.org/' ] .
             ex:Two sh:declare [ sh:prefix 'e' ; sh:namespace '{other}' ] ."
        );
        infer("", &shapes)
    };
    assert_eq!(query("http://example.org/"), Ok(values(&["1"], &[])));
    assert!(query("http://example.com/").is_err());
}

/// `true` is the term `"true"^^xsd:boolean`, so `"1"^^xsd:boolean` neither turns a rule off nor
/// makes it run once.
#[test]
fn only_true_itself_sets_a_flag_of_a_rule() {
    let rule = |flag: &str| {
        let rule = "ex:R a sh:TripleRule ; sh:subject ex:a ; sh:predicate ex:r ;
            sh:object [ shnex:pathValues [ sh:zeroOrOnePath ex:r ] ; shnex:focusNode ex:a ]";
        let shapes = format!("{rule} ; {flag} .");
        infer(DATA, &shapes).unwrap().len()
    };
    let one = "\"1\"^^<http://www.w3.org/2001/XMLSchema#boolean>";
    assert_eq!(rule("sh:deactivated true"), 0);
    assert_eq!(rule(&format!("sh:deactivated {one}")), 1);
    let chain = |flag: &str| {
        let shapes = format!(
            "ex:R a sh:SPARQLRule ; {flag} ; sh:construct \"\"\"
                CONSTRUCT {{ <http://example.org/a> <http://example.org/r> ?next }} WHERE {{
                    {{ SELECT (COUNT(?o) + 1 AS ?next) {{ <http://example.org/a> <http://example.org/r> ?o }} }}
                    FILTER (?next < 4) }}\"\"\" ."
        );
        infer(DATA, &shapes).unwrap().len()
    };
    assert_eq!(chain("sh:runOnce true"), 1);
    assert_eq!(chain(&format!("sh:runOnce {one}")), 3);
}
