//! Node expressions that compute the targets and the value nodes of a shape, or whether it is
//! deactivated: `sh:targetNode`, `sh:values`, `sh:defaultValue` and `sh:deactivated` in
//! SHACL 1.2 Core, with the functions of SHACL 1.2 Node Expressions. SPARQL-based expressions
//! work in every build, the others need the feature `shacl-af`.

use sparq_core::Graph;
use sparq_shacl::{validate, validate_strict, ShaclFailure};

const PREFIXES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
    @prefix sparql: <http://www.w3.org/ns/sparql#> .
    @prefix ex: <http://example.org/> .\n";

const DATA: &str = "ex:a a ex:C ; ex:p 1, 2 . ex:b a ex:C ; ex:q 5 . ex:c ex:p 3 .";

fn graph(text: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{text}"), "turtle").unwrap()
}

/// The focus nodes and values of the results, in order.
#[cfg(feature = "shacl-af")]
fn results(shapes: &str) -> Vec<(String, String)> {
    let (data, shapes) = (graph(DATA), graph(shapes));
    let name = |term: &oxrdf::Term| match term {
        oxrdf::Term::Literal(literal) => literal.value().to_string(),
        other => other.to_string().replace("http://example.org/", ""),
    };
    let report = validate_strict(&data, &shapes).unwrap();
    let mut results: Vec<_> = report
        .results
        .iter()
        .map(|r| {
            let value = r.value.as_ref().map(name);
            (name(&r.focus_node), value.unwrap_or_default())
        })
        .collect();
    results.sort();
    results
}

fn failure(shapes: &str) -> ShaclFailure {
    let (data, shapes) = (graph(DATA), graph(shapes));
    assert!(!validate(&data, &shapes).diagnostics.is_empty());
    validate_strict(&data, &shapes).unwrap_err()
}

#[cfg(feature = "shacl-af")]
#[test]
fn an_expression_computes_the_target_nodes() {
    for (target, expected) in [
        ("ex:a", vec!["<a>"]),
        ("[shnex:instancesOf ex:C]", vec!["<a>", "<b>"]),
        ("(ex:a ex:c)", vec!["<a>", "<c>"]),
        ("[]", vec![]),
        (
            "[shnex:nodes [shnex:instancesOf ex:C]; shnex:filterShape [
                sh:property [sh:path ex:q; sh:minCount 1]]]",
            vec!["<b>"],
        ),
        // The expression sees the data graph, and the shape is its focus node.
        ("[shnex:pathValues ex:p]", vec![]),
        ("[shnex:var \"focusNode\"]", vec!["<S>"]),
        ("[shnex:instancesOf ex:C], ex:c", vec!["<a>", "<b>", "<c>"]),
        ("[shnex:instancesOf ex:C], (ex:a)", vec!["<a>", "<b>"]),
    ] {
        let shapes = format!("ex:S ex:p ex:a; sh:targetNode {target}; sh:nodeKind sh:Literal .");
        let focus: Vec<_> = results(&shapes).into_iter().map(|(f, _)| f).collect();
        assert_eq!(focus, expected, "{target}");
    }
}

/// `sh:values` adds to the nodes of the path, and `sh:defaultValue` needs an empty set.
#[cfg(feature = "shacl-af")]
#[test]
fn an_expression_computes_the_value_nodes() {
    let values = |path: &str, more: &str| {
        let shapes =
            format!("ex:S sh:targetNode ex:a; sh:path {path}; {more}; sh:nodeKind sh:BlankNode .");
        let values = results(&shapes).into_iter().map(|(_, value)| value);
        values.collect::<Vec<_>>()
    };
    let count = "[shnex:count [shnex:pathValues ex:p]]";
    for (expr, expected) in [
        (count, vec!["2"]),
        ("[sparql:plus (3 4)]", vec!["7"]),
        ("(8 9 8)", vec!["8", "9"]),
        ("[]", vec![]),
        (
            "<<( ex:a ex:p 1 )>>",
            vec!["<<( <a> <p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> )>>"],
        ),
    ] {
        assert_eq!(values("ex:none", &format!("sh:values {expr}")), expected);
        assert_eq!(
            values("ex:none", &format!("sh:defaultValue {expr}")),
            expected
        );
    }
    assert_eq!(values("ex:p", "sh:values (2 8)"), ["1", "2", "8"]);
    assert_eq!(values("ex:p", "sh:defaultValue (2 8)"), ["1", "2"]);
    let both = "sh:values [shnex:pathValues ex:q]; sh:defaultValue (8)";
    assert_eq!(values("ex:none", both), ["8"]);
    let both = "sh:values [shnex:pathValues ex:p]; sh:defaultValue (8)";
    assert_eq!(values("ex:none", both), ["1", "2"]);
}

/// The value is computed for each focus node, also for a shape below another one.
#[cfg(feature = "shacl-af")]
#[test]
fn each_focus_node_has_its_own_values() {
    let property = "sh:path ex:sum; sh:values [shnex:sum [shnex:pathValues ex:p]]; sh:in (0)";
    for shapes in [
        format!("ex:S sh:targetNode ex:a, ex:b, ex:c; {property} ."),
        format!("ex:S sh:targetNode ex:a, ex:b, ex:c; sh:property [{property}] ."),
    ] {
        let expected = [("<a>", "3"), ("<c>", "3")];
        assert_eq!(
            results(&shapes),
            expected.map(|(f, v)| (f.to_string(), v.to_string()))
        );
    }
}

/// A shape is deactivated for the focus nodes for which the expression gives `true` alone.
#[cfg(feature = "shacl-af")]
#[test]
fn an_expression_deactivates_a_shape_for_some_focus_nodes() {
    let both = vec!["<a>", "<b>"];
    for (expr, expected) in [
        ("[shnex:exists [shnex:pathValues ex:q]]", vec!["<a>"]),
        ("(true)", vec![]),
        ("(false)", both.clone()),
        ("(true true)", both.clone()),
        ("[]", both),
    ] {
        let shapes =
            format!("ex:S sh:targetClass ex:C; sh:nodeKind sh:Literal; sh:deactivated {expr} .");
        let focus: Vec<_> = results(&shapes).into_iter().map(|(f, _)| f).collect();
        assert_eq!(focus, expected, "{expr}");
    }
}

/// Nothing is left out without a word: an expression that is no function is ill-formed, and
/// one without a result is a failure.
#[cfg(feature = "shacl-af")]
#[test]
fn expressions_that_cannot_be_evaluated_are_reported() {
    for predicate in ["targetNode", "values", "defaultValue", "deactivated"] {
        let shape = |expr: &str| {
            failure(&format!(
                "ex:S sh:targetNode ex:a; sh:path ex:none; sh:minCount 1; sh:{predicate} {expr} ."
            ))
        };
        for expr in ["[ex:unknown 1]", "[shnex:limit \"x\"; shnex:nodes (1)]"] {
            let failure = shape(expr);
            assert_eq!(failure.ill_formed.len(), 1, "{predicate} {expr}");
            assert!(failure.ill_formed[0].predicate.ends_with(predicate));
            assert!(failure.pre_binding.is_empty());
        }
        let failure = shape("[shnex:sum (\"x\")]");
        assert_eq!(failure.pre_binding.len(), 1, "{predicate}");
        assert!(failure.ill_formed.is_empty());
    }
}

/// Without the feature, an expression that is not SPARQL-based is reported, too.
#[cfg(not(feature = "shacl-af"))]
#[test]
fn expressions_that_need_the_feature_are_reported() {
    for predicate in ["targetNode", "values", "defaultValue", "deactivated"] {
        for expr in ["[shnex:instancesOf ex:C]", "(true)", "[]"] {
            let failure = failure(&format!(
                "ex:S sh:targetNode ex:a; sh:path ex:none; sh:minCount 1; sh:{predicate} {expr} ."
            ));
            assert_eq!(failure.ill_formed.len(), 1, "{predicate} {expr}");
            let reported = &failure.ill_formed[0];
            assert!(reported.predicate.ends_with(predicate));
            assert!(reported.message.contains("needs the feature shacl-af"));
        }
    }
}

/// A constant is no node expression that could give `true`.
#[test]
fn only_a_boolean_or_an_expression_deactivates() {
    for value in ["ex:yes", "5", "'yes'", "[sh:select 'SELECT']"] {
        let failure = failure(&format!(
            "ex:S sh:targetNode ex:a; sh:deactivated {value} ."
        ));
        let of_boolean = |i: &&sparq_shacl::IllFormedConstruct| i.message.contains("boolean");
        assert_eq!(
            failure.ill_formed.iter().filter(of_boolean).count(),
            1,
            "{value}"
        );
    }
}

/// A shape can depend on a value that depends on the shape. That has no answer.
#[cfg(feature = "shacl-af")]
#[test]
fn a_value_that_depends_on_itself_is_a_failure() {
    let failure = failure(
        "ex:S sh:targetNode ex:a; sh:property [sh:path ex:none; sh:maxCount 0;
            sh:values [shnex:nodes (ex:a); shnex:filterShape ex:S]] .",
    );
    assert!(!failure.pre_binding.is_empty());
}

/// Shapes inside an expression are read as completely as others.
#[cfg(feature = "shacl-af")]
#[test]
fn shapes_inside_expressions_have_siblings_and_expressions() {
    let filter = |shape: &str, value: &str| {
        let shapes = format!(
            "ex:S sh:targetNode ex:a; sh:path ex:none; sh:nodeKind sh:BlankNode;
                sh:values [shnex:nodes {value}; shnex:filterShape [{shape}]] ."
        );
        let values = results(&shapes).into_iter().map(|(_, value)| value);
        values.collect::<Vec<_>>()
    };
    // The values of the inner shape are computed as well: 3 for ex:a and ex:c, 0 for ex:b.
    let sum = "sh:property [sh:path ex:sum; sh:hasValue 3;
        sh:values [shnex:sum [shnex:pathValues ex:p]]]";
    assert_eq!(filter(sum, "(ex:a ex:b ex:c)"), ["<a>", "<c>"]);
    // 2 conforms to the shapes of both properties, so it counts for neither.
    let sibling = |shape: &str| {
        format!(
            "[sh:path ex:p; sh:qualifiedValueShape [{shape}]; sh:qualifiedMinCount 1;
                sh:qualifiedValueShapesDisjoint true]"
        )
    };
    let one = sibling("sh:maxInclusive 2");
    let two = sibling("sh:minInclusive 2");
    assert_eq!(filter(&format!("sh:property {one}"), "(ex:a)"), ["<a>"]);
    let disjoint = format!("sh:property {one}, {two}");
    assert_eq!(filter(&disjoint, "(ex:a)"), [""; 0]);
    let apart = format!("sh:property {two}, {}", sibling("sh:maxInclusive 1"));
    assert_eq!(filter(&apart, "(ex:a ex:c)"), ["<a>"]);
    let expression = "sh:expression [sparql:less-than ([shnex:var \"value\"] 3)]";
    assert_eq!(filter(expression, "(1 2 3 4)"), ["1", "2"]);
    let nested = format!("sh:not [sh:not [{expression}]]");
    assert_eq!(filter(&nested, "(1 2 3 4)"), ["1", "2"]);
}

/// Rules use the same targets as constraints.
#[cfg(feature = "shacl-af")]
#[test]
fn rules_apply_to_computed_targets() {
    let shapes = graph(
        "ex:S sh:targetNode [shnex:instancesOf ex:C]; sh:rule [a sh:TripleRule;
            sh:subject sh:this; sh:predicate ex:found; sh:object true] .",
    );
    let inference = sparq_shacl::rules::apply_rules(&graph(DATA), &shapes);
    let mut subjects: Vec<_> = inference
        .triples
        .iter()
        .map(|t| t.subject.to_string())
        .collect();
    subjects.sort();
    assert_eq!(
        subjects,
        ["<http://example.org/a>", "<http://example.org/b>"]
    );
}
