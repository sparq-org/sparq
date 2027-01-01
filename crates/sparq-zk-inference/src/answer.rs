//! A conclusion on its way from a holder to a verifier: whose facts it follows from, by whose
//! rules, and that it was proved for this question.
//!
//! A proof of the circuits shows two commitments, one of the graph and one of the rules. By
//! itself it says that the conclusion follows from *some* facts by *some* rules. [`admit`]
//! checks the rest: an issuer that the verifier trusts signed the graph, the graph is not
//! revoked, its holder is the one who answers, and the rules are those of a standard or were
//! signed by an author that the verifier trusts.
//!
//! ```
//! use oxrdf::{vocab::rdf, NamedNode, Triple};
//! use sparq_zk::{commit::commit_triples, field::Fr, sig::SecretKey};
//! use sparq_zk_compose::{manifest::StatusListSnapshot, verifier::InMemorySeenNonces};
//! use sparq_zk_inference::{answer::*, rdfs};
//!
//! let iri = |name: &str| NamedNode::new_unchecked(format!("https://example.org/{name}"));
//! let sub_class = NamedNode::new_unchecked("http://www.w3.org/2000/01/rdf-schema#subClassOf");
//! let (issuer, holder) = (SecretKey::from_seed(1), SecretKey::from_seed(2));
//!
//! // The issuer signs a graph for the key of the holder.
//! let facts = [
//!     Triple::new(iri("anna"), rdf::TYPE, iri("Nurse")),
//!     Triple::new(iri("Nurse"), sub_class, iri("Employee")),
//! ];
//! let graph = commit_triples(&facts, Fr::from(7u64)).unwrap();
//! let list = "https://hospital.example/status/1".to_owned();
//! let place = Place { list: list.clone(), index: 5, version: 1 };
//! let signed = SignedGraph::sign(&issuer, &graph, place, Some(&holder.public_key())).unwrap();
//!
//! // A verifier asks, and the holder answers.
//! let nonce = Fr::from(42u64); // has to be random
//! let challenge = challenge_for("https://canteen.example", &nonce);
//! let conclusion = [iri("anna").into(), rdf::TYPE.into_owned().into(), iri("Employee").into()];
//! let proof = rdfs::explain(&graph, &conclusion).unwrap();
//! let inputs = rdfs::inputs(&graph, &proof, challenge).unwrap();
//! let answer = signed.answer(&inputs, Basis::Rdfs, conclusion, &challenge, Some(&holder));
//! // `inputs.prover_toml` stays with the holder. The verifier gets `answer` and the proof.
//!
//! let policy = Policy {
//!     issuers: vec![issuer.public_key()],
//!     authors: vec![],
//!     lists: vec![StatusListSnapshot { status_list: list, version: 1, bits: vec![0; 2] }],
//! };
//! let seen = InMemorySeenNonces::new(); // `FileSeenNonces` keeps them after a restart
//! let holds = |program: &str, public_inputs: &[Fr]| {
//!     // Here the verifier runs `bb verify` with its own key of the program.
//!     program == inputs.program && public_inputs == inputs.public_inputs
//! };
//! assert_eq!(admit(&policy, &answer, "https://canteen.example", &nonce, &seen, holds), Ok(()));
//! ```
//!
//! # What a verifier learns
//! - The conclusion, the issuer, the place on the status list, the key of the holder, and the
//!   commitment and the salt of the graph. All but the conclusion are the same in every
//!   answer from this graph, so two verifiers can see that they talked to the same holder.
//! - Whoever guesses all facts of the graph can compare the guess with the commitment, and the
//!   same goes for the rules of an author.
//! - Which rules of OWL were used, or whose rules. Not on which facts.
//!
//! The circuits are not externally audited (sq-qhy4).

use std::fmt;

use oxrdf::Term;
use sparq_zk::commit::{CommitmentMethod, GraphCommitment};
use sparq_zk::field::Fr;
use sparq_zk::sig::{
    self, commitment_message_with_holder_and_scheme, holder_key_digest, holder_pop_message,
    presentation_message_with_status_and_scheme, rules_message, scheme_iri_to_field,
    signature_from_hex, status_list_id_to_field, status_ref_digest, PublicKey, SecretKey,
};
use sparq_zk_compose::manifest::StatusListSnapshot;
use sparq_zk_compose::verifier::{SeenNonces, VerifierNonce};

pub use sparq_zk::sig::challenge_for;

use crate::n3::{self, Program, Rules};
use crate::{encode, owl, rdfs, Error, ProgramInputs};

/// Where an issuer says whether a graph is still valid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The IRI of the status list.
    pub list: String,
    /// The place on the list.
    pub index: u64,
    /// The version of the list.
    pub version: u64,
}

/// What everybody may see of a signed graph. The facts are not in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedGraph {
    /// The commitment of the graph.
    pub commitment: Fr,
    /// The salt of its blank nodes.
    pub salt: Fr,
    /// Where the issuer says whether the graph is still valid.
    pub place: Place,
    /// The key of the only one who can answer from the graph, or `None` if anybody can who
    /// has the facts.
    pub holder: Option<PublicKey>,
    /// The key of the issuer.
    pub issuer: PublicKey,
    /// The signature of the issuer over all of this, in hexadecimal digits. It is the one
    /// that `verify_manifest` of `sparq-zk-compose` accepts too.
    pub signature: String,
}

impl SignedGraph {
    /// Signs a graph. `None` if the holder's key can't be used.
    pub fn sign(
        issuer: &SecretKey,
        graph: &GraphCommitment,
        place: Place,
        holder: Option<&PublicKey>,
    ) -> Option<Self> {
        let digest = holder.map(holder_key_digest).transpose().ok()?;
        let signature = issuer.attest(
            &graph.method_commitment(),
            &graph.salt,
            &place.digest(),
            digest.as_ref(),
        );
        Some(SignedGraph {
            commitment: graph.commitment,
            salt: graph.salt,
            place,
            holder: holder.cloned(),
            issuer: issuer.public_key(),
            signature,
        })
    }

    /// The answer that goes to the verifier with a proof for `inputs`. The holder signs the
    /// challenge, if the graph has one.
    pub fn answer(
        &self,
        inputs: &ProgramInputs,
        basis: Basis,
        conclusion: [Term; 3],
        challenge: &Fr,
        holder: Option<&SecretKey>,
    ) -> Answer {
        Answer {
            graph: self.clone(),
            basis,
            program: inputs.program.to_owned(),
            conclusion,
            possession: holder.map(|key| key.sign_holder_pop(challenge)),
        }
    }

    fn is_signed(&self) -> bool {
        // The circuits read the terms as this method commits to them.
        let method = scheme_iri_to_field(CommitmentMethod::StringCanonicalV1.scheme_iri());
        let place = self.place.digest();
        let message = match &self.holder {
            None => presentation_message_with_status_and_scheme(
                &self.commitment,
                &self.salt,
                &place,
                &method,
            ),
            Some(holder) => match holder_key_digest(holder) {
                Ok(holder) => commitment_message_with_holder_and_scheme(
                    &self.commitment,
                    &self.salt,
                    &place,
                    &holder,
                    &method,
                ),
                Err(_) => return false,
            },
        };
        holds(&self.issuer, &message, &self.signature)
    }
}

impl Place {
    fn digest(&self) -> Fr {
        status_ref_digest(
            &status_list_id_to_field(&self.list),
            self.index,
            self.version,
        )
    }
}

/// Rules that their author has signed. The rules are not in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedRules {
    /// The commitment of the rules, for one [`Program`].
    pub commitment: Fr,
    /// The key of the author.
    pub author: PublicKey,
    /// The signature of the author over the commitment, in hexadecimal digits.
    pub signature: String,
}

impl SignedRules {
    /// Signs rules for the proofs of one circuit. An author who does not know which circuit
    /// a derivation needs signs them for each of [`n3::PROGRAMS`].
    pub fn sign(author: &SecretKey, rules: &Rules, program: &Program) -> Result<Self, Error> {
        let commitment = rules.commitment(program)?;
        Ok(SignedRules {
            commitment,
            author: author.public_key(),
            signature: author.sign_rules(&commitment),
        })
    }
}

/// What a conclusion follows by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The rules of RDFS that [`rdfs`] knows.
    Rdfs,
    /// The rules of OWL 2 RL with these names, from [`owl::inputs`].
    Owl(Vec<String>),
    /// Somebody's rules in Notation3.
    Signed(SignedRules),
}

/// What a holder sends to a verifier, beside the proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    /// The graph that the conclusion follows from.
    pub graph: SignedGraph,
    /// The rules that it follows by.
    pub basis: Basis,
    /// The package in `zk/compose` that the proof is of.
    pub program: String,
    /// The conclusion. A blank node has the label of the canonical graph.
    pub conclusion: [Term; 3],
    /// The signature of the holder over the challenge, in hexadecimal digits.
    pub possession: Option<String>,
}

/// Whom a verifier trusts.
#[derive(Clone, Debug, Default)]
pub struct Policy {
    /// The issuers whose graphs count.
    pub issuers: Vec<PublicKey>,
    /// The authors whose rules count. The rules of RDFS and OWL need none.
    pub authors: Vec<PublicKey>,
    /// The status lists in the versions that are still fresh enough, from their issuers.
    pub lists: Vec<StatusListSnapshot>,
}

/// Why a verifier does not accept an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The challenge was used before.
    Challenge,
    /// The policy does not trust the issuer.
    Issuer,
    /// The issuer did not sign this graph, for this holder and this place on a list.
    Graph,
    /// The policy has no list with this name and version.
    List,
    /// The graph is revoked.
    Revoked,
    /// The answer is not from the holder of the graph.
    Holder,
    /// The policy does not trust the author of the rules.
    Author,
    /// The author did not sign these rules.
    Rules,
    /// The answer names no circuit for its rules, a rule that does not exist or a term that
    /// no commitment can hold.
    Answer,
    /// The proof does not hold.
    Proof,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refusal::Challenge => "the challenge was used before",
            Refusal::Issuer => "the issuer is not trusted",
            Refusal::Graph => "the issuer did not sign this graph",
            Refusal::List => "the status list is unknown or out of date",
            Refusal::Revoked => "the graph is revoked",
            Refusal::Holder => "the answer is not from the holder of the graph",
            Refusal::Author => "the author of the rules is not trusted",
            Refusal::Rules => "the author did not sign these rules",
            Refusal::Answer => "the answer names something that does not exist",
            Refusal::Proof => "the proof does not hold",
        })
    }
}

impl std::error::Error for Refusal {}

/// Checks that the conclusion of an answer follows from a graph and by rules that the policy
/// trusts, and that the answer was made for this verifier and this question.
///
/// `verifier` is what names the verifier to its users, such as the origin of its website, and
/// `nonce` the random number of the question. The holder made the [`challenge_for`] from both, so
/// nobody can pass an answer on to another verifier. The challenge is used up first: a second
/// try needs a new question.
///
/// `proof_holds` gets the name of a circuit and the public inputs. It says whether the proof
/// holds for them, under the key of that circuit and no other. It is asked last, and only
/// about a circuit of this crate.
///
/// The verifier still has to look at the conclusion, and at who the issuer is: an issuer that
/// is trusted for one thing need not be trusted for another.
pub fn admit(
    policy: &Policy,
    answer: &Answer,
    verifier: &str,
    nonce: &Fr,
    challenges: &dyn SeenNonces,
    proof_holds: impl FnOnce(&str, &[Fr]) -> bool,
) -> Result<(), Refusal> {
    let challenge = challenge_for(verifier, nonce);
    if !challenges.record_fresh(&VerifierNonce::from_field(challenge)) {
        return Err(Refusal::Challenge);
    }

    let graph = &answer.graph;
    if !policy.issuers.contains(&graph.issuer) {
        return Err(Refusal::Issuer);
    }
    if !graph.is_signed() {
        return Err(Refusal::Graph);
    }
    let place = &graph.place;
    let list = policy
        .lists
        .iter()
        .find(|list| list.status_list == place.list && list.version == place.version)
        .ok_or(Refusal::List)?;
    // A place behind the end of the list counts as revoked.
    if list.bit(place.index) {
        return Err(Refusal::Revoked);
    }
    match (&graph.holder, &answer.possession) {
        (None, None) => {}
        (Some(holder), Some(signature))
            if holds(holder, &holder_pop_message(&challenge), signature) => {}
        _ => return Err(Refusal::Holder),
    }

    let expected = answer.public_inputs(policy, challenge)?;
    if !proof_holds(&answer.program, &expected) {
        return Err(Refusal::Proof);
    }
    Ok(())
}

impl Answer {
    /// The public inputs that a proof for this answer has, if the policy trusts the rules.
    fn public_inputs(&self, policy: &Policy, challenge: Fr) -> Result<Vec<Fr>, Refusal> {
        let commitment = self.graph.commitment;
        let conclusion = encode(&self.conclusion, &self.graph.salt).map_err(|_| Refusal::Answer)?;
        let program = || Program::named(&self.program).ok_or(Refusal::Answer);
        let rules = match &self.basis {
            Basis::Rdfs => {
                let known = |(name, _): &(&str, usize)| *name == self.program;
                if !rdfs::PROGRAMS.iter().any(known) {
                    return Err(Refusal::Answer);
                }
                return Ok(rdfs::public_inputs(challenge, commitment, conclusion));
            }
            Basis::Owl(names) => {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                let program = program()?;
                owl::rules(&names)
                    .and_then(|rules| rules.commitment(program))
                    .map_err(|_| Refusal::Answer)?
            }
            Basis::Signed(rules) => {
                program()?;
                if !policy.authors.contains(&rules.author) {
                    return Err(Refusal::Author);
                }
                let message = rules_message(&rules.commitment);
                if !holds(&rules.author, &message, &rules.signature) {
                    return Err(Refusal::Rules);
                }
                rules.commitment
            }
        };
        Ok(n3::public_inputs(challenge, commitment, rules, conclusion))
    }
}

fn holds(key: &PublicKey, message: &Fr, signature: &str) -> bool {
    signature_from_hex(signature).is_some_and(|signature| sig::verify(key, message, &signature))
}
