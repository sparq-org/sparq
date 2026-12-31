//! Which nodes of a shapes graph are shapes, and which of them have a target: the definitions
//! of "shape", "implicit class target" and "explicit shape target" in SHACL 1.2 Core.

use sparq_core::Graph;
use sparq_shacl::{count_focus_nodes, validate, validate_strict, ShapesModel};

const PREFIXES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix ex: <http://example.org/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n";

fn graph(text: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{text}"), "turtle").unwrap()
}

/// The focus nodes with a result, in order.
fn failing(data: &str, shapes: &str) -> Vec<String> {
    let (data, shapes) = (graph(data), graph(shapes));
    let report = validate_strict(&data, &shapes).unwrap();
    assert_eq!(report.results.len(), validate(&data, &shapes).results.len());
    let mut nodes: Vec<_> = report
        .results
        .iter()
        .map(|r| r.focus_node.to_string().replace("http://example.org/", ""))
        .collect();
    nodes.sort();
    nodes
}

/// The predicates of the ill-formed constructs.
fn ill_formed(shapes: &str) -> Vec<String> {
    let Err(failure) = validate_strict(&graph(""), &graph(shapes)) else {
        return Vec::new();
    };
    let names = failure.ill_formed.iter().map(|i| &i.predicate);
    names
        .map(|p| p.rsplit('#').next().unwrap().to_string())
        .collect()
}

const NONE: [&str; 0] = [];

/// Each kind of target makes a node a shape, without a type.
#[test]
fn a_target_is_enough_for_a_shape() {
    let data = "ex:a a ex:C ; ex:p ex:b .";
    for (target, focus) in [
        ("sh:targetNode ex:a", "<a>"),
        ("sh:targetClass ex:C", "<a>"),
        ("sh:targetSubjectsOf ex:p", "<a>"),
        ("sh:targetObjectsOf ex:p", "<b>"),
        ("sh:targetWhere [ sh:class ex:C ]", "<a>"),
        ("sh:targetWhere ex:InC", "<a>"),
    ] {
        let shapes = format!("ex:S {target} ; sh:nodeKind sh:Literal . ex:InC sh:class ex:C .");
        assert_eq!(failing(data, &shapes), [focus], "{target}");
    }
}

/// `sh:shape` in the data can name every shape of the shapes graph.
#[test]
fn the_data_can_name_a_shape_without_a_type() {
    let data = "ex:a sh:shape ex:S ; ex:max 7 . ex:b ex:max 7 .";
    let component = "ex:Max a sh:ConstraintComponent ; sh:parameter [ sh:path ex:max ] ;
        sh:validator [ sh:ask 'ASK { FILTER(false && $value = $max) }' ] .";
    for (shape, focus) in [
        ("sh:nodeKind sh:Literal", vec!["<a>"]),
        ("a sh:NodeShape ; sh:nodeKind sh:Literal", vec!["<a>"]),
        ("a ex:Kind ; sh:nodeKind sh:Literal", vec!["<a>"]),
        (
            "a sh:PropertyShape ; sh:path ex:q ; sh:minCount 1",
            vec!["<a>"],
        ),
        ("sh:path ex:q ; sh:minCount 1", vec!["<a>"]),
        ("ex:max 5", vec!["<a>"]),
        ("sh:path ex:q", vec![]),
        ("a sh:NodeShape", vec![]),
        ("rdfs:label 'S'", vec![]),
    ] {
        let shapes = format!("ex:S {shape} . {component}");
        assert_eq!(failing(data, &shapes), focus, "{shape}");
    }
}

/// The target of a shape is the union of all its targets. A node that `sh:shape` names too
/// gets each result once.
#[test]
fn a_node_with_two_targets_is_validated_once() {
    let data = "ex:a a ex:C ; ex:p ex:o ; sh:shape ex:S . ex:o ex:q ex:a .
        ex:b sh:shape ex:S . ex:c a ex:C ; sh:shape ex:Other .";
    for (target, focus) in [
        ("", "ab"),
        ("sh:targetNode ex:a", "ab"),
        ("sh:targetNode ex:a, ex:b", "ab"),
        ("sh:targetClass ex:C", "abc"),
        ("sh:targetSubjectsOf ex:p", "ab"),
        ("sh:targetObjectsOf ex:q", "ab"),
        ("sh:targetWhere [ sh:class ex:C ]", "abc"),
        (
            "sh:targetNode [ sh:select 'SELECT ?x { ?x a ?type }' ]",
            "abc",
        ),
        ("sh:targetClass ex:C ; sh:targetNode ex:c", "abc"),
    ] {
        let focus: Vec<_> = focus.chars().map(|c| format!("<{c}>")).collect();
        for constraint in [
            "sh:nodeKind sh:Literal",
            "sh:sparql [ sh:select 'SELECT $this { $this ?p ?o } GROUP BY $this' ]",
        ] {
            let shapes = format!("ex:S a sh:NodeShape ; {constraint} ; {target} .");
            assert_eq!(failing(data, &shapes), focus, "{shapes}");
        }
        let shapes = graph(&format!("ex:S a sh:NodeShape ; {target} ."));
        let model = ShapesModel::parse(&shapes);
        assert_eq!(count_focus_nodes(&graph(data), &model), focus.len());
        #[cfg(feature = "shacl-af")]
        {
            let rule = "sh:rule [ a sh:TripleRule ; sh:subject sh:this ; sh:predicate ex:r ;
                sh:object ex:x ]";
            let shapes = graph(&format!("ex:S a sh:NodeShape ; {rule} ; {target} ."));
            let inferred = sparq_shacl::apply_rules(&graph(data), &shapes).triples;
            assert_eq!(inferred.len(), focus.len(), "{target}");
        }
    }
}

/// `sh:uniqueValuesFor` compares with all targets of the shape, also those by `sh:shape`.
#[test]
fn unique_values_are_compared_with_the_nodes_that_name_the_shape() {
    let shapes = "ex:S sh:targetNode ex:a ; sh:uniqueValuesFor ex:id .
        ex:T sh:uniqueValuesFor ex:id .";
    for (links, focus) in [
        ("", vec![]),
        ("ex:b sh:shape ex:S .", vec!["<a>", "<b>"]),
        ("ex:b sh:shape ex:T .", vec![]),
        (
            "ex:a sh:shape ex:T . ex:b sh:shape ex:T .",
            vec!["<a>", "<b>"],
        ),
    ] {
        let data = format!("ex:a ex:id 1 . ex:b ex:id 1 . {links}");
        assert_eq!(failing(&data, shapes), focus, "{links}");
    }
}

/// Each value of `sh:shape` is an IRI. A blank node of the data graph is none of the
/// shapes graph, even if both have the same label.
#[test]
fn a_blank_node_of_the_data_names_no_shape() {
    use oxrdf::{BlankNode, NamedNode, Term};
    let sh = |name: &str| NamedNode::new(format!("http://www.w3.org/ns/shacl#{name}")).unwrap();
    let focus = Term::from(NamedNode::new("http://example.org/a").unwrap());
    let shape = Term::from(BlankNode::new("s").unwrap());
    let (mut data, mut shapes) = (Graph::new(), Graph::new());
    data.insert_triple(focus.clone(), sh("shape"), shape.clone())
        .unwrap();
    let rdf_type = NamedNode::from(oxrdf::vocab::rdf::TYPE);
    for (p, o) in [(rdf_type, "NodeShape"), (sh("nodeKind"), "Literal")] {
        shapes.insert_triple(shape.clone(), p, sh(o)).unwrap();
    }
    let model = ShapesModel::parse(&shapes);
    assert!(model.by_node(&shape).is_some());
    assert_eq!(count_focus_nodes(&data, &model), 0);
    assert!(validate(&data, &shapes).conforms);
    assert!(sparq_shacl::validate_focus_nodes(&data, &model, &[focus], &[]).conforms);
}

/// The types of a shape can be subclasses, as long as the shapes graph says so.
#[test]
fn a_shape_that_is_a_class_targets_its_instances() {
    let data = "ex:a a ex:C . ex:b a ex:Sub . ex:Sub rdfs:subClassOf ex:C . ex:c a ex:Other .";
    let subclasses = "owl:Class rdfs:subClassOf rdfs:Class . ex:Deep rdfs:subClassOf owl:Class .
        ex:MyShape rdfs:subClassOf sh:NodeShape . ex:MyBoth rdfs:subClassOf sh:ShapeClass .";
    let run = |types: &str, more: &str| {
        let shapes = format!("ex:C a {types} ; sh:nodeKind sh:Literal . {more}");
        failing(data, &shapes)
    };
    for types in ["rdfs:Class, sh:NodeShape", "sh:ShapeClass", "rdfs:Class"] {
        assert_eq!(run(types, ""), ["<a>", "<b>"], "{types}");
        assert_eq!(run(types, subclasses), ["<a>", "<b>"], "{types}");
    }
    for types in [
        "owl:Class, sh:NodeShape",
        "ex:Deep, sh:NodeShape",
        "rdfs:Class, ex:MyShape",
        "owl:Class, ex:MyShape",
        "ex:MyBoth",
    ] {
        assert_eq!(run(types, subclasses), ["<a>", "<b>"], "{types}");
    }
    // Without a subclass statement `owl:Class` is a class like any other.
    assert_eq!(run("owl:Class, sh:NodeShape", ""), NONE);
    // A node that is no shape by its type has no implicit target.
    assert_eq!(run("owl:Class", subclasses), NONE);
    let property = "ex:C a sh:PropertyShape, owl:Class ; sh:path ex:p ; sh:minCount 1 .";
    let shapes = format!("{property} {subclasses}");
    assert_eq!(failing(data, &shapes), ["<a>", "<b>"]);
}

/// A class that is a shape has instances only if it has a name.
#[test]
fn a_shape_that_is_a_class_is_an_iri() {
    for (types, expected) in [
        ("sh:NodeShape, rdfs:Class", vec!["type"]),
        ("sh:PropertyShape, rdfs:Class ; sh:path ex:p", vec!["type"]),
        ("sh:NodeShape, owl:Class", vec!["type"]),
        ("sh:ShapeClass", vec!["type"]),
        ("sh:ShapeClass, sh:NodeShape, rdfs:Class", vec!["type"]),
        ("sh:NodeShape", vec![]),
        ("rdfs:Class", vec![]),
        ("owl:Class", vec![]),
    ] {
        let subclass = "owl:Class rdfs:subClassOf rdfs:Class .";
        for (node, expected) in [("[]", expected), ("ex:C", vec![])] {
            let shapes = format!("{node} a {types} . {subclass}");
            assert_eq!(ill_formed(&shapes), expected, "{shapes}");
        }
    }
}

#[test]
fn an_unused_shape_can_be_ill_formed() {
    for (shape, expected) in [
        ("sh:minCount 'one'", "minCount"),
        ("a ex:MyProperty", "path"),
        ("a ex:MyProperty ; sh:path [] ", "path"),
        ("a ex:MyNode ; sh:closed 5", "closed"),
    ] {
        let shapes = format!(
            "ex:S {shape} . ex:MyProperty rdfs:subClassOf sh:PropertyShape .
             ex:MyNode rdfs:subClassOf sh:NodeShape ."
        );
        assert_eq!(ill_formed(&shapes), [expected], "{shape}");
    }
    // The property shape is named once, by its type or where it is used.
    for shape in ["ex:P a sh:PropertyShape .", "ex:P a ex:Mine .", ""] {
        let shapes = format!(
            "ex:S sh:targetNode ex:a ; sh:property ex:P . {shape}
             ex:Mine rdfs:subClassOf sh:PropertyShape ."
        );
        assert_eq!(ill_formed(&shapes), ["path"], "{shape}");
    }
}
