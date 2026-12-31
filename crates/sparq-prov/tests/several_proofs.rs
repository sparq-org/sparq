//! The lineage of several reasoner proofs over the same data, on small random OWL 2 RL graphs.
//! The names are few, so that many facts have several derivations, also in circles.
#![cfg(feature = "reason")]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use oxrdf::Triple;
use sparq_core::dict::{Dict, Id};
use sparq_prov::{prov_from_proof, prov_from_proofs, ProvProofConfig};
use sparq_reason::{MaterializedGraph, MaterializedOwlGraph, ProofTree};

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

fn random_fact(dice: &mut Dice, dict: &mut Dict) -> [Id; 3] {
    let [x, y] = [0; 2].map(|_| dice.pick(&[":a", ":b", ":c"]));
    let [c, d] = [0; 2].map(|_| dice.pick(&[":C", ":D", ":E"]));
    let [p, q] = [0; 2].map(|_| dice.pick(&[":p", ":q"]));
    let fact = match dice.roll(13) {
        0 => [x, "rdf:type", c],
        1..=3 => [x, p, y],
        4 | 5 => [c, "rdfs:subClassOf", d],
        6 => [p, "rdfs:subPropertyOf", q],
        7 => [p, "rdfs:range", c],
        8 => [c, "owl:equivalentClass", d],
        9 => [p, "owl:equivalentProperty", q],
        10 => [p, "owl:inverseOf", q],
        11 => [p, "rdf:type", "owl:TransitiveProperty"],
        _ => [p, "rdf:type", "owl:SymmetricProperty"],
    };
    fact.map(|name| id(dict, name))
}

/// The proofs of facts of a random graph, in a random order and with repetitions.
fn random_proofs(dice: &mut Dice) -> Vec<ProofTree> {
    let mut dict = Dict::default();
    let base: Vec<[Id; 3]> = (0..3 + dice.roll(8))
        .map(|_| random_fact(dice, &mut dict))
        .collect();
    let graph = MaterializedOwlGraph::new(&mut dict, &base);
    let closure = graph.closure();
    (0..1 + dice.roll(4 * closure.len()))
        .map(|_| graph.why(&dict, closure[dice.roll(closure.len())]).unwrap())
        .collect()
}

/// The objects of `predicate` for each subject.
fn edges(lineage: &[Triple], predicate: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for triple in lineage
        .iter()
        .filter(|triple| triple.predicate.as_str() == predicate)
    {
        edges
            .entry(triple.subject.to_string())
            .or_default()
            .insert(triple.object.to_string());
    }
    edges
}

const PROV: &str = "http://www.w3.org/ns/prov#";
const LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// The IRI that the lineage gives to the fact that a proof explains.
fn entity(proof: &ProofTree) -> String {
    let lineage = prov_from_proof(proof, &ProvProofConfig::default());
    let mut types = lineage.iter().filter(|triple| {
        triple.predicate.as_str() == TYPE && triple.object.to_string() == format!("<{PROV}Entity>")
    });
    types.next_back().unwrap().subject.to_string()
}

fn has_circle(mut from: BTreeMap<String, BTreeSet<String>>) -> bool {
    loop {
        let open: BTreeSet<String> = from.keys().cloned().collect();
        from.retain(|_, sources| !sources.is_disjoint(&open));
        if from.is_empty() || from.len() == open.len() {
            return !from.is_empty();
        }
    }
}

#[test]
fn several_proofs_give_each_fact_one_derivation() {
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let config = ProvProofConfig::default();
    let (mut circles, mut left_out) = (0, 0);
    for _ in 0..1500 {
        let proofs = random_proofs(&mut dice);
        let lineage = prov_from_proofs(&proofs, &config);
        let distinct: HashSet<&Triple> = lineage.iter().collect();
        assert_eq!(distinct.len(), lineage.len(), "a triple is there twice");

        // Every fact has the IRI that the lineage of its own proof gives it.
        let iris: HashMap<[String; 3], String> = proofs
            .iter()
            .map(|proof| (proof.nodes().last().unwrap().key.clone(), entity(proof)))
            .collect();
        let entities: BTreeSet<String> = lineage
            .iter()
            .filter(|triple| triple.object.to_string() == format!("<{PROV}Entity>"))
            .map(|triple| triple.subject.to_string())
            .collect();
        assert!(
            iris.values().all(|iri| entities.contains(iri)),
            "a proven fact is missing"
        );

        let used = edges(&lineage, &format!("{PROV}used"));
        let from = edges(&lineage, &format!("{PROV}wasDerivedFrom"));
        let made_by = edges(&lineage, &format!("{PROV}wasGeneratedBy"));
        let labels = edges(&lineage, LABEL);
        assert!(!has_circle(from.clone()), "{from:?}");
        assert_eq!(made_by.len(), used.len(), "an activity makes one fact");
        for (fact, activities) in &made_by {
            assert_eq!(activities.len(), 1, "{fact} has two derivations");
            let activity = activities.first().unwrap();
            assert_eq!(used[activity], from[fact], "{fact}");
            assert_eq!(labels[activity].len(), 1);
        }
        let needed: BTreeSet<&String> = from.values().flatten().chain(iris.values()).collect();
        assert!(
            entities.iter().all(|entity| needed.contains(entity)),
            "nothing rests on a fact"
        );

        // The lineage of each proof by itself has all derivations.
        let apart: Vec<Triple> = proofs
            .iter()
            .flat_map(|proof| prov_from_proof(proof, &config))
            .collect();
        let all: HashSet<&Triple> = apart.iter().collect();
        assert!(distinct.is_subset(&all));
        circles += usize::from(has_circle(edges(&apart, &format!("{PROV}wasDerivedFrom"))));
        left_out += usize::from(distinct.len() < all.len());
    }
    // Otherwise this test shows nothing.
    assert!(circles > 0 && left_out >= circles, "{circles} {left_out}");
}

#[test]
fn the_same_rule_with_other_premises_is_another_activity() {
    let mut dict = Dict::default();
    let [rex, dog, pet, animal] =
        [":rex", ":Dog", ":Pet", ":Animal"].map(|name| id(&mut dict, name));
    let [a, below] = ["rdf:type", "rdfs:subClassOf"].map(|name| id(&mut dict, name));
    // Rex is an animal as a dog, and later only as a pet.
    let mut both = Vec::new();
    for class in [dog, pet] {
        let base = [[rex, a, class], [dog, below, animal], [pet, below, animal]];
        let graph = MaterializedOwlGraph::new(&mut dict, &base);
        let proof = graph.why(&dict, [rex, a, animal]).unwrap();
        both.extend(prov_from_proof(&proof, &ProvProofConfig::default()));
    }

    let used = edges(&both, &format!("{PROV}used"));
    assert_eq!(used.len(), 2, "{used:?}");
    assert!(used.values().all(|used| used.len() == 2), "{used:?}");
    let made_by = edges(&both, &format!("{PROV}wasGeneratedBy"));
    assert_eq!(made_by.len(), 1);
    assert_eq!(made_by.values().next().unwrap().len(), 2, "{made_by:?}");
}

/// A rule can use the same fact in two places. The lineage names it once.
#[test]
fn a_fact_that_a_rule_uses_twice_is_listed_once() {
    let mut dict = Dict::default();
    let [domain, a, class] = ["rdfs:domain", "rdf:type", ":C"].map(|name| id(&mut dict, name));
    let graph = MaterializedGraph::new(&mut dict, &[[domain, domain, class]]);
    let proof = graph.why(&dict, [domain, a, class]).unwrap();
    assert_eq!(proof.nodes().last().unwrap().premises.len(), 2);
    let lineage = prov_from_proof(&proof, &ProvProofConfig::default());
    let different: HashSet<&Triple> = lineage.iter().collect();
    assert_eq!(different.len(), lineage.len(), "{lineage:?}");
}
