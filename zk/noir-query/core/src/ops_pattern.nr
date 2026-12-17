//! Automata compiled from public SPARQL patterns and flags.
//! Each transition encodes the destination and one delayed match bit.
use crate::ops_lexical::Opened;
use crate::ops_text::{boolean, is_string, tagged};
use crate::table::{TermCell, unbound};
use std::collections::bounded_vec::BoundedVec;

pub struct Dfa<let S: u32, let C: u32> {
    pub starts: [u32; 257],
    pub classes: [u32; 257],
    pub edges: [[u32; C]; S],
    pub valid: bool,
}

// Zero means no match. Otherwise store one plus the first match's
// exclusive end. Rust's leftmost-first DFA reports a match on reading
// the following byte (or EOF). A later report before the dead state
// supersedes that match, including for greedy repetitions.
fn ends<let L: u32, let S: u32, let C: u32>(
    text: BoundedVec<u8, L>, dfa: Dfa<S, C>,
) -> [u32; L + 1] {
    let mut result = [0; L + 1];
    let mut tail = [0; S];
    for j in 0..L + 1 {
        let i = L - j;
        let b = if i < L { text.get_unchecked(i) } else { 0 };
        let symbol = if i < text.len() { b as u32 } else { 256 };
        let column = dfa.classes[symbol];
        assert(column < C);
        let mut here = [0; S];
        for state in 0..S {
            let edge = dfa.edges[state][column];
            let to = edge >> 1;
            assert(to < S);
            let last = tail[to];
            let matched = if (edge & 1) == 1 { i + 1 } else { 0 };
            here[state] = if i > text.len() { 0 } else if last > 0 { last } else { matched };
        }
        let previous = if i > 0 { text.get_unchecked(i - 1) as u32 } else { 256 };
        let start = dfa.starts[previous];
        assert(start < S);
        if (i == text.len()) | ((b & 192) != 128) { result[i] = here[start]; }
        tail = here;
    }
    result
}

// An unanchored DFA already tries every starting position. Only
// consume the end marker once. Padding cannot generate a later match.
fn search<let L: u32, let S: u32, let C: u32>(
    text: BoundedVec<u8, L>, dfa: Dfa<S, C>,
) -> bool {
    let mut edges: [u32; S * C] = [0; S * C];
    for i in 0..S {
        for j in 0..C { edges[i * C + j] = dfa.edges[i][j]; }
    }
    let mut state = dfa.starts[256];
    let mut matched = false;
    for i in 0..L + 1 {
        let b = if i < L { text.get_unchecked(i) as u32 } else { 0 };
        let symbol = if i < text.len() { b } else { 256 };
        let column = dfa.classes[symbol];
        assert((state < S) & (column < C));
        let edge = edges[state * C + column];
        state = edge >> 1;
        matched = matched | ((i <= text.len()) & ((edge & 1) == 1));
    }
    matched
}

pub fn test_pattern<let R: u32, let L: u32, let D: u32, let G: u32, let S: u32, let C: u32>(
    input: [Opened<L, D, G>; R], dfa: Dfa<S, C>,
) -> [TermCell; R] {
    let mut result = [unbound(); R];
    for r in 0..R {
        let a = crate::expr_term_contract::read(input[r]);
        if dfa.valid & is_string(a.cell.datatype()) {
            result[r] = boolean(search(a.lexical, dfa));
        }
    }
    result
}

fn substitute<let L: u32, let M: u32>(
    text: BoundedVec<u8, L>, spans: [u32; L + 1], replacement: [u8; M], len: u32,
) -> BoundedVec<u8, L + (L + 1) * M + 1> {
    assert(len <= M);
    let mut out = [0; L + (L + 1) * M + 1];
    let mut used: u32 = 0;
    let mut last: u32 = 0;
    for i in 0..L + 1 {
        // Skip overlaps and the empty match adjacent to a preceding match.
        let end = spans[i];
        let emit = (end > 0) & (last <= i + 1) & (end != last);
        for j in 0..M {
            out[used + j] = if emit & (j < len) { replacement[j] } else { 0 };
        }
        used = used + if emit { len } else { 0 };
        last = if emit { end } else { last };
        let copy = (i < text.len()) & (last <= i + 1);
        out[used] = if copy { text.get(i) } else { 0 };
        used = used + copy as u32;
    }
    BoundedVec::from_parts_unchecked(out, used)
}

pub fn replace<
    let R: u32, let L: u32, let D: u32, let G: u32, let S: u32, let C: u32, let M: u32,
>(
    input: [Opened<L, D, G>; R], dfa: Dfa<S, C>, replacement: [u8; M], len: u32,
) -> [TermCell; R] {
    let mut result = [unbound(); R];
    for r in 0..R {
        let a = crate::expr_term_contract::read(input[r]);
        if dfa.valid & is_string(a.cell.datatype()) {
            let spans = ends(a.lexical, dfa);
            let value = substitute(a.lexical, spans, replacement, len);
            result[r] = tagged(value, a.language);
        }
    }
    result
}

#[test]
fn substitution_skips_overlaps_and_adjacent_empty_matches() {
    let text = BoundedVec::<u8, 5>::from_array("aabca".as_bytes());
    // The matches of a* consume the first two bytes and the last byte,
    // with one empty match between b and c.
    let out = substitute(text, [3, 3, 3, 4, 6, 6], "xx".as_bytes(), 2);
    assert_eq(out.len(), 8);
    for i in 0..8 { assert_eq(out.get(i), "xxbxxcxx".as_bytes()[i]); }
}
