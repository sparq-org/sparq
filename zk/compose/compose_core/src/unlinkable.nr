//! A presentation that nobody can connect with another one: a hidden holder shows claims
//! from a hidden credential of a hidden issuer, at most once per period.
//! Research-stage, not externally audited (sq-qhy4).
//!
//! The other circuits hide one of these at a time, and each shows something that is the same
//! in the next presentation of the credential: the commitment of its graph, the digest of the
//! holder's key, or the issuer's signed message. Here one relation holds them all together,
//! so that none of them has to be public.
//!
//! # The statement
//!   PUBLIC:  `challenge` (verifier nonce), the policy of the verifier (`key_set_root`,
//!            `accepted_set_root`, `min_version`), `epoch`, `nullifier`, `claims`
//!   PRIVATE: all else
//!
//!   "One of these issuers signed a graph for the holder of a key, and
//!     1. I hold the secret of that key,
//!     2. the graph says each of `claims` about one thing,
//!     3. the credential is not revoked on a list that the verifier accepts,
//!     4. `nullifier` is the number of that key for this `epoch` (`nullifier.nr`)."
//!
//! The issuer signs `commitment_message_with_holder_and_scheme` of `sparq_zk::sig`, so a
//! credential for the fully hidden revocation of `revoke.nr` can be used as it is.
//!
//! # What the public inputs still say
//! - The claims. A claim that few holders have gives them away, whatever the circuit hides.
//! - The policy. A verifier could hand each visitor another set of issuers or lists and
//!   recognise it later, so a holder has to compare them with what the verifier publishes.
//! - `epoch`, which the holder computes too (`sparq_zk::nullifier::epoch`).
//!
//! # What this is not
//! - The claims are about one hidden thing in the graph, which need not be the holder: a
//!   parent can hold a credential about a child. A claim can say who it is about.
//! - One use per key and not per credential, as in `nullifier.nr`.

use crate::derivation::row_present_in;
use crate::hashes::{commit_fold, h3, h4};
use crate::holder::{holder_key_digest, holder_pok};
use crate::issuer::{hidden_issuer_attestation, Point};
use crate::nullifier::nullifier_of;
use crate::result_m5::SCHEME_STRING_CANONICAL_V1;
use crate::revoke::{
    revoke_hidden_ref_check, SIG_DOMAIN_STATUS_IDX_COMMIT, SIG_DOMAIN_STATUS_REF_COMMITMENT,
};
use poseidon::poseidon2::Poseidon2;

/// "ZKSIG_M4", the tag of `commitment_message_with_holder_and_scheme`.
pub global SIG_DOMAIN_COMMITMENT_HOLDER_SCHEME: Field = 0x5a4b5349475f4d34;
/// "ZKSIG_FC", the tag of `status_ref_fully_committed_digest`.
pub global SIG_DOMAIN_STATUS_REF_FULL_COMMIT: Field = 0x5a4b5349475f4643;

/// The graph of the credential, as in `scan.nr`.
pub struct Graph<let N: u32> {
    pub triples: [[Field; 3]; N],
    pub count: u32,
    pub salt: Field,
    /// What the claims are about.
    pub subject: Field,
}

/// The issuer's key, its place in the set of the verifier, and the signature. See `issuer.nr`.
pub struct Issuer<let I: u32> {
    pub key: Point,
    pub r: Point,
    pub s: Field,
    pub e: Field,
    pub e_k: Field,
    pub index: Field,
    pub siblings: [Field; I],
}

/// The place of the credential on its status list, and that of the list among those that the
/// verifier accepts. See `revoke_hidden_ref_check`.
pub struct Status<let D: u32, let A: u32> {
    pub list_id: Field,
    pub version: u64,
    pub ref_blinding: Field,
    pub root: Field,
    pub set_index: Field,
    pub set_siblings: [Field; A],
    pub index: Field,
    pub bit: Field,
    pub blinding: Field,
    pub siblings: [Field; D],
}

/// What the verifier accepts.
pub struct Policy {
    pub key_set_root: Field,
    pub accepted_set_root: Field,
    pub min_version: u64,
}

/// See the documentation of the module. `claims` are pairs of a predicate and an object. A
/// verifier with fewer claims repeats one.
pub fn unlinkable_claims<let N: u32, let C: u32, let I: u32, let D: u32, let A: u32>(
    policy: Policy,
    epoch: Field,
    nullifier: Field,
    claims: [[Field; 2]; C],
    graph: Graph<N>,
    hsk: Field,
    hpk: Point,
    issuer: Issuer<I>,
    status: Status<D, A>,
) {
    let holder_digest = holder_key_digest(hpk);
    let _ = credential_with_claims(policy, claims, graph, holder_digest, issuer, status);

    // The holder of the key is here, for the first time in this period.
    holder_pok(holder_digest, hsk, hpk);
    assert(
        nullifier_of(hsk, epoch) == nullifier,
        "nullifier is not that of the holder in this period",
    );
}

/// A graph says the claims about one thing, an issuer of the policy signed it for the key with
/// this digest, and it is not revoked. Gives the message that the issuer signed.
pub(crate) fn credential_with_claims<let N: u32, let C: u32, let I: u32, let D: u32, let A: u32>(
    policy: Policy,
    claims: [[Field; 2]; C],
    graph: Graph<N>,
    holder_digest: Field,
    issuer: Issuer<I>,
    status: Status<D, A>,
) -> Field {
    // The graph says each claim about `subject`.
    assert(graph.count <= N, "graph size exceeds circuit bucket");
    for claim in claims {
        assert(
            row_present_in(
                graph.triples,
                graph.count,
                [graph.subject, claim[0], claim[1]],
            ),
            "claim is not in the graph",
        );
    }

    // The issuer signed this graph, for this key, with this place on a status list.
    let mut leaves: [Field; N] = [0; N];
    for i in 0..N {
        leaves[i] = h3(
            graph.triples[i][0],
            graph.triples[i][1],
            graph.triples[i][2],
        );
    }
    let commitment = commit_fold(leaves, graph.count);
    let ref_commitment = h4(
        SIG_DOMAIN_STATUS_REF_COMMITMENT,
        status.list_id,
        status.version as Field,
        status.ref_blinding,
    );
    let index_commitment = h3(SIG_DOMAIN_STATUS_IDX_COMMIT, status.index, status.blinding);
    let status_ref = h3(
        SIG_DOMAIN_STATUS_REF_FULL_COMMIT,
        ref_commitment,
        index_commitment,
    );
    let message = Poseidon2::hash(
        [
            SIG_DOMAIN_COMMITMENT_HOLDER_SCHEME,
            commitment,
            graph.salt,
            status_ref,
            holder_digest,
            SCHEME_STRING_CANONICAL_V1,
        ],
        6,
    );
    hidden_issuer_attestation::<I>(
        message,
        policy.key_set_root,
        issuer.key,
        issuer.r,
        issuer.s,
        issuer.e,
        issuer.e_k,
        issuer.index,
        issuer.siblings,
    );

    // The credential is not revoked.
    revoke_hidden_ref_check::<D, A>(
        ref_commitment,
        index_commitment,
        policy.accepted_set_root,
        policy.min_version,
        status.list_id,
        status.version,
        status.ref_blinding,
        status.root,
        status.set_index,
        status.set_siblings,
        status.index,
        status.bit,
        status.blinding,
        status.siblings,
    );
    message
}

// Every input that a dishonest prover controls, and the one constraint that has to refuse it.
use crate::unlinkable_example as example;

struct Case {
    policy: Policy,
    epoch: Field,
    nullifier: Field,
    claims: [[Field; 2]; 4],
    graph: Graph<16>,
    hsk: Field,
    hpk: Point,
    issuer: Issuer<4>,
    status: Status<10, 4>,
}

impl Case {
    fn check(self) {
        unlinkable_claims(
            self.policy,
            self.epoch,
            self.nullifier,
            self.claims,
            self.graph,
            self.hsk,
            self.hpk,
            self.issuer,
            self.status,
        );
    }
}

fn case() -> Case {
    Case {
        policy: example::POLICY,
        epoch: example::EPOCH,
        nullifier: example::NULLIFIER,
        claims: example::CLAIMS,
        graph: example::GRAPH,
        hsk: example::HSK,
        hpk: example::HPK,
        issuer: example::ISSUER,
        status: example::STATUS,
    }
}

#[test]
fn an_honest_presentation_is_accepted() {
    case().check();
}

#[test]
fn a_claim_can_be_repeated() {
    let mut c = case();
    c.claims = [c.claims[0]; 4];
    c.check();
}

// Bob is as old as Alice, but lives elsewhere.
fn bob(graph: Graph<16>, alice: Field) -> Field {
    let mut other = alice;
    for i in 0..4 {
        if graph.triples[i][0] != alice {
            other = graph.triples[i][0];
        }
    }
    other
}

#[test(should_fail_with = "claim is not in the graph")]
fn claims_about_two_people_are_refused() {
    let mut c = case();
    c.graph.subject = bob(c.graph, c.graph.subject);
    c.check();
}

#[test]
fn one_claim_is_true_of_both_people() {
    let mut c = case();
    c.claims = [c.claims[0]; 4];
    c.graph.subject = bob(c.graph, c.graph.subject);
    c.check();
}

fn other_claim(place: u32) {
    let mut c = case();
    c.claims[place][1] += 1;
    c.check();
}

#[test(should_fail_with = "claim is not in the graph")]
fn the_first_claim_counts() {
    other_claim(0);
}

#[test(should_fail_with = "claim is not in the graph")]
fn the_last_claim_counts() {
    other_claim(3);
}

#[test(should_fail_with = "claim is not in the graph")]
fn another_property_is_refused() {
    let mut c = case();
    c.claims[0][0] += 1;
    c.check();
}

#[test(should_fail_with = "claim is not in the graph")]
fn a_claim_behind_the_graph_is_refused() {
    let mut c = case();
    c.claims[0][1] = 7;
    c.graph.triples[4] = [c.graph.subject, c.claims[0][0], 7];
    c.check();
}

#[test(should_fail_with = "graph size exceeds circuit bucket")]
fn a_larger_graph_than_the_circuit_is_refused() {
    let mut c = case();
    c.graph.count = 17;
    c.check();
}

// What the issuer signed. Everything else in these tests holds, also for the changed part.
#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn an_invented_fact_is_refused() {
    let mut c = case();
    c.claims[0][1] = 7;
    c.graph.triples[4] = [c.graph.subject, c.claims[0][0], 7];
    c.graph.count = 5;
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn a_missing_fact_is_refused() {
    let mut c = case();
    c.claims = [[c.graph.triples[0][1], c.graph.triples[0][2]]; 4];
    c.graph.subject = c.graph.triples[0][0];
    c.graph.count = 3;
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn another_salt_is_refused() {
    let mut c = case();
    c.graph.salt += 1;
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn the_credential_of_somebody_else_is_refused() {
    let mut c = case();
    c.hsk = example::OTHER_HSK;
    c.hpk = example::OTHER_HPK;
    c.nullifier = nullifier_of(c.hsk, c.epoch);
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn a_place_on_another_list_is_refused() {
    let mut c = case();
    c.status = example::OTHER_STATUS;
    c.check();
}

// The example has an empty list, so a second path to a place without a mark is easy to find.
fn another_place(index_blinding: Field) {
    let mut c = case();
    c.status.index = 6;
    c.status.siblings = example::OTHER_STATUS.siblings;
    c.status.blinding = index_blinding;
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn another_place_on_the_list_is_refused() {
    another_place(example::STATUS.blinding);
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn another_hiding_number_does_not_help() {
    another_place(example::STATUS.blinding - 1);
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn the_signature_of_another_issuer_is_refused() {
    let mut c = case();
    c.issuer = example::OTHER_ISSUER;
    c.check();
}

// What the verifier accepts.
#[test(should_fail_with = "issuer key is not a member of the committed key set")]
fn an_issuer_outside_of_the_policy_is_refused() {
    let mut c = case();
    c.policy.key_set_root += 1;
    c.check();
}

#[test(should_fail_with = "(list, version, root) is not a member of the accepted set")]
fn a_list_outside_of_the_policy_is_refused() {
    let mut c = case();
    c.policy.accepted_set_root += 1;
    c.check();
}

#[test(should_fail_with = "status-list version is older than the policy floor")]
fn an_old_list_is_refused() {
    let mut c = case();
    c.policy.min_version = 4;
    c.check();
}

#[test(should_fail)]
fn a_revoked_credential_is_refused() {
    let mut c = case();
    c.status.bit = 1;
    c.check();
}

// The holder.
#[test(should_fail_with = "holder key mismatch")]
fn a_key_without_its_secret_is_refused() {
    let mut c = case();
    c.hsk = example::OTHER_HSK;
    c.nullifier = nullifier_of(c.hsk, c.epoch);
    c.check();
}

#[test(should_fail_with = "nullifier is not that of the holder in this period")]
fn an_invented_number_is_refused() {
    let mut c = case();
    c.nullifier += 1;
    c.check();
}

#[test(should_fail_with = "nullifier is not that of the holder in this period")]
fn the_number_of_another_period_is_refused() {
    let mut c = case();
    c.epoch += 1;
    c.check();
}
