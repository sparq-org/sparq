// A filter on a hidden xsd:double literal in any spelling of up to 24 characters: `-1.5E3`,
// `.25`, `1e-400`, `INF`. The text is opened from its term encoding, and the circuit finds
// the nearest double. The proof does not show how long the text is.
use sparq_zk_compose_core::double_literal::{CHARACTERS, filter_double_check};

fn main(
    // -- public --
    challenge: pub Field, // verifier nonce (replay binding S2.5)
    operand_enc: pub Field, // the hidden column's term encoding (scan-proof anchor)
    op: pub u32, // 0=lt 1=le 2=gt 3=ge 4=eq 5=ne
    b_bits: pub u64, // the FILTER's constant operand (f64 bit pattern)
    expected: pub bool, // the disclosed verdict for this operand
    // -- private --
    lexical: [u8; CHARACTERS], // the text of the literal, with zeros after its end
) {
    let _ = challenge;
    filter_double_check(operand_enc, op, b_bits, expected, lexical);
}
