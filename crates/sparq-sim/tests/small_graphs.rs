//! Small graphs with one point each, whose right answer can be worked out by hand.

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_sim::{Sim, SimConfig};

fn node(name: &str) -> NamedNode {
    NamedNode::new(format!("http://e/{name}")).unwrap()
}

fn entity(name: &str) -> Term {
    node(name).into()
}

fn graph(turtle: &str) -> Graph {
    let prefixes = "@prefix : <http://e/> .\n\
                    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n";
    Graph::load_str(&format!("{prefixes}{turtle}"), "turtle").unwrap()
}

/// `a` shares two of its three values with each of 80 hubs, and one with `twin`, which has no
/// other value. The hubs share more, but their hundred other values make them less similar.
#[test]
fn many_hubs_do_not_crowd_out_the_most_similar_entity() {
    let mut turtle = String::from(":a :p :x, :y, :z .\n:twin :p :z .\n");
    for hub in 0..80 {
        turtle += &format!(":hub{hub} :p :x, :y");
        for value in 0..100 {
            turtle += &format!(", :v{hub}_{value}");
        }
        turtle += " .\n";
    }
    let graph = graph(&turtle);
    let sim = Sim::with_config(
        &graph,
        SimConfig {
            idf: false,
            ..SimConfig::default()
        },
    );
    let best = sim.most_similar(&entity("a"), 5);
    assert_eq!(best[0], (entity("twin"), 1.0 / 3.0));
    assert_eq!(best[1].1, 2.0 / 103.0);
}

/// Seventy entities tie with `best` in the weight that they share with `a`, and come before it.
/// They have a value of their own besides, so `best` is ahead all the same.
#[test]
fn an_entity_with_nothing_else_wins_a_tie_in_shared_weight() {
    let mut turtle = String::from(":a :p :x, :y, :z .\n");
    for i in 0..70 {
        turtle += &format!(":e{i} :p :x, :y, :own{i} .\n");
    }
    let graph = graph(&(turtle + ":best :p :y, :z ."));
    let sim = Sim::with_config(
        &graph,
        SimConfig {
            idf: false,
            ..SimConfig::default()
        },
    );
    assert_eq!(
        sim.most_similar(&entity("a"), 1),
        [(entity("best"), 2.0 / 3.0)]
    );
}

/// The value `:x` has too many holders to look at. That `best` has it as well must still count.
#[test]
fn a_skipped_hub_counts_for_the_entities_found_through_other_elements() {
    let mut turtle = String::from(":a :p :x, :y, :z .\n");
    for i in 0..70 {
        turtle += &format!(":e{i} :p :y . :f{i} :p :x . :g{i} :p :x .\n");
    }
    let graph = graph(&(turtle + ":best :p :x, :z ."));
    let config = SimConfig {
        idf: false,
        max_pair_frequency: 100,
        ..SimConfig::default()
    };
    let sim = Sim::with_config(&graph, config);
    assert_eq!(
        sim.most_similar(&entity("a"), 1),
        [(entity("best"), 2.0 / 3.0)]
    );
}

/// `a` and `b` have no value in common, but their clubs are in the same city.
#[cfg(feature = "multi-hop")]
#[test]
fn entities_that_share_only_a_second_hop_are_found() {
    let graph = graph(":a :club :c1 . :b :club :c2 . :c1 :city :rome . :c2 :city :rome .");
    let config = SimConfig {
        depth: 2,
        profile_fallback: false,
        ..SimConfig::default()
    };
    let sim = Sim::with_config(&graph, config);
    let score = sim.similarity(&entity("a"), &entity("b"));
    assert!(score > 0.0);
    assert!(sim
        .most_similar(&entity("a"), 5)
        .contains(&(entity("b"), score)));
}

/// `:knows` is excluded, so `:likes` must not bring it back as its superproperty.
#[cfg(feature = "tbox")]
#[test]
fn an_excluded_property_is_not_inferred_from_a_subproperty() {
    let graph = graph(
        ":likes rdfs:subPropertyOf :knows . :admires rdfs:subPropertyOf :knows .\n\
         :a :likes :x . :b :admires :x .",
    );
    let similarity = |exclude_predicates| {
        let config = SimConfig {
            exclude_predicates,
            ..SimConfig::default()
        };
        Sim::with_config(&graph, config).similarity(&entity("a"), &entity("b"))
    };
    assert!(similarity(vec![]) > 0.0);
    assert_eq!(similarity(vec![node("knows")]), 0.0);
}

/// `:both` is inferred from a rare and from a common property. The order in which the graph
/// names them must not decide which weight it gets.
#[cfg(feature = "tbox")]
#[test]
fn inferred_weights_do_not_depend_on_the_order_of_the_triples() {
    let data = [
        ":rare rdfs:subPropertyOf :both .",
        ":common rdfs:subPropertyOf :both .",
        ":a :rare :x .",
        ":a :common :x .",
        ":b :both :x .",
        ":c :common :y, :z, :u, :v, :w .",
    ];
    let similarity = |lines: Vec<&str>| {
        let graph = graph(&lines.join("\n"));
        let sim = Sim::new(&graph);
        sim.similarity(&entity("a"), &entity("b"))
    };
    let forwards = similarity(data.to_vec());
    let backwards = similarity(data.into_iter().rev().collect());
    assert!(forwards > 0.0);
    assert!(
        (forwards - backwards).abs() < 1e-12,
        "{forwards} and {backwards}"
    );
}

/// The IRI `:person_name` is only used as a predicate, so it is not an entity that could be
/// similar to `:person_nam`.
#[cfg(feature = "lexical")]
#[test]
fn a_predicate_is_not_returned_as_a_similar_entity() {
    let graph = graph(":person_nam :person_name \"x\" . :person_names :other \"y\" .");
    let similar = Sim::new(&graph).most_similar(&entity("person_nam"), 5);
    let names: Vec<Term> = similar.into_iter().map(|(term, _)| term).collect();
    assert_eq!(names, [entity("person_names")]);
}

/// All triples of `:person1` are excluded. Its name is still a hint.
#[cfg(feature = "lexical")]
#[test]
fn an_entity_without_a_signature_still_gets_lexical_matches() {
    let graph = graph(":person1 a :Person . :person2 a :Person . :zebra a :Animal .");
    let rdf_type = NamedNode::new("http://www.w3.org/1999/02/22-rdf-syntax-ns#type").unwrap();
    let config = SimConfig {
        exclude_predicates: vec![rdf_type],
        ..SimConfig::default()
    };
    let sim = Sim::with_config(&graph, config);
    let similar = sim.most_similar(&entity("person1"), 1);
    assert_eq!(similar[0].0, entity("person2"));
}
