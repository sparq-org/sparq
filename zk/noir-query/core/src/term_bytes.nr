//! Hash bounded byte strings, and the frames of terms, in words of 31 bytes.
//! A frame joins its strings at private offsets. Words are packed from the left
//! first, so that a byte has its weight before the length is known.
use std::collections::bounded_vec::BoundedVec;

global WORD: u32 = 31;
/// 256^(k - 30) from k = 30 on, and zero before it.
global WEIGHTS: [Field; 62] = {
    let mut out = [0; 62];
    out[30] = 1;
    for k in 31..62 { out[k] = out[k - 1] * 256; }
    out
};
/// 256^(k - 30).
global SHRINK: [Field; 31] = {
    let mut out = [1; 31];
    for k in 0..30 { out[k] = 1 / WEIGHTS[60 - k]; }
    out
};

// The quotient and the remainder by a constant of at most 32.
fn divide<let N: u32>(value: Field) -> (u32, u32) {
    std::static_assert((N > 0) & (N <= 32), "byte divisor");
    // Safety: the ranges accept one quotient and one remainder.
    let (quotient, rest) = unsafe { divide_hint::<N>(value) };
    quotient.assert_max_bit_size::<16>();
    rest.assert_max_bit_size::<5>();
    (N as Field - 1 - rest).assert_max_bit_size::<5>();
    assert(value == quotient * N as Field + rest, "byte offset");
    (quotient as u32, rest as u32)
}
unconstrained fn divide_hint<let N: u32>(value: Field) -> (Field, Field) {
    ((value as u32 / N) as Field, (value as u32 % N) as Field)
}

/// A length within the capacity, and zero in every byte after it.
pub(crate) fn check_bytes<let L: u32>(bytes: BoundedVec<u8, L>) {
    std::static_assert(L < 65536, "byte capacity");
    assert(bytes.len() <= L, "byte capacity");
    let (boundary, kept) = divide::<15>(bytes.len() as Field);
    let mut partial: Field = 0;
    let mut padding: Field = 0;
    let mut after: Field = 0;
    for chunk in 0..(L + 14) / 15 {
        let mut value: Field = 0;
        for j in 0..15 {
            let i = chunk * 15 + j;
            value = value * 256 + if i < L { bytes.get_unchecked(i) as Field } else { 0 };
        }
        std::as_witness(value);
        let here = (chunk == boundary) as Field;
        partial += here * value;
        padding += after * value;
        after += here;
        // As a sum of flags, it would make each product as wide as the chunks.
        std::as_witness(after);
    }
    // Unused full chunks are nonnegative and their sum cannot wrap the field.
    padding.assert_max_bit_size::<0>();
    // The boundary chunk is its used bytes times a power of 256. Both are
    // short, so that the product cannot wrap either.
    (partial * SHRINK[15 + kept]).assert_max_bit_size::<120>();
}

// Words of a string whose first byte stands at a fixed offset below 31.
fn fixed_words<let L: u32, let W: u32>(bytes: BoundedVec<u8, L>, offset: u32) -> [Field; W] {
    let mut words = [0; W];
    for i in 0..L {
        let at = offset + i;
        words[at / WORD] += bytes.get_unchecked(i) as Field * WEIGHTS[60 - at % WORD];
    }
    words
}

// Add a segment at a private offset of at most `limit`. Every byte after the
// string in the segment is zero, so that no word outside the array is missed.
fn place<let M: u32, let W: u32>(mut words: [Field; W], segment: [Field; M], offset: Field, limit: u32) -> [Field; W] {
    let (first, skip) = divide::<WORD>(offset);
    let mut hits = [0; W];
    for i in 0..W { if i * WORD <= limit { hits[i] = (first == i) as Field; } }
    // The weight of byte j in its word, or zero if it falls into the next one.
    let mut weights = [0; WORD];
    for j in 0..WORD { if j < M { weights[j] = WEIGHTS[60 - skip - j]; } }
    let raise = WEIGHTS[30 + skip];
    let mut carry: Field = 0;
    for k in 0..(M + 30) / WORD + 1 {
        let mut part = carry;
        if k * WORD < M {
            let mut whole: Field = 0;
            let mut here: Field = 0;
            for j in 0..WORD { if k * WORD + j < M {
                whole += segment[k * WORD + j] * WEIGHTS[60 - j];
                here += segment[k * WORD + j] * weights[j];
            } }
            std::as_witness(here);
            part += here;
            // The bytes that fall into the next word, moved to its front.
            carry = (whole - here * raise) * weights[0] * 256;
            std::as_witness(carry);
        }
        std::as_witness(part);
        for i in 0..W { if i + k < W { words[i + k] += hits[i] * part; } }
    }
    words
}

// A string behind its length of four bytes.
fn counted<let L: u32>(bytes: BoundedVec<u8, L>) -> [Field; L + 4] {
    let mut segment = [0; L + 4];
    if L < 256 { segment[3] = bytes.len() as Field; } else {
        let size = (bytes.len() as Field).to_be_bytes::<2>();
        segment[2] = size[0] as Field;
        segment[3] = size[1] as Field;
    }
    for i in 0..L { segment[i + 4] = bytes.get_unchecked(i) as Field; }
    segment
}

// The Poseidon2 sponge over the domain, the length and the words of a string.
// The last word holds its bytes alone, as a number. A word after it is zero, so
// the state after its block is the one that the library's sponge stops at.
fn digest<let W: u32>(domain: Field, words: [Field; W], length: Field) -> Field {
    for word in words { std::as_witness(word); }
    let (count, last) = divide::<WORD>(length + 30);
    let mut ends = [0; W + 1];
    for i in 0..W + 1 { ends[i] = (count == i) as Field; }
    let mut full: Field = 0;
    for i in 0..W { full += ends[i + 1] * words[i]; }
    let change = full * (SHRINK[last] - 1);
    std::as_witness(change);
    let mut message = [0; W + 4];
    message[0] = domain;
    message[1] = length;
    for i in 0..W { message[i + 2] = words[i] + ends[i + 1] * change; }
    let mut state = [0, 0, 0, (count as Field + 2) * 0x10000000000000000];
    let mut result: Field = 0;
    for block in 0..(W + 4) / 3 {
        for j in 0..3 { state[j] += message[3 * block + j]; }
        state = poseidon::poseidon2_permutation(state);
        let mut stop: Field = 0;
        for i in 0..W + 1 { if (i + 1) / 3 == block { stop += ends[i]; } }
        result += stop * state[0];
    }
    result
}

/// The digest of a string in its own domain.
pub(crate) fn straight_hash<let L: u32>(domain: Field, bytes: BoundedVec<u8, L>) -> Field {
    check_bytes(bytes);
    checked_hash(domain, bytes)
}
/// The same for a string whose storage the caller has checked.
pub(crate) fn checked_hash<let L: u32>(domain: Field, bytes: BoundedVec<u8, L>) -> Field {
    digest(domain, fixed_words::<L, (L + 30) / WORD>(bytes, 0), bytes.len() as Field)
}

/// The digest of the frame of an IRI or a blank node: its kind, its length in
/// four bytes and its characters.
pub(crate) fn nonliteral_hash<let L: u32>(kind: u8, bytes: BoundedVec<u8, L>) -> Field {
    check_bytes(bytes);
    digest(crate::suite_constants::TERM_DOMAIN, prefix::<L, (L + 35) / WORD>(kind, bytes), bytes.len() as Field + 5)
}
fn prefix<let L: u32, let W: u32>(kind: u8, lexical: BoundedVec<u8, L>) -> [Field; W] {
    let mut words = fixed_words::<L, W>(lexical, 5);
    words[0] += kind as Field * WEIGHTS[60] + lexical.len() as Field * WEIGHTS[56];
    words
}

/// The digest of the frame of any term. A literal adds its datatype and its
/// language, each behind its length. For another kind both are empty, and
/// their frames are not there at all.
pub(crate) fn frame_hash<let L: u32, let D: u32, let G: u32>(
    kind: u8, lexical: BoundedVec<u8, L>, datatype: BoundedVec<u8, D>, language: BoundedVec<u8, G>,
) -> Field {
    check_bytes(lexical);
    check_bytes(datatype);
    check_bytes(language);
    let second = lexical.len() as Field + 5;
    let third = second + 4 + datatype.len() as Field;
    let literal = kind == crate::suite_constants::KIND_LITERAL;
    let mut words = prefix::<L, (L + D + G + 43) / WORD>(kind, lexical);
    if D > 0 { words = place(words, counted(datatype), second, L + 5); }
    if G > 0 { words = place(words, counted(language), third, L + D + 9); }
    assert(literal | (datatype.len() as Field + language.len() as Field == 0), "non-literal metadata");
    let length = if literal { third + 4 + language.len() as Field } else { second };
    digest(crate::suite_constants::TERM_DOMAIN, words, length)
}

fn reference_hash<let N: u32>(bytes: [u8; N], length: u32) -> Field {
    let mut words = [0; (N + 30) / 31 + 2];
    words[0] = crate::suite_constants::TERM_DOMAIN;
    words[1] = length as Field;
    for chunk in 0..(N + 30) / 31 {
        let mut value: Field = 0;
        for offset in 0..31 {
            let i = chunk * 31 + offset;
            if (i < N) & (i < length) {
                value = value * 256 + bytes[i] as Field;
            }
        }
        words[chunk + 2] = value;
    }
    poseidon::poseidon2::Poseidon2::hash(words, 2 + (length + 30) / 31)
}
#[test(should_fail_with = "call to assert_max_bit_size")]
fn default_graph_byte_padding_is_rejected() {
    let _cell = crate::term::open_term(
        0,
        BoundedVec::<u8, 2>::from_parts_unchecked([65, 0], 0),
        BoundedVec::<u8, 1>::new(),
        BoundedVec::<u8, 1>::new(),
        [0; 31],
        0,
    );
}
#[test(should_fail_with = "call to assert_max_bit_size")]
fn nonliteral_metadata_byte_padding_is_rejected() {
    let _cell = crate::term::open_term(
        1,
        BoundedVec::<u8, 5>::from_array("urn:a".as_bytes()),
        BoundedVec::<u8, 2>::from_parts_unchecked([65, 0], 0),
        BoundedVec::<u8, 1>::new(),
        [0; 31],
        0,
    );
}

#[test]
fn fixed_words_match_reference_at_framed_boundaries() {
    for length in [0, 1, 25, 26, 27, 30, 31, 32, 56, 57, 58, 61, 62, 63, 88, 89, 90, 127, 128] {
        let mut lexical = [0; 128];
        let mut raw = [0; 160];
        raw[0] = 3;
        raw[4] = length as u8;
        for i in 0..128 {
            if i < length {
                lexical[i] = ((i * 17 + length) % 256) as u8;
                raw[i + 5] = lexical[i];
            }
        }
        let bytes = BoundedVec::from_parts_unchecked(lexical, length);
        assert(nonliteral_hash(3, bytes) == reference_hash(raw, length + 5), "fixed words differ");
        raw[8 + length] = 2;
        raw[9 + length] = 65;
        raw[10 + length] = 66;
        let framed = frame_hash(3, bytes, BoundedVec::<u8, 2>::from_array([65, 66]), BoundedVec::<u8, 1>::new());
        assert(framed == reference_hash(raw, length + 15), "fixed frame suffix differs");
        assert(straight_hash(crate::suite_constants::TERM_DOMAIN, bytes)
            == reference_hash(lexical, length), "fixed raw words differ");
    }
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn fixed_raw_hash_rejects_backing_padding() {
    let _hash = straight_hash(crate::suite_constants::TERM_DOMAIN,
        BoundedVec::<u8, 2>::from_parts_unchecked([65, 66], 1));
}
#[test(should_fail_with = "call to assert_max_bit_size")]
fn empty_metadata_resource_rejects_backing_padding() {
    let _cell = crate::term::open_term(1,
        BoundedVec::<u8, 2>::from_parts_unchecked([65, 66], 1),
        BoundedVec::<u8, 0>::new(), BoundedVec::<u8, 0>::new(), [0; 31], 1);
}
#[test(should_fail_with = "nonliteral position")]
fn empty_datatype_capacity_rejects_literals() {
    let _cell = crate::term::open_term(3, BoundedVec::<u8, 1>::from_array([65]),
        BoundedVec::<u8, 0>::new(), BoundedVec::<u8, 0>::new(), [0; 31], 1);
}


pub(crate) fn byte_sum<let L: u32>(bytes: [u8; L]) -> Field {
    let mut sum: Field = 0;
    for i in 0..L { sum = sum + bytes[i] as Field; }
    sum
}

#[test]
fn padding_boundary_accepts_every_canonical_length() {
    for length in 0..65 {
        let mut bytes = [0; 64];
        for i in 0..64 { if i < length { bytes[i] = ((i * 13 + 7) % 256) as u8; } }
        check_bytes(BoundedVec::from_parts_unchecked(bytes, length));
    }
}
#[test(should_fail_with = "call to assert_max_bit_size")]
fn full_padding_chunks_must_be_zero() {
    let mut bytes = [0; 64];
    bytes[0] = 65;
    bytes[45] = 1;
    check_bytes(BoundedVec::from_parts_unchecked(bytes, 1));
}
