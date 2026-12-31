//! The parameter `subClassOfInShapesGraph` of SHACL 1.2 Core: a class hierarchy that stands in
//! the shapes graph counts too when a node of the data graph is checked for its class.

use sparq_core::Graph;
use sparq_shacl::{
    count_focus_nodes, validate_focus_nodes, validate_strict_with_model, validate_with_model,
    ShapesModel, ValidationReport,
};

const PREFIXES: &str = "
    @prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix ex: <http://example.org/> .
";

fn graph(turtle: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{turtle}"), "turtle").unwrap()
}

/// The model of `shapes` without and with the parameter.
fn models(shapes: &Graph) -> [ShapesModel; 2] {
    [false, true].map(|on| {
        let model = ShapesModel::parse(shapes).with_sub_class_of_in_shapes_graph(on);
        assert!(model.ill_formed().is_empty(), "{:?}", model.ill_formed());
        model
    })
}

/// The local names of the focus node and the value of each result.
fn results(report: &ValidationReport) -> Vec<String> {
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let local = |term: &oxrdf::Term| match term {
        oxrdf::Term::NamedNode(n) => n.as_str().rsplit('/').next().unwrap().to_string(),
        oxrdf::Term::Literal(l) => l.value().to_string(),
        other => other.to_string(),
    };
    let mut results: Vec<_> = report
        .results
        .iter()
        .map(|r| {
            let value = r.value.as_ref().map(local).unwrap_or_default();
            format!("{} {value}", local(&r.focus_node))
                .trim_end()
                .into()
        })
        .collect();
    results.sort();
    results
}

/// The results without and with the parameter.
fn both(data: &str, shapes: &str) -> [Vec<String>; 2] {
    let data = graph(data);
    models(&graph(shapes)).map(|model| results(&validate_with_model(&data, &model)))
}

const DOGS: &str = "ex:Dog rdfs:subClassOf ex:Mammal . ex:Mammal rdfs:subClassOf ex:Animal .";

#[test]
fn targets_find_instances_of_classes_below_theirs() {
    let data = "ex:rex a ex:Dog . ex:tom a ex:Mammal . ex:tim a ex:Animal . ex:oak a ex:Plant .";
    let deny = "sh:property [ sh:path ex:name ; sh:minCount 1 ] .";
    for target in [
        "sh:targetClass ex:Animal",
        "a sh:NodeShape, rdfs:Class",
        "a sh:ShapeClass",
        #[cfg(feature = "shacl-af")]
        "sh:targetNode [ shnex:instancesOf ex:Animal ]",
    ] {
        let shapes = format!("{DOGS} ex:Animal {target} ; {deny}");
        let [without, with] = both(data, &shapes);
        assert_eq!(without, ["tim"], "{target}");
        assert_eq!(with, ["rex", "tim", "tom"], "{target}");
    }
}

/// The data doesn't mention the class of the target, and no node has it as its type.
#[test]
fn a_class_can_be_unknown_to_the_data() {
    let shapes = format!(
        "{DOGS} ex:S sh:targetClass ex:Animal ; sh:property [ sh:path ex:name ; sh:minCount 1 ] ."
    );
    let data = graph("ex:rex a ex:Dog . ex:oak a ex:Plant .");
    let [without, with] = models(&graph(&shapes));
    assert_eq!(count_focus_nodes(&data, &without), 0);
    assert_eq!(count_focus_nodes(&data, &with), 1);
    let rex = [oxrdf::NamedNode::new_unchecked("http://example.org/rex").into()];
    let check = |model| results(&validate_focus_nodes(&data, model, &rex, &[]));
    assert!(check(&without).is_empty());
    assert_eq!(check(&with), ["rex"]);
    let strict = |model| results(&validate_strict_with_model(&data, model).unwrap());
    assert!(strict(&without).is_empty());
    assert_eq!(strict(&with), ["rex"]);
}

#[test]
fn class_constraints_accept_instances_of_classes_below_theirs() {
    let data = "ex:a ex:p ex:rex, ex:oak, ex:none, 'Rex' . ex:rex a ex:Dog . ex:oak a ex:Plant .";
    for class in ["ex:Animal", "( ex:Stone ex:Animal )"] {
        for shape in [
            format!("ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:p ; sh:class {class} ] ."),
            // Here the values are computed, not read from the index of the data.
            format!(
                "ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:q ;
                   sh:values [ sh:select \"SELECT ?v {{ $this <http://example.org/p> ?v }}\" ] ; sh:class {class} ] ."
            ),
        ] {
            let [without, with] = both(data, &format!("{DOGS} {shape}"));
            assert_eq!(without, ["a Rex", "a none", "a oak", "a rex"], "{shape}");
            assert_eq!(with, ["a Rex", "a none", "a oak"], "{shape}");
        }
    }
    // The value is the focus node.
    let shapes = format!("{DOGS} ex:S sh:targetSubjectsOf ex:is ; sh:class ex:Animal .");
    let data = "ex:rex a ex:Dog ; ex:is 1 . ex:oak a ex:Plant ; ex:is 1 .";
    assert_eq!(
        both(data, &shapes),
        [vec!["oak oak", "rex rex"], vec!["oak oak"]]
    );
}

#[test]
fn a_root_class_has_the_classes_of_both_graphs_below_it() {
    let data = "ex:a ex:p ex:Animal, ex:Mammal, ex:Dog, ex:Poodle, ex:Plant .
                ex:Poodle rdfs:subClassOf ex:Dog .";
    let shape = "ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:p ; sh:rootClass ex:Animal ] .";
    let [without, with] = both(data, &format!("{DOGS} {shape}"));
    assert_eq!(without, ["a Dog", "a Mammal", "a Plant", "a Poodle"]);
    assert_eq!(with, ["a Plant"]);
}

/// Each step of a chain can come from either graph, and the chain can be a circle.
#[test]
fn one_chain_can_use_both_graphs() {
    let shape = "ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:p ; sh:class ex:C4 ] .";
    let steps = |odd: usize| {
        let chain = [(0, 1), (1, 2), (2, 3), (3, 4), (4, 0)];
        let steps = chain.into_iter().enumerate();
        steps
            .filter(|(i, _)| i % 2 == odd)
            .map(|(_, (sub, sup))| format!("ex:C{sub} rdfs:subClassOf ex:C{sup} . "))
            .collect::<String>()
    };
    let data = "ex:a ex:p ex:x, ex:y . ex:x a ex:C0 . ex:y a ex:D . ";
    for odd in [0, 1] {
        let [without, with] = both(
            &format!("{data}{}", steps(odd)),
            &format!("{shape} {}", steps(1 - odd)),
        );
        assert_eq!(without, ["a x", "a y"]);
        assert_eq!(with, ["a y"]);
    }
}

/// Only `rdfs:subClassOf` is read from the shapes graph, and only where SHACL looks for the
/// class of a node.
#[test]
fn everything_else_comes_from_the_data_graph() {
    let data = "ex:a ex:p ex:rex . ex:Dog ex:is ex:Dog .";
    let shape = |constraint: &str| {
        format!(
            "{DOGS} ex:rex a ex:Dog .
             ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:p ; sh:class ex:Animal ] .
             ex:T sh:targetNode ex:Dog ; {constraint} ."
        )
    };
    for (constraint, dog) in [
        (
            "sh:property [ sh:path rdfs:subClassOf ; sh:minCount 1 ]",
            "Dog",
        ),
        ("sh:closed true ; sh:ignoredProperties ( ex:is )", ""),
        (
            "sh:sparql [ sh:select \"\"\"SELECT $this WHERE { FILTER NOT EXISTS {
               $this <http://www.w3.org/2000/01/rdf-schema#subClassOf> ?c } }\"\"\" ]",
            "Dog Dog",
        ),
    ] {
        let expected: Vec<_> = [dog, "a rex"]
            .into_iter()
            .filter(|r| !r.is_empty())
            .collect();
        for found in both(data, &shape(constraint)) {
            assert_eq!(found, expected, "{constraint}");
        }
    }
}

/// Two graphs can use one label for different blank nodes.
#[test]
fn a_blank_node_stands_for_a_class_in_its_own_graph_only() {
    let shape = "ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:p ; sh:class ex:C ] ;
                   sh:property [ sh:path ex:q ; sh:values [ sh:select \"SELECT ?v { $this <http://example.org/p> ?v }\" ] ;
                     sh:class ex:C ] .";
    for (data, shapes, ok) in [
        ("ex:x a _:b .", "_:b rdfs:subClassOf ex:C .", false),
        (
            "ex:x a ex:A . ex:A rdfs:subClassOf _:b .",
            "_:b rdfs:subClassOf ex:C .",
            false,
        ),
        (
            "ex:x a ex:A . _:b rdfs:subClassOf ex:C .",
            "ex:A rdfs:subClassOf _:b .",
            false,
        ),
        (
            "ex:x a ex:A .",
            "ex:A rdfs:subClassOf _:b . _:b rdfs:subClassOf ex:C .",
            true,
        ),
        (
            "ex:x a _:b . _:b rdfs:subClassOf ex:A .",
            "ex:A rdfs:subClassOf ex:C .",
            true,
        ),
        (
            "ex:x a ex:A . _:b rdfs:subClassOf ex:C .",
            "ex:A rdfs:subClassOf _:b . _:b rdfs:subClassOf ex:C .",
            true,
        ),
    ] {
        let [without, with] = both(
            &format!("ex:a ex:p ex:x . {data}"),
            &format!("{shape} {shapes}"),
        );
        assert_eq!(without, ["a x", "a x"], "{data} {shapes}");
        assert_eq!(with.is_empty(), ok, "{data} {shapes}: {with:?}");
    }
}

/// The body of a function that a query of the shape calls.
#[test]
fn functions_of_the_shapes_graph_see_the_classes() {
    let shapes = format!(
        "{DOGS} ex:count a sh:ListParameterExpressionFunction ;
           sh:bodyExpression [ shnex:count [ shnex:instancesOf [ shnex:arg 0 ] ] ] .
         ex:S sh:targetNode ex:a ; sh:sparql [ sh:select
           \"SELECT $this ?value WHERE {{ BIND(<http://example.org/count>(<http://example.org/Animal>) AS ?value) }}\" ] ."
    );
    let [without, with] = both("ex:rex a ex:Dog . ex:tim a ex:Animal .", &shapes);
    assert_eq!(without, ["a 1"]);
    assert_eq!(with, ["a 2"]);
}

#[cfg(feature = "shacl-af")]
mod rules {
    use super::*;

    const RULE: &str = "sh:subject sh:this ; sh:predicate ex:is ; sh:object ex:alive .";

    #[test]
    fn rules_find_their_focus_nodes_and_conditions() {
        let data = graph("ex:rex a ex:Dog ; ex:friend ex:tom . ex:tom a ex:Mammal .");
        for shape in [
            "ex:S sh:targetClass ex:Animal ; sh:rule [ a sh:TripleRule ;",
            "ex:S sh:targetSubjectsOf ex:friend ; sh:rule [ a sh:TripleRule ;
               sh:condition [ sh:property [ sh:path ex:friend ; sh:class ex:Animal ] ] ;",
        ] {
            let shapes = graph(&format!(
                "{DOGS} {shape} {} ] .",
                RULE.trim_end_matches('.')
            ));
            let inferred = models(&shapes).map(|model| {
                let inference = sparq_shacl::apply_rules_with_model(&data, &shapes, &model);
                inference.triples.len()
            });
            let expected = if shape.contains("targetClass") { 2 } else { 1 };
            assert_eq!(inferred, [0, expected], "{shape}");
        }
    }

    /// `sh:entailment` runs the rules of SHACL 1.2 before the validation.
    #[test]
    fn entailment_finds_them_too() {
        let data = "ex:rex a ex:Dog ; ex:friend ex:tom . ex:tom a ex:Mammal .";
        for rule in [
            "ex:T sh:targetClass ex:Animal ; sh:rule ex:R . ex:R a sh:TripleRule ;",
            "ex:T sh:targetSubjectsOf ex:friend ; sh:rule ex:R . ex:R a sh:TripleRule ;
               sh:condition [ sh:property [ sh:path ex:friend ; sh:class ex:Animal ] ] ;",
        ] {
            let shapes = format!(
                "{DOGS} ex:G sh:entailment sh:RulesEntailment .
                 ex:S sh:targetNode ex:rex ; sh:property [ sh:path ex:is ; sh:maxCount 0 ] .
                 {rule} {RULE}"
            );
            assert_eq!(both(data, &shapes), [vec![], vec!["rex"]], "{rule}");
        }
    }

    /// The values that a property shape derives for the nodes of its target.
    #[test]
    fn derived_values_reach_the_instances() {
        let shapes = format!(
            "{DOGS} ex:P sh:targetClass ex:Animal ; sh:path ex:legs ; sh:values 4 .
             ex:S sh:targetNode ex:rex ; sh:property [ sh:path ex:copy ;
               sh:values [ shnex:pathValues ex:legs ] ; sh:maxCount 0 ] ."
        );
        assert_eq!(both("ex:rex a ex:Dog .", &shapes), [vec![], vec!["rex"]]);
    }
}
