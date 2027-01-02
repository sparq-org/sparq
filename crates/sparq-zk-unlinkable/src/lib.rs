//! Claims from a credential, shown so that nobody can connect two presentations: neither
//! two verifiers with each other, nor a verifier with the issuer.
//!
//! A holder of an age credential shows `ageOver 18` in a shop. With the other circuits of
//! `zk/compose` something stays the same in the next presentation, such as the commitment of
//! the graph or the digest of the holder's key. The circuit behind this crate hides all of
//! it. The verifier learns that *some* issuer of its list signed the claims for *some* holder,
//! that the credential is not revoked, and a number that is the same only if this holder comes
//! back in the same period.
//!
//! ```
//! use oxrdf::{Literal, NamedNode, Triple};
//! use sparq_zk::{commit::commit_triples, field::Fr, nullifier::epoch, sig::SecretKey};
//! use sparq_zk_compose::manifest::StatusListSnapshot;
//! use sparq_zk_compose::verifier::InMemorySeenNonces;
//! use sparq_zk_unlinkable::{admit, inputs, Credential, Place, Policy, Refusal, Request};
//!
//! # let iri = |name: &str| NamedNode::new_unchecked(format!("https://example.org/{name}"));
//! // The issuer signs a graph for the key of the holder.
//! let (issuer, holder) = (SecretKey::from_seed(1), SecretKey::from_seed(2));
//! let facts = [
//!     Triple::new(iri("alice"), iri("ageOver"), Literal::from(18)),
//!     Triple::new(iri("alice"), iri("name"), Literal::from("Alice")),
//! ];
//! let graph = commit_triples(&facts, Fr::from(7u64)).unwrap();
//! let list = StatusListSnapshot { status_list: "https://example.org/s".into(), version: 3, bits: vec![0; 16] };
//! let place = Place { list: list.status_list.clone(), version: 3, index: 5, list_blinding: Fr::from(8u64), index_blinding: Fr::from(9u64) };
//! let credential = Credential::issue(&issuer, graph, &holder.public_key(), place).unwrap();
//!
//! // The verifier publishes which issuers and lists it accepts, and asks for claims.
//! let policy = Policy::new(&[issuer.public_key()], &[list], 3).unwrap();
//! let request = Request {
//!     challenge: Fr::from(42u64), // a fresh random number in real use
//!     epoch: epoch("https://shop.example", "2027-01-31"),
//!     claims: vec![(iri("ageOver"), Literal::from(18).into())],
//! };
//!
//! // The holder makes the inputs, and `nargo` and `bb` a proof from them.
//! let made = inputs(&credential, &holder, &policy, &request).unwrap();
//!
//! // The verifier gets the proof and `made.nullifier`, and checks the proof with public
//! // inputs that it computes itself.
//! let check = |public_inputs: &[Fr]| public_inputs == made.public_inputs; // instead of `bb`
//! let (challenges, visits) = (InMemorySeenNonces::new(), InMemorySeenNonces::new());
//! let visit = |request| admit(&policy, request, made.nullifier, &challenges, &visits, check);
//! assert_eq!(visit(&request), Ok(()));
//! assert_eq!(visit(&request), Err(Refusal::Challenge));
//! ```
//!
//! With [`delegated`], somebody else can show the claims for the holder, such as a program that
//! orders something for them. The verifier learns that the holder allowed it, and nothing else.
//!
//! # What a verifier can still learn
//! - The claims. A claim that few holders have gives them away, so ask for little.
//! - The policy says which issuers and lists it can be. A verifier with a list of one issuer
//!   learns the issuer. A verifier that hands every visitor another policy could recognise
//!   them, so a holder has to take the policy from where everybody else gets it.
//! - Whatever it sees beside the proof, such as the network address of the holder.
//!
//! # Limits
//! - The claims are about one thing in the graph. That need not be the holder of the key: a
//!   parent can hold a credential about a child.
//! - One visit per key and period. A holder with two keys has two.
//! - Whoever learns the holder's secret can compute the number of every visit.
//! - The circuit is a prototype and not externally audited (sq-qhy4).

use std::fmt;

use oxrdf::{NamedNode, Term};
use sparq_zk::commit::{CommitmentMethod, GraphCommitment};
use sparq_zk::encode::encode_term;
use sparq_zk::field::{field_to_hex, Fr};
use sparq_zk::nullifier::nullifier;
use sparq_zk::sig::{
    self, commitment_message_with_holder_and_scheme, holder_key_digest, in_circuit_holder_witness,
    in_circuit_witness, scheme_iri_to_field, signature_from_hex, status_index_commitment,
    status_list_id_to_field, status_ref_commitment, status_ref_fully_committed_digest,
    InCircuitSchnorrWitness, PublicKey, SecretKey,
};
use sparq_zk_compose::issuer::{key_membership_witness_sparse, key_set_root_sparse};
use sparq_zk_compose::manifest::StatusListSnapshot;
use sparq_zk_compose::revocation::{
    accepted_set_root, hidden_ref_witness, merkle_root, AcceptedStatusEntry,
};
use sparq_zk_compose::verifier::{SeenNonces, VerifierNonce};

pub mod delegated;

/// The package in `zk/compose`.
pub const PROGRAM: &str = "unlinkable_claims_n16_c4_i4_d10_a4";
/// The number of facts that a credential can have.
pub const FACTS: usize = 16;
/// The number of claims in one presentation.
pub const CLAIMS: usize = 4;
/// Two to the power of this is the number of issuers that a policy can accept.
pub const ISSUERS_DEPTH: u32 = 4;
/// The same for the places of a status list.
pub const LIST_DEPTH: u32 = 10;
/// The same for the status lists that a policy can accept.
pub const LISTS_DEPTH: u32 = 4;

/// Why there is no credential, no policy or no presentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The text is not an IRI, a literal or a blank node, so a commitment can't hold it.
    Term(String),
    /// The circuit has less room than this.
    TooLarge {
        /// What there is too much of.
        what: &'static str,
        /// How many there are.
        count: usize,
        /// How many fit.
        limit: usize,
    },
    /// The verifier asks for no claim.
    NoClaims,
    /// Nothing in the graph has all the claims.
    Claims,
    /// The key has no secret that the circuit accepts, or no digest.
    HolderKey,
    /// The credential was not issued for this key.
    AnotherHolder,
    /// The signature is not one of the issuer over this credential.
    Signature,
    /// The policy does not accept the issuer.
    Issuer,
    /// The policy does not accept the status list in the version of the credential.
    List,
    /// The version of the status list is older than the policy allows.
    Version,
    /// The credential is revoked.
    Revoked,
    /// The holder did not sign this delegation of this credential.
    Delegation,
    /// The delegation is for another key.
    AnotherDelegate,
    /// The delegation is for another verifier.
    AnotherVerifier,
    /// The delegation has ended.
    Ended,
    /// The delegation does not allow a claim with this predicate.
    NotAllowed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Term(term) => return write!(f, "a commitment can't hold the term {term}"),
            Error::TooLarge { what, count, limit } => {
                return write!(f, "{count} {what}, but the circuit has room for {limit}")
            }
            Error::NoClaims => "the request has no claims",
            Error::Claims => "nothing in the credential has all the claims",
            Error::HolderKey => "the holder's key can't be used",
            Error::AnotherHolder => "the credential was issued for another key",
            Error::Signature => "the signature is not one of the issuer over this credential",
            Error::Issuer => "the policy does not accept the issuer",
            Error::List => "the policy does not accept the status list in this version",
            Error::Version => "the status list is older than the policy allows",
            Error::Revoked => "the credential is revoked",
            Error::Delegation => "the holder did not sign this delegation",
            Error::AnotherDelegate => "the delegation is for another key",
            Error::AnotherVerifier => "the delegation is for another verifier",
            Error::Ended => "the delegation has ended",
            Error::NotAllowed(claim) => {
                return write!(f, "the delegation does not allow claims with {claim}")
            }
        })
    }
}

impl std::error::Error for Error {}

/// Where the issuer says whether a credential is still valid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The IRI of the status list.
    pub list: String,
    /// The version of the list.
    pub version: u64,
    /// The place on the list.
    pub index: u64,
    /// A random number that hides `list` and `version` in the message the issuer signs.
    pub list_blinding: Fr,
    /// A random number that hides `index` there.
    pub index_blinding: Fr,
}

impl Place {
    /// The two commitments in one digest, as in the message that the issuer signs.
    fn digest(&self) -> Fr {
        let list = status_list_id_to_field(&self.list);
        status_ref_fully_committed_digest(
            &status_ref_commitment(&list, self.version, &self.list_blinding),
            &status_index_commitment(self.index, &self.index_blinding),
        )
    }
}

/// A signed graph for one holder. All of it stays with the holder.
#[derive(Clone, Debug)]
pub struct Credential {
    /// The claims, with their commitment.
    pub graph: GraphCommitment,
    /// The digest of the holder's key ([`holder_key_digest`]).
    pub holder: Fr,
    /// Where the issuer says whether the credential is still valid.
    pub place: Place,
    /// The issuer's key.
    pub issuer: PublicKey,
    /// The issuer's signature over
    /// [`commitment_message_with_holder_and_scheme`], in hexadecimal digits.
    pub signature: String,
}

impl Credential {
    /// Signs a graph for the holder of a key.
    pub fn issue(
        issuer: &SecretKey,
        graph: GraphCommitment,
        holder: &PublicKey,
        place: Place,
    ) -> Result<Self, Error> {
        at_most("facts", graph.leaves.len(), FACTS)?;
        let holder = holder_key_digest(holder).map_err(|_| Error::HolderKey)?;
        let signature = issuer.sign_commitment_with_holder_and_scheme(
            &graph.commitment,
            &graph.salt,
            &place.digest(),
            &holder,
            &scheme(),
        );
        Ok(Credential {
            graph,
            holder,
            place,
            issuer: issuer.public_key(),
            signature,
        })
    }

    /// What the issuer signs.
    fn message(&self) -> Fr {
        commitment_message_with_holder_and_scheme(
            &self.graph.commitment,
            &self.graph.salt,
            &self.place.digest(),
            &self.holder,
            &scheme(),
        )
    }
}

/// The digest of the commitment method, which the circuit has as a constant.
fn scheme() -> Fr {
    scheme_iri_to_field(CommitmentMethod::StringCanonicalV1.scheme_iri())
}

/// Which issuers and status lists a verifier accepts. It is the same for every visitor, and
/// a holder has to get it from where everybody else gets it.
#[derive(Clone, Debug)]
pub struct Policy {
    issuers: Vec<PublicKey>,
    lists: Vec<StatusListSnapshot>,
    entries: Vec<AcceptedStatusEntry>,
    min_version: u64,
    issuers_root: Fr,
    lists_root: Fr,
}

impl Policy {
    /// A policy from the keys of the issuers and the current contents of the status lists.
    /// The order of both matters: another order is another policy. Lists with a version below
    /// `min_version` are refused.
    pub fn new(
        issuers: &[PublicKey],
        lists: &[StatusListSnapshot],
        min_version: u64,
    ) -> Result<Self, Error> {
        at_most("issuers", issuers.len(), 1 << ISSUERS_DEPTH)?;
        at_most("status lists", lists.len(), 1 << LISTS_DEPTH)?;
        let mut entries = Vec::with_capacity(lists.len());
        for list in lists {
            // `merkle_root` gives nothing for a list that is longer than the tree.
            let root = merkle_root(list, LIST_DEPTH).ok_or(Error::TooLarge {
                what: "places on a status list",
                count: list.bits.len() * 8,
                limit: 1 << LIST_DEPTH,
            })?;
            entries.push(AcceptedStatusEntry {
                status_list: list.status_list.clone(),
                version: list.version,
                status_list_root: root,
            });
        }
        Ok(Policy {
            issuers_root: key_set_root_sparse(issuers, ISSUERS_DEPTH).ok_or(Error::Issuer)?,
            lists_root: accepted_set_root(&entries, LISTS_DEPTH).ok_or(Error::List)?,
            issuers: issuers.to_vec(),
            lists: lists.to_vec(),
            entries,
            min_version,
        })
    }
}

/// What a verifier asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// A fresh random number, so that a proof can't be used a second time.
    pub challenge: Fr,
    /// The verifier and the period, from [`sparq_zk::nullifier::epoch`]. The holder computes
    /// it too: with the epoch of another verifier or of an earlier period, the number would
    /// connect this visit with the one there.
    pub epoch: Fr,
    /// Predicates and objects that one thing in the credential has to have.
    pub claims: Vec<(NamedNode, Term)>,
}

/// The claims as the circuits see them. The last one fills the rest of the places.
fn encoded(claims: &[(NamedNode, Term)]) -> Result<[[Fr; 2]; CLAIMS], Error> {
    at_most("claims", claims.len(), CLAIMS)?;
    let mut encoded = Vec::with_capacity(CLAIMS);
    for (predicate, object) in claims {
        // The salt is only for blank nodes. A verifier can't know the one of the holder,
        // so no claim can name a blank node.
        if matches!(object, Term::BlankNode(_)) {
            return Err(Error::Term(object.to_string()));
        }
        encoded.push([
            encode(&predicate.clone().into(), &Fr::from(0u64))?,
            encode(object, &Fr::from(0u64))?,
        ]);
    }
    let last = *encoded.last().ok_or(Error::NoClaims)?;
    encoded.resize(CLAIMS, last);
    Ok(encoded.try_into().expect("resized to this length"))
}

/// Everything that `nargo` and `bb` need for one proof of [`PROGRAM`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presentation {
    /// The text of `Prover.toml`. It holds the credential and the holder's secret.
    pub prover_toml: String,
    /// The number that the holder shows beside the proof.
    pub nullifier: Fr,
    /// The public inputs, in the order in which the proof has them.
    pub public_inputs: Vec<Fr>,
}

/// The inputs for a proof that this holder has a credential with the claims.
///
/// Everything that the circuit checks is checked here first, so that a holder gets a reason
/// and not a proof that fails.
pub fn inputs(
    credential: &Credential,
    holder: &SecretKey,
    policy: &Policy,
    request: &Request,
) -> Result<Presentation, Error> {
    let secret = in_circuit_holder_witness(holder).ok_or(Error::HolderKey)?;
    let nullifier = nullifier(holder, &request.epoch).ok_or(Error::HolderKey)?;
    if holder_key_digest(&holder.public_key()).map_err(|_| Error::HolderKey)? != credential.holder {
        return Err(Error::AnotherHolder);
    }
    let claims = encoded(&request.claims)?;

    let mut toml = Toml::default();
    toml.field("challenge", &request.challenge);
    toml.field("epoch", &request.epoch);
    toml.field("nullifier", &nullifier);
    toml.rows("claims", &claims);
    toml.field("hsk", &secret.hsk);
    toml.point("hpk", &secret.hpk_x, &secret.hpk_y);
    toml.credential(credential, policy, &claims)?;
    Ok(Presentation {
        prover_toml: toml.0,
        nullifier,
        public_inputs: public_inputs(policy, request, nullifier)?,
    })
}

/// The public inputs that a proof must have for this request, for the verifier.
pub fn public_inputs(policy: &Policy, request: &Request, nullifier: Fr) -> Result<Vec<Fr>, Error> {
    let mut inputs = vec![
        request.challenge,
        policy.issuers_root,
        policy.lists_root,
        Fr::from(policy.min_version),
        request.epoch,
        nullifier,
    ];
    inputs.extend(encoded(&request.claims)?.into_iter().flatten());
    Ok(inputs)
}

/// Why a verifier turns a visitor away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The request itself can't be proved.
    Request(Error),
    /// The challenge was used before.
    Challenge,
    /// The proof does not hold for this request.
    Proof,
    /// This holder was here before in this period.
    SecondVisit,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refusal::Request(why) => return write!(f, "{why}"),
            Refusal::Challenge => "the challenge was used before",
            Refusal::Proof => "the proof does not hold for this request",
            Refusal::SecondVisit => "this holder was here before in this period",
        })
    }
}

impl std::error::Error for Refusal {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Refusal::Request(why) => Some(why),
            _ => None,
        }
    }
}

/// Checks a visit in the order that matters, and records it.
///
/// `proof_holds` gets the public inputs and says whether the proof of [`PROGRAM`] holds for
/// them, under the key of that program and no other. The challenge is used up first, so that a
/// proof has one chance. The number of the holder is recorded last and only for a proof that
/// holds, or anybody could use up the visit of a holder whose number they have seen.
///
/// Use two stores that keep their numbers after a restart, such as
/// [`FileSeenNonces`](sparq_zk_compose::verifier::FileSeenNonces). The numbers in `visits`
/// can go when the period is over, because the next epoch gives other ones.
pub fn admit(
    policy: &Policy,
    request: &Request,
    nullifier: Fr,
    challenges: &dyn SeenNonces,
    visits: &dyn SeenNonces,
    proof_holds: impl FnOnce(&[Fr]) -> bool,
) -> Result<(), Refusal> {
    let expected = public_inputs(policy, request, nullifier).map_err(Refusal::Request)?;
    admit_once(&expected, nullifier, challenges, visits, proof_holds)
}

/// The rest of the check, for the public inputs that a proof must have. The first one is the
/// challenge.
fn admit_once(
    expected: &[Fr],
    nullifier: Fr,
    challenges: &dyn SeenNonces,
    visits: &dyn SeenNonces,
    proof_holds: impl FnOnce(&[Fr]) -> bool,
) -> Result<(), Refusal> {
    if !challenges.record_fresh(&VerifierNonce::from_field(expected[0])) {
        return Err(Refusal::Challenge);
    }
    if !proof_holds(expected) {
        return Err(Refusal::Proof);
    }
    if !visits.record_fresh(&VerifierNonce::from_field(nullifier)) {
        return Err(Refusal::SecondVisit);
    }
    Ok(())
}

fn at_most(what: &'static str, count: usize, limit: usize) -> Result<(), Error> {
    if count > limit {
        return Err(Error::TooLarge { what, count, limit });
    }
    Ok(())
}

fn encode(term: &Term, salt: &Fr) -> Result<Fr, Error> {
    encode_term(term, salt).ok_or_else(|| Error::Term(term.to_string()))
}

/// The triples of the graph, in the order of its commitment.
fn rows(graph: &GraphCommitment) -> Result<Vec<[Fr; 3]>, Error> {
    let triples = &graph.canonical.triples;
    at_most("facts", triples.len(), FACTS)?;
    triples
        .iter()
        .map(|triple| {
            Ok([
                encode(&triple.subject.clone().into(), &graph.salt)?,
                encode(&triple.predicate.clone().into(), &graph.salt)?,
                encode(&triple.object, &graph.salt)?,
            ])
        })
        .collect()
}

#[derive(Default)]
struct Toml(String);

impl Toml {
    /// The tables for the policy, the graph, the issuer and the place on a status list, which
    /// both programs have, if the credential is good for this policy and these claims.
    fn credential(
        &mut self,
        credential: &Credential,
        policy: &Policy,
        claims: &[[Fr; 2]; CLAIMS],
    ) -> Result<(), Error> {
        let message = credential.message();
        let signature = signature_from_hex(&credential.signature)
            .filter(|signature| sig::verify(&credential.issuer, &message, signature))
            .ok_or(Error::Signature)?;
        let signature =
            in_circuit_witness(&credential.issuer, &message, &signature).ok_or(Error::Signature)?;
        let place_of_issuer = policy
            .issuers
            .iter()
            .position(|key| *key == credential.issuer)
            .ok_or(Error::Issuer)? as u64;
        let path_of_issuer =
            key_membership_witness_sparse(&policy.issuers, ISSUERS_DEPTH, place_of_issuer)
                .ok_or(Error::Issuer)?;

        let triples = rows(&credential.graph)?;
        let subject = triples
            .iter()
            .map(|triple| triple[0])
            .find(|&subject| {
                claims
                    .iter()
                    .all(|&[predicate, object]| triples.contains(&[subject, predicate, object]))
            })
            .ok_or(Error::Claims)?;

        let place = &credential.place;
        if place.version < policy.min_version {
            return Err(Error::Version);
        }
        let list = policy
            .lists
            .iter()
            .find(|list| list.status_list == place.list && list.version == place.version)
            .ok_or(Error::List)?;
        let status =
            hidden_ref_witness(&policy.entries, LISTS_DEPTH, list, LIST_DEPTH, place.index)
                .ok_or(Error::List)?;
        if status.merkle.bit != Fr::from(0u64) {
            return Err(Error::Revoked);
        }

        self.table("policy");
        self.field("key_set_root", &policy.issuers_root);
        self.field("accepted_set_root", &policy.lists_root);
        self.number("min_version", policy.min_version);
        self.table("graph");
        let count = triples.len();
        let mut padded = triples;
        padded.resize(FACTS, [Fr::from(0u64); 3]);
        self.rows("triples", &padded);
        self.number("count", count as u64);
        self.field("salt", &credential.graph.salt);
        self.field("subject", &subject);
        self.table("issuer");
        self.number("index", place_of_issuer);
        self.fields("siblings", &path_of_issuer);
        self.signature("issuer", "key", &signature);
        self.table("status");
        self.field("list_id", &status_list_id_to_field(&place.list));
        self.number("version", place.version);
        self.field("ref_blinding", &place.list_blinding);
        self.field("root", &status.status_list_root);
        self.number("set_index", status.set_index);
        self.fields("set_siblings", &status.set_siblings);
        self.number("index", place.index);
        self.field("bit", &status.merkle.bit);
        self.field("blinding", &place.index_blinding);
        self.fields("siblings", &status.merkle.siblings);
        Ok(())
    }

    /// The end of a table with a signature, and the tables inside it. `key` is the name of the
    /// one with the key.
    fn signature(&mut self, table: &str, key: &str, witness: &InCircuitSchnorrWitness) {
        self.field("s", &witness.s);
        self.field("e", &witness.e);
        self.field("e_k", &witness.e_k);
        self.point(&format!("{table}.{key}"), &witness.pk_x, &witness.pk_y);
        self.point(&format!("{table}.r"), &witness.r_x, &witness.r_y);
    }

    fn point(&mut self, table: &str, x: &Fr, y: &Fr) {
        self.table(table);
        self.field("x", x);
        self.field("y", y);
    }

    fn line(&mut self, name: &str, value: &str) {
        self.0.push_str(&format!("{name} = {value}\n"));
    }

    fn table(&mut self, name: &str) {
        self.0.push_str(&format!("\n[{name}]\n"));
    }

    fn number(&mut self, name: &str, value: u64) {
        self.line(name, &format!("\"{value}\""));
    }

    fn field(&mut self, name: &str, value: &Fr) {
        self.line(name, &format!("\"{}\"", field_to_hex(value)));
    }

    fn fields(&mut self, name: &str, values: &[Fr]) {
        self.line(name, &list(values));
    }

    fn rows<const W: usize>(&mut self, name: &str, rows: &[[Fr; W]]) {
        let rows: Vec<String> = rows.iter().map(|row| list(row)).collect();
        self.line(name, &format!("[{}]", rows.join(", ")));
    }
}

fn list(values: &[Fr]) -> String {
    let values: Vec<String> = values
        .iter()
        .map(|value| format!("\"{}\"", field_to_hex(value)))
        .collect();
    format!("[{}]", values.join(", "))
}
