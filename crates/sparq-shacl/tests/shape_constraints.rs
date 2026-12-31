//! Constraints on lists, classes, counts and reifiers, and the texts of the report, where
//! a value just inside a limit must pass and the next one must not.

use sparq_core::Graph;
use sparq_shacl::{validate, ValidationReport, ValidationResult};
use std::fmt::Write;

const PREFIXES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix ex: <http://example.org/> .
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

fn report(data: &str, shapes: &str) -> ValidationReport {
    let load = |text: &str| Graph::load_str(&format!("{PREFIXES}{text}"), "turtle").unwrap();
    validate(&load(data), &load(shapes))
}

/// The focus nodes with a result, each once for each result.
fn failing(data: &str, shapes: &str) -> Vec<String> {
    let results = report(data, shapes).results;
    let mut nodes: Vec<_> = results
        .iter()
        .map(|r| r.focus_node.to_string().replace("http://example.org/", ""))
        .collect();
    nodes.sort();
    nodes
}

const LISTS: &str = "ex:one a ex:T ; ex:l (1) . ex:two a ex:T ; ex:l (1 2) .
    ex:three a ex:T ; ex:l (1 2 3) . ex:none a ex:T ; ex:l () .
    ex:broken a ex:T ; ex:l [ rdf:first 1 ] .";

#[test]
fn list_lengths_are_inclusive_limits() {
    let shape = |constraint: &str| {
        format!("ex:S sh:targetClass ex:T ; sh:property [ sh:path ex:l ; {constraint} ] .")
    };
    assert_eq!(
        failing(LISTS, &shape("sh:maxListLength 2")),
        ["<broken>", "<three>"]
    );
    assert_eq!(
        failing(LISTS, &shape("sh:minListLength 2")),
        ["<broken>", "<none>", "<one>"]
    );
    assert_eq!(
        failing(LISTS, &shape("sh:minListLength 2 ; sh:maxListLength 2")),
        ["<broken>", "<broken>", "<none>", "<one>", "<three>"]
    );
}

#[test]
fn a_qualified_maximum_allows_as_many_values() {
    let data = "ex:x a ex:T ; ex:p 1, 2 . ex:y a ex:T ; ex:p 1, 2, 3 . ex:z a ex:T ; ex:p 1, 'a' .";
    let shape = |limits: &str| {
        format!(
            "ex:S sh:targetClass ex:T ; sh:property [ sh:path ex:p ;
               sh:qualifiedValueShape [ sh:datatype xsd:integer ] ; {limits} ] ."
        )
    };
    assert_eq!(failing(data, &shape("sh:qualifiedMaxCount 2")), ["<y>"]);
    assert_eq!(failing(data, &shape("sh:qualifiedMinCount 2")), ["<z>"]);
}

/// Two property shapes whose qualified shapes overlap count a value twice, unless
/// `sh:qualifiedValueShapesDisjoint` says otherwise.
#[test]
fn qualified_shapes_overlap_unless_declared_disjoint() {
    let data = "ex:x a ex:T ; ex:p 5 .";
    let shape = |extra: &str| {
        format!(
            "ex:S sh:targetClass ex:T ;
               sh:property [ sh:path ex:p ; sh:qualifiedValueShape [ sh:minInclusive 1 ] ;
                 sh:qualifiedMinCount 1 {extra} ] ;
               sh:property [ sh:path ex:p ; sh:qualifiedValueShape [ sh:maxInclusive 9 ] ;
                 sh:qualifiedMinCount 1 {extra} ] ."
        )
    };
    assert_eq!(failing(data, &shape("")), [""; 0]);
    let disjoint = shape("; sh:qualifiedValueShapesDisjoint true");
    assert_eq!(failing(data, &disjoint), ["<x>", "<x>"]);
    let third = "ex:S sh:property [ sh:path ex:q ; sh:maxCount 1 ] .";
    assert_eq!(
        failing(data, &format!("{disjoint} {third}")),
        ["<x>", "<x>"]
    );
}

/// On a node shape the value is the focus node itself.
#[test]
fn a_node_shape_checks_the_classes_of_its_focus_node() {
    let data = "ex:Sub rdfs:subClassOf ex:B .
        ex:a a ex:T, ex:A . ex:b a ex:T, ex:Sub . ex:c a ex:T, ex:C . ex:d a ex:T .";
    let shape = |classes: &str| format!("ex:S sh:targetClass ex:T ; sh:class {classes} .");
    assert_eq!(failing(data, &shape("ex:B")), ["<a>", "<c>", "<d>"]);
    assert_eq!(failing(data, &shape("(ex:A ex:B)")), ["<c>", "<d>"]);
    // A focus node that the data does not mention belongs to no class.
    let elsewhere = |classes: &str| format!("ex:S sh:targetNode ex:gone ; sh:class {classes} .");
    assert_eq!(failing(data, &elsewhere("ex:B")), ["<gone>"]);
    assert_eq!(failing(data, &elsewhere("(ex:A ex:B)")), ["<gone>"]);
    let result = &report(data, &elsewhere("(ex:A ex:B)")).results[0];
    assert_eq!(
        result.message_text(),
        "Value does not have any of the allowed classes <http://example.org/A> <http://example.org/B>"
    );
}

#[test]
fn a_blank_node_can_be_the_subject_of_a_reified_triple() {
    let shapes = "ex:S sh:targetClass ex:T ; sh:property [ sh:path ex:p ;
        sh:reifierShape [ sh:property [ sh:path ex:by ; sh:minCount 1 ] ] ;
        sh:reificationRequired true ] .";
    let count = |data: &str| report(data, shapes).results.len();
    assert_eq!(count("[] a ex:T ; ex:p 1 {| ex:by ex:me |} ."), 0);
    assert_eq!(count("[] a ex:T ; ex:p 1 {| ex:on ex:monday |} ."), 1);
    assert_eq!(count("[] a ex:T ; ex:p 1 ."), 1);
    assert_eq!(count("ex:x a ex:T ; ex:p 1 {| ex:by ex:me |} ."), 0);
}

/// No lexical form is wrong for a datatype that nobody here knows.
#[test]
fn a_datatype_of_the_user_has_no_wrong_values() {
    let shape = |datatype: &str| format!("ex:S sh:targetObjectsOf ex:p ; sh:datatype {datatype} .");
    let data = "ex:x ex:p 'anything'^^ex:custom .";
    assert_eq!(failing(data, &shape("ex:custom")), [""; 0]);
    assert_eq!(failing(data, &shape("ex:other")).len(), 1);
    assert_eq!(
        failing("ex:x ex:p 'a'@en .", &shape("rdf:langString")),
        [""; 0]
    );
}

/// The members of one list do not use up what another list may report.
#[test]
fn every_list_reports_its_members() {
    let mut data = String::new();
    for list in ["a", "b"] {
        let _ = write!(data, "ex:{list} a ex:T ; ex:l (");
        for i in 0..100 {
            let _ = write!(data, " '{list}{i}'");
        }
        data.push_str(" ) .\n");
    }
    let shapes = "ex:S sh:targetClass ex:T ; sh:property [ sh:path ex:l ;
        sh:memberShape [ sh:datatype xsd:integer ] ] .";
    let report = report(&data, shapes);
    let details: Vec<_> = report.results.iter().map(|r| r.details.len()).collect();
    assert_eq!(details, [100, 100]);
}

/// Lists in lists are explained down to a fixed depth, and refused at any depth.
#[test]
fn nested_lists_are_explained_to_a_fixed_depth() {
    fn depth(result: &ValidationResult) -> usize {
        1 + result.details.iter().map(depth).max().unwrap_or(0)
    }
    let explained = |levels: usize| {
        let data = format!(
            "ex:x ex:l {}'wrong'{} .",
            "(".repeat(levels),
            ")".repeat(levels)
        );
        let shapes = "ex:S sh:targetObjectsOf ex:l ; sh:memberShape ex:M .
            ex:M sh:or ( [ sh:datatype xsd:integer ] ex:Inner ) .
            ex:Inner sh:memberShape ex:M .";
        let nested = "ex:S sh:targetObjectsOf ex:l ; sh:memberShape ex:M .
            ex:M sh:memberShape ex:M .";
        assert!(!report(&data, shapes).conforms);
        let report = report(&data, nested);
        assert_eq!(report.results.len(), 1);
        depth(&report.results[0])
    };
    assert_eq!(explained(1), 2);
    assert_eq!(explained(10), 11);
    assert_eq!(explained(64), 65);
    assert_eq!(explained(65), 65);
    assert_eq!(explained(80), 65);
}

#[test]
fn the_default_message_names_what_is_allowed() {
    let message = |constraint: &str| {
        let shapes = format!("ex:S sh:targetNode ex:x ; {constraint} .");
        let report = report("ex:x ex:p 1 .", &shapes);
        assert_eq!(report.results.len(), 1, "{constraint}");
        report.results[0].message_text().to_string()
    };
    let xsd = "http://www.w3.org/2001/XMLSchema#";
    let sh = "http://www.w3.org/ns/shacl#";
    assert_eq!(
        message("sh:datatype xsd:date"),
        format!("Value does not have datatype <{xsd}date>")
    );
    assert_eq!(
        message("sh:datatype (xsd:date xsd:time)"),
        format!("Value does not have any of the allowed datatypes <{xsd}date> <{xsd}time>")
    );
    assert_eq!(
        message("sh:nodeKind sh:Literal"),
        format!("Value does not have node kind <{sh}Literal>")
    );
    assert_eq!(
        message("sh:nodeKind (sh:Literal sh:BlankNode)"),
        format!("Value does not have any of the allowed node kinds <{sh}Literal> <{sh}BlankNode>")
    );
}

/// A pattern that can't be read is reported once for each shape that has it.
#[test]
fn a_skipped_pattern_is_reported_once_for_each_shape() {
    let data = "ex:x a ex:T ; ex:p 'a', 'b' ; ex:q 'c' . ex:y a ex:T ; ex:p 'd' ; ex:q 'e' .";
    let skipped = |shapes: &str| {
        let report = report(data, shapes);
        let mut found: Vec<_> = report
            .diagnostics
            .iter()
            // One shape can't have two patterns, and that is on record too.
            .filter(|d| !d.message.contains("at most one value"))
            .map(|d| {
                let shape = d
                    .source_shape
                    .to_string()
                    .replace("http://example.org/", "");
                let pattern = d.message.split('"').nth(1).unwrap().to_string();
                (shape, pattern, d.message.contains("flags"))
            })
            .collect();
        found.sort();
        found
    };
    let two_shapes = "ex:S sh:targetClass ex:T ; sh:property ex:P, ex:Q .
        ex:P sh:path ex:p ; sh:pattern '(?=a)' . ex:Q sh:path ex:q ; sh:pattern '(?=a)' .";
    let entry = |shape: &str, pattern: &str, flags| (shape.to_string(), pattern.to_string(), flags);
    assert_eq!(
        skipped(two_shapes),
        [entry("<P>", "(?=a)", false), entry("<Q>", "(?=a)", false)]
    );
    let two_patterns = "ex:S sh:targetClass ex:T ; sh:property ex:P .
        ex:P sh:path ex:p ; sh:pattern '(?=a)', '(?=b)' .";
    assert_eq!(
        skipped(two_patterns),
        [entry("<P>", "(?=a)", false), entry("<P>", "(?=b)", false)]
    );
    let with_flags = "ex:S sh:targetClass ex:T ; sh:property ex:P, ex:Q .
        ex:P sh:path ex:p ; sh:pattern '(?=a)' ; sh:flags 'i' .
        ex:Q sh:path ex:q ; sh:pattern '(?=a)' ; sh:flags '' .";
    assert_eq!(
        skipped(with_flags),
        [entry("<P>", "(?=a)", true), entry("<Q>", "(?=a)", false)]
    );
}

/// A shape can be asked first whether a node conforms and then for its results, also far
/// down a chain of shapes.
#[test]
fn a_shape_used_twice_still_reports_its_results() {
    for links in [0, 3, 30] {
        let mut shapes = String::from("ex:s0 sh:targetNode ex:n .\n");
        for i in 0..links {
            let _ = writeln!(shapes, "ex:s{i} sh:path ex:p ; sh:property ex:s{} .", i + 1);
        }
        let _ = writeln!(
            shapes,
            "ex:s{links} sh:path ex:p ; sh:not ex:Last ; sh:property ex:Last .
             ex:Last sh:path ex:q ; sh:minCount 1 ."
        );
        let report = report("ex:n ex:p ex:n .", &shapes);
        let sources: Vec<_> = report.results.iter().map(|r| &r.source_component).collect();
        assert_eq!(sources.len(), 1, "{links}: {sources:?}");
        assert!(sources[0].ends_with("#MinCountConstraintComponent"));
    }
}

/// A `sh:deactivated` constraint stays silent for one focus node and for many.
#[test]
fn a_deactivated_query_runs_for_no_focus_node() {
    let data = "ex:x a ex:T . ex:y a ex:T . ex:z a ex:U .";
    let shape = |class: &str, extra: &str| {
        format!(
            "ex:S sh:targetClass {class} ; sh:sparql [ {extra}
               sh:select 'SELECT $this WHERE {{ $this ?p ?o }}' ] ."
        )
    };
    assert_eq!(failing(data, &shape("ex:T", "")), ["<x>", "<y>"]);
    assert_eq!(
        failing(data, &shape("ex:T", "sh:deactivated true ;")),
        [""; 0]
    );
    assert_eq!(
        failing(data, &shape("ex:U", "sh:deactivated true ;")),
        [""; 0]
    );
}
