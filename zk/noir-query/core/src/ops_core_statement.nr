//! Public statement binding and the explicit supplied-cell dataset stand-in.

use crate::table::{TermCell, Table};
use compose::hashes::h2;

global STATEMENT_DOMAIN: Field = 0x4e5153544d5431;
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

fn prefix<let P: u32, let I: u32>(
    request_digest: [u8; 32], input_commitment: [u8; 32], signature_mode: u8,
    bounds: [u32; 3], parameters: [TermCell; P], indices: [u32; I],
) -> Field {
    let mut state = STATEMENT_DOMAIN;
    for byte in request_digest { state = h2(state, byte as Field); }
    for byte in input_commitment { state = h2(state, byte as Field); }
    state = h2(state, signature_mode as Field);
    for bound in bounds { state = h2(state, bound as Field); }
    for parameter in parameters { state = absorb_cell(state, parameter); }
    for index in indices { state = h2(state, index as Field); }
    state
}

pub fn bind_select<let P: u32, let I: u32, let R: u32, let V: u32>(
    request_digest: [u8; 32], input_commitment: [u8; 32], signature_mode: u8,
    bounds: [u32; 3], parameters: [TermCell; P], indices: [u32; I],
    result: Table<R, V>, statement_binding: Field,
) {
    let mut state = prefix(request_digest, input_commitment, signature_mode, bounds, parameters, indices);
    for row in result.rows { for cell in row { state = absorb_cell(state, cell); } }
    state = h2(state, result.len as Field);
    assert(state == statement_binding, "statement binding");
}

pub fn bind_ask<let P: u32, let I: u32>(
    request_digest: [u8; 32], input_commitment: [u8; 32], signature_mode: u8,
    bounds: [u32; 3], parameters: [TermCell; P], indices: [u32; I],
    result: bool, statement_binding: Field,
) {
    let state = h2(prefix(request_digest, input_commitment, signature_mode, bounds, parameters, indices), result as Field);
    assert(state == statement_binding, "statement binding");
}

global SUITE_DATASET_DOMAIN: [u8; 16] = [78,81,47,83,85,73,84,69,47,86,49,0,0,0,0,0];

// CIRC-26 C5 applies to both signature modes. The commitment still uses
// the ordered message words. No extra public inputs are required.
pub fn check_suite_dataset<let C: u32>(
    messages: [Field; C], issuers: [Field; C], contents: [[Field; 2]; C],
    count: u32, salt: [u8; 32], commitment: [u8; 32],
) {
    assert(count <= C, "credential count");
    for c in 0..C {
        assert((c < count) | (messages[c] == 0), "message padding");
        // Occupied slots form a prefix in holder order.
        for earlier in 0..c {
            assert((c >= count) | (issuers[earlier] != issuers[c]) | (contents[earlier] != contents[c]),
                "duplicate credential content");
        }
    }
    let digest = dataset_digest(messages, count, salt);
    for i in 0..8 { assert(digest[i] as Field == be_word(commitment, 4 * i), "suite dataset commitment"); }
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

/// Canonical policy words. Policy enforcement is supplied by the envelope consumer.
pub fn envelope_words(
    issuer_root: Field, issuer_depth: u32, holder_required: bool, holder_issuers_present: bool,
    holder_issuer_count: u32, holder_issuers: [Field;4], status_required: bool,
    allow_missing_status: bool, snapshot_root: Field, snapshot_depth: u32,
    validity_required: bool, now: u64, freshness_required: bool, earliest_created: u64,
) -> [Field;17] {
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
    [issuer_root, issuer_depth as Field, holder_required as Field, holder_issuers_present as Field,
        holder_issuer_count as Field, holder_issuers[0], holder_issuers[1], holder_issuers[2], holder_issuers[3],
        status_required as Field, allow_missing_status as Field, snapshot_root, snapshot_depth as Field,
        validity_required as Field, now as Field, freshness_required as Field, earliest_created as Field]
}
#[test]
fn envelope_word_order_and_wide_timestamps() {
    assert(envelope_words(9, 4, true, true, 2, [3,5,0,0], true, true, 7, 3, true,
        0x100000000, true, 0x100000001) == [9,4,1,1,2,3,5,0,0,1,1,7,3,1,0x100000000,1,0x100000001]);
}
#[test]
fn envelope_timestamp_upper_bound_is_inclusive() {
    let words = envelope_words(9,4,false,false,0,[0;4],false,false,0,0,true,
        0x7fffffffffffffff,true,0x7fffffffffffffff);
    assert((words[14] == 0x7fffffffffffffff) & (words[16] == 0x7fffffffffffffff));
}
#[test(should_fail_with = "validity instant range")]
fn envelope_validity_instant_above_range() {
    let _ = envelope_words(9,4,false,false,0,[0;4],false,false,0,0,true,
        0x8000000000000000,false,0);
}
#[test(should_fail_with = "freshness instant range")]
fn envelope_freshness_instant_above_range() {
    let _ = envelope_words(9,4,false,false,0,[0;4],false,false,0,0,false,0,true,
        0x8000000000000000);
}
#[test]
fn envelope_inactive_values_are_zero() {
    assert(envelope_words(9,4,false,false,0,[0;4],false,false,0,0,false,0,false,0)
        == [9,4,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]);
}
#[test(should_fail_with = "inactive holder policy")]
fn envelope_inactive_holder() { let _ = envelope_words(9,4,false,true,1,[3,0,0,0],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "holder issuer presence")]
fn envelope_issuer_presence() { let _ = envelope_words(9,4,true,false,1,[3,0,0,0],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "holder issuer capacity")]
fn envelope_issuer_capacity() { let _ = envelope_words(9,4,true,true,5,[3,5,7,9],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "zero holder issuer")]
fn envelope_zero_issuer() { let _ = envelope_words(9,4,true,true,1,[0;4],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "holder issuer padding")]
fn envelope_issuer_padding() { let _ = envelope_words(9,4,true,true,1,[3,5,0,0],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "holder issuer order")]
fn envelope_issuer_order() { let _ = envelope_words(9,4,true,true,2,[5,3,0,0],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "holder issuer order")]
fn envelope_issuer_unique() { let _ = envelope_words(9,4,true,true,2,[3,3,0,0],false,false,0,0,false,0,false,0); }
#[test(should_fail_with = "inactive status policy")]
fn envelope_inactive_status() { let _ = envelope_words(9,4,false,false,0,[0;4],false,true,0,0,false,0,false,0); }
#[test(should_fail_with = "inactive status policy")]
fn envelope_inactive_snapshot_root() { let _ = envelope_words(9,4,false,false,0,[0;4],false,false,7,0,false,0,false,0); }
#[test(should_fail_with = "inactive status policy")]
fn envelope_inactive_snapshot_depth() { let _ = envelope_words(9,4,false,false,0,[0;4],false,false,0,3,false,0,false,0); }
#[test(should_fail_with = "inactive validity policy")]
fn envelope_inactive_time() { let _ = envelope_words(9,4,false,false,0,[0;4],false,false,0,0,false,1,false,0); }
#[test(should_fail_with = "inactive freshness policy")]
fn envelope_inactive_freshness() { let _ = envelope_words(9,4,false,false,0,[0;4],false,false,0,0,false,0,false,1); }
fn issuer_only_envelope(root: Field) -> [Field;17] {
    envelope_words(root,4,false,false,0,[0;4],false,false,0,0,false,0,false,0)
}

pub fn bind_select_authenticated<let C: u32, let P: u32, let I: u32, let R: u32, let V: u32>(
    envelope: [Field;17], credential_quad_bounds: [u32; C], request_digest: [u8; 32], input_commitment: [u8; 32], signature_mode: u8,
    bounds: [u32; 3], parameters: [TermCell; P], indices: [u32; I],
    result: Table<R, V>, statement_binding: Field,
) {
    let state = select_state(request_digest,input_commitment,signature_mode,bounds,parameters,indices,result);
    let state = authenticated_suffix(state,envelope,credential_quad_bounds);
    assert(state == statement_binding, "authenticated statement binding");
}

pub fn bind_ask_authenticated<let C: u32, let P: u32, let I: u32>(
    envelope: [Field;17], credential_quad_bounds: [u32; C], request_digest: [u8; 32], input_commitment: [u8; 32], signature_mode: u8,
    bounds: [u32; 3], parameters: [TermCell; P], indices: [u32; I],
    result: bool, statement_binding: Field,
) {
    let state = h2(prefix(request_digest, input_commitment, signature_mode, bounds, parameters, indices), result as Field);
    let state = authenticated_suffix(state,envelope,credential_quad_bounds);
    assert(state == statement_binding, "authenticated statement binding");
}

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
fn authenticated_ask_vector_matches_the_host() {
    bind_ask_authenticated(issuer_only_envelope(9),[4],[0;32],[0;32],1,[1,4,2],[crate::table::unbound()],[0],true,
        0x24f30c25df1c0fc5b5f48ffa5334cf17f017543a3de15e9efd687707e13ec18d);
}
#[test(should_fail_with = "authenticated statement binding")]
fn authenticated_ask_binds_the_issuer_root() {
    bind_ask_authenticated(issuer_only_envelope(10),[4],[0;32],[0;32],1,[1,4,2],[crate::table::unbound()],[0],true,
        0x24f30c25df1c0fc5b5f48ffa5334cf17f017543a3de15e9efd687707e13ec18d);
}
#[test(should_fail_with = "authenticated statement binding")]
fn authenticated_ask_binds_each_quad_limit() {
    bind_ask_authenticated(issuer_only_envelope(9),[3],[0;32],[0;32],1,[1,4,2],[crate::table::unbound()],[0],true,
        0x24f30c25df1c0fc5b5f48ffa5334cf17f017543a3de15e9efd687707e13ec18d);
}

#[test]
fn authenticated_select_vector_matches_the_host() {
    bind_select_authenticated(issuer_only_envelope(9),[4],[0;32],[0;32],1,[1,4,2],[crate::table::unbound()],[0],crate::table::empty::<2,1>(),
        0x2838f9a4ff1acbd2604d8b50f2ddd4e8073784c67a8c56d8a7368d13a0239b5d);
}
#[test(should_fail_with = "authenticated statement binding")]
fn authenticated_select_binds_the_issuer_root() {
    bind_select_authenticated(issuer_only_envelope(10),[4],[0;32],[0;32],1,[1,4,2],[crate::table::unbound()],[0],crate::table::empty::<2,1>(),
        0x2838f9a4ff1acbd2604d8b50f2ddd4e8073784c67a8c56d8a7368d13a0239b5d);
}
#[test(should_fail_with = "authenticated statement binding")]
fn authenticated_select_binds_each_quad_limit() {
    bind_select_authenticated(issuer_only_envelope(9),[3],[0;32],[0;32],1,[1,4,2],[crate::table::unbound()],[0],crate::table::empty::<2,1>(),
        0x2838f9a4ff1acbd2604d8b50f2ddd4e8073784c67a8c56d8a7368d13a0239b5d);
}

#[test]
fn absent_holder_scope_selects_all_trusted_issuers() {
    let all=envelope_words(9,4,true,false,0,[0;4],false,false,0,0,false,0,false,0);
    assert(all[2] == 1);assert(all[3] == 0);
}
#[test(should_fail_with="empty holder issuer list")]
fn explicit_empty_holder_scope_is_refused() {
    let _none=envelope_words(9,4,true,true,0,[0;4],false,false,0,0,false,0,false,0);
}

pub fn bind_select_authenticated_modes<let C:u32,let P:u32,let I:u32,let R:u32,let V:u32>(
    envelope:[Field;17],credential_quad_bounds:[u32;C],request_digest:[u8;32],input_commitment:[u8;32],signature_mode:u8,
    bounds:[u32;3],parameters:[TermCell;P],indices:[u32;I],result:Table<R,V>,result_digest:[u8;32],
    revealed_count:u32,revealed_messages:[Field;C],revealed_keys:[Field;C],
    revealed_methods:[Field;C],revealed_issuers:[Field;C],statement_binding:Field) {
    let state=select_state(request_digest,input_commitment,signature_mode,bounds,parameters,indices,result);
    let state=digest_suffix(state,result_digest);
    let state=authenticated_suffix(state,envelope,credential_quad_bounds);
    let state=revealed_suffix(state,revealed_count,[revealed_messages,revealed_keys,revealed_methods,revealed_issuers]);
    assert(state==statement_binding,"authenticated statement binding");
}
pub fn bind_ask_authenticated_modes<let C:u32,let P:u32,let I:u32>(
    envelope:[Field;17],credential_quad_bounds:[u32;C],request_digest:[u8;32],input_commitment:[u8;32],signature_mode:u8,
    bounds:[u32;3],parameters:[TermCell;P],indices:[u32;I],result:bool,result_digest:[u8;32],
    revealed_count:u32,revealed_messages:[Field;C],revealed_keys:[Field;C],
    revealed_methods:[Field;C],revealed_issuers:[Field;C],statement_binding:Field) {
    let state=h2(prefix(request_digest,input_commitment,signature_mode,bounds,parameters,indices),result as Field);
    let state=digest_suffix(state,result_digest);
    let state=authenticated_suffix(state,envelope,credential_quad_bounds);
    let state=revealed_suffix(state,revealed_count,[revealed_messages,revealed_keys,revealed_methods,revealed_issuers]);
    assert(state==statement_binding,"authenticated statement binding");
}

fn select_state<let P:u32,let I:u32,let R:u32,let V:u32>(request_digest:[u8;32],input_commitment:[u8;32],signature_mode:u8,
    bounds:[u32;3],parameters:[TermCell;P],indices:[u32;I],result:Table<R,V>) -> Field {
    let mut state=prefix(request_digest,input_commitment,signature_mode,bounds,parameters,indices);
    for row in result.rows {for cell in row {state=absorb_cell(state,cell);}}
    h2(state,result.len as Field)
}
fn authenticated_suffix<let C:u32>(mut state:Field,envelope:[Field;17],credential_quad_bounds:[u32;C]) -> Field {
    for word in envelope {state=h2(state,word);}
    for bound in credential_quad_bounds {state=h2(state,bound as Field);}
    state
}
/// CIRC-25 item 7 ends with the digest bytes of the canonical result. They are
/// bytes by type and enter nothing except the statement binding.
fn digest_suffix(mut state:Field,digest:[u8;32]) -> Field {
    for byte in digest {state=h2(state,byte as Field);}
    state
}
/// CIRC-25 item 10: the count, then the message, key, method and issuer blocks.
fn revealed_suffix<let C:u32>(state:Field,count:u32,blocks:[[Field;C];4]) -> Field {
    let mut state=h2(state,count as Field);
    for block in blocks {for word in block {state=h2(state,word);}}
    state
}

// The words of the host test `revealed_statement_vector_matches_the_circuit_library`:
// two records under one key for two issuers.
global VECTOR_DIGEST: [u8; 32] = [
    0x22, 0x6d, 0xe3, 0xcc, 0xa9, 0x5a, 0xbf, 0x16, 0xa8, 0xab, 0x7e, 0xef, 0x21, 0xe5, 0x99, 0x02,
    0xa3, 0xac, 0xd9, 0xb1, 0x48, 0x6f, 0xae, 0x43, 0xbe, 0x64, 0x8b, 0x54, 0x07, 0x41, 0xe4, 0x9d,
];
global VECTOR_KEY: Field = 0x04c7c69ab89257002a1e343b3c466c7416ca11e9edef3714567f27bad5494b29;
global VECTOR_METHODS: [Field; 2] = [
    0x089f97908cf0529d47c8744eb1981cf69bfb9cf4d6eef95b1257f858dacb6782,
    0x19e15e7764afca202f3a4851ff61364043d189eac2c035b6749b34a045c2ac2f,
];
global VECTOR_ISSUERS: [Field; 2] = [
    0x276caddc10fc2048b6bb173790bce27498f1a8c5022c28c654e7e8b16bd83d5b,
    0x1009ab01be69c243fe916163e63aa2fa94dbaf299dc9b9f313d205190dcf73fb,
];
fn bind_vector(digest: [u8; 32], methods: [Field; 2], issuers: [Field; 2]) {
    bind_ask_authenticated_modes(
        issuer_only_envelope(9), [4, 4], [0; 32], [0; 32], 0, [2, 4, 2], [crate::table::unbound()], [0], true,
        digest, 2, [7, 8], [VECTOR_KEY; 2], methods, issuers,
        0x095903ef2fbf1d7496409fb1da3b6492b702ce1bd502163fd9193544016ddb7e,
    );
}
#[test]
fn revealed_ask_vector_matches_the_host() {
    bind_vector(VECTOR_DIGEST, VECTOR_METHODS, VECTOR_ISSUERS);
}
#[test(should_fail_with = "authenticated statement binding")]
fn revealed_ask_binds_the_first_digest_byte() {
    let mut digest = VECTOR_DIGEST;
    digest[0] ^= 1;
    bind_vector(digest, VECTOR_METHODS, VECTOR_ISSUERS);
}
#[test(should_fail_with = "authenticated statement binding")]
fn revealed_ask_binds_the_last_digest_byte() {
    let mut digest = VECTOR_DIGEST;
    digest[31] ^= 1;
    bind_vector(digest, VECTOR_METHODS, VECTOR_ISSUERS);
}
#[test(should_fail_with = "authenticated statement binding")]
fn revealed_ask_binds_the_method_order() {
    bind_vector(VECTOR_DIGEST, [VECTOR_METHODS[1], VECTOR_METHODS[0]], VECTOR_ISSUERS);
}
#[test(should_fail_with = "authenticated statement binding")]
fn revealed_ask_binds_the_issuer_order() {
    bind_vector(VECTOR_DIGEST, VECTOR_METHODS, [VECTOR_ISSUERS[1], VECTOR_ISSUERS[0]]);
}
#[test(should_fail_with = "authenticated statement binding")]
fn authenticated_select_binds_the_result_digest() {
    let bind = |digest: [u8; 32], binding: Field| bind_select_authenticated_modes(
        issuer_only_envelope(9), [4], [0; 32], [0; 32], 1, [1, 4, 2], [crate::table::unbound()], [0],
        crate::table::empty::<2, 1>(), digest, 0, [0], [0], [0], [0], binding,
    );
    let state = select_state([0; 32], [0; 32], 1, [1, 4, 2], [crate::table::unbound()], [0],
        crate::table::empty::<2, 1>());
    let state = authenticated_suffix(digest_suffix(state, VECTOR_DIGEST), issuer_only_envelope(9), [4]);
    let honest = revealed_suffix(state, 0, [[0]; 4]);
    bind(VECTOR_DIGEST, honest);
    bind([0; 32], honest);
}
