//! How deep a proof of `why()` goes, and what it rests on after an edit, for the three
//! incremental graphs (`explain` feature).
//!
//! The depth of a proof is part of what `ExplainOpts::max_depth` promises, so the tests
//! state for small ontologies the least cap that still gives the proof.
#![cfg(feature = "explain")]

#[allow(dead_code)] // the other explanation tests use the rest
mod explain_common;

use explain_common::check_proof;
use rustc_hash::FxHashSet;
use sparq_core::dict::{Dict, Id};
use sparq_reason::explain::{n3_proof_tree, AmbiguousN3Target};
use sparq_reason::n3::Term;
use sparq_reason::{
    reason_n3_proof_run, ExplainOpts, MaterializedGraph, MaterializedN3Graph, MaterializedOwlGraph,
    OwlMode, ProofTree,
};

const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const OWL: &str = "http://www.w3.org/2002/07/owl#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// The id of a name such as `rdfs:domain` or, without a prefix, one of the example's own.
fn id(dict: &mut Dict, name: &str) -> Id {
    let iri = match name.split_once(':') {
        None if name == "a" => "http://www.w3.org/1999/02/22-rdf-syntax-ns#type".to_owned(),
        None => format!("http://ex/{name}"),
        Some(("rdfs", local)) => format!("{RDFS}{local}"),
        Some(("owl", local)) => format!("{OWL}{local}"),
        Some(("xsd", local)) => format!("{XSD}{local}"),
        Some(_) => panic!("unknown prefix in {name}"),
    };
    dict.intern_iri(&iri)
}

fn triple(dict: &mut Dict, text: &str) -> [Id; 3] {
    let names: Vec<&str> = text.split_whitespace().collect();
    let [s, p, o] = names[..] else {
        panic!("not a triple: {text}")
    };
    [id(dict, s), id(dict, p), id(dict, o)]
}

fn triples(dict: &mut Dict, texts: &[&str]) -> Vec<[Id; 3]> {
    texts.iter().map(|t| triple(dict, t)).collect()
}

fn render(dict: &Dict, t: [Id; 3]) -> [String; 3] {
    t.map(|x| dict.term(x).to_string())
}

/// The least `max_depth` under which `why` gives a proof. Every higher cap must give one too.
fn least_cap(why: impl Fn(ExplainOpts) -> Option<ProofTree>) -> usize {
    let given: Vec<bool> = (0..12)
        .map(|max_depth| {
            let opts = ExplainOpts {
                max_depth,
                ..Default::default()
            };
            why(opts).is_some()
        })
        .collect();
    let least = given.iter().position(|&g| g).expect("a proof");
    assert!(
        given[least..].iter().all(|&g| g),
        "a higher cap loses the proof"
    );
    least
}

/// Every triple of the closure of `g` has a valid proof.
fn all_explain(dict: &Dict, g: &MaterializedOwlGraph) {
    let asserted: FxHashSet<[String; 3]> = g.base_triples().map(|t| render(dict, t)).collect();
    for t in g.closure() {
        let shown = render(dict, t);
        let tree = g
            .why(dict, t)
            .unwrap_or_else(|| panic!("no proof of {shown:?}"));
        check_proof(&tree, &asserted, Some(&shown));
    }
}

#[test]
fn both_premises_of_a_replayed_rdfs_step_count_their_depth() {
    // A sub-property of `rdfs:subClassOf` makes the schema itself derivable, and the proofs
    // replay the recorded steps: two rules, one above the other, on either side.
    for (base, goal, least) in [
        (
            ["x a K", "K rdfs:subClassOf L", "L rdfs:subClassOf M"],
            "x a M",
            2,
        ),
        (["x a K", "K kindOf L", "M rdfs:subClassOf N"], "x a L", 2),
        (
            ["x a K", "K rdfs:subClassOf L", "L kindOf M"],
            "K rdfs:subClassOf M",
            2,
        ),
        (
            ["x a K", "K rdfs:subClassOf L", "M rdfs:subClassOf N"],
            "x a L",
            1,
        ),
    ] {
        let mut dict = Dict::new();
        let mut base = triples(&mut dict, &base);
        base.push(triple(
            &mut dict,
            "kindOf rdfs:subPropertyOf rdfs:subClassOf",
        ));
        let t = triple(&mut dict, goal);
        let g = MaterializedGraph::new(&mut dict, &base);
        assert_eq!(
            least_cap(|opts| g.why_with(&dict, t, opts)),
            least,
            "{goal}"
        );
    }
}

#[test]
fn a_proof_never_rests_on_a_deleted_rdfs_triple() {
    // Each conclusion has two supports. Whichever goes, the proof moves to the other one.
    for (supports, goal) in [
        (["x a K", "x a L"], "x a M"),
        (["x p y", "x q y"], "x r y"),
        (["x p y", "x p z"], "x a N"),
        (["y p x", "z p x"], "x a O"),
    ] {
        for gone in 0..2 {
            let mut dict = Dict::new();
            let mut base = triples(
                &mut dict,
                &[
                    "K rdfs:subClassOf M",
                    "L rdfs:subClassOf M",
                    "p rdfs:subPropertyOf r",
                    "q rdfs:subPropertyOf r",
                    "p rdfs:domain N",
                    "p rdfs:range O",
                ],
            );
            let supports = triples(&mut dict, &supports);
            base.extend(&supports);
            let t = triple(&mut dict, goal);
            let mut g = MaterializedGraph::new(&mut dict, &base);
            assert!(g.why(&dict, t).is_some());
            g.delete(&[supports[gone]]);
            let left: Vec<[Id; 3]> = g.base_triples().collect();
            let fresh = MaterializedGraph::new(&mut dict, &left);
            let proof = |g: &MaterializedGraph| g.why(&dict, t).map(|tree| tree.to_json());
            assert!(proof(&g).is_some(), "{goal} without support {gone}");
            assert_eq!(proof(&g), proof(&fresh), "{goal} without support {gone}");
        }
    }
}

#[test]
fn a_proof_after_an_owl_delete_is_that_of_a_fresh_graph() {
    // Also no abandoned step that rested on the deleted triple is left in the proof.
    for (supports, goal) in [
        (["x a K", "x a L"], "x a M"),
        (["x p y", "x q y"], "x r y"),
        (["y inv x", "x p y"], "x r y"),
        (["x p y", "x p z"], "x a N"),
    ] {
        for gone in 0..2 {
            let mut dict = Dict::new();
            let mut base = triples(
                &mut dict,
                &[
                    "K rdfs:subClassOf M",
                    "L rdfs:subClassOf M",
                    "p rdfs:subPropertyOf r",
                    "q rdfs:subPropertyOf r",
                    "inv owl:inverseOf p",
                    "p rdfs:domain N",
                ],
            );
            let supports = triples(&mut dict, &supports);
            base.extend(&supports);
            let t = triple(&mut dict, goal);
            let mut g = MaterializedOwlGraph::new(&mut dict, &base);
            g.delete(&mut dict, &[supports[gone]]);
            assert_eq!(g.full_rebuilds(), 0, "the delete is maintained in place");
            let left: Vec<[Id; 3]> = g.base_triples().collect();
            let fresh = MaterializedOwlGraph::new(&mut dict, &left);
            let proof = |g: &MaterializedOwlGraph| g.why(&dict, t).map(|tree| tree.to_json());
            assert!(proof(&g).is_some(), "{goal} without support {gone}");
            assert_eq!(proof(&g), proof(&fresh), "{goal} without support {gone}");
        }
    }
}

#[test]
fn owl_proofs_need_the_depth_of_their_deepest_premise() {
    let cycle = [
        "K rdfs:subClassOf L",
        "L rdfs:subClassOf M",
        "M rdfs:subClassOf K",
    ];
    let chain = [
        "anc a owl:TransitiveProperty",
        "anc rdfs:subPropertyOf related",
        "desc owl:inverseOf anc",
        "x anc y",
        "y anc z",
    ];
    for (base, goal, least) in [
        // One direction is asserted, the other a chain of two axioms.
        (&cycle[..], "K owl:equivalentClass L", 2),
        (&cycle[..], "L owl:equivalentClass K", 2),
        // The transitive step first, then the super-property or the inverse of its result.
        (&chain[..], "x anc z", 1),
        (&chain[..], "x related z", 2),
        (&chain[..], "z desc x", 2),
        (&chain[..], "x related y", 1),
    ] {
        let mut dict = Dict::new();
        let base = triples(&mut dict, base);
        let t = triple(&mut dict, goal);
        let g = MaterializedOwlGraph::new(&mut dict, &base);
        assert_eq!(
            least_cap(|opts| g.why_with(&dict, t, opts)),
            least,
            "{goal}"
        );
        all_explain(&dict, &g);
    }
}

#[test]
fn domains_and_ranges_pass_through_a_chain_of_inverses() {
    // Each inverse turns a domain into a range or back, one round of the closure after the
    // other.
    let mut dict = Dict::new();
    let base = triples(
        &mut dict,
        &[
            "anc a owl:TransitiveProperty",
            "p1 owl:inverseOf p2",
            "p2 owl:inverseOf p3",
            "p4 owl:inverseOf p3",
            "p1 rdfs:domain K",
            "p4 rdfs:domain L",
        ],
    );
    let g = MaterializedOwlGraph::new(&mut dict, &base);
    assert_eq!(g.mode(), OwlMode::CountingFixpoint);
    for (goal, rules) in [
        ("p2 rdfs:range K", 1),
        ("p3 rdfs:domain K", 2),
        ("p4 rdfs:range K", 3),
        ("p1 rdfs:range L", 3),
    ] {
        let t = triple(&mut dict, goal);
        assert!(g.contains(&t), "{goal}");
        let tree = g
            .why(&dict, t)
            .unwrap_or_else(|| panic!("no proof of {goal}"));
        let steps = tree.nodes().iter().filter(|n| n.rule.starts_with("inv-"));
        assert_eq!(steps.count(), rules, "{goal}:\n{}", tree.to_text());
    }
    all_explain(&dict, &g);
}

#[test]
fn only_a_symmetric_property_is_turned_around_as_one() {
    // `y s x` takes three steps, by the inverse of `p`. Were `s` symmetric, two would do.
    let mut dict = Dict::new();
    let base = triples(
        &mut dict,
        &[
            "p owl:inverseOf q1",
            "q1 rdfs:subPropertyOf q2",
            "q2 rdfs:subPropertyOf s",
            "p rdfs:subPropertyOf s",
            "s a owl:ObjectProperty",
            "s rdfs:seeAlso owl:SymmetricProperty",
            "x p y",
        ],
    );
    let t = triple(&mut dict, "y s x");
    let g = MaterializedOwlGraph::new(&mut dict, &base);
    let tree = g.why(&dict, t).expect("a proof");
    let rules: Vec<&str> = tree.nodes().iter().map(|n| n.rule.as_str()).collect();
    assert!(!rules.contains(&"prp-symp"), "{}", tree.to_text());
    all_explain(&dict, &g);
}

#[test]
fn the_numeric_types_of_xsd_explain_from_the_first_that_occurs() {
    let mut dict = Dict::new();
    let base = triples(&mut dict, &["p rdfs:range xsd:short", "x p y"]);
    let g = MaterializedOwlGraph::new(&mut dict, &base);
    for (goal, axioms) in [
        ("xsd:short rdfs:subClassOf xsd:int", 1),
        ("xsd:short rdfs:subClassOf xsd:decimal", 4),
        ("y a xsd:decimal", 4),
    ] {
        let t = triple(&mut dict, goal);
        let tree = g
            .why(&dict, t)
            .unwrap_or_else(|| panic!("no proof of {goal}"));
        let leaves = tree.nodes().iter().filter(|n| n.rule == "axiom-xsd");
        assert_eq!(leaves.count(), axioms, "{goal}:\n{}", tree.to_text());
    }
    let below = triple(&mut dict, "xsd:byte rdfs:subClassOf xsd:short");
    assert!(!g.contains(&below), "`xsd:byte` does not occur");
    all_explain(&dict, &g);
}

#[test]
fn transitive_properties_explain_next_to_each_other() {
    // One property with a chain and one without, then two that carry each other's edges.
    let shared = [
        "near a owl:TransitiveProperty",
        "anc a owl:TransitiveProperty",
        "x anc y",
        "y anc z",
        "u near v",
    ];
    for more in [
        &[][..],
        &["near owl:equivalentProperty anc"],
        &["near rdfs:subPropertyOf anc"],
        &["anc rdfs:subPropertyOf near", "z near w"],
        &["anc owl:inverseOf near", "z near u"],
    ] {
        let mut dict = Dict::new();
        let mut base = triples(&mut dict, &shared);
        base.extend(triples(&mut dict, more));
        let g = MaterializedOwlGraph::new(&mut dict, &base);
        assert_eq!(g.mode(), OwlMode::CountingFixpoint);
        assert!(g.contains(&triple(&mut dict, "x anc z")));
        all_explain(&dict, &g);
    }
}

fn n3(local: &str) -> Term {
    Term::Iri(format!("http://ex/{local}"))
}

#[test]
fn an_n3_proof_needs_one_level_for_each_rule() {
    let rules = "@prefix : <http://ex/> .\n\
                 { ?x :p0 ?y } => { ?x :p1 ?y } .\n\
                 { ?x :p1 ?y } => { ?x :p2 ?y } .\n\
                 { ?x :p2 ?y . ?x :p0 ?y } => { ?x :p3 ?y } .\n\
                 { ?x :p0 ?y . ?x :p2 ?y } => { ?x :p4 ?y } .";
    let g = MaterializedN3Graph::new(rules, &[[n3("a"), n3("p0"), n3("b")]]).unwrap();
    // The proof of `:p4` meets the asserted fact at its first premise and reuses it below.
    for (p, least) in [("p0", 0), ("p1", 1), ("p2", 2), ("p3", 3), ("p4", 2)] {
        let fact = [n3("a"), n3(p), n3("b")];
        assert_eq!(least_cap(|opts| g.why_with(&fact, opts)), least, "{p}");
    }
}

#[test]
fn the_bridge_says_which_targets_have_no_proof_or_several() {
    let mut dict = Dict::new();
    let run = reason_n3_proof_run(
        &mut dict,
        "@prefix : <http://ex/> . :s :p :b . { ?x :p ?y } => { ?y :q ?x } .",
    )
    .unwrap();
    let derived = triple(&mut dict, "b q s");
    let absent = triple(&mut dict, "s q b");
    let tree = |t| n3_proof_tree(&dict, &run, t, ExplainOpts::default());
    assert!(tree(derived).unwrap().is_some());
    assert!(tree(absent).unwrap().is_none(), "not in the closure");

    let key = ["a", "p", "b"].map(str::to_owned);
    let several = AmbiguousN3Target {
        keys: vec![key.clone(), key],
    };
    let shown = several.to_string();
    assert!(
        shown.contains("2 structurally distinct N3 facts"),
        "{shown}"
    );
}
