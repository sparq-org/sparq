//! How shapes graphs are read: which values are ill-formed, which names a query may use,
//! and which declarations belong to a shape, a condition or a constraint component.

use sparq_core::Graph;
use sparq_shacl::{validate, validate_strict, ValidationReport};

const PREFIXES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix ex: <http://example.org/> .
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

fn graph(text: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{text}"), "turtle").unwrap()
}

fn report(data: &str, shapes: &str) -> ValidationReport {
    validate(&graph(data), &graph(shapes))
}

/// The predicates of the ill-formed constructs, without the namespace, in order.
fn ill_formed(shapes: &str) -> Vec<String> {
    let Err(failure) = validate_strict(&graph(""), &graph(shapes)) else {
        return Vec::new();
    };
    assert!(failure.pre_binding.is_empty(), "{:?}", failure.pre_binding);
    let predicates = failure.ill_formed.iter().map(|i| &i.predicate);
    predicates
        .map(|p| p.rsplit(['#', '/']).next().unwrap().to_string())
        .collect()
}

const NONE: [&str; 0] = [];

#[test]
fn counts_are_integers() {
    let shape =
        |count: &str| format!("ex:S sh:targetNode ex:x ; sh:path ex:p ; sh:minCount {count} .");
    for good in ["0", "+1", "'007'^^xsd:integer", "-1"] {
        assert_eq!(ill_formed(&shape(good)), NONE, "{good}");
    }
    for bad in ["abc", "", "-", "+", "1.5", "12x", "x12", "--1"] {
        let count = format!("'{bad}'^^xsd:integer");
        assert_eq!(ill_formed(&shape(&count)), ["minCount"], "{bad}");
    }
}

#[test]
fn closed_is_a_boolean_or_by_types() {
    let shape = |closed: &str| format!("ex:S sh:targetNode ex:x ; sh:closed {closed} .");
    let results = |closed: &str| {
        let data = "ex:x a ex:C ; ex:p 1 . ex:C a sh:NodeShape .";
        report(data, &shape(closed)).results.len()
    };
    for (closed, count) in [("true", 2), ("false", 0), ("sh:ByTypes", 1)] {
        assert_eq!(ill_formed(&shape(closed)), NONE, "{closed}");
        assert_eq!(results(closed), count, "{closed}");
    }
    for closed in ["ex:ByTypes", "sh:Other", "5"] {
        assert_eq!(ill_formed(&shape(closed)), ["closed"], "{closed}");
        assert_eq!(results(closed), 0, "{closed}");
    }
}

/// `sh:deactivated` can also be an expression. That excuses no other parameter.
#[test]
fn only_deactivated_can_be_a_query() {
    let query = "[ sh:select 'SELECT (false AS ?x) {}' ]";
    let shape = |rest: &str| format!("ex:S sh:targetNode ex:x ; sh:path ex:p ; {rest} .");
    assert_eq!(ill_formed(&shape(&format!("sh:deactivated {query}"))), NONE);
    assert_eq!(ill_formed(&shape("sh:deactivated 5")), ["deactivated"]);
    assert_eq!(
        ill_formed(&shape("sh:deactivated [ ex:p 1 ]")),
        ["deactivated"]
    );
    let both = format!("sh:deactivated {query} ; sh:uniqueLang 5");
    assert_eq!(ill_formed(&shape(&both)), ["uniqueLang"]);
}

/// Each ill-formed value is named once, also when shapes refer to themselves or each other.
#[test]
fn a_shape_that_refers_to_itself_is_read_once() {
    let shapes = "ex:S a sh:NodeShape ; sh:closed 1.5 ; sh:node ex:S, ex:T ; sh:uniqueLang 5 .
        ex:T sh:node ex:S ; sh:singleLine 5 .";
    let mut found = ill_formed(shapes);
    found.sort();
    assert_eq!(found, ["closed", "singleLine", "uniqueLang"]);
    let alone = "ex:S a sh:NodeShape ; sh:node ex:S ; sh:closed 1.5 .";
    assert_eq!(ill_formed(alone), ["closed"]);
}

/// Two components can declare their parameter with the same node.
#[test]
fn a_shared_declaration_is_read_once() {
    let component = |name: &str| {
        format!(
            "ex:{name} a sh:ConstraintComponent ; sh:parameter ex:Max ;
               sh:validator [ sh:ask 'ASK {{}}' ] ."
        )
    };
    let shapes = |value: &str| {
        format!(
            "{} {} ex:Max sh:path ex:max ; sh:datatype xsd:integer ; sh:in (1 2) .
             ex:S sh:targetNode ex:x ; ex:max {value} .",
            component("A"),
            component("B")
        )
    };
    assert_eq!(ill_formed(&shapes("1")), NONE);
    // A broken value counts for each component that has the parameter.
    assert_eq!(ill_formed(&shapes("'one'")), ["max", "max"]);
    // A broken declaration counts once.
    let broken = shapes("1").replace("sh:datatype xsd:integer", "sh:datatype 5");
    assert_eq!(ill_formed(&broken), ["datatype"]);
}

/// A blank node that is no list of classes is ill-formed. The lenient reading still takes it
/// for a class, which has no instances.
#[test]
fn a_blank_node_is_a_class_without_instances() {
    for class in ["[]", "[ ex:p 1 ]"] {
        let shapes = format!("ex:S sh:targetNode ex:x ; sh:class {class} .");
        assert_eq!(ill_formed(&shapes), ["class"], "{class}");
        let results = report("ex:x a ex:C .", &shapes).results;
        assert_eq!(results.len(), 1, "{class}");
        let message = results[0].message_text();
        assert!(
            message.starts_with("Value does not have class"),
            "{message}"
        );
    }
}

/// A namespace can be written as `"…"^^xsd:anyURI`. The lenient reading takes an IRI too.
#[test]
fn a_namespace_is_a_literal() {
    for (namespace, recorded) in [
        ("'http://example.org/'^^xsd:anyURI", &NONE[..]),
        ("'http://example.org/'", &NONE),
        ("<http://example.org/>", &["declare"]),
    ] {
        let shapes = format!(
            "ex:S sh:targetNode ex:x ; sh:sparql [ sh:prefixes ex:Prefixes ;
               sh:select 'SELECT $this {{ $this e:p 1 }}' ] .
             ex:Prefixes sh:declare [ sh:prefix 'e' ; sh:namespace {namespace} ] ."
        );
        assert_eq!(ill_formed(&shapes), recorded, "{namespace}");
        assert_eq!(
            report("ex:x ex:p 1 .", &shapes).results.len(),
            1,
            "{namespace}"
        );
    }
}

/// `$PATH` stands for the path of the property shape, and longer names don't.
#[test]
fn only_the_whole_name_path_is_replaced() {
    for name in ["PATHWAY", "PATH_2", "PATH2", "path"] {
        let shapes = format!(
            "ex:S sh:targetNode ex:x ; sh:path ex:p ; sh:sparql [
               sh:select 'SELECT $this ?value {{ $this $PATH ?value . ?value ?{name} $this }}' ] ."
        );
        assert_eq!(ill_formed(&shapes), NONE, "{name}");
        let values = |data: &str| report(data, &shapes).results.len();
        assert_eq!(values("ex:x ex:p ex:y . ex:y ex:q ex:x ."), 1, "{name}");
        assert_eq!(values("ex:x ex:q ex:y . ex:y ex:q ex:x ."), 0, "{name}");
    }
    let end = "ex:S sh:targetNode ex:x ; sh:path ex:p ; sh:sparql [
        sh:select 'SELECT $this ?value { $this ?q ?value FILTER(?q = ex:p) } ORDER BY ?PATH' ] .";
    assert_eq!(ill_formed(end).len(), 1);
}

/// A condition also stands for the shapes that its class inherits, and only a class
/// inherits any.
#[cfg(feature = "shacl-af")]
#[test]
fn only_classes_inherit_conditions() {
    let conforms = |types: &str| {
        let shapes = format!(
            "ex:S sh:targetNode ex:x ; sh:condition ex:Cond ; sh:hasValue ex:y .
             ex:Cond {types} ; rdfs:subClassOf ex:Parent ; sh:nodeKind sh:IRI .
             ex:Parent a sh:NodeShape, rdfs:Class ; sh:nodeKind sh:Literal ."
        );
        report("", &shapes).conforms
    };
    // The parent's constraint fails, so the shape doesn't apply.
    assert!(conforms("a sh:NodeShape, rdfs:Class"));
    assert!(conforms("a sh:ShapeClass"));
    // The conditions are met, and the shape finds its violation.
    assert!(!conforms("a sh:NodeShape"));
    assert!(!conforms("a rdfs:Class"));
}

/// Shapes can share a list as long as all of them together read a moderate number of
/// members.
#[test]
fn many_shapes_can_share_a_list() {
    let mut shapes = String::new();
    for i in 0..300 {
        shapes += &format!("ex:S{i} a sh:NodeShape ; sh:in _:list0 .\n");
    }
    for i in 0..500 {
        let rest = if i == 499 {
            "()".into()
        } else {
            format!("_:list{}", i + 1)
        };
        shapes += &format!("_:list{i} rdf:first {i} ; rdf:rest {rest} .\n");
    }
    assert_eq!(ill_formed(&shapes), NONE);
}
