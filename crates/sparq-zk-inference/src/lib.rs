//! From a proof of [`sparq_reason`] to the inputs of the zero-knowledge circuits that derive
//! a triple from the hidden facts of a committed graph.
//!
//! The reasoner says why a triple follows: a [`ProofTree`] with the facts, the rules and the
//! conclusions between them. The circuits of `zk/compose` check such a derivation without
//! showing it: `derivation_*` for the rules of RDFS, `n3_*` for rules in Notation3, also
//! those of OWL 2 RL. This crate translates the one into the other, picks the smallest
//! compiled circuit that has room, and writes its `Prover.toml`.
//!
//! ```
//! use oxrdf::{NamedNode, Triple};
//! use sparq_zk::{commit::commit_triples, field::Fr};
//! use sparq_zk_inference::rdfs;
//!
//! let iri = |name: &str| NamedNode::new_unchecked(format!("https://example.org/{name}"));
//! let sub_class = NamedNode::new_unchecked("http://www.w3.org/2000/01/rdf-schema#subClassOf");
//! let a = oxrdf::vocab::rdf::TYPE.into_owned();
//! let facts = [
//!     Triple::new(iri("clio"), a.clone(), iri("CompactCar")),
//!     Triple::new(iri("CompactCar"), sub_class, iri("Car")),
//! ];
//! let graph = commit_triples(&facts, Fr::from(7u64)).unwrap();
//!
//! let is_car = [iri("clio").into(), a.into(), iri("Car").into()];
//! let proof = rdfs::explain(&graph, &is_car).expect("the triple follows");
//! let inputs = rdfs::inputs(&graph, &proof, Fr::from(42u64)).unwrap();
//! assert_eq!(inputs.program, "derivation_k1_n16_m4");
//! ```
//!
//! # What a proof made from these inputs says
//! The triple follows from the committed graph by the rules of RDFS, or by the committed
//! or named rules. Not that every triple that follows was shown, and nothing about `owl:sameAs`,
//! which has circuits of its own. Nothing here has to be trusted by the party that checks a
//! proof: the circuit repeats every check. Who signed the graph and the rules is not a part of
//! the proof, and [`answer::admit`] checks it. The circuits are not externally audited (sq-qhy4).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::str::FromStr;

use oxrdf::Term;
use serde_json::{json, Value};
use sparq_reason::ProofTree;
use sparq_zk::commit::GraphCommitment;
use sparq_zk::encode::encode_term;
use sparq_zk::field::{field_to_hex, Fr};
use sparq_zk_compose::n3::N3SubsetError;

pub mod answer;
pub mod n3;
pub mod owl;
pub mod rdfs;

/// The number of facts that the compiled circuits have room for.
pub const FACTS: usize = 16;

/// Everything that `nargo` and `bb` need for one proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramInputs {
    /// The package in `zk/compose`.
    pub program: &'static str,
    /// The text of `Prover.toml`. It holds the hidden facts.
    pub prover_toml: String,
    /// The public inputs, in the order in which the proof has them.
    pub public_inputs: Vec<Fr>,
}

/// Why there are no inputs for a proof of the reasoner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The text is not an IRI, a literal or a blank node, so a commitment can't hold it.
    Term(String),
    /// The proof rests on a fact that is not in the committed graph.
    NotCommitted(String),
    /// No circuit knows this rule.
    UnknownRule(String),
    /// The conclusion does not follow by the rule as the circuit reads it. Calculations need
    /// whole numbers of up to 64 bits, written the canonical way.
    Step {
        /// The name of the rule.
        rule: String,
        /// The triple that should follow.
        conclusion: String,
    },
    /// The compiled circuits have less room than this.
    TooLarge {
        /// What there is too much of.
        what: &'static str,
        /// How many there are.
        count: usize,
        /// How many fit into the largest circuit.
        limit: usize,
    },
    /// The document doesn't hold rules that can be committed.
    Rules(String),
    /// A rule is outside of the part of Notation3 that the circuits prove.
    Subset(N3SubsetError),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Term(term) => write!(f, "a commitment can't hold the term {term}"),
            Error::NotCommitted(fact) => write!(f, "the committed graph doesn't hold {fact}"),
            Error::UnknownRule(rule) => write!(f, "no circuit knows the rule {rule}"),
            Error::Step { rule, conclusion } => {
                write!(f, "{conclusion} does not follow by {rule} in the circuit")
            }
            Error::TooLarge { what, count, limit } => {
                write!(
                    f,
                    "{count} {what}, but the largest circuit has room for {limit}"
                )
            }
            Error::Rules(why) => write!(f, "these rules can't be committed: {why}"),
            Error::Subset(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Subset(why) => Some(why),
            _ => None,
        }
    }
}

impl From<N3SubsetError> for Error {
    fn from(why: N3SubsetError) -> Self {
        Error::Subset(why)
    }
}

/// The three terms of a triple as the circuits see them. `salt` is that of the graph, for
/// its blank nodes.
pub fn encode(triple: &[Term; 3], salt: &Fr) -> Result<[Fr; 3], Error> {
    let mut encoded = no_row();
    for (field, term) in encoded.iter_mut().zip(triple) {
        *field = encode_term(term, salt).ok_or_else(|| Error::Term(term.to_string()))?;
    }
    Ok(encoded)
}

/// A step of a proof, with its terms read back from the text of the reasoner.
struct Step<'a> {
    /// `None` for a fact of the graph.
    rule: Option<&'a str>,
    /// Indices of earlier steps.
    premises: Vec<usize>,
    conclusion: [Term; 3],
    encoded: [Fr; 3],
}

impl Step<'_> {
    fn fails(&self) -> Error {
        Error::Step {
            rule: self.rule.unwrap_or("a fact").to_owned(),
            conclusion: text(&self.conclusion),
        }
    }
}

fn text(triple: &[Term; 3]) -> String {
    let [s, p, o] = triple;
    format!("{s} {p} {o}")
}

/// Reads the proof, and looks up the facts that it rests on.
fn steps<'a>(graph: &GraphCommitment, proof: &'a ProofTree) -> Result<Vec<Step<'a>>, Error> {
    let facts = rows(graph)?;
    at_most("facts", facts.len(), FACTS)?;
    let mut steps = Vec::with_capacity(proof.nodes().len());
    for node in proof.nodes() {
        let [s, p, o] = &node.conclusion;
        let read = |text: &String| Term::from_str(text).map_err(|_| Error::Term(text.clone()));
        let conclusion = [read(s)?, read(p)?, read(o)?];
        let encoded = encode(&conclusion, &graph.salt)?;
        let rule = (node.rule != "asserted").then_some(node.rule.as_str());
        if rule.is_none() && !facts.contains(&encoded) {
            return Err(Error::NotCommitted(text(&conclusion)));
        }
        steps.push(Step {
            rule,
            premises: node.premises.iter().map(|&i| i as usize).collect(),
            conclusion,
            encoded,
        });
    }
    Ok(steps)
}

/// The facts of the graph in the order of its commitment.
fn rows(graph: &GraphCommitment) -> Result<Vec<[Fr; 3]>, Error> {
    let encode = |t: &oxrdf::Triple| {
        let triple = [
            t.subject.clone().into(),
            t.predicate.clone().into(),
            t.object.clone(),
        ];
        encode(&triple, &graph.salt)
    };
    graph.canonical.triples.iter().map(encode).collect()
}

fn at_most(what: &'static str, count: usize, limit: usize) -> Result<(), Error> {
    if count > limit {
        return Err(Error::TooLarge { what, count, limit });
    }
    Ok(())
}

/// The inputs that each of these circuits has: the challenge and the committed graph.
fn graph_inputs(graph: &GraphCommitment, challenge: &Fr) -> Result<Inputs, Error> {
    let facts = rows(graph)?;
    let mut inputs = Inputs(String::new());
    inputs.add("challenge", hex(challenge));
    inputs.add("commitments", json!([hex(&graph.commitment)]));
    inputs.add("counts", json!([facts.len()]));
    inputs.add(
        "enc",
        json!([filled(facts, FACTS, no_row())
            .iter()
            .map(row)
            .collect::<Value>()]),
    );
    Ok(inputs)
}

/// The lines of `Prover.toml`. A list, a text, a number and `true` look the same in JSON.
struct Inputs(String);

impl Inputs {
    fn add(&mut self, name: &str, value: Value) {
        self.0.push_str(&format!("{name} = {value}\n"));
    }
}

/// What stands in the unused places of a circuit.
fn zero() -> Fr {
    Fr::from(0u64)
}

fn no_row() -> [Fr; 3] {
    [zero(); 3]
}

fn filled<T: Clone>(mut items: Vec<T>, len: usize, filler: T) -> Vec<T> {
    debug_assert!(items.len() <= len);
    items.resize(len, filler);
    items
}

fn hex(field: &Fr) -> Value {
    Value::String(field_to_hex(field))
}

fn row(row: &[Fr; 3]) -> Value {
    row.iter().map(hex).collect()
}
