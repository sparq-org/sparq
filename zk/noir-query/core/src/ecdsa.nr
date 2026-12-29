//! W3C ecdsa-rdfc-2019, P-256 only. Research grade and externally unaudited.
use crate::envelope::{Membership, PublicPolicy};
use crate::ops_core_suite::{OpenedCredential, RevealedWords};
use crate::term::{TermCell, hash_bytes};
use std::collections::bounded_vec::BoundedVec;

pub struct Proof<let D: u32, let C: u32> {
    pub document: [u8; D],
    pub document_len: u32,
    pub config: [u8; C],
    pub config_len: u32,
    pub created: crate::suite_entry::BoundedTermOpening<32,41,1>,
    pub method: crate::ops_core_profile::ResourceOpening<128>,
    pub x: [u8;32],
    pub y: [u8;32],
    pub signature: [u8;64],
    pub membership: Membership<4>,
}

fn signed_input<let D: u32, let C: u32>(proof: Proof<D,C>) -> [u8;64] {
    let config = hash_sha256::sha256_var(proof.config, proof.config_len);
    let doc = hash_sha256::sha256_var(proof.document, proof.document_len);
    let mut data = [0;64];
    for i in 0..32 { data[i] = config[i]; data[32+i] = doc[i]; }
    data
}

// S.Content is the document half of hashData. Preserve it losslessly
// across the two fields used by the shared C5 comparison.
fn content(data: [u8; 64]) -> [Field; 2] {
    let mut halves: [Field; 2] = [0; 2];
    for i in 0..32 {
        halves[i / 16] = halves[i / 16] * 256 + data[32 + i] as Field;
    }
    halves
}

fn key_word(x: [u8;32], y: [u8;32]) -> Field {
    let mut bytes = [0;64];
    for i in 0..32 { bytes[i] = x[i]; bytes[32+i] = y[i]; }
    hash_bytes(0x5244464350323536, BoundedVec::<u8,64>::from_array(bytes))
}

fn signature(x: [u8;32], y: [u8;32], sig: [u8;64], data: [u8;64]) {
    // hashData is exactly one full SHA-256 block. The second block is
    // entirely fixed (the one bit, zero padding and the bit length).
    let iv: [u32;8] = [0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,
        0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19];
    let mut block: [u32;16] = [0;16];
    for i in 0..64 { block[i/4] = block[i/4] * 256 + data[i] as u32; }
    let mut pad = [0;16];
    pad[0] = 0x80000000;
    pad[15] = 512;
    let state = std::hash::sha256_compression(pad, std::hash::sha256_compression(block, iv));
    let mut digest = [0;32];
    for i in 0..8 {
        let word = (state[i] as Field).to_be_bytes::<4>();
        for j in 0..4 { digest[4*i+j] = word[j]; }
    }
    assert(std::ecdsa_secp256r1::verify_signature(x,y,sig,digest), "RDFC signature");
}

fn authorize<let N: u32>(rows: [[TermCell;4];N], count: u32, method: TermCell,
    key: Field, membership: Membership<4>, root: Field, depth: u32) -> TermCell {
    let subject = crate::envelope::credential_root(rows, count);
    let issuer = crate::suite_metadata::property(rows, count, subject, crate::term::iri_issuer());
    assert(issuer.kind() == 1, "RDFC issuer identity");
    let leaf = crate::envelope::trust_leaf(issuer, method, key);
    assert(crate::envelope::set_merkle_root(leaf, membership, depth) == root, "RDFC issuer authorization");
    issuer
}

// CIRC-26 C6: message, key, method and issuer entries of the slot's record.
fn disclose(own: RevealedWords, public: RevealedWords, sig: [u8;64]) {
    assert((own == public) & (sig == [0;64]), "RDFC disclosure");
}

pub fn open_slot<let N: u32, let D: u32, let C: u32>(
    raw: [crate::rdfc::Quad; N], proof: Proof<D,C>, count: u32, active: bool, bound: u32,
    index: u32, digest: [u8;32], mode: u8, revealed: RevealedWords, policy: PublicPolicy,
) -> (OpenedCredential<N>, TermCell) {
    crate::ops_core_suite::check_limits::<N>(count, bound);
    check_activity(active, count);
    let rows = crate::rdfc::document(proof.document, proof.document_len, raw, count, index + 1);
    let mut issuer = crate::term::padding();
    let mut message = 0;
    let mut document_hash = [0; 2];
    if active {
        let method = crate::rdfc::configuration(proof.config, proof.config_len, proof.created, proof.method);
        let key = key_word(proof.x,proof.y);
        issuer = authorize(rows, count, method, key, proof.membership, policy.issuer_root, policy.issuer_depth);
        let data = signed_input(proof);
        document_hash = content(data);
        message = hash_bytes(0x524446434d534731, BoundedVec::<u8,64>::from_array(data));
        if mode == 1 {
            signature(proof.x, proof.y, proof.signature, data);
        } else {
            disclose([message, key, method.enc(), issuer.enc()], revealed, proof.signature);
        }
    } else {
        assert((proof.config_len == 0) & (proof.config == [0;C]) & (proof.signature == [0;64])
            & (proof.x == [0;32]) & (proof.y == [0;32]) & (proof.membership.index == 0)
            & (proof.membership.siblings == [0;4]), "RDFC proof padding");
        crate::suite_entry::open_bounded_cell(proof.created, 0).assert_padding();
        crate::suite_entry::open_bounded_cell(crate::ops_core_profile::optional_resource(proof.method), 0).assert_padding();
    }
    (crate::ops_core_suite::from_quads(rows, count, message, document_hash, index, digest),issuer)
}

#[test]
fn content_uses_all_document_bytes_and_no_configuration_bytes() {
    let mut data: [u8; 64] = [0; 64];
    data[31] = 1;
    data[32] = 0xff;
    data[47] = 0x19;
    data[48] = 0x80;
    data[63] = 0xaa;
    let expected: [Field; 2] = [
        0xff000000000000000000000000000019,
        0x800000000000000000000000000000aa,
    ];
    assert(content(data) == expected);
    data[31] = 2;
    assert(content(data) == expected);
}

#[test(should_fail_with = "credentialSubject absent on credential root")]
fn a_subject_in_padding_cannot_supply_a_missing_subject() {
    let name = crate::envelope::iri_bytes("urn:s".as_bytes());
    let empty = crate::term::padding();
    let rows = [
        [name, crate::term::iri_rdf_type(), crate::term::iri_vc_type(), empty],
        [name, crate::term::iri_issuer(), name, empty],
        [name, crate::term::iri_subject(), name, empty],
    ];
    let _issuer = authorize(rows, 2, name, 1, std::mem::zeroed(), 0, 0);
}

#[test(should_fail_with="RDFC signature")]
fn rejects_invalid_signature() {
    // P-256 generator with nonzero scalars, so the verification result is exercised.
    signature([107, 23, 209, 242, 225, 44, 66, 71, 248, 188, 230, 229, 99, 164, 64, 242, 119, 3, 125, 129, 45, 235, 51, 160, 244, 161, 57, 69, 216, 152, 194, 150],
        [79, 227, 66, 226, 254, 26, 127, 155, 142, 231, 235, 74, 124, 15, 158, 22, 43, 206, 51, 87, 107, 49, 94, 206, 203, 182, 64, 104, 55, 191, 81, 245], [1;64], [0;64]);
}

#[test(should_fail_with="RDFC disclosure")]
fn rejects_substituted_key() { disclose([1,2,3,4],[1,5,3,4],[0;64]); }

#[test(should_fail_with="RDFC disclosure")]
fn rejects_substituted_message() { disclose([1,2,3,4],[5,2,3,4],[0;64]); }

#[test]
fn accepts_the_four_slot_words() { disclose([1,2,3,4],[1,2,3,4],[0;64]); }

#[test(should_fail_with="RDFC disclosure")]
fn rejects_substituted_method() { disclose([1,2,3,4],[1,2,5,4],[0;64]); }

#[test(should_fail_with="RDFC disclosure")]
fn rejects_substituted_issuer() { disclose([1,2,3,4],[1,2,3,5],[0;64]); }

#[test(should_fail_with="RDFC disclosure")]
fn rejects_unused_signature() { disclose([1,2,3,4],[1,2,3,4],[1;64]); }

#[test(should_fail_with="credential root")]
fn missing_root() {
    let empty = crate::term::padding();
    let root = crate::envelope::trust_leaf(empty,empty,1);
    let _issuer = authorize([[empty;4]],0,empty,1,std::mem::zeroed(),root,0);
}

#[test(should_fail_with="RDFC issuer authorization")]
fn wrong_trust_tree() {
    let name = crate::envelope::iri_bytes("urn:s".as_bytes());
    let rows = [[name,crate::term::iri_rdf_type(),crate::term::iri_vc_type(),crate::term::padding()],
        [name,crate::term::iri_issuer(),name,crate::term::padding()],
        [name,crate::term::iri_subject(),name,crate::term::padding()]];
    let _issuer = authorize(rows,3,name,1,std::mem::zeroed(),0,0);
}

fn check_activity(active: bool, count: u32) {
    assert(active == (count > 0), "RDFC active count");
}

#[test(should_fail_with="RDFC active count")]
fn inactive_claims() { check_activity(false,1); }

#[test(should_fail_with="RDFC proof padding")]
fn inactive_signature() {
    let mut proof: Proof<1,1> = std::mem::zeroed();
    proof.signature[0] = 1;
    let _slot = open_slot::<1,1,1>(std::mem::zeroed(),proof,0,false,1,0,
        [0;32],1,[0;4],std::mem::zeroed());
}
