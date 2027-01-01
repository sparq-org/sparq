//! The term encoding of a number whose token fits one block of BLAKE3, such as
//! `"-42"^^<http://www.w3.org/2001/XMLSchema#integer>`. Research-stage, not externally audited
//! (sq-qhy4).
//!
//! The blackbox `std::hash::blake3` brings tables into a program that cost more than all the
//! rest of a filter. The compression of `blake3_literal.nr` needs less than half of it.

use crate::blake3_literal::{CHUNK_END, CHUNK_START, compress, IV, ROOT, word};
use crate::hashes::{h2, TYPE_CODE_LITERAL};

/// The encoding of the literal with the text `characters`, after a `-` if `minus` is one, and
/// with the end `suffix`. `minus` must be zero or one.
pub(crate) fn number_encoding<let LEN: u32, let END: u32>(
    minus: Field,
    characters: [u8; LEN],
    suffix: [u8; END],
) -> Field {
    // The token with the sign needs a byte more.
    std::static_assert(LEN + END + 3 <= 64, "the token must fit one block");
    let mut plain: [Field; 64] = [0; 64];
    plain[0] = 34;
    for i in 0..LEN {
        plain[1 + i] = characters[i] as Field;
    }
    plain[1 + LEN] = 34;
    for i in 0..END {
        plain[2 + LEN + i] = suffix[i] as Field;
    }
    let mut words: [u32; 16] = [0; 16];
    for w in 0..16 {
        let mut sum = 0;
        for q in 0..4 {
            let i = 4 * w + q;
            // With the sign, each character after the first quote stands one place later.
            let signed = if i == 0 {
                34
            } else if i == 1 {
                45
            } else {
                plain[i - 1]
            };
            let byte = plain[i] + minus * (signed - plain[i]);
            sum += byte * (1 << (8 * q)) as Field;
        }
        words[w] = word(sum);
    }
    let length = (LEN + END + 2) as Field + minus;
    let out = compress(
        IV,
        words,
        word(length),
        word(CHUNK_START + CHUNK_END + ROOT),
    );
    h2(TYPE_CODE_LITERAL, last_31_bytes(out))
}

unconstrained fn upper_bytes(word: u32) -> [Field; 3] {
    [(word >> 8) & 255, (word >> 16) & 255, word >> 24].map(|byte| byte as Field)
}

/// The four bytes of `word`, the lowest first, where `upper` are the others.
fn check_bytes(word: Field, upper: [Field; 3]) -> [Field; 4] {
    let mut lowest = word;
    for q in 0..3 {
        upper[q].assert_max_bit_size::<8>();
        lowest -= upper[q] * (1 << (8 * (q + 1))) as Field;
    }
    std::as_witness(lowest);
    lowest.assert_max_bit_size::<8>();
    [lowest, upper[0], upper[1], upper[2]]
}

/// Big-endian over the low 31 bytes of a digest, as `sparq_zk::field::field_from_hash_bytes`.
fn last_31_bytes(digest: [u32; 8]) -> Field {
    let mut number = 0;
    for i in 0..8 {
        // Safety: `check_bytes` accepts the bytes of the word only.
        let upper = unsafe { upper_bytes(digest[i]) };
        let bytes = check_bytes(digest[i] as Field, upper);
        for q in 0..4 {
            if (i, q) != (0, 0) {
                number = number * 256 + bytes[q];
            }
        }
    }
    number
}

fn blackbox_encoding<let LEN: u32>(token: [u8; LEN]) -> Field {
    let digest = std::hash::blake3(token);
    let mut number: Field = 0;
    for i in 1..32 {
        number = number * 256 + digest[i] as Field;
    }
    h2(TYPE_CODE_LITERAL, number)
}

#[test]
fn encodings_agree_with_the_blackbox() {
    let integer: [u8; 44] = "^^<http://www.w3.org/2001/XMLSchema#integer>".as_bytes();
    assert_eq(
        number_encoding(0, "7".as_bytes(), integer),
        blackbox_encoding(
            "\"7\"^^<http://www.w3.org/2001/XMLSchema#integer>".as_bytes(),
        ),
    );
    assert_eq(
        number_encoding(1, "7".as_bytes(), integer),
        blackbox_encoding(
            "\"-7\"^^<http://www.w3.org/2001/XMLSchema#integer>".as_bytes(),
        ),
    );
    let decimal: [u8; 44] = "^^<http://www.w3.org/2001/XMLSchema#decimal>".as_bytes();
    assert_eq(
        number_encoding(1, "120.50".as_bytes(), decimal),
        blackbox_encoding(
            "\"-120.50\"^^<http://www.w3.org/2001/XMLSchema#decimal>".as_bytes(),
        ),
    );
}

// Up to 64 bytes with the sign.
#[test]
fn encodings_of_the_longest_tokens() {
    let integer: [u8; 44] = "^^<http://www.w3.org/2001/XMLSchema#integer>".as_bytes();
    assert_eq(
        number_encoding(0, "12345678901234567".as_bytes(), integer),
        blackbox_encoding("\"12345678901234567\"^^<http://www.w3.org/2001/XMLSchema#integer>"
            .as_bytes()),
    );
    assert_eq(
        number_encoding(1, "12345678901234567".as_bytes(), integer),
        blackbox_encoding("\"-12345678901234567\"^^<http://www.w3.org/2001/XMLSchema#integer>"
            .as_bytes()),
    );
}

#[test]
fn bytes_of_a_word() {
    assert_eq(check_bytes(0x01020304, [3, 2, 1]), [4, 3, 2, 1]);
    assert_eq(check_bytes(0xffffffff, [255, 255, 255]), [255; 4]);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn bytes_of_another_word_are_refused() {
    let _ = check_bytes(0x01020304, [2, 2, 1]);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_byte_above_255_is_refused() {
    // 0x0204 is 4 + 256 * 258 - 65536
    let _ = check_bytes(0x00000204 + 65536, [258, 0, 0]);
}
