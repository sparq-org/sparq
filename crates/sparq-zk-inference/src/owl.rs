//! Derivations by rules of OWL 2 RL, for the circuits `n3_*`.
//!
//! There is no circuit for OWL. Its rules are written in Notation3 here, and a proof shows
//! that the triple follows by *some rules of this list*: the holder names the ones that the
//! derivation needs, and the verifier turns the names into the same rules ([`rules`]) and
//! compares their commitment. So the verifier learns which rules were used, but not on what.
//!
//! ```
//! use oxrdf::{NamedNode, Triple};
//! use sparq_zk::{commit::commit_triples, field::Fr};
//! use sparq_zk_inference::{encode, n3, owl};
//!
//! let iri = |name: &str| NamedNode::new_unchecked(format!("https://example.org/{name}"));
//! let a = oxrdf::vocab::rdf::TYPE.into_owned();
//! let transitive = NamedNode::new_unchecked("http://www.w3.org/2002/07/owl#TransitiveProperty");
//! let facts = [
//!     Triple::new(iri("partOf"), a, transitive),
//!     Triple::new(iri("wheel"), iri("partOf"), iri("axle")),
//!     Triple::new(iri("axle"), iri("partOf"), iri("car")),
//! ];
//! let graph = commit_triples(&facts, Fr::from(7u64)).unwrap();
//!
//! // The holder
//! let conclusion = [iri("wheel").into(), iri("partOf").into(), iri("car").into()];
//! let proof = owl::explain(&graph, &conclusion).unwrap().expect("the triple follows");
//! let (inputs, names) = owl::inputs(&graph, &proof, Fr::from(42u64)).unwrap();
//! assert_eq!(names, ["prp-trp"]);
//!
//! // The verifier, who knows the commitment of the graph, but not the graph
//! let program = n3::Program::named(inputs.program).unwrap();
//! let rules = owl::rules(&names).unwrap().commitment(program).unwrap();
//! let root = encode(&conclusion, &Fr::from(0u64)).unwrap();
//! let expected = n3::public_inputs(Fr::from(42u64), graph.commitment, rules, root);
//! assert_eq!(inputs.public_inputs, expected);
//! ```
//!
//! # What is missing
//! - The rules about `owl:sameAs` (`eq-*`, and all that conclude it): circuits of their own
//!   replace equal terms, see `sparq_zk_compose::sameas`.
//! - The rules that read an RDF list, such as `cls-int1`, `prp-spo2` and `prp-key`, or that
//!   have more than three premises, such as `cls-svf1` and `cls-avf`: no circuit has room.
//! - The rules that find a contradiction, because they conclude no triple, and the axioms
//!   (`cls-thing`, `prp-ap` and others), because they have no premise.
//! - The rules that say of each class and property that it is part of itself (`scm-cls`,
//!   `scm-op`, `scm-dp`), and those about datatypes (`dt-*`).

use oxrdf::Term;
use sparq_reason::ProofTree;
use sparq_zk::commit::GraphCommitment;
use sparq_zk::field::Fr;

use crate::n3::{self, Rules};
use crate::{steps, Error, ProgramInputs, Step};

/// The rules by their names in the [recommendation](https://www.w3.org/TR/owl2-profiles/#Reasoning_in_OWL_2_RL_and_RDF_Graphs_using_Rules),
/// in Notation3 with the prefixes `rdfs:` and `owl:`. A rule with two conclusions stands here
/// twice, once for each. `sym-dif` is an addition of the reasoner: `owl:differentFrom` works
/// in both directions.
pub const RULES: [(&str, &str); 28] = [
    ("prp-dom", "{ ?p rdfs:domain ?c . ?x ?p ?y } => { ?x a ?c }"),
    ("prp-rng", "{ ?p rdfs:range ?c . ?x ?p ?y } => { ?y a ?c }"),
    (
        "prp-symp",
        "{ ?p a owl:SymmetricProperty . ?x ?p ?y } => { ?y ?p ?x }",
    ),
    (
        "prp-trp",
        "{ ?p a owl:TransitiveProperty . ?x ?p ?y . ?y ?p ?z } => { ?x ?p ?z }",
    ),
    (
        "prp-spo1",
        "{ ?p rdfs:subPropertyOf ?q . ?x ?p ?y } => { ?x ?q ?y }",
    ),
    (
        "prp-eqp1",
        "{ ?p owl:equivalentProperty ?q . ?x ?p ?y } => { ?x ?q ?y }",
    ),
    (
        "prp-eqp2",
        "{ ?p owl:equivalentProperty ?q . ?x ?q ?y } => { ?x ?p ?y }",
    ),
    (
        "prp-inv1",
        "{ ?p owl:inverseOf ?q . ?x ?p ?y } => { ?y ?q ?x }",
    ),
    (
        "prp-inv2",
        "{ ?p owl:inverseOf ?q . ?x ?q ?y } => { ?y ?p ?x }",
    ),
    (
        "cls-svf2",
        "{ ?c owl:someValuesFrom owl:Thing . ?c owl:onProperty ?p . ?x ?p ?y } => { ?x a ?c }",
    ),
    (
        "cls-hv1",
        "{ ?c owl:hasValue ?y . ?c owl:onProperty ?p . ?x a ?c } => { ?x ?p ?y }",
    ),
    (
        "cls-hv2",
        "{ ?c owl:hasValue ?y . ?c owl:onProperty ?p . ?x ?p ?y } => { ?x a ?c }",
    ),
    (
        "cax-sco",
        "{ ?c rdfs:subClassOf ?d . ?x a ?c } => { ?x a ?d }",
    ),
    (
        "cax-eqc1",
        "{ ?c owl:equivalentClass ?d . ?x a ?c } => { ?x a ?d }",
    ),
    (
        "cax-eqc2",
        "{ ?c owl:equivalentClass ?d . ?x a ?d } => { ?x a ?c }",
    ),
    (
        "scm-sco",
        "{ ?c rdfs:subClassOf ?d . ?d rdfs:subClassOf ?e } => { ?c rdfs:subClassOf ?e }",
    ),
    (
        "scm-eqc1",
        "{ ?c owl:equivalentClass ?d } => { ?c rdfs:subClassOf ?d }",
    ),
    (
        "scm-eqc1",
        "{ ?c owl:equivalentClass ?d } => { ?d rdfs:subClassOf ?c }",
    ),
    (
        "scm-eqc2",
        "{ ?c rdfs:subClassOf ?d . ?d rdfs:subClassOf ?c } => { ?c owl:equivalentClass ?d }",
    ),
    (
        "scm-spo",
        "{ ?p rdfs:subPropertyOf ?q . ?q rdfs:subPropertyOf ?r } => { ?p rdfs:subPropertyOf ?r }",
    ),
    (
        "scm-eqp1",
        "{ ?p owl:equivalentProperty ?q } => { ?p rdfs:subPropertyOf ?q }",
    ),
    (
        "scm-eqp1",
        "{ ?p owl:equivalentProperty ?q } => { ?q rdfs:subPropertyOf ?p }",
    ),
    (
        "scm-eqp2",
        "{ ?p rdfs:subPropertyOf ?q . ?q rdfs:subPropertyOf ?p } => { ?p owl:equivalentProperty ?q }",
    ),
    (
        "scm-dom1",
        "{ ?p rdfs:domain ?c . ?c rdfs:subClassOf ?d } => { ?p rdfs:domain ?d }",
    ),
    (
        "scm-dom2",
        "{ ?q rdfs:domain ?c . ?p rdfs:subPropertyOf ?q } => { ?p rdfs:domain ?c }",
    ),
    (
        "scm-rng1",
        "{ ?p rdfs:range ?c . ?c rdfs:subClassOf ?d } => { ?p rdfs:range ?d }",
    ),
    (
        "scm-rng2",
        "{ ?q rdfs:range ?c . ?p rdfs:subPropertyOf ?q } => { ?p rdfs:range ?c }",
    ),
    (
        "sym-dif",
        "{ ?x owl:differentFrom ?y } => { ?y owl:differentFrom ?x }",
    ),
];

const PREFIXES: &str = "@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
";

/// The rules with these names, for their commitment. The order of the names and a name that
/// occurs twice make no difference.
pub fn rules(names: &[&str]) -> Result<Rules, Error> {
    if let Some(unknown) = names
        .iter()
        .find(|n| RULES.iter().all(|(name, _)| name != *n))
    {
        return Err(Error::UnknownRule((*unknown).to_owned()));
    }
    let mut document = PREFIXES.to_owned();
    for (_, rule) in RULES.iter().filter(|(name, _)| names.contains(name)) {
        document.push_str(rule);
        document.push_str(" .\n");
    }
    Rules::parse(&document)
}

fn all() -> Result<Rules, Error> {
    rules(&RULES.map(|(name, _)| name))
}

/// Why `conclusion` follows from the committed graph by the [`RULES`], or `None` if it
/// doesn't. Blank nodes have the labels of the canonical graph.
pub fn explain(
    graph: &GraphCommitment,
    conclusion: &[Term; 3],
) -> Result<Option<ProofTree>, Error> {
    n3::explain(graph, &all()?, conclusion)
}

/// The inputs for a proof that the last triple of `proof` follows from the graph, and the
/// names of the rules that the verifier has to know.
///
/// `proof` comes from [`explain`], or from `why` of `sparq_reason::MaterializedOwlGraph` or
/// `sparq_reason::MaterializedGraph`. The first of them has steps of its own, such as
/// `axiom-owl` and `inv-dom`, and these are refused. If the triple is a fact of the graph, there is one name
/// too, because no commitment stands for no rule.
pub fn inputs(
    graph: &GraphCommitment,
    proof: &ProofTree,
    challenge: Fr,
) -> Result<(ProgramInputs, Vec<&'static str>), Error> {
    let steps = steps(graph, proof)?;
    let all = all()?;
    let mut places = Vec::with_capacity(steps.len());
    for step in &steps {
        let place = step.rule.map(|name| place(name, step, &steps, &all));
        places.push(place.transpose()?);
    }
    let is_used = |name: &str| places.iter().flatten().any(|&place| RULES[place].0 == name);
    let mut names: Vec<_> = RULES.map(|(name, _)| name).to_vec();
    names.dedup();
    names.retain(|name| is_used(name));
    if names.is_empty() {
        names.push(RULES[0].0);
    }
    // The places in the shorter list.
    let earlier = |place: usize| {
        let earlier = RULES[..place].iter();
        earlier.filter(|(name, _)| names.contains(name)).count()
    };
    let places: Vec<_> = places.into_iter().map(|p| p.map(earlier)).collect();
    let inputs = n3::inputs_for(graph, &rules(&names)?, &steps, &places, challenge)?;
    Ok((inputs, names))
}

/// The place in [`RULES`] of the rule that a step uses.
fn place(name: &str, step: &Step, steps: &[Step], all: &Rules) -> Result<usize, Error> {
    let unknown = || Error::UnknownRule(name.to_owned());
    if let Some(place) = n3::place(name) {
        return (place < RULES.len()).then_some(place).ok_or_else(unknown);
    }
    // RDFS has some of the rules under other names.
    let name = match name {
        "rdfs2" => "prp-dom",
        "rdfs3" => "prp-rng",
        "rdfs5" => "scm-spo",
        "rdfs7" => "prp-spo1",
        "rdfs9" => "cax-sco",
        "rdfs11" => "scm-sco",
        name => name,
    };
    let mut places = (0..RULES.len())
        .filter(|&place| RULES[place].0 == name)
        .peekable();
    if places.peek().is_none() {
        return Err(unknown());
    }
    places
        .find(|&place| all.fires(place, step, steps))
        .ok_or_else(|| step.fails())
}
