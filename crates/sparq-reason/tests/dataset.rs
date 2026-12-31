//! Reasoning over a dataset keeps its graphs apart (#3202).

use oxrdf::{BlankNode, NamedNode, Term};
use sparq_core::Graph;
use sparq_reason::dataset::{
    graph_inconsistencies, materialize_dataset, reason_each_graph, GraphOutcome, Schema,
};
use sparq_reason::{materialize, Profile};
use std::collections::{BTreeMap, BTreeSet};

const PREFIXES: &str = "PREFIX : <http://ex/>
    PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
    PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
    PREFIX owl: <http://www.w3.org/2002/07/owl#>\n";

type Triples = BTreeSet<String>;

fn dataset(trig: &str) -> Graph {
    Graph::load_dataset(&format!("{PREFIXES}{trig}"), "trig").unwrap()
}

fn iri(local: &str) -> Term {
    NamedNode::new(format!("http://ex/{local}")).unwrap().into()
}

fn triples(graph: &Graph) -> Triples {
    let term = |id| graph.dict().term(id).to_string();
    graph
        .iter_ids()
        .map(|[s, p, o]| format!("{} {} {}", term(s), term(p), term(o)))
        .collect()
}

/// The triples of a Turtle text, written as [`triples`] writes them.
fn expected(turtle: &str) -> Triples {
    triples(&Graph::load_str(&format!("{PREFIXES}{turtle}"), "turtle").unwrap())
}

fn named(dataset: &Graph, name: &Term) -> Triples {
    triples(dataset.named_graph(name).unwrap())
}

fn counts<R>(outcomes: &[GraphOutcome<R>]) -> Vec<(Option<String>, usize, usize)> {
    outcomes
        .iter()
        .map(|o| (o.graph.as_ref().map(ToString::to_string), o.before, o.after))
        .collect()
}

#[test]
fn a_conclusion_needs_its_premises_in_one_graph_and_stays_there() {
    let mut ds = dataset(
        ":Cat rdfs:subClassOf :Animal . :felix a :Cat .
         :g1 { :tom a :Cat }
         _:g2 { :rex a :Dog . :Dog rdfs:subClassOf :Animal }",
    );
    let blank = ds.named()[1].0.clone();
    assert!(matches!(blank, Term::BlankNode(_)));
    let outcomes = materialize_dataset(Profile::Rdfs, &mut ds, Schema::InEachGraph).unwrap();
    assert_eq!(
        triples(&ds),
        expected(":Cat rdfs:subClassOf :Animal . :felix a :Cat, :Animal .")
    );
    assert_eq!(named(&ds, &iri("g1")), expected(":tom a :Cat ."));
    assert_eq!(
        named(&ds, &blank),
        expected(":rex a :Dog, :Animal . :Dog rdfs:subClassOf :Animal .")
    );
    assert_eq!(
        counts(&outcomes),
        [
            (None, 2, 3),
            (Some("<http://ex/g1>".into()), 1, 1),
            (Some(blank.to_string()), 2, 3)
        ]
    );
}

#[test]
fn the_default_graph_can_be_the_schema_of_the_named_graphs() {
    let mut ds = dataset(
        ":Cat rdfs:subClassOf :Animal . :Animal rdfs:subClassOf :Thing .
         :g1 { :tom a :Cat . :Cat rdfs:subClassOf :Thing }
         :g2 { :tom a :Dog }",
    );
    let outcomes = materialize_dataset(Profile::Rdfs, &mut ds, Schema::DefaultGraph).unwrap();
    // The ontology's own conclusions are in its graph only ...
    assert_eq!(
        triples(&ds),
        expected(":Cat rdfs:subClassOf :Animal, :Thing . :Animal rdfs:subClassOf :Thing .")
    );
    // ... but a graph keeps a triple of its own that the ontology entails.
    assert_eq!(
        named(&ds, &iri("g1")),
        expected(":tom a :Cat, :Animal, :Thing . :Cat rdfs:subClassOf :Thing .")
    );
    assert_eq!(named(&ds, &iri("g2")), expected(":tom a :Dog ."));
    let changed: Vec<_> = outcomes.iter().map(|o| (o.before, o.after)).collect();
    assert_eq!(changed, [(2, 3), (2, 4), (1, 1)]);
}

#[test]
fn a_named_graph_can_be_the_schema_of_all_others() {
    let mut ds = dataset(
        ":felix a :Cat .
         :g1 { :tom a :Cat }
         :onto { :Cat rdfs:subClassOf :Animal . :Animal rdfs:subClassOf :Thing }
         :g2 { :rex a :Animal }",
    );
    let onto = iri("onto");
    let outcomes = materialize_dataset(Profile::Rdfs, &mut ds, Schema::NamedGraph(&onto)).unwrap();
    assert_eq!(triples(&ds), expected(":felix a :Cat, :Animal, :Thing ."));
    assert_eq!(
        named(&ds, &iri("g1")),
        expected(":tom a :Cat, :Animal, :Thing .")
    );
    assert_eq!(named(&ds, &iri("g2")), expected(":rex a :Animal, :Thing ."));
    assert_eq!(
        named(&ds, &onto),
        expected(":Cat rdfs:subClassOf :Animal, :Thing . :Animal rdfs:subClassOf :Thing .")
    );
    // The graphs keep their order.
    let names: Vec<_> = ds.named().iter().map(|(name, _)| name.clone()).collect();
    assert_eq!(names, [iri("g1"), iri("onto"), iri("g2")]);
    let reported: Vec<_> = outcomes
        .iter()
        .skip(1)
        .map(|o| o.graph.clone().unwrap())
        .collect();
    assert_eq!(reported, names);
}

#[test]
fn a_schema_graph_that_does_not_exist_is_an_error() {
    let mut ds = dataset(":Cat rdfs:subClassOf :Animal . :tom a :Cat . :g1 { :felix a :Cat }");
    let missing = iri("missing");
    let error = materialize_dataset(Profile::Rdfs, &mut ds, Schema::NamedGraph(&missing));
    assert!(error.unwrap_err().contains("<http://ex/missing>"));
    assert_eq!(triples(&ds).len(), 2);
    assert_eq!(named(&ds, &iri("g1")).len(), 1);
}

#[test]
fn a_blank_node_that_two_graphs_share_is_one_node() {
    let mut ds = dataset(
        "[] a owl:Ontology .
         _:r owl:onProperty :eats ; owl:someValuesFrom :Fish . _:r rdfs:subClassOf :FishEater .
         :g1 { :tom a _:r }",
    );
    materialize_dataset(Profile::OwlRl, &mut ds, Schema::DefaultGraph).unwrap();
    let g1 = named(&ds, &iri("g1"));
    assert!(
        g1.iter().any(|t| t.ends_with("<http://ex/FishEater>")),
        "{g1:?}"
    );
}

#[test]
fn contradictions_are_reported_for_the_graph_that_has_them() {
    let mut ds = dataset(
        ":Cat owl:disjointWith :Dog .
         :fine { :tom a :Cat }
         :clash { :tom a :Cat, :Dog }",
    );
    let clashes = |outcomes: Vec<GraphOutcome<Vec<String>>>| -> Vec<usize> {
        outcomes.iter().map(|o| o.result.len()).collect()
    };
    let alone = materialize_dataset(Profile::OwlRl, &mut ds.fork(), Schema::InEachGraph).unwrap();
    assert_eq!(clashes(alone), [0, 0, 0]);
    let shared = materialize_dataset(Profile::OwlRl, &mut ds, Schema::DefaultGraph).unwrap();
    assert_eq!(clashes(shared), [0, 0, 1]);
}

#[test]
fn one_graph_is_checked_for_contradictions_with_or_without_the_ontology() {
    let ds = dataset(
        ":Cat owl:disjointWith :Dog . :tom a :Cat .
         :data { :tom a :Dog }
         :clash { :tom a :Cat, :Dog ; :age 7 }
         :other { :Cat owl:disjointWith :Dog . :tom a :Cat, :Dog }",
    );
    let clashes = |graph: Option<&Term>, schema| -> usize {
        graph_inconsistencies(&ds, graph, schema).unwrap().len()
    };
    let [data, clash, other] = ["data", "clash", "other"].map(iri);
    use Schema::{DefaultGraph, InEachGraph, NamedGraph};
    for (graph, alone, with_default, with_other) in [
        (None, 0, 0, 1),
        // The ontology's graph says that :tom is a cat.
        (Some(&data), 0, 1, 1),
        (Some(&clash), 0, 1, 1),
        (Some(&other), 1, 1, 1),
    ] {
        assert_eq!(clashes(graph, InEachGraph), alone, "{graph:?}");
        assert_eq!(clashes(graph, DefaultGraph), with_default, "{graph:?}");
        assert_eq!(clashes(graph, NamedGraph(&other)), with_other, "{graph:?}");
    }

    let none = iri("none");
    let missing = |graph, schema| graph_inconsistencies(&ds, graph, schema).unwrap_err();
    assert_eq!(
        missing(Some(&none), DefaultGraph),
        "the dataset has no graph <http://ex/none>"
    );
    assert_eq!(
        missing(None, NamedGraph(&none)),
        "the dataset has no graph <http://ex/none> to take the schema from"
    );
}

#[test]
fn small_graphs_do_not_keep_the_vocabulary_of_the_reasoner() {
    let mut trig = String::from(":Cat rdfs:subClassOf :Animal .");
    for i in 0..20 {
        trig += &format!(":Class{i} rdfs:subClassOf :Other{i} .");
    }
    let mut ds = dataset(&format!(
        "{trig} :g1 {{ :tom a :Cat ; :age 7 }} :g2 {{ :rex a :Dog }}"
    ));
    materialize_dataset(Profile::OwlRl, &mut ds, Schema::DefaultGraph).unwrap();
    let terms = |name: &str| ds.named_graph(&iri(name)).unwrap().dict().len();
    assert_eq!(
        named(&ds, &iri("g1")),
        expected(":tom a :Cat, :Animal ; :age 7 .")
    );
    assert_eq!((terms("g1"), terms("g2")), (5, 3));
    // A term that only a triple term holds is still a used one.
    let mut ds = dataset(":g1 { :r rdf:reifies <<( :tom :knows :rex )>> }");
    materialize_dataset(Profile::Rdfs, &mut ds, Schema::InEachGraph).unwrap();
    assert_eq!(
        named(&ds, &iri("g1")),
        expected(":r rdf:reifies <<( :tom :knows :rex )>> .")
    );
}

/// Every quad of random datasets, against the definition: a graph gets the closure of its own
/// triples and the ontology's, without what the ontology entails alone.
#[test]
fn random_datasets_agree_with_the_definition() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut below = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let close = |profile, turtle: &str| -> Triples {
        let text = format!("{PREFIXES}{turtle}");
        let (mut dict, mut ids) = Graph::parse_to_triples(&text, "turtle").unwrap();
        materialize(profile, &mut dict, &mut ids);
        triples(&Graph::from_parts(dict, ids))
    };
    let (mut entailed, mut mixed) = (0, 0);
    for round in 0..600 {
        let mut graphs: BTreeMap<usize, String> = (0..4).map(|g| (g, String::new())).collect();
        for _ in 0..4 + below(14) {
            let (a, b) = (below(5), below(5));
            let triple = match below(8) {
                0 | 1 => format!(":C{a} rdfs:subClassOf :C{b} ."),
                2 => format!(":p{a} rdfs:subPropertyOf :p{b} ."),
                3 => format!(":p{a} rdfs:domain :C{b} ."),
                4 => format!(":p{a} a owl:TransitiveProperty ."),
                5 => format!("_:x{a} a :C{b} ."),
                6 => format!(":x{a} :p{} _:x{b} .", below(5)),
                _ => format!(":x{a} owl:sameAs :x{b} ."),
            };
            graphs.get_mut(&below(4)).unwrap().push_str(&triple);
        }
        let trig: String = graphs
            .iter()
            .map(|(g, body)| match g {
                0 => format!("{body}\n"),
                _ => format!(":g{g} {{ {body} }}\n"),
            })
            .collect();
        let profile = [Profile::Rdfs, Profile::OwlRl][round % 2];
        let shared = below(4);
        let shared = (below(3) > 0).then_some(shared);
        let mut ds = dataset(&trig);
        // A graph without triples is not in a dataset, so it can't be the schema either.
        let name = iri(&format!("g{}", shared.unwrap_or(1)));
        let schema = match shared {
            None => Schema::InEachGraph,
            Some(0) => Schema::DefaultGraph,
            Some(_) if ds.named_graph(&name).is_none() => continue,
            Some(_) => Schema::NamedGraph(&name),
        };
        materialize_dataset(profile, &mut ds, schema).unwrap();
        let ontology = shared.map(|g| (graphs[&g].clone(), close(profile, &graphs[&g])));
        for (g, body) in &graphs {
            let own = close(profile, body);
            let want = match &ontology {
                Some((text, alone)) if shared != Some(*g) && !body.is_empty() => {
                    let asserted = expected(body);
                    close(profile, &format!("{body} {text}"))
                        .into_iter()
                        .filter(|t| !alone.contains(t) || asserted.contains(t))
                        .collect()
                }
                _ => own.clone(),
            };
            let got = match g {
                0 => triples(&ds),
                _ => ds
                    .named_graph(&iri(&format!("g{g}")))
                    .map(triples)
                    .unwrap_or_default(),
            };
            assert_eq!(
                got, want,
                "graph {g} of {trig} with {schema:?} by {profile:?}"
            );
            entailed += usize::from(want.len() > expected(body).len());
            mixed += usize::from(want != own);
        }
    }
    // The documents have enough to conclude, alone and with the ontology.
    assert!(entailed > 300 && mixed > 200, "{entailed} {mixed}");
}

#[test]
fn any_reasoner_sees_the_ontology_and_returns_what_it_wants() {
    let mut ds = dataset(
        ":Cat rdfs:subClassOf :Animal . :Dog rdfs:subClassOf :Animal .
         :g1 { :tom a :Cat . :Cat rdfs:subClassOf :Animal }",
    );
    let seen = |dict: &mut _, triples: &mut Vec<_>| {
        let before = triples.len();
        (before, materialize(Profile::Rdfs, dict, triples))
    };
    let alone = reason_each_graph(&mut ds.fork(), Schema::InEachGraph, seen).unwrap();
    assert_eq!([alone[0].result, alone[1].result], [(2, 0), (2, 1)]);
    // A triple that both graphs have is one premise.
    let shared = reason_each_graph(&mut ds, Schema::DefaultGraph, seen).unwrap();
    assert_eq!([shared[0].result, shared[1].result], [(2, 0), (3, 1)]);
    assert_eq!((shared[1].before, shared[1].after), (2, 3));
}

/// With negation, the ontology's own conclusions are not premises: a graph can prevent them.
#[cfg(feature = "datalog")]
#[test]
fn a_rule_with_negation_sees_the_ontology_and_not_its_conclusions() {
    use sparq_reason::datalog;
    let rules = "@prefix : <http://ex/> .
        [?x, a, :Safe] :- [?x, a, :Animal], NOT [?x, a, :Dangerous] .
        [?x, :keep, :outside] :- [?x, a, :Safe] .";
    let mut ds = dataset(
        ":tom a :Animal . :leo a :Animal .
         :g1 { :leo a :Dangerous }",
    );
    let outcomes = reason_each_graph(&mut ds, Schema::DefaultGraph, |dict, triples| {
        let program = datalog::parse_program(dict, rules)?;
        *triples = datalog::eval(dict, triples, &program)?;
        Ok::<_, String>(())
    })
    .unwrap();
    assert!(outcomes.iter().all(|o| o.result.is_ok()), "{outcomes:?}");
    assert_eq!(triples(&ds).len(), 6);
    assert_eq!(named(&ds, &iri("g1")), expected(":leo a :Dangerous ."));
}

#[test]
fn a_blank_node_can_name_the_schema_graph() {
    let mut ds = dataset("_:onto { :Cat rdfs:subClassOf :Animal } :g { :tom a :Cat }");
    let name = ds.named()[0].0.clone();
    assert!(matches!(&name, Term::BlankNode(b) if *b != BlankNode::default()));
    materialize_dataset(Profile::Rdfs, &mut ds, Schema::NamedGraph(&name)).unwrap();
    assert_eq!(named(&ds, &iri("g")), expected(":tom a :Cat, :Animal ."));
}
