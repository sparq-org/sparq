//! Opt-in post-quantum suite members.
//!
//! Same quads, salted tree, metadata and envelope policy as the Baby Jubjub
//! member; the issuer signature and the holder key differ.
//!   * `lms-poseidon2-merkle-2026` (in-circuit): the stateful hash-based
//!     (LMS-shaped) signature of `compose::hbs` is verified in the circuit
//!     over the signed message, in hidden signature mode; message, key and
//!     signature stay private.
//!   * `mldsa44-poseidon2-merkle-2026` (out-of-circuit): the issuer signs the
//!     same message with ML-DSA-44; the circuit releases the message and the
//!     key encoding as public inputs (revealed signature mode) and the
//!     verifier checks the signature natively. The released message and key
//!     recur across presentations of one credential, so they are linkable.
//!   * holder binding (both): a hash-preimage key. The issuer signs
//!     `holder_hash_key(hsk)` into the credential as a Multikey; the holder
//!     proves knowledge of `hsk` in this proof, whose public inputs carry the
//!     request digest.
//! The default member's functions and keys are untouched; this module is
//! reached only from code generated for a plan that selects one of these
//! members. Research grade and externally unaudited.
use std::collections::bounded_vec::BoundedVec;
use compose::hashes::h3;
use compose::hbs::{HbsPublicKey, SuiteSignature, suite_verify};
use compose::holder::holder_preimage_pok;
use crate::envelope::{Membership, PublicPolicy, check_credential, confidence_predicate, contains, required_property, set_merkle_root, trust_leaf};
use crate::ops_core_envelope::{CredentialEvidence, select_policy, status_evidence};
use crate::ops_core_profile::{BoundedQuadOpening, QuadOpening, ResourceOpening};
use crate::suite_entry::BoundedTermOpening;
use crate::suite_metadata::OpenedCredential;
use crate::term::{TermCell, same_term};
use crate::suite_constants::{HBS_SUITE_ID, MLDSA_SUITE_ID};
/// Unsigned varints of the private-use multicodecs 0x300002 and 0x300004.
fn issuer_prefix() -> [u8; 4] { [0x82, 0x80, 0xc0, 0x01] }
fn mldsa_prefix() -> [u8; 4] { [0x84, 0x80, 0xc0, 0x01] }


pub struct HbsCredentialProof<let N: u32> {
    pub salt: Field, pub salts: [Field; N], pub config: [u128; 2],
    pub created: BoundedTermOpening<32, 41, 1>,
    pub method: ResourceOpening<128>,
    pub pk: HbsPublicKey, pub sig: SuiteSignature,
    pub issuer_index: Field, pub issuer_siblings: [Field; 4],
}

/// Out-of-circuit member: `key` is the field digest of the ML-DSA-44 public key.
pub struct MlDsaCredentialProof<let N: u32> {
    pub salt: Field, pub salts: [Field; N], pub config: [u128; 2],
    pub created: BoundedTermOpening<32, 41, 1>,
    pub method: ResourceOpening<128>,
    pub key: Field,
    pub issuer_index: Field, pub issuer_siblings: [Field; 4],
}

/// Per holder-evidence slot: the attested hash key and its private preimage.
pub struct HashHolderEvidence {
    pub present: bool,
    pub key: Field,
    pub secret: Field,
}

fn hex_digit(nibble: u8) -> u8 { if nibble < 10 { 48 + nibble } else { 87 + nibble } }

/// Lower-case base16 Multibase string literal; key class as the Baby Jubjub Multikey.
fn multikey_text<let B: u32, let T: u32>(binary: [u8; B]) -> TermCell {
    std::static_assert(T == 2 * B + 1, "multikey length");
    let mut lexical: [u8; T] = [0; T];
    lexical[0] = 102;
    for i in 0..B {
        lexical[2 * i + 1] = hex_digit(binary[i] / 16);
        lexical[2 * i + 2] = hex_digit(binary[i] % 16);
    }
    let mut key: [u8; 31] = [0; 31];
    key[0] = crate::suite_constants::CLASS_STRING_PREFIX;
    for i in 0..30 { key[i + 1] = lexical[i]; }
    crate::term::open_term(3, BoundedVec::<u8, T>::from_array(lexical),
        BoundedVec::<u8, 64>::from_array("http://www.w3.org/2001/XMLSchema#string".as_bytes()),
        BoundedVec::<u8, 1>::new(), key, 0)
}

/// Issuer key Multikey: varint(0x300002) || identifier (32 bytes) || root.
pub fn issuer_key_cell(pk: HbsPublicKey) -> TermCell {
    let mut binary: [u8; 68] = [0; 68];
    let prefix = issuer_prefix();
    for i in 0..4 { binary[i] = prefix[i]; }
    let id = (pk.id as Field).to_be_bytes::<32>();
    let root = pk.root.to_be_bytes::<32>();
    for i in 0..32 { binary[i + 4] = id[i]; binary[i + 36] = root[i]; }
    multikey_text::<68, 137>(binary)
}

fn short_key_cell(prefix: [u8; 4], key: Field) -> TermCell {
    let mut binary: [u8; 36] = [0; 36];
    for i in 0..4 { binary[i] = prefix[i]; }
    let bytes = key.to_be_bytes::<32>();
    for i in 0..32 { binary[i + 4] = bytes[i]; }
    multikey_text::<36, 73>(binary)
}

/// Holder hash-key literal: `f` + hex(hash key, 32 bytes), 65 bytes.
pub fn holder_key_cell(key: Field) -> TermCell { multikey_text::<32, 65>(key.to_be_bytes::<32>()) }

/// ML-DSA-44 key-digest Multikey: varint(0x300004) || key digest (32 bytes).
pub fn mldsa_key_cell(key: Field) -> TermCell { short_key_cell(mldsa_prefix(), key) }

/// Trust-set key word, mirrored by `sparq_merkle_suite::hbs::key_word`.
pub fn key_word(pk: HbsPublicKey) -> Field { h3(HBS_SUITE_ID, pk.id as Field, pk.root) }

/// Trust-set key word, mirrored by `sparq_merkle_suite::mldsa::key_word`.
pub fn mldsa_key_word(key: Field) -> Field { h3(MLDSA_SUITE_ID, key, 0) }

fn same_key(cell: TermCell, expected: TermCell) -> bool {
    same_term(cell, expected) & (cell.enc() == expected.enc())
}

/// Complete opening plus the in-circuit hash-based signature check.
pub fn authenticate<let N: u32, let R: u32, let L: u32, let M: u32, let D: u32, let G: u32>(
    credentials: [BoundedQuadOpening<R, L, D, G>; N], proof: HbsCredentialProof<N>,
    count: u32, quad_bound: u32, credential_index: u32, mode: u8,
    revealed_message: Field, revealed_key: Field,
) -> OpenedCredential<N> {
    assert(mode == 1, "hash-based suite signature mode");
    assert((revealed_message == 0) & (revealed_key == 0), "revealed input padding");
    crate::ops_core_suite::check_limits::<N>(count, quad_bound);
    let raw = crate::ops_core_profile::normalize(credentials, count);
    let opened = crate::suite_metadata::open_digest_credential_keyed(raw, proof.salts, proof.salt, count,
        proof.config, proof.created, crate::ops_core_profile::method::<M>(proof.method),
        issuer_key_cell(proof.pk), HBS_SUITE_ID, credential_index);
    suite_verify(proof.pk, proof.sig, opened.message());
    opened
}

/// Complete opening that releases the signed message and key encoding; the
/// verifier checks the ML-DSA-44 signature on that message outside the proof.
pub fn authenticate_released<let N: u32, let R: u32, let L: u32, let M: u32, let D: u32, let G: u32>(
    credentials: [BoundedQuadOpening<R, L, D, G>; N], proof: MlDsaCredentialProof<N>,
    count: u32, quad_bound: u32, credential_index: u32, mode: u8,
    revealed_message: Field, revealed_key: Field,
) -> OpenedCredential<N> {
    assert(mode == 0, "ML-DSA suite signature mode");
    crate::ops_core_suite::check_limits::<N>(count, quad_bound);
    let raw = crate::ops_core_profile::normalize(credentials, count);
    let opened = crate::suite_metadata::open_digest_credential_keyed(raw, proof.salts, proof.salt, count,
        proof.config, proof.created, crate::ops_core_profile::method::<M>(proof.method),
        mldsa_key_cell(proof.key), MLDSA_SUITE_ID, credential_index);
    assert(opened.message() == revealed_message, "revealed credential message");
    assert(opened.verification_key().enc() == revealed_key, "revealed credential key");
    opened
}

/// Signed issuer, method and key must be a member of the public trust set.
pub fn check_issuer<let N: u32, let K: u32>(c: OpenedCredential<N>, issuer_root: Field,
    issuer_depth: u32, key_cell: TermCell, key_word: Field, membership: Membership<K>) -> TermCell {
    check_credential(c);
    let issuer = required_property(c, c.credential_subject(), crate::term::iri_issuer());
    let method = c.verification_method();
    assert((issuer.kind() == 1) & method.bound() & (method.kind() == 1), "issuer identity kind");
    assert(same_key(c.verification_key(), key_cell), "verification key opening differs");
    assert(set_merkle_root(trust_leaf(issuer, method, key_word), membership, issuer_depth) == issuer_root,
        "issuer authorization set");
    issuer
}

/// The credential subject's confirmation key must be the attested hash key.
pub fn check_holder_key<let N: u32>(c: OpenedCredential<N>, key: Field) {
    check_credential(c);
    let subject = required_property(c, c.credential_subject(), crate::term::iri_subject());
    assert(subject.kind() != 3, "subject node kind");
    let node = required_property(c, subject, confidence_predicate());
    assert(node.kind() != 3, "key node kind");
    assert(contains(c, node, crate::term::iri_rdf_type(), crate::term::iri_multikey()), "holder key type");
    let attested = required_property(c, node, crate::term::iri_public_key());
    assert(same_key(attested, holder_key_cell(key)), "holder key opening differs");
}

/// One preimage proof per distinct required key; unused slots are zero.
pub fn check_selected_holders<let H: u32, let C: u32>(used: [bool; C], evidence: [HashHolderEvidence; C]) {
    assert(H <= 1, "envelope feature selection");
    for i in 0..C {
        let e = evidence[i];
        if (H == 1) & used[i] {
            assert(e.present, "holder evidence coverage");
            for j in 0..i {
                assert(!used[j] | (evidence[j].key != e.key), "duplicate holder key");
            }
            holder_preimage_pok(e.key, e.secret);
        } else {
            assert(!used[i] & !e.present & (e.key == 0) & (e.secret == 0), "holder evidence padding");
        }
    }
}

fn check_inactive_quads<let N: u32, let R: u32, let L: u32, let D: u32, let G: u32>(credentials: [BoundedQuadOpening<R, L, D, G>; N],
    created: BoundedTermOpening<32, 41, 1>, method: ResourceOpening<128>, count: u32, credential_index: u32) {
    assert(count == 0, "credential padding count");
    assert(credential_index < 0xffffffff, "credential scope capacity");
    let quads = crate::suite_entry::open_credential_digest_quads(crate::ops_core_profile::normalize(credentials, 0), credential_index + 1);
    for n in 0..N { for p in 0..4 { quads[n][p].assert_padding(); } }
    crate::suite_entry::open_bounded_cell(created, 0).assert_padding();
    crate::suite_entry::open_bounded_cell(crate::ops_core_profile::optional_resource(method), 0).assert_padding();
}

/// Envelope consumers after a member-specific opening; as in `ops_core_envelope`.
fn consume<let N: u32, let R: u32, let L: u32, let C: u32, let H: u32, let S: u32, let V: u32, let F: u32, let D: u32, let G: u32>(
    c: OpenedCredential<N>, raw: [BoundedQuadOpening<R, L, D, G>; N], credential_index: u32, digest: [u8; 32],
    policy: PublicPolicy, key_cell: TermCell, key_word: Field, membership: Membership<4>,
    evidence: CredentialEvidence<N>, holders: [HashHolderEvidence; C],
) -> (crate::ops_core_suite::OpenedCredential<N>, TermCell, [bool; C]) {
    let mut used = [false; C];
    let issuer = check_issuer(c, policy.issuer_root, policy.issuer_depth, key_cell, key_word, membership);
    if (H == 1) & crate::envelope::holder_applies(issuer, policy) {
        assert(evidence.holder_slot < C, "holder evidence slot");
        check_holder_key(c, holders[evidence.holder_slot].key);
        used[evidence.holder_slot] = true;
    }
    if (S == 1) & policy.status_required {
        crate::envelope::check_status_slots(c, policy.snapshot_root, policy.snapshot_depth,
            policy.allow_missing_status, status_evidence(c, evidence.status));
    }
    if (V == 1) & policy.validity_required {
        crate::envelope::check_validity(c, policy.now, crate::envelope::ValidityOpening {
            from: BoundedVec::from_parts_unchecked(evidence.validity.from, evidence.validity.from_len),
            until: BoundedVec::from_parts_unchecked(evidence.validity.until, evidence.validity.until_len) });
    }
    if F == 1 { crate::envelope::check_freshness(c, policy.freshness_required, policy.earliest_created); }
    (crate::ops_core_suite::from_authenticated_profile::<N, R, L, 0, D, G>(c, raw, credential_index, digest), issuer, used)
}

/// In-circuit member: the counterpart of `ops_core_envelope::open_slot_selected`.
pub fn open_slot_selected<let N: u32, let R: u32, let L: u32, let M: u32, let C: u32,
    let H: u32, let S: u32, let V: u32, let F: u32, let D: u32, let G: u32>(
    raw: [BoundedQuadOpening<R, L, D, G>; N], proof: HbsCredentialProof<N>,
    count: u32, active: bool, quad_bound: u32, credential_index: u32,
    digest: [u8; 32], mode: u8, revealed_message: Field, revealed_key: Field,
    policy: PublicPolicy, evidence: CredentialEvidence<N>, holders: [HashHolderEvidence; C],
) -> (crate::ops_core_suite::OpenedCredential<N>, TermCell, [bool; C]) {
    let policy = select_policy::<H, S, V, F>(policy);
    crate::ops_core_suite::check_limits::<N>(count, quad_bound);
    let mut result = (crate::ops_core_suite::empty_view::<N>(), crate::term::padding(), [false; C]);
    if active {
        let c = authenticate::<N, R, L, M, D, G>(raw, proof, count, quad_bound, credential_index, mode,
            revealed_message, revealed_key);
        result = consume::<N, R, L, C, H, S, V, F, D, G>(c, raw, credential_index, digest, policy,
            issuer_key_cell(proof.pk), key_word(proof.pk),
            Membership { index: proof.issuer_index, siblings: proof.issuer_siblings }, evidence, holders);
    } else {
        assert(mode == 1, "hash-based suite signature mode");
        assert((revealed_message == 0) & (revealed_key == 0), "revealed input padding");
        check_inactive_quads(raw, proof.created, proof.method, count, credential_index);
        assert((proof.salt == 0) & (proof.salts == [0; N]) & (proof.config == [0; 2]), "credential proof padding");
        assert((proof.pk.id == 0) & (proof.pk.root == 0) & (proof.sig.q == 0) & (proof.sig.c == 0)
            & (proof.sig.y == [0; compose::hbs::SUITE_CHAINS]) & (proof.sig.path == [0; compose::hbs::SUITE_HEIGHT])
            & (proof.issuer_index == 0) & (proof.issuer_siblings == [0; 4]), "credential signature padding");
    }
    result
}

/// Out-of-circuit member: the same envelope with a released message and key.
pub fn open_released_slot_selected<let N: u32, let R: u32, let L: u32, let M: u32, let C: u32,
    let H: u32, let S: u32, let V: u32, let F: u32, let D: u32, let G: u32>(
    raw: [BoundedQuadOpening<R, L, D, G>; N], proof: MlDsaCredentialProof<N>,
    count: u32, active: bool, quad_bound: u32, credential_index: u32,
    digest: [u8; 32], mode: u8, revealed_message: Field, revealed_key: Field,
    policy: PublicPolicy, evidence: CredentialEvidence<N>, holders: [HashHolderEvidence; C],
) -> (crate::ops_core_suite::OpenedCredential<N>, TermCell, [bool; C]) {
    let policy = select_policy::<H, S, V, F>(policy);
    crate::ops_core_suite::check_limits::<N>(count, quad_bound);
    let mut result = (crate::ops_core_suite::empty_view::<N>(), crate::term::padding(), [false; C]);
    if active {
        let c = authenticate_released::<N, R, L, M, D, G>(raw, proof, count, quad_bound, credential_index, mode,
            revealed_message, revealed_key);
        result = consume::<N, R, L, C, H, S, V, F, D, G>(c, raw, credential_index, digest, policy,
            mldsa_key_cell(proof.key), mldsa_key_word(proof.key),
            Membership { index: proof.issuer_index, siblings: proof.issuer_siblings }, evidence, holders);
    } else {
        assert(mode == 0, "ML-DSA suite signature mode");
        assert((revealed_message == 0) & (revealed_key == 0), "revealed input padding");
        check_inactive_quads(raw, proof.created, proof.method, count, credential_index);
        assert((proof.salt == 0) & (proof.salts == [0; N]) & (proof.config == [0; 2])
            & (proof.key == 0) & (proof.issuer_index == 0) & (proof.issuer_siblings == [0; 4]), "credential proof padding");
    }
    result
}

#[test]
fn multikeys_have_the_member_lengths() {
    let pk = HbsPublicKey { id: 1, root: 2 };
    assert(issuer_key_cell(pk).kind() == 3);
    assert(!same_term(issuer_key_cell(pk), issuer_key_cell(HbsPublicKey { id: 1, root: 3 })));
    assert(!same_term(holder_key_cell(1), holder_key_cell(2)));
}
#[test(should_fail_with = "hash-based suite signature mode")]
fn revealed_mode_is_refused() {
    let raw: [QuadOpening<4, 32>; 1] = std::mem::zeroed();
    let _c = authenticate::<1, 4, 32, 128, 41, 1>(raw, std::mem::zeroed(), 1, 1, 0, 0, 0, 0);
}
#[test(should_fail_with = "ML-DSA suite signature mode")]
fn hidden_mode_is_refused_for_the_released_member() {
    let raw: [QuadOpening<4, 32>; 1] = std::mem::zeroed();
    let _c = authenticate_released::<1, 4, 32, 128, 41, 1>(raw, std::mem::zeroed(), 1, 1, 0, 1, 0, 0);
}
#[test]
fn member_key_cells_differ() {
    assert(!same_term(mldsa_key_cell(1), holder_key_cell(1)));
    assert(mldsa_key_word(1) != key_word(HbsPublicKey { id: 1, root: 0 }));
}
#[test(should_fail_with = "holder evidence padding")]
fn unused_holder_slots_are_zero() {
    check_selected_holders::<1, 2>([true, false], [
        HashHolderEvidence { present: true, key: compose::holder::holder_hash_key(5), secret: 5 },
        HashHolderEvidence { present: false, key: 1, secret: 0 }]);
}
#[test(should_fail_with = "holder hash key mismatch")]
fn holder_needs_the_preimage() {
    check_selected_holders::<1, 1>([true], [HashHolderEvidence { present: true, key: compose::holder::holder_hash_key(5), secret: 6 }]);
}
#[test(should_fail_with = "duplicate holder key")]
fn holder_keys_are_distinct() {
    let k = compose::holder::holder_hash_key(5);
    check_selected_holders::<1, 2>([true, true], [
        HashHolderEvidence { present: true, key: k, secret: 5 }, HashHolderEvidence { present: true, key: k, secret: 5 }]);
}
#[test]
fn holders_accept_distinct_preimages() {
    check_selected_holders::<1, 2>([true, true], [
        HashHolderEvidence { present: true, key: compose::holder::holder_hash_key(5), secret: 5 },
        HashHolderEvidence { present: true, key: compose::holder::holder_hash_key(6), secret: 6 }]);
}
