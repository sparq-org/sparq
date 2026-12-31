//! Claims from a credential, shown by somebody whom its holder has asked to do that. The
//! credential, the holder and the one who shows it stay hidden, as in `unlinkable.nr`.
//! Research-stage, not externally audited (sq-qhy4).
//!
//! The holder of a credential signs a *delegation*: the key of the delegate, and what it may
//! do with the credential. It names the only verifier or allows each, ends at some moment, and
//! says which predicates may be shown. A captured delegation is worth nothing without the
//! secret of the delegate, and a captured proof nothing without the challenge it was made for.
//!
//! # The statement
//!   PUBLIC:  `challenge` (verifier nonce), the policy of the verifier, `verifier` (its name),
//!            `now`, `epoch`, `nullifier`, `claims`
//!   PRIVATE: all else
//!
//!   "One of these issuers signed a graph for the holder of a key, and
//!     1. the graph says each of `claims` about one thing,
//!     2. the credential is not revoked on a list that the verifier accepts,
//!     3. the holder signed a delegation of this very credential to a key, which allows these
//!        claims, this verifier and this moment,
//!     4. I hold the secret of that key,
//!     5. `nullifier` is the number of this credential for this `epoch`."
//!
//! # What this is not
//! - Hidden delegation. The verifier knows that this circuit was used. A holder can use it too,
//!   with a delegation to their own key, and then nobody sees who of them it was.
//! - A number that only the holder knows. The delegate doesn't have the holder's secret, so the
//!   number comes from the message that the issuer signed. One credential has one use per
//!   period, however many delegates it has. But the issuer and each delegate can compute it,
//!   and recognise a visit if the verifier shows them the numbers. In `unlinkable.nr` only
//!   the holder can.
//! - A chain. A delegate can't pass the right on.
//! - An end before `until`, unless the issuer revokes the credential.

use crate::holder::{holder_key_digest, holder_pok};
use crate::issuer::Point;
use crate::order::{assert_64_bits, compare, OP_LE};
use crate::signature::verify;
use crate::unlinkable::{credential_with_claims, Graph, Issuer, Policy, Status};
use poseidon::poseidon2::Poseidon2;

/// "ZKSIG_DG", the tag of `sparq_zk::delegation::delegation_message`.
pub global SIG_DOMAIN_DELEGATION: Field = 0x5a4b5349475f4447;
/// "ZKSIG_NC", the tag of `sparq_zk::nullifier::credential_nullifier`.
pub global SIG_DOMAIN_CREDENTIAL_NULLIFIER: Field = 0x5a4b5349475f4e43;
/// How many predicates a delegation can name.
pub global PREDICATES: u32 = 4;

/// What the holder allows, with their key and signature.
pub struct Delegation {
    /// The key that the credential was issued for.
    pub holder: Point,
    /// The name of the only verifier, or zero for each one.
    pub verifier: Field,
    /// The last moment, in seconds since 1970.
    pub until: Field,
    /// Whether every claim may be shown.
    pub all: bool,
    /// If not, the claims with these predicates. With fewer of them, one is there twice.
    pub predicates: [Field; PREDICATES],
    pub r: Point,
    pub s: Field,
    pub e: Field,
    pub e_k: Field,
}

/// What the holder signs. `credential` is the message that the issuer signed.
pub fn delegation_message(credential: Field, delegate: Field, d: Delegation) -> Field {
    Poseidon2::hash(
        [
            SIG_DOMAIN_DELEGATION,
            credential,
            delegate,
            d.verifier,
            d.until,
            d.all as Field,
            d.predicates[0],
            d.predicates[1],
            d.predicates[2],
            d.predicates[3],
        ],
        10,
    )
}

/// The delegation allows this verifier, this moment and these claims.
fn allows<let C: u32>(d: Delegation, verifier: Field, now: Field, claims: [[Field; 2]; C]) {
    assert(d.verifier * (d.verifier - verifier) == 0, "the delegation is for another verifier");
    assert_64_bits(now);
    assert_64_bits(d.until);
    assert(compare(OP_LE, now, d.until), "the delegation has ended");
    for claim in claims {
        let mut allowed = d.all;
        for predicate in d.predicates {
            allowed |= predicate == claim[0];
        }
        assert(allowed, "the delegation does not allow this claim");
    }
}

/// See the documentation of the module.
pub fn delegated_claims<let N: u32, let C: u32, let I: u32, let D: u32, let A: u32>(
    policy: Policy,
    verifier: Field,
    now: Field,
    epoch: Field,
    nullifier: Field,
    claims: [[Field; 2]; C],
    graph: Graph<N>,
    issuer: Issuer<I>,
    status: Status<D, A>,
    delegation: Delegation,
    dsk: Field,
    dpk: Point,
) {
    let holder_digest = holder_key_digest(delegation.holder);
    let credential = credential_with_claims(policy, claims, graph, holder_digest, issuer, status);

    // The holder allows the delegate to do this.
    let delegate_digest = holder_key_digest(dpk);
    verify(
        delegation.holder,
        delegation.r,
        delegation.s,
        delegation.e,
        delegation.e_k,
        delegation_message(credential, delegate_digest, delegation),
    );
    allows(delegation, verifier, now, claims);

    // The delegate is here, with a credential that was not used in this period.
    holder_pok(delegate_digest, dsk, dpk);
    assert(
        Poseidon2::hash([SIG_DOMAIN_CREDENTIAL_NULLIFIER, credential, epoch], 3) == nullifier,
        "nullifier is not that of the credential in this period",
    );
}

// Every input that a dishonest delegate controls, and the one constraint that has to refuse it.
// The checks of the credential itself are tested in `unlinkable.nr`.
use crate::delegated_example as example;
use crate::unlinkable_example as credential;

struct Case {
    verifier: Field,
    now: Field,
    epoch: Field,
    nullifier: Field,
    claims: [[Field; 2]; 4],
    graph: Graph<16>,
    status: Status<10, 4>,
    delegation: Delegation,
    dsk: Field,
    dpk: Point,
}

impl Case {
    fn check(self) {
        delegated_claims(
            credential::POLICY,
            self.verifier,
            self.now,
            self.epoch,
            self.nullifier,
            self.claims,
            self.graph,
            credential::ISSUER,
            self.status,
            self.delegation,
            self.dsk,
            self.dpk,
        );
    }
}

fn case(delegation: Delegation) -> Case {
    Case {
        verifier: example::VERIFIER,
        now: example::NOW,
        epoch: credential::EPOCH,
        nullifier: example::NULLIFIER,
        claims: credential::CLAIMS,
        graph: credential::GRAPH,
        status: credential::STATUS,
        delegation,
        dsk: example::DSK,
        dpk: example::DPK,
    }
}

#[test]
fn an_honest_delegate_is_accepted() {
    case(example::DELEGATION).check();
}

#[test]
fn a_delegation_for_all_is_accepted_everywhere() {
    let mut c = case(example::FOR_ALL);
    c.check();
    c.verifier += 1;
    c.check();
}

#[test]
fn a_delegation_counts_until_its_last_moment() {
    let mut c = case(example::DELEGATION);
    c.now = c.delegation.until;
    c.check();
}

#[test(should_fail_with = "the delegation has ended")]
fn a_delegation_has_an_end() {
    let mut c = case(example::DELEGATION);
    c.now = c.delegation.until + 1;
    c.check();
}

// A time before all others would be in time for every delegation.
#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_negative_time_is_refused() {
    let delegation = example::DELEGATION;
    allows(delegation, delegation.verifier, -1, [[delegation.predicates[0], 0]]);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn an_end_of_65_bits_is_refused() {
    let mut delegation = example::DELEGATION;
    delegation.until = 0x10000000000000000;
    allows(delegation, delegation.verifier, 0, [[delegation.predicates[0], 0]]);
}

#[test(should_fail_with = "the delegation is for another verifier")]
fn another_verifier_is_refused() {
    let mut c = case(example::DELEGATION);
    c.verifier += 1;
    c.check();
}

#[test]
fn a_delegation_for_one_claim_is_accepted_for_it() {
    let mut c = case(example::FOR_AGE);
    c.claims = [c.claims[0]; 4];
    c.check();
}

#[test(should_fail_with = "the delegation does not allow this claim")]
fn a_claim_that_the_holder_did_not_allow_is_refused() {
    // The first claim is allowed, and the others are not.
    case(example::FOR_AGE).check();
}

#[test(should_fail_with = "the delegation does not allow this claim")]
fn the_last_claim_has_to_be_allowed() {
    let mut c = case(example::FOR_AGE);
    c.claims = [c.claims[0], c.claims[0], c.claims[0], c.claims[3]];
    c.check();
}

// What the holder signed. Everything else in these tests holds, also for the changed part.
fn changed(change: fn(Delegation) -> Delegation) {
    let mut c = case(example::DELEGATION);
    c.delegation = change(c.delegation);
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn a_later_end_is_refused() {
    changed(|d| {
        let mut d = d;
        d.until += 1;
        d
    });
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn an_invented_permission_for_all_verifiers_is_refused() {
    changed(|d| {
        let mut d = d;
        d.verifier = 0;
        d
    });
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn an_invented_permission_for_all_claims_is_refused() {
    changed(|d| {
        let mut d = d;
        d.all = true;
        d
    });
}

fn another_predicate(place: u32) {
    let mut c = case(example::FOR_AGE);
    c.claims = [c.claims[0]; 4];
    c.delegation.predicates[place] += 1;
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn the_first_predicate_is_signed() {
    another_predicate(0);
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn the_second_predicate_is_signed() {
    another_predicate(1);
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn the_third_predicate_is_signed() {
    another_predicate(2);
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn the_last_predicate_is_signed() {
    another_predicate(3);
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn a_captured_delegation_does_not_help_another_key() {
    let mut c = case(example::DELEGATION);
    c.dsk = credential::OTHER_HSK;
    c.dpk = credential::OTHER_HPK;
    c.check();
}

#[test(should_fail_with = "holder key mismatch")]
fn a_delegate_without_the_secret_is_refused() {
    let mut c = case(example::DELEGATION);
    c.dsk = credential::OTHER_HSK;
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn only_the_holder_of_the_credential_can_allow_it() {
    let mut c = case(example::DELEGATION);
    c.delegation.holder = credential::OTHER_HPK;
    c.check();
}

// The credential, the period and the number.
#[test(should_fail_with = "claim is not in the graph")]
fn an_allowed_claim_has_to_be_true() {
    let mut c = case(example::DELEGATION);
    c.claims[0][1] += 1;
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn another_credential_is_refused() {
    let mut c = case(example::DELEGATION);
    c.graph = credential::OTHER_GRAPH;
    c.check();
}

#[test(should_fail_with = "nullifier is not that of the credential in this period")]
fn an_invented_number_is_refused() {
    let mut c = case(example::DELEGATION);
    c.nullifier += 1;
    c.check();
}

#[test(should_fail_with = "nullifier is not that of the credential in this period")]
fn the_number_of_another_period_is_refused() {
    let mut c = case(example::DELEGATION);
    c.epoch += 1;
    c.check();
}

#[test(should_fail_with = "nullifier is not that of the credential in this period")]
fn the_number_of_the_holder_is_another_one() {
    let mut c = case(example::DELEGATION);
    c.nullifier = credential::NULLIFIER;
    c.check();
}
