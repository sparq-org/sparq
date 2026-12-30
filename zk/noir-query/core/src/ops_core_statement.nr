//! Public policy checks and the explicit supplied-cell dataset stand-in.

use crate::table::TermCell;
use compose::hashes::h2;

global CREDENTIAL_DOMAIN: Field = 0x4e5143454c4c31;
global DATASET_DOMAIN: [u8; 16] = [78,81,47,83,85,80,80,76,73,69,68,47,86,49,0,0];

fn absorb_cell(mut state: Field, cell: TermCell) -> Field {
    for word in [cell.bound as Field, cell.kind as Field, cell.enc, cell.key_class as Field,
        cell.key, cell.dt, cell.lang, cell.scope as Field] { state = h2(state, word); }
    state
}

/// STAND-IN: suite integration replaces the private credential message derivation.
/// The presentation salt and all credential cells remain private.
pub fn check_dataset<let C: u32, let N: u32>(
    credentials: [[[TermCell; 4]; N]; C], counts: [u32; C], credential_count: u32,
    presentation_salt: [u8; 32], input_commitment: [u8; 32], signature_mode: u8,
) {
    assert(signature_mode == 0, "supplied-cell signature mode");
    let mut bytes: [u8; 48 + C * 32] = [0; 48 + C * 32];
    for i in 0..16 { bytes[i] = DATASET_DOMAIN[i]; }
    for i in 0..32 { bytes[16 + i] = presentation_salt[i]; }
    for c in 0..C {
        let mut message = h2(CREDENTIAL_DOMAIN, counts[c] as Field);
        for q in 0..N { if q < counts[c] {
            for p in 0..4 { message = absorb_cell(message, credentials[c][q][p]); }
        } }
        let encoded: [u8; 32] = message.to_be_bytes();
        for i in 0..32 { bytes[48 + c * 32 + i] = if c < credential_count { encoded[i] } else { 0 }; }
    }
    let digest = hash_sha256::sha256_var(bytes, 48 + credential_count * 32);
    assert(digest == input_commitment, "dataset commitment");
}

global SUITE_DATASET_DOMAIN: [u8; 16] = [78,81,47,83,85,73,84,69,47,86,49,0,0,0,0,0];

// CIRC-26 C5 applies to both signature modes. The commitment still uses
// the ordered message words. No extra public inputs are required.
pub fn check_suite_dataset<let C: u32>(
    messages: [Field; C], issuers: [Field; C], contents: [[Field; 2]; C],
    count: u32, salt: [u8; 32], commitment: [u8; 32],
) {
    check_slots(messages, issuers, contents, count);
    let digest = dataset_digest(messages, count, salt);
    for i in 0..8 { assert(digest[i] as Field == be_word(commitment, 4 * i), "suite dataset commitment"); }
}

/// The same checks for a plan with the Poseidon2 commitment.
pub fn check_suite_dataset_poseidon2<let C: u32>(
    messages: [Field; C], issuers: [Field; C], contents: [[Field; 2]; C],
    count: u32, salt: [u8; 32], commitment: [u8; 32],
) {
    check_slots(messages, issuers, contents, count);
    // The canonical halves leave one encoding of the digest.
    let (low, high) = std::field::bn254::decompose(poseidon2_digest(messages, count, salt));
    assert(high == be_half(commitment, 0), "suite dataset commitment");
    assert(low == be_half(commitment, 16), "suite dataset commitment");
}

fn check_slots<let C: u32>(messages: [Field; C], issuers: [Field; C], contents: [[Field; 2]; C], count: u32) {
    assert(count <= C, "credential count");
    for c in 0..C {
        assert((c < count) | (messages[c] == 0), "message padding");
        // Occupied slots form a prefix in holder order.
        for earlier in 0..c {
            assert((c >= count) | (issuers[earlier] != issuers[c]) | (contents[earlier] != contents[c]),
                "duplicate credential content");
        }
    }
}

// "NQP2DSET", the first word of the Poseidon2 commitment.
global POSEIDON2_DATASET_DOMAIN: Field = 0x4e51503244534554;

// Poseidon2 of the domain, the salt in the field and count messages. The
// caller has checked that count is at most C and that every later message is
// zero. The sponge fills a partial block with zeros too, and its length is in
// the state from the start. So the digest is the state after the last block
// that the length needs.
fn poseidon2_digest<let C: u32>(messages: [Field; C], count: u32, salt: [u8; 32]) -> Field {
    let mut words = [0; C + 4];
    words[0] = POSEIDON2_DATASET_DOMAIN;
    words[1] = be_half(salt, 0) * 0x100000000000000000000000000000000 + be_half(salt, 16);
    for c in 0..C { words[2 + c] = messages[c]; }
    let mut state = [0, 0, 0, (count as Field + 2) * 0x10000000000000000];
    let mut digest = 0;
    for block in 0..(C + 4) / 3 {
        for i in 0..3 { state[i] += words[3 * block + i]; }
        state = poseidon::poseidon2_permutation(state);
        if count + 1 >= 3 * block { digest = state[0]; }
    }
    digest
}

fn be_half(bytes: [u8; 32], start: u32) -> Field {
    let mut value: Field = 0;
    for i in 0..16 { value = value * 256 + bytes[start + i] as Field; }
    value
}

fn be_word<let N: u32>(bytes: [u8; N], start: u32) -> Field {
    let mut word: Field = 0;
    for i in 0..4 { word = word * 256 + bytes[start + i] as Field; }
    word
}

unconstrained fn word_hint(word: Field) -> u32 { word as u32 }

// SHA-256 of the domain, the salt and count messages. The caller has checked
// that count is at most C and that every later message is zero, so the
// padding of each possible length can be added at its fixed place.
fn dataset_digest<let C: u32>(messages: [Field; C], count: u32, salt: [u8; 32]) -> [u32; 8] {
    let mut words = [[0 as Field; 16]; (C * 32 + 120) / 64];
    for i in 0..4 { words[0][i] = be_word(SUITE_DATASET_DOMAIN, 4 * i); }
    for i in 0..8 { words[0][4 + i] = be_word(salt, 4 * i); }
    for c in 0..C {
        let encoded: [u8; 32] = messages[c].to_be_bytes();
        for i in 0..8 {
            let at = 12 + 8 * c + i;
            words[at / 16][at % 16] = be_word(encoded, 4 * i);
        }
    }
    let mut last = [false; (C * 32 + 120) / 64];
    for c in 0..C + 1 {
        let chosen = count == c;
        let at = 12 + 8 * c;
        let block = (c * 32 + 56) / 64;
        words[at / 16][at % 16] = words[at / 16][at % 16] + chosen as Field * 0x80000000;
        words[block][15] = words[block][15] + chosen as Field * (8 * (48 + 32 * c)) as Field;
        last[block] = last[block] | chosen;
    }
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut digest = state;
    for block in 0..(C * 32 + 120) / 64 {
        let mut input: [u32; 16] = [0; 16];
        for i in 0..16 {
            // Safety: the word's type bounds it and the sum fixes its value.
            input[i] = unsafe { word_hint(words[block][i]) };
            assert(input[i] as Field == words[block][i], "suite dataset word");
        }
        state = std::hash::sha256_compression(input, state);
        if last[block] { digest = state; }
    }
    digest
}

#[test]
fn dataset_digest_matches_the_byte_hash() {
    dataset_digests::<1>();
    dataset_digests::<2>();
    dataset_digests::<3>();
    dataset_digests::<4>();
    dataset_digests::<5>();
}

fn dataset_digests<let C: u32>() {
    let mut salt: [u8; 32] = [0; 32];
    for i in 0..32 { salt[i] = (i * 37 + 200) as u8; }
    for count in 0..C + 1 {
        let mut messages = [0; C];
        let mut bytes: [u8; 48 + C * 32] = [0; 48 + C * 32];
        for i in 0..16 { bytes[i] = SUITE_DATASET_DOMAIN[i]; }
        for i in 0..32 { bytes[16 + i] = salt[i]; }
        for c in 0..C {
            if c < count {
                messages[c] = -(c as Field * 0x123456789abcdef0123456789abcdef + 1);
                let encoded: [u8; 32] = messages[c].to_be_bytes();
                for i in 0..32 { bytes[48 + c * 32 + i] = encoded[i]; }
            }
        }
        let digest = dataset_digest(messages, count, salt);
        let expected = hash_sha256::sha256_var(bytes, 48 + count * 32);
        for i in 0..8 { assert(digest[i] as Field == be_word(expected, 4 * i)); }
    }
}

/// The public policy is canonical: every word of an absent check is zero.
/// The envelope consumers enforce the checks themselves.
pub fn check_policy(
    holder_required: bool, holder_issuers_present: bool,
    holder_issuer_count: u32, holder_issuers: [Field;4], status_required: bool,
    allow_missing_status: bool, snapshot_root: Field, snapshot_depth: u32,
    validity_required: bool, now: u64, freshness_required: bool, earliest_created: u64,
) {
    assert(holder_issuer_count <= 4, "holder issuer capacity");
    assert(holder_required | !holder_issuers_present, "inactive holder policy");
    assert(holder_issuers_present | (holder_issuer_count == 0), "holder issuer presence");
    assert(!holder_required | !holder_issuers_present | (holder_issuer_count > 0), "empty holder issuer list");
    for i in 0..4 {
        if i < holder_issuer_count {
            assert(holder_issuers[i] != 0, "zero holder issuer");
            if i > 0 { assert(crate::term::field_lt(holder_issuers[i-1], holder_issuers[i]), "holder issuer order"); }
        } else { assert(holder_issuers[i] == 0, "holder issuer padding"); }
    }
    assert(status_required | (!allow_missing_status & (snapshot_root == 0) & (snapshot_depth == 0)), "inactive status policy");
    assert(validity_required | (now == 0), "inactive validity policy");
    assert(freshness_required | (earliest_created == 0), "inactive freshness policy");
    assert(now <= 0x7fffffffffffffff, "validity instant range");
    assert(earliest_created <= 0x7fffffffffffffff, "freshness instant range");
}
#[test]
fn policy_accepts_every_check_and_wide_times() {
    check_policy(true, true, 2, [3,5,0,0], true, true, 7, 3, true, 0x100000000, true, 0x100000001);
}
#[test]
fn policy_time_upper_bound_is_inclusive() {
    check_policy(false,false,0,[0;4],false,false,0,0,true,0x7fffffffffffffff,true,0x7fffffffffffffff);
}
#[test(should_fail_with = "validity instant range")]
fn envelope_validity_instant_above_range() {
    check_policy(false,false,0,[0;4],false,false,0,0,true,
        0x8000000000000000,false,0);
}
#[test(should_fail_with = "freshness instant range")]
fn envelope_freshness_instant_above_range() {
    check_policy(false,false,0,[0;4],false,false,0,0,false,0,true,
        0x8000000000000000);
}
#[test]
fn policy_accepts_no_checks() { check_policy(false,false,0,[0;4],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "inactive holder policy")]
fn envelope_inactive_holder() { check_policy(false,true,1,[3,0,0,0],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "holder issuer presence")]
fn envelope_issuer_presence() { check_policy(true,false,1,[3,0,0,0],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "holder issuer capacity")]
fn envelope_issuer_capacity() { check_policy(true,true,5,[3,5,7,9],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "zero holder issuer")]
fn envelope_zero_issuer() { check_policy(true,true,1,[0;4],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "holder issuer padding")]
fn envelope_issuer_padding() { check_policy(true,true,1,[3,5,0,0],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "holder issuer order")]
fn envelope_issuer_order() { check_policy(true,true,2,[5,3,0,0],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "holder issuer order")]
fn envelope_issuer_unique() { check_policy(true,true,2,[3,3,0,0],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "inactive status policy")]
fn envelope_inactive_status() { check_policy(false,false,0,[0;4],false,true,0,0,false,0,false,0); }
#[test(should_fail_with = "inactive status policy")]
fn envelope_inactive_snapshot_root() { check_policy(false,false,0,[0;4],false,false,7,0,false,0,false,0); }
#[test(should_fail_with = "inactive status policy")]
fn envelope_inactive_snapshot_depth() { check_policy(false,false,0,[0;4],false,false,0,3,false,0,false,0); }
#[test(should_fail_with = "inactive validity policy")]
fn envelope_inactive_time() { check_policy(false,false,0,[0;4],false,false,0,0,false,1,false,0); }
#[test(should_fail_with = "inactive freshness policy")]
fn envelope_inactive_freshness() { check_policy(false,false,0,[0;4],false,false,0,0,false,0,false,1); }

#[test(should_fail_with = "duplicate credential content")]
fn suite_dataset_rejects_nonadjacent_reissuance() {
    check_suite_dataset([9, 3, 8, 0], [1, 2, 1, 0], [[5,0], [6,0], [5,0], [0,0]], 3, [0; 32], [0; 32]);
}
#[test]
fn suite_dataset_accepts_different_issuer_or_content_and_ignores_padding() {
    let messages: [Field; 5] = [9, 3, 8, 0, 0];
    let mut bytes = [0; 208];
    for i in 0..16 { bytes[i] = SUITE_DATASET_DOMAIN[i]; }
    for i in 0..3 { bytes[79 + 32 * i] = messages[i] as u8; }
    let commitment = hash_sha256::sha256_var(bytes, 144);
    check_suite_dataset(messages, [1, 2, 1, 0, 0], [[5,0], [5,0], [6,0], [0,0], [0,0]], 3, [0; 32], commitment);
    check_suite_dataset(messages, [1, 2, 1, 0, 0], [[5,0], [5,0], [5,1], [0,0], [0,0]], 3, [0; 32], commitment);
}
#[test]
fn suite_dataset_empty_vector_matches_the_host() {
    check_suite_dataset([0],[0],[[0;2]],0,[0;32],[221,90,92,201,14,84,121,10,133,160,143,37,218,1,88,150,180,168,181,120,184,67,40,113,173,128,217,66,12,56,36,177]);
}
#[test(should_fail_with = "message padding")]
fn suite_dataset_message_padding_is_canonical() {
    check_suite_dataset([1],[0],[[0;2]],0,[0;32],[221,90,92,201,14,84,121,10,133,160,143,37,218,1,88,150,180,168,181,120,184,67,40,113,173,128,217,66,12,56,36,177]);
}
#[test(should_fail_with = "suite dataset commitment")]
fn suite_dataset_commitment_is_bound() { check_suite_dataset([0],[0],[[0;2]],0,[0;32],[0;32]); }
#[test]
fn poseidon2_digest_matches_the_library() {
    poseidon2_digests::<1>();
    poseidon2_digests::<2>();
    poseidon2_digests::<3>();
    poseidon2_digests::<4>();
    poseidon2_digests::<5>();
}
fn poseidon2_digests<let C: u32>() {
    let salt = [255; 32];
    for count in 0..C + 1 {
        let mut messages = [0; C];
        let mut words = [0; C + 2];
        words[0] = POSEIDON2_DATASET_DOMAIN;
        for _ in 0..32 { words[1] = words[1] * 256 + 255; }
        for c in 0..C { if c < count {
            messages[c] = -(c as Field * 0x123456789abcdef0123456789abcdef + 1);
            words[2 + c] = messages[c];
        } }
        let expected = poseidon::poseidon2::Poseidon2::hash(words, count + 2);
        assert(poseidon2_digest(messages, count, salt) == expected);
        check_suite_dataset_poseidon2(messages, [1; C], messages.map(|m: Field| [m, 0]), count, salt,
            expected.to_be_bytes());
    }
}
// The digest of no credentials with a salt of zeros.
global EMPTY_POSEIDON2: [u8; 32] = [26,212,10,19,120,193,158,171,171,21,48,40,152,199,128,185,243,81,152,59,108,72,115,22,21,207,139,252,151,112,202,48];
#[test]
fn suite_dataset_poseidon2_vectors_match_the_host() {
    check_suite_dataset_poseidon2([0],[0],[[0;2]],0,[0;32],EMPTY_POSEIDON2);
    check_suite_dataset_poseidon2([9,3,0,0],[1,2,0,0],[[5,0],[5,0],[0,0],[0,0]],2,[200;32],[39,188,19,243,92,151,183,164,141,90,183,77,23,78,30,215,31,189,130,85,234,160,135,140,74,233,108,160,194,246,199,234]);
}
#[test(should_fail_with = "suite dataset commitment")]
fn suite_dataset_poseidon2_commitment_is_bound() { check_suite_dataset_poseidon2([0],[0],[[0;2]],0,[1;32],EMPTY_POSEIDON2); }
// The same number with the modulus on top also fits in 32 bytes.
#[test(should_fail_with = "suite dataset commitment")]
fn suite_dataset_poseidon2_encoding_is_canonical() {
    check_suite_dataset_poseidon2([0],[0],[[0;2]],0,[0;32],[75,56,88,134,89,243,62,213,99,101,117,223,26,72,217,23,27,133,128,131,230,1,227,167,89,177,129,144,135,112,202,49]);
}
#[test(should_fail_with = "message padding")]
fn suite_dataset_poseidon2_message_padding_is_canonical() { check_suite_dataset_poseidon2([1],[0],[[0;2]],0,[0;32],EMPTY_POSEIDON2); }
#[test(should_fail_with = "duplicate credential content")]
fn suite_dataset_poseidon2_rejects_a_repeated_credential() {
    check_suite_dataset_poseidon2([9,3],[1,1],[[5,0],[5,0]],2,[0;32],[0;32]);
}
#[test(should_fail_with = "credential count")]
fn suite_dataset_poseidon2_count_is_bounded() { check_suite_dataset_poseidon2([9],[1],[[5,0]],2,[0;32],[0;32]); }
#[test]
fn absent_holder_scope_is_accepted() { check_policy(true,false,0,[0;4],false,false,0,0,false,0,false,0); }
#[test(should_fail_with="empty holder issuer list")]
fn explicit_empty_holder_scope_is_refused() {
    check_policy(true,true,0,[0;4],false,false,0,0,false,0,false,0);
}
