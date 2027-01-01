//! Claims from a credential, shown by somebody whom the holder has asked to.
//!
//! A holder wants a program to order wine for them. The shop wants to know that the buyer is an
//! adult. The holder signs a [`Delegation`]: this program, this shop, until tonight, and only
//! my age. The program proves with it that *some* holder of a credential with the claim allowed
//! this very visit. The shop learns neither who that is nor which program came.
//!
//! ```
//! use oxrdf::{Literal, NamedNode, Triple};
//! use sparq_zk::{commit::commit_triples, field::Fr, sig::SecretKey};
//! use sparq_zk_compose::manifest::StatusListSnapshot;
//! use sparq_zk_compose::verifier::InMemorySeenNonces;
//! use sparq_zk_unlinkable::delegated::{admit, inputs, Delegation, Request, Terms};
//! use sparq_zk_unlinkable::{Credential, Error, Place, Policy};
//!
//! # let iri = |name: &str| NamedNode::new_unchecked(format!("https://example.org/{name}"));
//! # let (issuer, holder) = (SecretKey::from_seed(1), SecretKey::from_seed(2));
//! # let facts = [
//! #     Triple::new(iri("alice"), iri("ageOver"), Literal::from(18)),
//! #     Triple::new(iri("alice"), iri("name"), Literal::from("Alice")),
//! # ];
//! # let graph = commit_triples(&facts, Fr::from(7u64)).unwrap();
//! # let list = StatusListSnapshot { status_list: "https://example.org/s".into(), version: 3, bits: vec![0; 16] };
//! # let place = Place { list: list.status_list.clone(), version: 3, index: 5, list_blinding: Fr::from(8u64), index_blinding: Fr::from(9u64) };
//! # let credential = Credential::issue(&issuer, graph, &holder.public_key(), place).unwrap();
//! # let policy = Policy::new(&[issuer.public_key()], &[list], 3).unwrap();
//! // The holder has a credential, and the program a key of its own.
//! let program = SecretKey::from_seed(3);
//! let terms = Terms {
//!     verifier: Some("https://shop.example".into()),
//!     until: 1_800_000_000, // seconds since 1970
//!     predicates: Some(vec![iri("ageOver")]),
//! };
//! let delegation = Delegation::sign(&credential, &holder, &program.public_key(), terms).unwrap();
//!
//! // The shop asks, and the program makes the inputs for a proof.
//! let mut request = Request {
//!     challenge: Fr::from(42u64), // a fresh random number in real use
//!     verifier: "https://shop.example".into(),
//!     period: "2027-01-14".into(),
//!     now: 1_799_900_000,
//!     claims: vec![(iri("ageOver"), Literal::from(18).into())],
//! };
//! let made = inputs(&credential, &delegation, &program, &policy, &request).unwrap();
//!
//! // The shop gets the proof and `made.nullifier`.
//! let check = |public_inputs: &[Fr]| public_inputs == made.public_inputs; // instead of `bb`
//! let (challenges, visits) = (InMemorySeenNonces::new(), InMemorySeenNonces::new());
//! assert_eq!(admit(&policy, &request, made.nullifier, &challenges, &visits, check), Ok(()));
//!
//! // The program can't show the name of the holder.
//! request.claims = vec![(iri("name"), Literal::from("Alice").into())];
//! let refused = inputs(&credential, &delegation, &program, &policy, &request);
//! assert_eq!(refused.unwrap_err(), Error::NotAllowed("<https://example.org/name>".into()));
//! ```
//!
//! # What to know
//! - The delegate needs the whole credential to make a proof, and can read all of it. The terms
//!   limit what verifiers accept from it.
//! - One visit per *credential* and period, however many delegates it has. The number of a
//!   visit comes from the credential, because a delegate doesn't know the holder's secret. So
//!   the issuer and each delegate can compute it, and recognise a visit in the records of a
//!   verifier. With [`crate::inputs`] only the holder can.
//! - The verifier knows that a delegation was used, because it is another program. A verifier
//!   that takes both programs gives a holder two visits. To treat all alike, take only this
//!   one: a holder can sign a delegation to their own key.
//! - A delegation can't be passed on, and it can't be taken back before it ends, unless the
//!   issuer revokes the credential.
//! - The circuit is a prototype and not externally audited (sq-qhy4).

use oxrdf::{NamedNode, Term};
use sparq_zk::delegation::{delegation_message, verifier_name};
use sparq_zk::field::Fr;
use sparq_zk::nullifier::{credential_nullifier, epoch};
use sparq_zk::sig::{
    self, holder_key_digest, in_circuit_holder_witness, in_circuit_witness, sign_deterministic,
    signature_from_hex, signature_to_hex, PublicKey, SecretKey,
};
use sparq_zk_compose::verifier::SeenNonces;

use crate::{
    admit_once, at_most, encode, encoded, Credential, Error, Policy, Presentation, Refusal, Toml,
};

/// The package in `zk/compose`.
pub const PROGRAM: &str = "unlinkable_delegated_n16_c4_i4_d10_a4";
/// The number of predicates that a delegation can name.
pub const PREDICATES: usize = 4;

/// What a delegate may do with a credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terms {
    /// The only verifier that accepts the delegate, by the name that it has in a [`Request`],
    /// or `None` for each verifier.
    pub verifier: Option<String>,
    /// The last moment, in seconds since 1970.
    pub until: u64,
    /// The predicates of the claims that the delegate may show, or `None` for all.
    pub predicates: Option<Vec<NamedNode>>,
}

impl Terms {
    /// The four predicates as the circuit sees them. The last one fills the rest.
    fn predicates(&self) -> Result<[Fr; PREDICATES], Error> {
        let Some(predicates) = &self.predicates else {
            return Ok([Fr::from(0u64); PREDICATES]);
        };
        at_most("predicates", predicates.len(), PREDICATES)?;
        let mut encoded = predicates
            .iter()
            .map(|predicate| encode(&predicate.clone().into(), &Fr::from(0u64)))
            .collect::<Result<Vec<Fr>, Error>>()?;
        let last = *encoded.last().ok_or(Error::NoClaims)?;
        encoded.resize(PREDICATES, last);
        Ok(encoded.try_into().expect("resized to this length"))
    }

    fn verifier(&self) -> Fr {
        self.verifier
            .as_deref()
            .map_or(Fr::from(0u64), verifier_name)
    }

    /// What the holder signs for this credential and the digest of the delegate's key.
    fn message(&self, credential: &Credential, delegate: &Fr) -> Result<Fr, Error> {
        let [a, b, c, d] = self.predicates()?;
        let all = Fr::from(u64::from(self.predicates.is_none()));
        let terms = [self.verifier(), Fr::from(self.until), all, a, b, c, d];
        Ok(delegation_message(&credential.message(), delegate, &terms))
    }

    fn allow(&self, request: &Request) -> Result<(), Error> {
        let other = |verifier| verifier != &request.verifier;
        if self.verifier.as_ref().is_some_and(other) {
            return Err(Error::AnotherVerifier);
        }
        if request.now > self.until {
            return Err(Error::Ended);
        }
        let Some(allowed) = &self.predicates else {
            return Ok(());
        };
        match request
            .claims
            .iter()
            .find(|(claim, _)| !allowed.contains(claim))
        {
            Some((claim, _)) => Err(Error::NotAllowed(claim.to_string())),
            None => Ok(()),
        }
    }
}

/// The permission of a holder. The delegate keeps it with the credential, and shows neither.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delegation {
    /// The key of the holder.
    pub holder: PublicKey,
    /// The digest of the delegate's key ([`holder_key_digest`]).
    pub delegate: Fr,
    /// What the delegate may do.
    pub terms: Terms,
    /// The holder's signature over [`delegation_message`], in hexadecimal digits.
    pub signature: String,
}

impl Delegation {
    /// Allows the owner of a key to show claims from a credential of this holder.
    pub fn sign(
        credential: &Credential,
        holder: &SecretKey,
        delegate: &PublicKey,
        terms: Terms,
    ) -> Result<Self, Error> {
        let key = holder.public_key();
        if holder_key_digest(&key).map_err(|_| Error::HolderKey)? != credential.holder {
            return Err(Error::AnotherHolder);
        }
        let delegate = holder_key_digest(delegate).map_err(|_| Error::HolderKey)?;
        let message = terms.message(credential, &delegate)?;
        Ok(Delegation {
            holder: key,
            delegate,
            terms,
            signature: signature_to_hex(&sign_deterministic(holder, &message)),
        })
    }
}

/// What a verifier asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// A fresh random number, so that a proof can't be used a second time.
    pub challenge: Fr,
    /// What names the verifier to its users, such as the origin of its website. The delegate
    /// fills in whom it talks to, and not what the verifier says about itself.
    pub verifier: String,
    /// Any text that changes when a credential may be used again, such as a date.
    pub period: String,
    /// The clock of the verifier, in seconds since 1970. It is a public input: the start of the
    /// hour or the day says less than the second.
    pub now: u64,
    /// Predicates and objects that one thing in the credential has to have.
    pub claims: Vec<(NamedNode, Term)>,
}

impl Request {
    fn epoch(&self) -> Fr {
        epoch(&self.verifier, &self.period)
    }
}

/// The inputs for a proof of [`PROGRAM`] that a holder of a credential with the claims allows
/// this delegate to show them.
///
/// Everything that the circuit checks is checked here first, so that the delegate gets a
/// reason and not a proof that fails.
pub fn inputs(
    credential: &Credential,
    delegation: &Delegation,
    delegate: &SecretKey,
    policy: &Policy,
    request: &Request,
) -> Result<Presentation, Error> {
    let secret = in_circuit_holder_witness(delegate).ok_or(Error::HolderKey)?;
    if holder_key_digest(&delegate.public_key()).map_err(|_| Error::HolderKey)?
        != delegation.delegate
    {
        return Err(Error::AnotherDelegate);
    }
    let holder = holder_key_digest(&delegation.holder).map_err(|_| Error::HolderKey)?;
    if holder != credential.holder {
        return Err(Error::AnotherHolder);
    }
    let terms = &delegation.terms;
    let message = terms.message(credential, &delegation.delegate)?;
    let signature = signature_from_hex(&delegation.signature)
        .filter(|signature| sig::verify(&delegation.holder, &message, signature))
        .ok_or(Error::Delegation)?;
    let signature =
        in_circuit_witness(&delegation.holder, &message, &signature).ok_or(Error::Delegation)?;
    let claims = encoded(&request.claims)?;
    terms.allow(request)?;
    let epoch = request.epoch();
    let nullifier = credential_nullifier(&credential.message(), &epoch);

    let mut toml = Toml::default();
    toml.field("challenge", &request.challenge);
    toml.field("verifier", &verifier_name(&request.verifier));
    toml.number("now", request.now);
    toml.field("epoch", &epoch);
    toml.field("nullifier", &nullifier);
    toml.rows("claims", &claims);
    toml.field("dsk", &secret.hsk);
    toml.point("dpk", &secret.hpk_x, &secret.hpk_y);
    toml.credential(credential, policy, &claims)?;
    toml.table("delegation");
    toml.field("verifier", &terms.verifier());
    toml.number("until", terms.until);
    toml.line("all", &terms.predicates.is_none().to_string());
    toml.fields("predicates", &terms.predicates()?);
    toml.signature("delegation", "holder", &signature);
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
        verifier_name(&request.verifier),
        Fr::from(request.now),
        request.epoch(),
        nullifier,
    ];
    inputs.extend(encoded(&request.claims)?.into_iter().flatten());
    Ok(inputs)
}

/// Checks a visit in the order that matters, and records it, as [`crate::admit`] does for a
/// holder. `proof_holds` has to use the key of [`PROGRAM`] and no other.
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
