//! SHA-2 over the actual byte length of a checked simple literal.
//! SHA-384 and SHA-512 share the FIPS 180-4 64-bit compression function.
use crate::ops_lexical::{Opened, string};
use crate::table::{TermCell, unbound};
use std::collections::bounded_vec::BoundedVec;
use std::ops::WrappingAdd;

global K64: [u64; 80] = [
    0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
    0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
    0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
    0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
    0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
    0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
    0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
    0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
    0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
    0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
    0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
    0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
    0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
    0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
];
global H512_384: [u64; 8] = [
    0xcbbb9d5dc1059ed8, 0x629a292a367cd507, 0x9159015a3070dd17, 0x152fecd8f70e5939,
    0x67332667ffc00b31, 0x8eb44a8768581511, 0xdb0c2e0d64f98fa7, 0x47b5481dbefa4fa4,
];
global H512_512: [u64; 8] = [
    0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
    0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
];

fn rotate(x: u64, n: u64) -> u64 {
    (x >> n) | (x << (64 - n))
}

fn compress(state: [u64; 8], block: [u64; 16]) -> [u64; 8] {
    let mut words = [0; 80];
    for i in 0..16 { words[i] = block[i]; }
    for i in 16..80 {
        let x = words[i - 15];
        let y = words[i - 2];
        let s0 = rotate(x, 1) ^ rotate(x, 8) ^ (x >> 7);
        let s1 = rotate(y, 19) ^ rotate(y, 61) ^ (y >> 6);
        words[i] = words[i - 16].wrapping_add(s0).wrapping_add(words[i - 7]).wrapping_add(s1);
    }
    let mut h = state;
    for i in 0..80 {
        let choose = (h[4] & h[5]) ^ (!h[4] & h[6]);
        let majority = (h[0] & h[1]) ^ (h[0] & h[2]) ^ (h[1] & h[2]);
        let s0 = rotate(h[0], 28) ^ rotate(h[0], 34) ^ rotate(h[0], 39);
        let s1 = rotate(h[4], 14) ^ rotate(h[4], 18) ^ rotate(h[4], 41);
        let t = h[7].wrapping_add(s1).wrapping_add(choose).wrapping_add(K64[i]).wrapping_add(words[i]);
        let next = t.wrapping_add(s0).wrapping_add(majority);
        h = [next, h[0], h[1], h[2], h[3].wrapping_add(t), h[4], h[5], h[6]];
    }
    for i in 0..8 { h[i] = h[i].wrapping_add(state[i]); }
    h
}

fn digest<let L: u32>(message: BoundedVec<u8, L>, short: bool) -> [u64; 8] {
    assert(message.len() <= L, "digest input length");
    let mut h = if short { H512_384 } else { H512_512 };
    // Padding starts with a one bit, followed by zeroes and the bit length
    // in 128-bit big-endian form. A u32 byte length needs only the low word.
    let last = (message.len() + 16) / 128;
    for i in 0..(L + 16) / 128 + 1 {
        let mut words: [u64; 16] = [0; 16];
        for j in 0..128 {
            let at = i * 128 + j;
            let byte = if at < message.len() {
                message.get(at)
            } else if at == message.len() { 128 } else { 0 };
            words[j / 8] = (words[j / 8] << 8) | byte as u64;
        }
        if i == last { words[15] = message.len() as u64 * 8; }
        let next = compress(h, words);
        if i <= last { h = next; }
    }
    h
}

fn hex<let N: u32>(bytes: [u8; N]) -> TermCell {
    let mut out: BoundedVec<u8, N * 2> = BoundedVec::new();
    for i in 0..N * 2 {
        let n = if i % 2 == 0 { bytes[i / 2] >> 4 } else { bytes[i / 2] & 15 };
        out.push(if n < 10 { n + 48 } else { n + 87 });
    }
    string(out)
}

fn wide<let N: u32, let L: u32>(message: BoundedVec<u8, L>) -> TermCell {
    assert((N == 48) | (N == 64), "digest width");
    let h = digest(message, N == 48);
    let mut bytes = [0; N];
    for i in 0..N { bytes[i] = (h[i / 8] >> (56 - (i % 8) * 8) as u64) as u8; }
    hex(bytes)
}

pub fn project<let R: u32, let L: u32, let D: u32, let G: u32>(
    inputs: [Opened<L, D, G>; R], op: u8,
) -> [TermCell; R] {
    assert((op >= 60) & (op <= 62), "digest function");
    let mut out = [unbound(); R];
    for i in 0..R {
        let a = crate::expr_term_contract::read(inputs[i]);
        if a.cell.datatype() == crate::suite_constants::DT_STRING {
            out[i] = if op == 60 {
                let mut raw = [0; L];
                for j in 0..L { raw[j] = a.lexical.get_unchecked(j); }
                hex(hash_sha256::sha256_var::<L>(raw, a.lexical.len()))
            } else if op == 61 {
                wide::<48, L>(a.lexical)
            } else {
                wide::<64, L>(a.lexical)
            };
        }
    }
    out
}

#[test]
fn digest_block_padding_boundaries() {
    let a = BoundedVec::<u8, 128>::from_array([97; 111]);
    let b = BoundedVec::<u8, 128>::from_array([97; 112]);
    let c = BoundedVec::<u8, 128>::from_array([97; 128]);
    assert_eq(digest(a, true)[0], 0x3c37955051cb5c30);
    assert_eq(digest(b, true)[0], 0x187d4e07cb306103);
    assert_eq(digest(c, false)[0], 0xb73d1929aa615934);
    assert_eq(digest(BoundedVec::<u8, 128>::new(), false)[0], 0xcf83e1357eefb8bd);
}
