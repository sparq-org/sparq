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

/// Every element weighs 1, so the scores are fractions that can be read off the graph.
fn unweighted() -> SimConfig {
    SimConfig {
        idf: false,
        ..SimConfig::default()
    }
}

/// The scores of `most_similar` for `query`, with the local names of the entities.
fn ranking(graph: &Graph, config: SimConfig, query: &str, k: usize) -> Vec<(String, f64)> {
    let similar = Sim::with_config(graph, config).most_similar(&entity(query), k);
    let name = |term: Term| term.to_string()["<http://e/".len()..].replace('>', "");
    similar
        .into_iter()
        .map(|(term, score)| (name(term), score))
        .collect()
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
    let sim = Sim::with_config(&graph, unweighted());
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
    let sim = Sim::with_config(&graph, unweighted());
    assert_eq!(
        sim.most_similar(&entity("a"), 1),
        [(entity("best"), 2.0 / 3.0)]
    );
}

/// The values `:x1` to `:x4` have too many holders to look at. Seventy entities share two of them
/// with `a`, and two others. `best` shares only one other, but all four of these.
#[test]
fn a_skipped_hub_counts_for_the_entities_found_through_other_elements() {
    let mut turtle = String::from(":a :p :x1, :x2, :x3, :x4, :y1, :y2, :z .\n");
    for i in 0..70 {
        turtle += &format!(":e{i} :p :x1, :x2, :y1, :y2 .\n");
        turtle += &format!(":f{i} :p :x1, :x2, :x3, :x4 . :g{i} :p :x1, :x2, :x3, :x4 .\n");
    }
    let graph = graph(&(turtle + ":best :p :x1, :x2, :x3, :x4, :z ."));
    let config = SimConfig {
        max_pair_frequency: 100,
        ..unweighted()
    };
    assert_eq!(
        ranking(&graph, config, "a", 1),
        [("best".into(), 5.0 / 7.0)]
    );
}

/// Seventy hubs share two values with `a`, and have a hundred other triples. `best` shares only
/// one, but has just 24 others. Half of all these triples point to the entity.
#[test]
fn a_hub_is_ruled_out_only_by_the_triples_that_it_has() {
    let mut turtle = String::from(":a :p :x, :y, :a1, :a2, :a3 .\n");
    let mut others = |name: String, pairs: usize| {
        for i in 0..pairs {
            turtle += &format!(":{name} :q :to_{name}_{i} . :from_{name}_{i} :q :{name} .\n");
        }
    };
    others("best".into(), 12);
    for i in 0..70 {
        others(format!("hub{i}"), 50);
    }
    for i in 0..70 {
        turtle += &format!(":hub{i} :p :x, :y .\n");
    }
    let graph = graph(&(turtle + ":best :p :x ."));
    assert_eq!(
        ranking(&graph, unweighted(), "a", 1),
        [("best".into(), 1.0 / 29.0)]
    );
}

/// Only signatures over several hops limit how much is read. Here 70 entities share two values
/// with `a`. `best` shares one, and two that have too many holders to look at.
#[test]
fn around_one_hop_every_candidate_is_considered() {
    let mut turtle = String::from(":a :p :x1, :x2, :z .\n:b :p :x1, :x2 .\n:c :p :x1, :x2 .\n");
    for i in 0..70 {
        turtle += &format!(":a :p :v{i}, :w{i} . :e{i} :p :v{i}, :w{i}, :own{i} .\n");
    }
    let graph = graph(&(turtle + ":best :p :x1, :x2, :z ."));
    let config = SimConfig {
        max_pair_frequency: 2,
        ..unweighted()
    };
    assert_eq!(
        ranking(&graph, config, "a", 1),
        [("best".into(), 3.0 / 143.0)]
    );
}

/// `1 + ln(triples / triples with the predicate)`.
#[test]
fn a_rare_predicate_weighs_more_by_the_documented_formula() {
    let graph = graph(":a :rare :x ; :common :y . :b :common :y, :z, :u .");
    let sim = Sim::new(&graph);
    let rare = 1.0 + 5f64.ln();
    let common = 1.0 + 1.25f64.ln();
    let weight = sim.signature(&entity("a")).unwrap().total_weight();
    assert!((weight - (rare + common)).abs() < 1e-12);
    let score = sim.similarity(&entity("a"), &entity("b"));
    assert!((score - common / (rare + 3.0 * common)).abs() < 1e-12);
}

/// `:c` and `:d` have only the role in common with `a`. One of them fills the second place.
#[test]
fn the_fallback_fills_only_the_places_that_are_left() {
    let graph = graph(":a :p :x . :b :p :x . :c :p :y . :d :p :z .");
    let two = [("b".into(), 1.0), ("c".into(), 1.0)];
    assert_eq!(ranking(&graph, unweighted(), "a", 2), two);
}

/// A hundred entities have the role `:common`, more than the fallback takes. The two that have
/// the role `:rare` come first all the same, although they are the last ones of `:common`.
#[test]
fn the_fallback_starts_with_the_rarest_role() {
    let mut turtle = String::from(":a :common :own ; :rare :own2 .\n");
    for i in 0..100 {
        turtle += &format!(":e{i} :common :v{i} .\n");
    }
    let graph = graph(&(turtle + ":best :common :v ; :rare :w ."));
    assert_eq!(
        ranking(&graph, unweighted(), "a", 1),
        [("best".into(), 1.0)]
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

/// The way to `b` leads through `:c2`, which has three members.
#[cfg(feature = "multi-hop")]
#[test]
fn a_node_passes_similarity_on_up_to_the_cap() {
    let graph = graph(
        ":a :club :c1 . :b :club :c2 . :d :club :c2 . :e :club :c2 .
         :c1 :city :rome . :c2 :city :rome .",
    );
    let found_with_cap = |max_pair_frequency| {
        let config = SimConfig {
            depth: 2,
            profile_fallback: false,
            max_pair_frequency,
            ..unweighted()
        };
        ranking(&graph, config, "a", 9)
            .iter()
            .any(|(name, _)| name == "b")
    };
    assert!(found_with_cap(3));
    assert!(!found_with_cap(2));
}

/// `best` is similar to `a` because both are fans of `:club`, like many others: too many to look
/// at. It is found through `:y`, and what the club hides must still count.
#[cfg(feature = "multi-hop")]
#[test]
fn a_skipped_node_counts_for_the_entities_found_on_other_ways() {
    let mut turtle = String::from(":a :p :club, :y, :z .\n");
    for i in 0..90 {
        turtle += &format!(":fan{i} :likes :club .\n");
    }
    for i in 0..70 {
        turtle += &format!(":e{i} :p :z .\n");
    }
    let graph = graph(&(turtle + ":best :likes :club ; :p :y ."));
    let config = SimConfig {
        depth: 2,
        max_pair_frequency: 80,
        ..unweighted()
    };
    let sim = Sim::with_config(&graph, config.clone());
    let score = |name: &str| sim.similarity(&entity("a"), &entity(name));
    for name in ["e0", "e69", "fan0", "club", "y", "z"] {
        assert!(score("best") > score(name), "{name}");
    }
    assert_eq!(
        ranking(&graph, config, "a", 1),
        [("best".into(), score("best"))]
    );
}

/// Two hops from `a` also lead back to `a`. The way back tells nothing new, but a triple from
/// `a` to itself does, and so do `:d`, `:e` and `:f`, whichever way the triples point.
#[cfg(feature = "multi-hop")]
#[test]
fn the_second_hop_adds_what_is_new_with_half_the_weight() {
    let graph = graph(":a :p :b . :c :q :a . :a :self :a . :b :r :d . :c :r :e . :f :s :c .");
    let sim = Sim::with_config(
        &graph,
        SimConfig {
            depth: 2,
            ..unweighted()
        },
    );
    let signature = sim.signature(&entity("a")).unwrap();
    // Four around `a` (`:self` counts in both directions), then one for each of `:d`, `:e`, `:f`.
    assert_eq!((signature.len(), signature.total_weight()), (7, 5.5));
}

/// What is read over several hops is limited, so the order matters. The hubs share as much with
/// `a` as `nearest` does, but they have many other triples, so `nearest` must come first.
#[cfg(feature = "multi-hop")]
#[test]
fn the_most_promising_entities_are_scored_before_the_hubs() {
    let mut turtle = String::from(":a :p \"z\" . :nearest :p \"z\" .\n");
    for i in 0..150 {
        turtle += &format!(":a :p \"x{i}\" . :hub{i} :p \"x{i}\" .\n");
        for value in 0..400 {
            turtle += &format!(":hub{i} :p \"v{i} {value}\" .\n");
        }
    }
    let graph = graph(&turtle);
    let config = SimConfig {
        depth: 2,
        max_pair_frequency: 100,
        ..unweighted()
    };
    assert_eq!(ranking(&graph, config, "a", 1)[0].0, "nearest");
}

/// What is inferred weighs half. `:tom` is an animal because cats are, and `:rex` by statement.
#[cfg(feature = "tbox")]
#[test]
fn inferred_elements_weigh_half() {
    let graph = graph(
        ":Cat rdfs:subClassOf :Animal . :tom a :Cat . :rex a :Animal .\n\
         :likes rdfs:subPropertyOf :knows . :a :likes :x . :b :knows :x .",
    );
    let config = || SimConfig {
        profile_fallback: false,
        ..unweighted()
    };
    for (one, other) in [("tom", "rex"), ("a", "b")] {
        // 1 + 0.5 and 1, of which 0.5 is shared.
        assert_eq!(ranking(&graph, config(), one, 9)[0], (other.into(), 0.25));
        assert_eq!(ranking(&graph, config(), other, 9)[0], (one.into(), 0.25));
    }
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

/// The score is the share of common trigrams. A name of three letters has one, and an IRI that
/// ends in a slash is compared as a whole.
#[cfg(feature = "lexical")]
#[test]
fn lexical_scores_are_shares_of_common_trigrams() {
    let scores = |turtle: &str, query: Term| -> Vec<(String, f64)> {
        let graph = graph(turtle);
        let similar = Sim::new(&graph).most_similar(&query, 9);
        similar
            .into_iter()
            .map(|(term, score)| (term.to_string(), score))
            .collect()
    };
    assert_eq!(
        scores(":abc :p :x . :abcd :q :y .", entity("abc")),
        [("<http://e/abcd>".into(), 1.0 / 2.0)]
    );
    assert_eq!(
        scores(":cats\\/ :p :x . :cat\\/ :q :y .", entity("cats/")),
        [("<http://e/cat/>".into(), 10.0 / 13.0)]
    );
    // `:person2` is only an object, and a literal can be the query.
    let person = ("<http://e/person2>".into(), 4.0 / 6.0);
    let turtle = ":person1 :likes :x . :y :hates :person2 . :z :name \"person1\" .";
    assert!(scores(turtle, entity("person1")).contains(&person));
    let literal = oxrdf::Literal::new_simple_literal("person1");
    assert!(scores(turtle, literal.into()).contains(&person));
}
