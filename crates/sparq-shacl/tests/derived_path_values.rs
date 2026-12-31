//! `shnex:pathValues` also gives the values that `sh:values` and `sh:defaultValue` of property
//! shapes add for the start of the path (SHACL 1.2 Node Expressions, "Path Values Expressions").
#![cfg(feature = "shacl-af")]

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_shacl::{
    eval_node_expression_result, rules12::apply_rules, validate, validate_strict, Scope,
};

fn graph(text: &str) -> Graph {
    let prefixes = "@prefix sh: <http://www.w3.org/ns/shacl#> .
        @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
        @prefix sparql: <http://www.w3.org/ns/sparql#> .
        @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        @prefix ex: <urn:ex:> .\n";
    Graph::load_str(&format!("{prefixes}{text}"), "turtle").unwrap()
}

fn iri(local: &str) -> Term {
    NamedNode::new(format!("urn:ex:{local}")).unwrap().into()
}

fn local(term: &Term) -> String {
    match term {
        Term::Literal(l) => l.value().to_string(),
        other => other
            .to_string()
            .trim_matches(['<', '>'])
            .replace("urn:ex:", ""),
    }
}

fn expression(shapes: &Graph) -> Term {
    let view = sparq_shacl::view::GraphView::new(shapes);
    view.object(&iri("E"), "urn:ex:is").unwrap()
}

/// The values of `ex:p` for `node`, sorted.
fn p(data: &Graph, shapes: &Graph, node: &str) -> Result<Vec<String>, String> {
    let expr = expression(shapes);
    let nodes = eval_node_expression_result(data, shapes, &expr, &iri(node), &Scope::default())?;
    let mut nodes: Vec<_> = nodes.iter().map(local).collect();
    nodes.sort();
    Ok(nodes)
}

const DATA: &str = "ex:a a ex:T ; ex:link ex:b ; ex:list ( ex:c ) . ex:b ex:n 7 .
    ex:d a ex:T ; ex:p 5 .";

/// The nodes of `a` to `d` that have a value of `ex:p`, which `shapes` derives.
fn with_values(shapes: &str) -> String {
    let data = graph(DATA);
    let shapes = graph(&format!("{shapes} ex:E ex:is [ shnex:pathValues ex:p ] ."));
    let has = |node: &&str| match p(&data, &shapes, node).unwrap().as_slice() {
        [] => false,
        values => values.contains(&"1".to_string()),
    };
    ["a", "b", "c", "d"].iter().copied().filter(has).collect()
}

const VALUE: &str = "ex:P sh:path ex:p ; sh:values 1 .";

#[test]
fn values_are_added_and_a_default_only_where_there_is_none() {
    let data = graph(DATA);
    let class = "ex:S sh:targetClass ex:T ; sh:property ex:P , ex:Q .";
    for (p_shape, q_shape, of_a, of_d) in [
        ("sh:values 1", "", vec!["1"], vec!["1", "5"]),
        (
            "sh:values 1",
            "sh:values 2",
            vec!["1", "2"],
            vec!["1", "2", "5"],
        ),
        ("sh:values 5", "", vec!["5"], vec!["5"]),
        ("sh:defaultValue 1", "", vec!["1"], vec!["5"]),
        (
            "sh:defaultValue 1",
            "sh:defaultValue 2",
            vec!["1", "2"],
            vec!["5"],
        ),
        // The values of another shape count too.
        (
            "sh:defaultValue 1",
            "sh:values 2",
            vec!["2"],
            vec!["2", "5"],
        ),
        (
            "sh:values [ shnex:pathValues ex:link ]",
            "sh:defaultValue 2",
            vec!["b"],
            vec!["5"],
        ),
        (
            "sh:defaultValue [ sh:sparqlExpr '1 + 1' ]",
            "",
            vec!["2"],
            vec!["5"],
        ),
    ] {
        let shapes = graph(&format!(
            "{class} ex:P sh:path ex:p ; {p_shape} . ex:Q sh:path ex:p ; {q_shape} .
             ex:E ex:is [ shnex:pathValues ex:p ] ."
        ));
        assert_eq!(p(&data, &shapes, "a").unwrap(), of_a, "{p_shape} {q_shape}");
        assert_eq!(p(&data, &shapes, "d").unwrap(), of_d, "{p_shape} {q_shape}");
        assert!(p(&data, &shapes, "b").unwrap().is_empty());
    }
}

#[test]
fn only_an_iri_as_the_path_reads_them() {
    let data = graph(DATA);
    for (path, of_a) in [
        ("shnex:pathValues ex:p", vec!["1"]),
        ("shnex:pathValues ex:p ; shnex:focusNode ex:a", vec!["1"]),
        ("shnex:pathValues ex:p ; shnex:focusNode ()", vec![]),
        (
            "shnex:pathValues [ sh:alternativePath ( ex:p ex:n ) ]",
            vec![],
        ),
        ("shnex:pathValues [ sh:zeroOrOnePath ex:p ]", vec!["a"]),
        ("shnex:pathValues ex:n", vec![]),
        // The older form of SHACL Advanced Features.
        ("sh:path ex:p", vec![]),
    ] {
        let shapes = format!("ex:S sh:targetClass ex:T ; sh:property ex:P . {VALUE}");
        let shapes = graph(&format!("{shapes} ex:E ex:is [ {path} ] ."));
        let expr = expression(&shapes);
        let nodes =
            eval_node_expression_result(&data, &shapes, &expr, &iri("a"), &Scope::default());
        let nodes: Vec<_> = nodes.unwrap().iter().map(local).collect();
        assert_eq!(nodes, of_a, "{path}");
    }
}

#[test]
fn a_target_of_any_kind_is_a_focus_node() {
    for (target, nodes) in [
        ("sh:targetNode ex:a, ex:c", "ac"),
        ("sh:targetClass ex:T", "ad"),
        ("sh:targetSubjectsOf ex:n", "b"),
        ("sh:targetObjectsOf ex:link", "b"),
        (
            "sh:targetNode [ sh:select 'SELECT ?x { ?x <urn:ex:n> ?n }' ]",
            "b",
        ),
        ("sh:targetNode [ shnex:instancesOf ex:T ]", "ad"),
        (
            "sh:targetWhere [ sh:property [ sh:path ex:link ; sh:minCount 1 ] ]",
            "a",
        ),
    ] {
        let own = format!("ex:P {target} . {VALUE}");
        let of_node_shape = format!("ex:S {target} ; sh:property ex:P . {VALUE}");
        for shapes in [own, of_node_shape] {
            assert_eq!(with_values(&shapes), nodes, "{shapes}");
        }
    }
    let class = "ex:T a sh:NodeShape , rdfs:Class ; sh:property ex:P .";
    assert_eq!(with_values(&format!("{class} {VALUE}")), "ad");
}

#[test]
fn the_data_graph_can_name_the_shape() {
    let shapes = graph(&format!(
        "ex:S a sh:NodeShape ; sh:property ex:P . {VALUE} ex:E ex:is [ shnex:pathValues ex:p ] ."
    ));
    for (data, of_a) in [
        ("ex:a sh:shape ex:S .", vec!["1"]),
        ("ex:a sh:shape ex:P .", vec!["1"]),
        ("ex:a sh:shape ex:Other .", vec![]),
    ] {
        assert_eq!(p(&graph(data), &shapes, "a").unwrap(), of_a, "{data}");
    }
}

/// A shape checks its value nodes, or its focus node, against other shapes.
#[test]
fn a_node_that_another_shape_checks_is_a_focus_node() {
    let inner = "ex:I sh:property ex:P .";
    for (outer, nodes) in [
        ("sh:property ex:P", "a"),
        ("sh:node ex:I", "a"),
        ("sh:not ex:I", "a"),
        ("sh:and ( ex:I )", "a"),
        ("sh:or ( [ sh:nodeKind sh:IRI ] ex:I )", "a"),
        ("sh:xone ( ex:I )", "a"),
        ("sh:condition ex:I", "a"),
        ("sh:node [ sh:node [ sh:node ex:I ] ]", "a"),
        ("sh:property [ sh:path ex:link ; sh:property ex:P ]", "b"),
        ("sh:property [ sh:path ex:link ; sh:node ex:I ]", "b"),
        ("sh:property [ sh:path ex:link ; sh:someValue ex:I ]", "b"),
        (
            "sh:property [ sh:path ex:link ; sh:qualifiedValueShape ex:I ; sh:qualifiedMinCount 1 ]",
            "b",
        ),
        ("sh:property [ sh:path ex:link ; sh:condition ex:I ]", "a"),
        ("sh:property [ sh:path ex:list ; sh:memberShape ex:I ]", "c"),
        ("sh:property [ sh:path [ sh:zeroOrOnePath ex:link ] ; sh:node ex:I ]", "ab"),
        // Nodes that a shape derives are value nodes too.
        ("sh:property [ sh:path ex:q ; sh:values ex:c ; sh:node ex:I ]", "c"),
        ("sh:property [ sh:path ex:q ; sh:defaultValue ex:c ; sh:node ex:I ]", "c"),
        ("sh:nodeKind sh:IRI", ""),
    ] {
        let shapes = format!("ex:S sh:targetNode ex:a ; {outer} . {inner} {VALUE}");
        assert_eq!(with_values(&shapes), nodes, "{outer}");
    }
    // The list itself can be the focus node, but only its members are checked.
    let shapes = format!("ex:S sh:targetObjectsOf ex:list ; sh:memberShape ex:P . {VALUE}");
    assert_eq!(with_values(&shapes), "c");
    // Shapes can refer to each other.
    let shapes = format!(
        "ex:S sh:targetNode ex:a ; sh:property ex:Link , ex:P . ex:Link sh:path ex:link ; sh:node ex:S . {VALUE}"
    );
    assert_eq!(with_values(&shapes), "ab");
}

#[test]
fn a_deactivated_shape_derives_nothing() {
    let off_for_a = "sh:deactivated [ shnex:exists [ shnex:pathValues ex:link ] ]";
    for (shapes, nodes) in [
        ("ex:P sh:deactivated true .", ""),
        ("ex:S sh:deactivated true .", ""),
        ("ex:P sh:deactivated false .", "ad"),
        (&format!("ex:P {off_for_a} ."), "d"),
        (&format!("ex:S {off_for_a} ."), "d"),
    ] {
        let class = "ex:S sh:targetClass ex:T ; sh:property ex:P .";
        assert_eq!(
            with_values(&format!("{class} {VALUE} {shapes}")),
            nodes,
            "{shapes}"
        );
    }
    for (annotation, nodes) in [
        ("sh:deactivated true", ""),
        ("sh:deactivated false", "ad"),
        (off_for_a, "d"),
    ] {
        let class = format!("ex:S sh:targetClass ex:T ; sh:property ex:P {{| {annotation} |}} .");
        assert_eq!(
            with_values(&format!("{class} {VALUE}")),
            nodes,
            "{annotation}"
        );
        let nested = format!(
            "ex:S sh:targetClass ex:T ; sh:property [ sh:path [ sh:zeroOrOnePath ex:none ] ;
               sh:property ex:P {{| {annotation} |}} ] ."
        );
        assert_eq!(
            with_values(&format!("{nested} {VALUE}")),
            nodes,
            "{annotation}"
        );
    }
}

/// The value of a node is the sum of those of the next one, twice. Each is computed once.
#[test]
fn derived_values_can_use_each_other() {
    let next = "[ shnex:pathValues ex:p ; shnex:focusNode [ shnex:pathValues ex:next ] ]";
    let shapes = graph(&format!(
        "ex:S sh:targetClass ex:N ; sh:property ex:P .
         ex:P sh:path ex:p ; sh:values [ shnex:if [ shnex:exists [ shnex:pathValues ex:next ] ] ;
           shnex:then [ sparql:plus ( {next} {next} ) ] ; shnex:else 1 ] .
         ex:E ex:is [ shnex:pathValues ex:p ] ."
    ));
    let chain = |length: usize| {
        let nodes = (0..length).map(|i| format!("ex:n{i} a ex:N . "));
        let links = (1..length).map(|i| format!("ex:n{} ex:next ex:n{i} . ", i - 1));
        nodes.chain(links).collect::<String>()
    };
    assert_eq!(p(&graph(&chain(3)), &shapes, "n0").unwrap(), ["4"]);
    assert_eq!(p(&graph(&chain(12)), &shapes, "n0").unwrap(), ["2048"]);
    let circle = graph(&(chain(3) + "ex:n2 ex:next ex:n0 ."));
    assert!(p(&circle, &shapes, "n0").is_err());
}

#[test]
fn a_failed_expression_is_a_failure() {
    let two = "[ shnex:pathValues ex:q ; shnex:focusNode ( 1 2 ) ]";
    let itself = "[ shnex:pathValues ex:p ]";
    let data = graph(DATA);
    for (shapes, a_fails) in [
        (
            format!("ex:P sh:targetNode ex:a ; sh:path ex:p ; sh:values {two} ."),
            true,
        ),
        (
            format!("ex:P sh:targetNode ex:a ; sh:path ex:p ; sh:defaultValue {two} ."),
            true,
        ),
        (
            format!("ex:P sh:targetNode ex:b ; sh:path ex:p ; sh:values {two} ."),
            false,
        ),
        (
            format!("ex:P sh:targetNode ex:a ; sh:path ex:p ; sh:values {itself} ."),
            true,
        ),
        (
            format!("ex:P sh:targetNode {itself} ; sh:path ex:p ; sh:values 1 ."),
            true,
        ),
        (
            format!("ex:P sh:targetNode ex:a ; sh:deactivated {two} . {VALUE}"),
            true,
        ),
    ] {
        let shapes = graph(&format!("{shapes} ex:E ex:is [ shnex:pathValues ex:p ] ."));
        assert_eq!(p(&data, &shapes, "a").is_err(), a_fails);
    }
    // The default is not needed for a node with a value.
    let shapes = graph(&format!(
        "ex:P sh:targetNode ex:d ; sh:path ex:p ; sh:defaultValue {two} . ex:E ex:is [ shnex:pathValues ex:p ] ."
    ));
    assert_eq!(p(&data, &shapes, "d").unwrap(), ["5"]);
}

/// What fails for one node says nothing about the others. For a node with two ways to the
/// shape, one of them is enough.
#[test]
fn a_failure_for_another_node_does_not_matter() {
    // This has one value for `ex:a`, and it fails for `ex:d` with its two.
    let data = "ex:a ex:off false . ex:d ex:off false , true .";
    let data = graph(&format!("{DATA} {data}"));
    let off = "sh:deactivated [ sparql:logical-and ( [ shnex:pathValues ex:off ] true ) ]";
    let bad = "[ sparql:plus ( 1 ex:x ) ]";
    let result = |shapes: &str, node: &str| {
        let shapes = graph(&format!(
            "{shapes} {VALUE} ex:E ex:is [ shnex:pathValues ex:p ] ."
        ));
        p(&data, &shapes, node).map_or("fails".into(), |nodes| nodes.join(" "))
    };
    let class = "sh:targetClass ex:T";
    let query = "sh:targetNode [ sh:select 'SELECT ?x { ?x a <urn:ex:T> }' ]";
    for (shapes, a, b, d) in [
        // A shape is only deactivated for its focus nodes. For `ex:b` this would fail.
        (format!("ex:P {off} ; {class} ."), "1", "", "fails"),
        (format!("ex:P {off} ; {query} ."), "1", "", "fails"),
        (
            format!("ex:P {off} . ex:S {class} ; sh:property ex:P ."),
            "1",
            "",
            "fails",
        ),
        (
            format!("ex:S {off} ; {query} ; sh:property ex:P ."),
            "1",
            "",
            "fails",
        ),
        (
            format!("ex:S {class} ; sh:property ex:P {{| {off} |}} ."),
            "1",
            "",
            "fails",
        ),
        (
            format!("ex:S {off} ; {query} ; sh:property ex:P . ex:P sh:targetNode ex:d ."),
            "1",
            "",
            "1 5",
        ),
        // The start of a path is one of the values of another.
        (
            format!("ex:S {off} ; {class} ; sh:property [ sh:path ex:link ; sh:node ex:P ] ."),
            "",
            "1",
            "5",
        ),
        // Values that can't be computed could be any node, but not one that is found anyway.
        (
            format!("ex:P sh:targetNode {bad} , ex:a ."),
            "1",
            "fails",
            "fails",
        ),
        (
            format!("ex:S {class} ; sh:property [ sh:path ex:x ; sh:values {bad} ; sh:node ex:P ] . ex:P {query} ."),
            "1",
            "fails",
            "1 5",
        ),
    ] {
        let found = ["a", "b", "d"].map(|node| result(&shapes, node));
        assert_eq!(found, [a, b, d], "{shapes}");
    }
}

#[test]
fn a_constraint_and_a_rule_read_derived_values() {
    let data = graph("ex:big a ex:Box ; ex:w 9 ; ex:h 9 . ex:small a ex:Box ; ex:w 2 ; ex:h 3 .");
    let area = "ex:Box a sh:NodeShape , rdfs:Class ; sh:property ex:Area .
        ex:Area sh:path ex:area ; sh:values
          [ sparql:multiply ( [ shnex:pathValues ex:w ] [ shnex:pathValues ex:h ] ) ] .";
    let small = "[ sparql:less-than ( [ shnex:pathValues ex:area ] 10 ) ]";
    let shapes = graph(&format!("{area} ex:Box sh:expression {small} ."));
    let report = validate(&data, &shapes);
    let nodes: Vec<_> = report
        .results
        .iter()
        .map(|r| local(&r.focus_node))
        .collect();
    assert_eq!(nodes, ["big"]);
    assert!(validate_strict(&data, &shapes).is_ok());

    let shapes = graph(&format!(
        "{area} ex:Box sh:rule [ a sh:TripleRule ; sh:subject sh:this ;
           sh:predicate ex:isSmall ; sh:object {small} ] ."
    ));
    let mut found: Vec<_> = apply_rules(&data, &shapes, None)
        .unwrap()
        .triples
        .iter()
        .map(|t| format!("{} {}", local(&t.subject.clone().into()), local(&t.object)))
        .collect();
    found.sort();
    assert_eq!(found, ["big false", "small true"]);
}
