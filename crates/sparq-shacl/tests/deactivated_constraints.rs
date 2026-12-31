//! `sh:deactivated` of a single constraint, on the node of an `sh:sparql` constraint or in the
//! annotation of any other one. Its value can be computed for each focus node.

use sparq_core::Graph;
use sparq_shacl::{validate, validate_strict};

fn graph(text: &str) -> Graph {
    let prefixes = "@prefix sh: <http://www.w3.org/ns/shacl#> .
        @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
        @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
        @prefix ex: <http://example.org/> .\n";
    Graph::load_str(&format!("{prefixes}{text}"), "turtle").unwrap()
}

/// The local names of the focus nodes with a result, and the number of diagnostics.
fn checked(shapes: &str) -> (Vec<String>, usize) {
    let data = graph(
        "ex:on ex:p 1 ; ex:off false . ex:off ex:p 1 ; ex:off true . ex:both ex:p 1 ; ex:off true, false .",
    );
    let shapes = graph(shapes);
    let report = validate(&data, &shapes);
    let local = |term: &oxrdf::Term| {
        term.to_string()
            .trim_end_matches('>')
            .rsplit('/')
            .next()
            .unwrap()
            .to_owned()
    };
    let mut nodes: Vec<_> = report
        .results
        .iter()
        .map(|r| local(&r.focus_node))
        .collect();
    nodes.sort();
    nodes.dedup();
    let refused = validate_strict(&data, &shapes).err();
    let records = refused.map_or(0, |f| f.ill_formed.len() + f.pre_binding.len());
    assert_eq!(
        report.diagnostics.len(),
        records,
        "{:?}",
        report.diagnostics
    );
    (nodes, records)
}

const SELECT: &str = "sh:select 'SELECT $this { $this <http://example.org/p> 1 }'";
const TARGETS: &str = "sh:targetNode ex:on, ex:off, ex:both, ex:none";

/// Each form of a constraint that every focus node with a value of `ex:p` violates, with
/// `sh:deactivated` set to `value`.
fn forms(value: &str) -> Vec<String> {
    let annotated = |constraint: &str| {
        format!("ex:S {TARGETS} ; {constraint} {{| sh:deactivated {value} |}} .")
    };
    vec![
        format!("ex:S {TARGETS} ; sh:sparql [ {SELECT} ; sh:deactivated {value} ] ."),
        format!("ex:S {TARGETS} ; sh:sparql ex:Q . ex:Q {SELECT} ; sh:deactivated {value} ."),
        // The query can't run for many focus nodes at once.
        format!(
            "ex:S {TARGETS} ; sh:sparql [ {} ; sh:deactivated {value} ] .",
            SELECT.replace("1 }", "1 } LIMIT 1")
        ),
        annotated("sh:sparql ex:Q") + &format!("ex:Q {SELECT} ."),
        annotated("sh:path ex:p ; sh:maxCount 0"),
        annotated("sh:path ex:p ; sh:qualifiedValueShape [ sh:in (1) ] ; sh:qualifiedMaxCount 0"),
        annotated("sh:path ex:p ; sh:qualifiedMinCount 1 ; sh:qualifiedValueShape [ sh:in (2) ]")
            .replace("ex:none", "ex:on"),
        annotated("sh:path ex:p ; sh:flags 'i' ; sh:pattern 'x'"),
        annotated("ex:limit 0")
            + &format!(
                "ex:C a sh:ConstraintComponent ; sh:parameter [ sh:path ex:limit ] ; sh:nodeValidator [ {SELECT} ] ."
            ),
    ]
}

#[test]
fn a_constant_decides_for_all_focus_nodes() {
    let all = ["both", "off", "on"].map(String::from).to_vec();
    for shapes in forms("true") {
        assert_eq!(checked(&shapes), (vec![], 0), "{shapes}");
    }
    for shapes in forms("false") {
        assert_eq!(checked(&shapes), (all.clone(), 0), "{shapes}");
    }
    for value in ["'yes'", "ex:yes", "true, false"] {
        for shapes in forms(value) {
            let (nodes, records) = checked(&shapes);
            assert_eq!(records, 1, "{shapes}");
            if value != "true, false" {
                assert_eq!(nodes, all, "{shapes}");
            }
        }
    }
}

/// The text calls `"true"^^xsd:boolean` `true`, and `"1"^^xsd:boolean` is another term. It is so
/// for a constant and for the output of an expression.
#[test]
fn only_true_itself_deactivates() {
    let one = r#""1"^^xsd:boolean"#;
    for value in [
        one.to_owned(),
        format!("[ shnex:if true ; shnex:then {one} ]"),
    ] {
        for shapes in forms(&value) {
            assert_eq!(checked(&shapes).0, ["both", "off", "on"], "{shapes}");
        }
        let shape =
            format!("ex:S {TARGETS} ; sh:path ex:p ; sh:maxCount 0 ; sh:deactivated {value} .");
        assert_eq!(checked(&shape).0, ["both", "off", "on"], "{shape}");
    }
}

/// Only one annotation of a statement can have `sh:deactivated`. With more, one `true` is
/// enough, and that is on record.
#[test]
fn one_of_several_annotations_switches_a_constraint_off() {
    for (annotations, off) in [
        ("{| sh:deactivated true |} {| sh:deactivated true |}", true),
        ("{| sh:deactivated true |} {| sh:deactivated false |}", true),
        (
            "{| sh:deactivated false |} {| sh:deactivated false |}",
            false,
        ),
    ] {
        let shapes = format!("ex:S {TARGETS} ; sh:in () {annotations} .");
        let (nodes, records) = checked(&shapes);
        assert_eq!((nodes.is_empty(), records), (off, 1), "{shapes}");
    }
}

/// Only `true` as the sole output node switches a constraint off.
#[test]
fn a_query_decides_for_each_focus_node() {
    let rest = ["both", "on"].map(String::from).to_vec();
    let query = "[ sh:select 'SELECT ?off { $this <http://example.org/off> ?off }' ]";
    for shapes in forms(query) {
        assert_eq!(checked(&shapes), (rest.clone(), 0), "{shapes}");
    }
    for shapes in forms("[ sh:sparqlExpr 'STRENDS(STR($this), \"off\")' ]") {
        assert_eq!(checked(&shapes), (rest.clone(), 0), "{shapes}");
    }
    let all = ["both", "off", "on"].map(String::from).to_vec();
    for shapes in forms("[ sh:sparqlExpr 'STRENDS(' ]") {
        assert_eq!(checked(&shapes), (all.clone(), 1), "{shapes}");
    }
}

/// Other node expressions need the feature `shacl-af`. Without it they are on record.
#[test]
fn a_node_expression_decides_for_each_focus_node() {
    let af = cfg!(feature = "shacl-af");
    let nodes = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    for shapes in forms("[ shnex:pathValues ex:off ]") {
        let expected = if af {
            (nodes(&["both", "on"]), 0)
        } else {
            (nodes(&["both", "off", "on"]), 1)
        };
        assert_eq!(checked(&shapes), expected, "{shapes}");
    }
    // The shape inside this one is read as well.
    let filter = "[ shnex:exists [ shnex:nodes sh:this ;
        shnex:filterShape [ sh:path ex:off ; sh:hasValue false ] ] ]";
    for shapes in forms(filter) {
        let expected = if af {
            (nodes(&["off"]), 0)
        } else {
            (nodes(&["both", "off", "on"]), 1)
        };
        assert_eq!(checked(&shapes), expected, "{shapes}");
    }
    for shapes in forms("[ ex:unknown 1 ]") {
        assert_eq!(
            checked(&shapes),
            (nodes(&["both", "off", "on"]), 1),
            "{shapes}"
        );
    }
}

/// The annotation of `sh:expression` and `sh:nodeByExpression`, which are node expressions
/// themselves.
#[cfg(feature = "shacl-af")]
#[test]
fn an_expression_constraint_can_be_deactivated_too() {
    for constraint in [
        "sh:expression [ shnex:exists [ shnex:pathValues ex:none ] ]",
        "sh:expression false",
        "sh:nodeByExpression ex:Never",
    ] {
        for (value, expected) in [
            ("true", vec![]),
            ("[ shnex:pathValues ex:off ]", vec!["both", "on"]),
            (
                "[ sh:sparqlExpr '$this = <http://example.org/on>' ]",
                vec!["both", "off"],
            ),
        ] {
            let shapes = format!(
                "ex:S sh:targetNode ex:on, ex:off, ex:both ; {constraint} {{| sh:deactivated {value} |}} .
                 ex:Never sh:not [ sh:nodeKind sh:IRI ] ."
            );
            let (nodes, records) = checked(&shapes);
            assert_eq!(
                (nodes, records),
                (expected.iter().map(|n| n.to_string()).collect(), 0),
                "{shapes}"
            );
        }
    }
}

/// An expression that can't be evaluated is a failure for each focus node. The lenient report
/// still has the results.
#[cfg(feature = "shacl-af")]
#[test]
fn a_failed_expression_is_a_failure() {
    for shapes in forms("[ shnex:sum ( 'one' 1 ) ]") {
        let (nodes, records) = checked(&shapes);
        assert_eq!(nodes, ["both", "off", "on"], "{shapes}");
        assert!(records >= 3, "{shapes}");
    }
}
