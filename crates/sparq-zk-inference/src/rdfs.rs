//! Derivations by the rules of RDFS, for the circuits `derivation_*`.

use oxrdf::Term;
use serde_json::{json, Value};
use sparq_core::dict::Dict;
use sparq_reason::{MaterializedGraph, ProofTree};
use sparq_zk::commit::GraphCommitment;
use sparq_zk::encode::encode_term;
use sparq_zk::field::Fr;
use sparq_zk_compose::derivation::{DerivationStep, EntailmentRule};
use sparq_zk_compose::manifest::FieldHex;

use crate::{at_most, filled, graph_inputs, hex, no_row, row, steps, zero, Error, ProgramInputs};

/// The compiled circuits with the number of steps that each has room for, smallest first.
pub const PROGRAMS: [(&str, usize); 2] = [("derivation_k1_n16_m4", 4), ("derivation_k1_n16_m8", 8)];

/// The terms that the rules are about, in the order of the public input `schema`.
const SCHEMA: [&str; 5] = [
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
    "http://www.w3.org/2000/01/rdf-schema#subClassOf",
    "http://www.w3.org/2000/01/rdf-schema#subPropertyOf",
    "http://www.w3.org/2000/01/rdf-schema#domain",
    "http://www.w3.org/2000/01/rdf-schema#range",
];

fn schema() -> [Fr; 5] {
    SCHEMA.map(|iri| {
        let term = oxrdf::NamedNode::new_unchecked(iri).into();
        encode_term(&term, &zero()).expect("an IRI has an encoding")
    })
}

/// The rule by its name in the reasoner, and its number in the circuit. OWL 2 RL has the
/// same six rules under other names.
fn rule(name: &str) -> Option<(EntailmentRule, u32)> {
    Some(match name {
        "rdfs9" | "cax-sco" => (EntailmentRule::Rdfs9SubClassType, 1),
        "rdfs7" | "prp-spo1" => (EntailmentRule::Rdfs7SubProperty, 2),
        "rdfs2" | "prp-dom" => (EntailmentRule::Rdfs2Domain, 3),
        "rdfs3" | "prp-rng" => (EntailmentRule::Rdfs3Range, 4),
        "rdfs5" | "scm-spo" => (EntailmentRule::Rdfs5SubPropertyTrans, 5),
        "rdfs11" | "scm-sco" => (EntailmentRule::Rdfs11SubClassTrans, 6),
        _ => return None,
    })
}

/// Why `conclusion` follows from the committed graph by RDFS, or `None` if it doesn't. Blank
/// nodes have the labels of the canonical graph.
///
/// This is one derivation, not the shortest one. Another one from the reasoner or from
/// elsewhere works as well in [`inputs`].
pub fn explain(graph: &GraphCommitment, conclusion: &[Term; 3]) -> Option<ProofTree> {
    let mut dict = Dict::default();
    let facts: Vec<_> = graph
        .canonical
        .triples
        .iter()
        .map(|t| {
            [
                dict.intern(&t.subject.clone().into()),
                dict.intern(&t.predicate.clone().into()),
                dict.intern(&t.object),
            ]
        })
        .collect();
    let closure = MaterializedGraph::new(&mut dict, &facts);
    let conclusion = conclusion.each_ref().map(|term| dict.lookup(term));
    closure.why(&dict, conclusion)
}

/// The inputs for a proof that the last triple of `proof` follows from the graph.
pub fn inputs(
    graph: &GraphCommitment,
    proof: &ProofTree,
    challenge: Fr,
) -> Result<ProgramInputs, Error> {
    let steps = steps(graph, proof)?;
    let largest = PROGRAMS[PROGRAMS.len() - 1].1;
    at_most("steps", steps.len(), largest)?;
    let &(program, room) = PROGRAMS
        .iter()
        .find(|(_, room)| steps.len() <= *room)
        .expect("the largest one has room");

    let schema = schema();
    let fields = |triple: &[Fr; 3]| triple.each_ref().map(FieldHex::from_field);
    let [a, sub_class, sub_property, domain, range] = schema.each_ref().map(FieldHex::from_field);
    let mut numbers = Vec::new();
    let mut premises = Vec::new();
    for step in &steps {
        let Some(name) = step.rule else {
            numbers.push(0);
            premises.push([no_row(); 2]);
            continue;
        };
        let (rule, number) = rule(name).ok_or_else(|| Error::UnknownRule(name.to_owned()))?;
        let &[first, second] = step.premises.as_slice() else {
            return Err(step.fails());
        };
        // The reasoner lists the schema first, the circuit has an order for each rule.
        let pair = [[first, second], [second, first]]
            .map(|pair| pair.map(|i| steps[i].encoded))
            .into_iter()
            .find(|pair| {
                DerivationStep {
                    rule,
                    antecedents: pair.iter().map(fields).collect(),
                    derived: fields(&step.encoded),
                }
                .is_well_formed(&a, &sub_class, &sub_property, &domain, &range)
            })
            .ok_or_else(|| step.fails())?;
        numbers.push(number);
        premises.push(pair);
    }

    let root = steps[steps.len() - 1].encoded;
    let conclusions = steps.iter().map(|step| step.encoded).collect();
    let mut inputs = graph_inputs(graph, &challenge)?;
    inputs.add("schema", schema.iter().map(hex).collect());
    inputs.add("root", row(&root));
    inputs.add("node_count", json!(steps.len()));
    inputs.add("rule", json!(filled(numbers, room, 0)));
    let pairs = filled(premises, room, [no_row(); 2]);
    inputs.add(
        "prem",
        pairs
            .iter()
            .map(|pair| pair.iter().map(row).collect::<Value>())
            .collect(),
    );
    inputs.add(
        "concl",
        filled(conclusions, room, no_row())
            .iter()
            .map(row)
            .collect(),
    );
    Ok(ProgramInputs {
        program,
        prover_toml: inputs.0,
        public_inputs: public_inputs(challenge, graph.commitment, root),
    })
}

/// The public inputs that a verifier expects: a proof for `challenge` that `conclusion`
/// (see [`encode`](crate::encode)) follows from the graph with this commitment.
pub fn public_inputs(challenge: Fr, commitment: Fr, conclusion: [Fr; 3]) -> Vec<Fr> {
    let mut inputs = vec![challenge, commitment];
    inputs.extend(schema());
    inputs.extend(conclusion);
    inputs
}
