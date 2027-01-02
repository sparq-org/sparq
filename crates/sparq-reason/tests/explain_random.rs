//! The proofs of every fact of small random RDFS and OWL 2 RL graphs. The names are few, so
//! that a fact often has several derivations and a schema often goes round in circles.
#![cfg(feature = "explain")]

mod explain_common;

use explain_common::{check_depth_cap, check_proof, proof_leaves};
use rustc_hash::FxHashSet;
use sparq_core::dict::{Dict, Id};
use sparq_reason::{MaterializedGraph, MaterializedOwlGraph, OwlMode, ProofTree};

type Fact = [Id; 3];

/// Small numbers from a fixed sequence, so that a failure can be repeated.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.roll(from.len())]
    }
}

fn id(dict: &mut Dict, name: &str) -> Id {
    let (prefix, local) = name.split_once(':').unwrap();
    let namespace = match prefix {
        "rdf" => "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
        "rdfs" => "http://www.w3.org/2000/01/rdf-schema#",
        "owl" => "http://www.w3.org/2002/07/owl#",
        _ => "http://example.org/",
    };
    dict.intern_iri(&format!("{namespace}{local}"))
}

fn random_fact(dice: &mut Dice, dict: &mut Dict, owl: bool) -> Fact {
    let [x, y] = [0; 2].map(|_| dice.pick(&[":a", ":b", ":c"]));
    let [c, d] = [0; 2].map(|_| dice.pick(&[":C", ":D", ":E"]));
    let [p, q] = [0; 2].map(|_| dice.pick(&[":p", ":q"]));
    let fact = match dice.roll(if owl { 15 } else { 9 }) {
        0 => [x, "rdf:type", c],
        1..=3 => [x, p, y],
        4 | 5 => [c, "rdfs:subClassOf", d],
        6 => [p, "rdfs:subPropertyOf", q],
        7 => [p, "rdfs:domain", c],
        8 => [p, "rdfs:range", c],
        9 => [c, "owl:equivalentClass", d],
        10 => [p, "owl:equivalentProperty", q],
        11 => [p, "owl:inverseOf", q],
        12 => [p, "rdf:type", "owl:SymmetricProperty"],
        13 => [p, "rdf:type", "owl:TransitiveProperty"],
        _ => [x, "owl:differentFrom", y],
    };
    fact.map(|name| id(dict, name))
}

fn render(dict: &Dict, fact: Fact) -> [String; 3] {
    fact.map(|id| dict.term(id).to_string())
}

/// Checks the proof of every fact of the closure, and says how many there were.
fn check_all(
    dict: &Dict,
    base: &[Fact],
    closure: Vec<Fact>,
    why: impl Fn(Fact) -> Option<ProofTree>,
) -> usize {
    let base: FxHashSet<[String; 3]> = base.iter().map(|&fact| render(dict, fact)).collect();
    for &fact in &closure {
        let rendered = render(dict, fact);
        let proof = why(fact).unwrap_or_else(|| panic!("no proof of {rendered:?} in {base:?}"));
        check_proof(&proof, &base, Some(&rendered));
        assert!(
            !proof_leaves(&proof).is_empty(),
            "{rendered:?} rests on no asserted fact"
        );
    }
    closure.len()
}

#[test]
fn depth_limits_on_cyclic_subclasses() {
    let mut dict = Dict::default();
    let base = [
        [":a", "rdf:type", ":C"],
        [":C", "rdfs:subClassOf", ":D"],
        [":D", "rdfs:subClassOf", ":E"],
        [":E", "rdfs:subClassOf", ":C"],
    ]
    .map(|fact| fact.map(|name| id(&mut dict, name)));
    let target = [":a", "rdf:type", ":E"].map(|name| id(&mut dict, name));
    let rdfs = MaterializedGraph::new(&mut dict, &base);
    let owl = MaterializedOwlGraph::new(&mut dict, &base);

    // Both provers must reach the target and reject a budget too small to derive it.
    check_all(&dict, &base, vec![target], |fact| rdfs.why(&dict, fact));
    check_all(&dict, &base, vec![target], |fact| owl.why(&dict, fact));
    assert!(check_depth_cap(|opts| rdfs.why_with(&dict, target, opts)) > 0);
    assert!(check_depth_cap(|opts| owl.why_with(&dict, target, opts)) > 0);
}

#[test]
fn proofs_in_random_rdfs_graphs() {
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let mut checked = 0;
    for _ in 0..3000 {
        let mut dict = Dict::default();
        let base: Vec<Fact> = (0..3 + dice.roll(8))
            .map(|_| random_fact(&mut dice, &mut dict, false))
            .collect();
        let graph = MaterializedGraph::new(&mut dict, &base);
        checked += check_all(&dict, &base, graph.closure(), |fact| graph.why(&dict, fact));
    }
    assert!(checked > 20_000, "{checked}");
}

#[test]
fn proofs_in_random_owl_graphs() {
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let (mut in_one_pass, mut in_rounds) = (0, 0);
    for _ in 0..3000 {
        let mut dict = Dict::default();
        let base: Vec<Fact> = (0..3 + dice.roll(8))
            .map(|_| random_fact(&mut dice, &mut dict, true))
            .collect();
        let graph = MaterializedOwlGraph::new(&mut dict, &base);
        let checked = check_all(&dict, &base, graph.closure(), |fact| graph.why(&dict, fact));
        match graph.mode() {
            OwlMode::CountingMono => in_one_pass += checked,
            OwlMode::CountingFixpoint => in_rounds += checked,
            OwlMode::Fallback => panic!("this mode has no proofs"),
        }
    }
    assert!(
        in_one_pass > 10_000 && in_rounds > 10_000,
        "{in_one_pass} {in_rounds}"
    );
}
