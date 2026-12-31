//! String and term functions over independently authenticated RDF operands.
use crate::expr_arith::small_word;
use crate::expr_core::lane;
use crate::expr_term as term;
use crate::ops_closed_extend::{SuiteEncoder, table_cell};
use crate::ops_lexical::{Opened, bytes, string};
use crate::suite_constants::{DT_LANGSTRING, DT_STRING};
use crate::table::{TermCell, unbound};
use std::collections::bounded_vec::BoundedVec;

fn encoded(value: bool) -> TermCell {
    let (term, _) = crate::expr_to_term::boolean::<SuiteEncoder>(crate::expr_core::truth(value, false));
    table_cell(term.value)
}

// Both terms are public, so a row only selects one of them.
pub(crate) fn boolean(value: bool) -> TermCell {
    let yes = comptime { encoded(true) };
    let no = comptime { encoded(false) };
    if value { yes } else { no }
}

pub(crate) fn tagged<let L: u32, let G: u32>(
    text: BoundedVec<u8, L>, tag: BoundedVec<u8, G>,
) -> TermCell {
    if tag.len() == 0 {
        string(text)
    } else {
        let dt = BoundedVec::<u8, 53>::from_array(
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString".as_bytes(),
        );
        crate::ops_core_suite::table_cell(crate::term::open_term(3, text, dt, tag, [0; 31], 0))
    }
}

pub(crate) fn is_string(dt: Field) -> bool {
    (dt == DT_STRING) | (dt == DT_LANGSTRING)
}

// A string that holds U+0000, U+FFFE or U+FFFF has no value: XML has none of
// these characters. The spelling is well-formed UTF-8, with zero padding.
pub(crate) fn ill_typed<let L: u32>(text: BoundedVec<u8, L>) -> bool {
    let mut filled: Field = 0;
    // The product is zero if any three bytes are EF BF BE or EF BF BF.
    let mut product: Field = 1;
    let mut last = 0;
    for i in 0..L {
        let b = text.get_unchecked(i);
        filled += (b != 0) as Field;
        last = last * 256 + b as Field;
        if i >= 3 { last -= text.get_unchecked(i - 3) as Field * 0x1000000; }
        if i >= 2 { product *= (last - 0xefbfbe) * (last - 0xefbfbf); }
    }
    (filled != text.len() as Field) | (product == 0)
}

// Neither text holds U+0000.
pub(crate) fn relation<let L: u32, let M: u32>(
    x: BoundedVec<u8, L>, y: BoundedVec<u8, M>, op: u8,
) -> bool {
    let left: [Field; (L + M) / 31 + 1] = crate::ops_position::string(x);
    crate::ops_position::compare(left, crate::ops_position::string(y), op)
}

// At least one column comes from a string producer. Only two simple strings
// with values have an order.
pub fn order<let R: u32, let L: u32, let D: u32, let G: u32, let M: u32, let E: u32, let H: u32>(
    left: [Opened<L, D, G>; R], right: [Opened<M, E, H>; R], op: u8,
) -> [TermCell; R] {
    assert((op >= crate::expr_compare::LT) & (op <= crate::expr_compare::GE));
    let mut result = [unbound(); R];
    for r in 0..R {
        let a = crate::expr_term_contract::read(left[r]);
        let b = crate::expr_term_contract::read(right[r]);
        if (a.cell.datatype() == DT_STRING) & (b.cell.datatype() == DT_STRING)
            & !ill_typed(a.lexical) & !ill_typed(b.lexical) {
            result[r] = boolean(relation(a.lexical, b.lexical, op));
        }
    }
    result
}

pub fn compare_literal<let R: u32, let L: u32, let D: u32, let G: u32, let M: u32>(
    input: [Opened<L, D, G>; R], constant: [u8; M], op: u8,
) -> [TermCell; R] {
    let mut result = [unbound(); R];
    let right = BoundedVec::<u8, M>::from_array(constant);
    for r in 0..R {
        let a = crate::expr_term_contract::read(input[r]);
        if (a.cell.datatype() == DT_STRING) & !ill_typed(a.lexical) & !ill_typed(right) {
            result[r] = boolean(relation(a.lexical, right, op));
        }
    }
    result
}

pub fn substring<let R: u32, let L: u32, let D: u32, let G: u32>(
    input: [Opened<L, D, G>; R], first: u32, end: u32, valid: bool,
) -> [TermCell; R] {
    let mut result = [unbound(); R];
    for r in 0..R {
        let a = crate::expr_term_contract::read(input[r]);
        if valid & is_string(a.cell.datatype()) {
            let mut pos: u32 = 0;
            let mut out = [0; L];
            let mut used: u32 = 0;
            for i in 0..L {
                let b = a.lexical.get_unchecked(i);
                pos = pos + ((b & 192) != 128) as u32;
                let take = (i < a.lexical.len()) & (pos >= first) & (pos < end);
                out[used] = if take { b } else { 0 };
                used = used + take as u32;
            }
            result[r] = tagged(BoundedVec::<u8, L>::from_parts_unchecked(out, used), a.language);
        }
    }
    result
}

fn matches<let L: u32, let M: u32>(
    text: BoundedVec<u8, L>, pattern: BoundedVec<u8, M>, start: u32,
) -> bool {
    let mut found = start + pattern.len() <= text.len();
    for i in 0..M {
        if i < pattern.len() {
            found = found & (crate::term_key::at(text, start + i) == pattern.get_unchecked(i));
        }
    }
    found
}

// Prefix fallback avoids comparing every pair of bytes for two private
// inputs. An iteration advances one byte or strictly decreases the matched
// length. The latter can happen at most once per previous successful byte.
fn first_match<let L: u32, let M: u32>(
    text: BoundedVec<u8, L>, pattern: BoundedVec<u8, M>,
) -> u32 {
    if M <= 4 {
        let mut first = L + 1;
        for i in 0..L + 1 {
            if (first > L) & matches(text, pattern, i) { first = i; }
        }
        first
    } else {
        // failure[n] is the length of the longest proper prefix that is
        // also a suffix of pattern[0..n]. Entry zero is the inactive slot.
        let mut failure = [0; M + 1];
        let mut pos: u32 = 1;
        let mut n: u32 = 0;
        for _ in 0..M * 2 {
            let active = pos < pattern.len();
            let equal = crate::term_key::at(pattern, pos) == crate::term_key::at(pattern, n);
            let step = active & (equal | (n == 0));
            let next = if equal { n + 1 } else { failure[n] };
            failure[if step { pos + 1 } else { 0 }] = if step { next } else { 0 };
            n = if active { next } else { n };
            pos = pos + step as u32;
        }
        assert(pos >= pattern.len(), "incomplete prefix table");
        pos = 0;
        n = 0;
        for _ in 0..L * 2 {
            let active = (pos < text.len()) & (n < pattern.len());
            let equal = crate::term_key::at(text, pos) == crate::term_key::at(pattern, n);
            pos = pos + (active & (equal | (n == 0))) as u32;
            let next = if equal { n + 1 } else { failure[n] };
            n = if active { next } else { n };
        }
        assert((pos == text.len()) | (n == pattern.len()), "incomplete search");
        if n == pattern.len() { pos - n } else { L + 1 }
    }
}

fn search<let L: u32, let M: u32, let G: u32>(
    text: BoundedVec<u8, L>, pattern: BoundedVec<u8, M>, tag: BoundedVec<u8, G>, op: u8,
) -> TermCell {
    if op == 50 {
        boolean(matches(text, pattern, 0))
    } else if op == 51 {
        let first = if text.len() >= pattern.len() { text.len() - pattern.len() } else { 0 };
        boolean(matches(text, pattern, first))
    } else {
        let first = first_match(text, pattern);
        if op == 52 {
            boolean(first <= L)
        } else {
            // No match returns an untagged empty string. It takes the same path
            // as a match, because compilers may differ on the hash of a constant.
            let found = first <= L;
            let tag = if found { tag } else { BoundedVec::new() };
            let end = if found { first } else { 0 };
            let mut part = [0; L];
            let mut used: u32 = 0;
            for i in 0..L {
                let wanted = if op == 53 { i < end } else { i >= first + pattern.len() };
                let take = wanted & (i < text.len());
                part[used] = if take { text.get_unchecked(i) } else { 0 };
                used = used + take as u32;
            }
            tagged(BoundedVec::<u8, L>::from_parts_unchecked(part, used), tag)
        }
    }
}

pub fn binary<let R: u32, let L: u32, let D: u32, let G: u32, let M: u32, let E: u32, let H: u32>(
    left: [Opened<L, D, G>; R], right: [Opened<M, E, H>; R], op: u8,
) -> [TermCell; R] {
    assert((op >= 50) & (op <= 58), "string operation");
    let mut result = [unbound(); R];
    for r in 0..R {
        let x = (lane(left[r]), false);
        let y = (lane(right[r]), false);
        if op == 57 {
            let (parts, error) = term::strlang(x, y);
            if !error {
                result[r] = tagged(bytes(parts.value.lexical), bytes(parts.value.language));
            }
        } else if op == 58 {
            let (parts, error) = term::strdt(x, y);
            if !error {
                let text = bytes(parts.value.lexical);
                let dt = bytes(parts.value.datatype);
                // A literal of these datatypes needs a language tag.
                let language = crate::term_key::equals(
                    dt, "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString".as_bytes(),
                )
                    | crate::term_key::equals(
                        dt, "http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString".as_bytes(),
                    );
                let id = crate::term_ids::datatype(dt);
                let (_, key) = crate::term_key::recompute(text, id);
                if !language {
                    result[r] = crate::ops_core_suite::table_cell(crate::term::open_term(
                        3, text, dt, BoundedVec::<u8, 0>::new(), key.to_be_bytes::<31>(), 0,
                    ));
                }
            }
        } else {
            let a = crate::expr_term_contract::read(left[r]);
            let b = crate::expr_term_contract::read(right[r]);
            let same = a.cell.language() == b.cell.language();
            if is_string(a.cell.datatype()) & is_string(b.cell.datatype()) {
                if op == 55 {
                    let mut out = [0; L + M];
                    for i in 0..L { out[i] = a.lexical.get_unchecked(i); }
                    for i in 0..M { out[a.lexical.len() + i] = b.lexical.get_unchecked(i); }
                    let joined = BoundedVec::<u8, L + M>::from_parts_unchecked(
                        out, a.lexical.len() + b.lexical.len(),
                    );
                    let tag = if same { a.language } else { BoundedVec::new() };
                    result[r] = tagged(joined, tag);
                } else if op == 56 {
                    let mut tag = term::text::<L, L>(a.lexical);
                    let mut range = term::text::<M, M>(b.lexical);
                    tag.value.lang = a.cell.language();
                    range.value.lang = b.cell.language();
                    // Both arguments are language tags in an untagged string.
                    let tagged = (a.cell.datatype() != DT_STRING) | (b.cell.datatype() != DT_STRING);
                    let (matched, error) = term::lang_matches((tag, tagged), (range, false));
                    if !error { result[r] = boolean(matched.value); }
                } else if (b.language.len() == 0) | same {
                    result[r] = search(a.lexical, b.lexical, a.language, op);
                }
            }
        }
    }
    result
}

#[test]
fn search_retains_language_only_on_match() {
    let a = BoundedVec::<u8, 5>::from_array("ababa".as_bytes());
    let b = BoundedVec::<u8, 3>::from_array("aba".as_bytes());
    let tag = BoundedVec::<u8, 2>::from_array("fr".as_bytes());
    let absent = BoundedVec::<u8, 1>::from_array([99]);
    let after = search(a, b, tag, 54);
    let suffix = BoundedVec::<u8, 2>::from_array("ba".as_bytes());
    assert(crate::table::equal_cell(after, tagged(suffix, tag)));
    let empty = string(BoundedVec::<u8, 1>::new());
    assert(crate::table::equal_cell(search(a, absent, tag, 53), empty));
    assert(crate::table::equal_cell(search(a, absent, tag, 54), empty));
    assert_eq(search(a, BoundedVec::<u8, 1>::new(), tag, 53).dt, DT_LANGSTRING);
}

#[test]
fn private_search_prefix_fallback() {
    let source = BoundedVec::<u8, 13>::from_array("ababaabacaaab".as_bytes());
    let repeated = BoundedVec::<u8, 5>::from_array("abaac".as_bytes());
    let tail = BoundedVec::<u8, 5>::from_array("caaab".as_bytes());
    let inner = BoundedVec::<u8, 5>::from_array("aabac".as_bytes());
    assert_eq(first_match(source, repeated), 14);
    assert_eq(first_match(source, tail), 8);
    assert_eq(first_match(source, inner), 4);
    assert_eq(first_match(source, BoundedVec::<u8, 8>::new()), 0);
    assert_eq(first_match(source, source), 0);
}

// Whether a byte continues a scalar value, and the bits that it adds to one.
global CONTINUES: [Field; 256] = {
    let mut out = [0; 256];
    for b in 128..192 { out[b] = 1; }
    out
};
global SCALAR_BITS: [Field; 256] = {
    let mut out = [0; 256];
    for b in 0..256 {
        let lead = if b < 128 { 0 } else if b < 192 { 128 } else if b < 224 { 192 } else if b < 240 { 224 } else { 240 };
        out[b] = (b - lead) as Field;
    }
    out
};
// The bytes of up to six places.
global BYTE_POWERS: [Field; 7] = [
    1, 0x100, 0x10000, 0x1000000, 0x100000000, 0x10000000000, 0x1000000000000,
];

unconstrained fn split_scalar(cp: Field) -> (u32, u32, u32) {
    let cp = cp as u32;
    (cp >> 9, (cp >> 4) & 31, cp & 15)
}

// A public table has a root entry for every block of 512 scalar values below
// 2^17, one for the block of plane 14 that has format characters, and one for
// all others, which have no case. Equal pages of the two lower levels share
// storage. The page offsets are program constants.
fn case_entry<let T: u32>(table: [u64; T], cp: Field) -> Field {
    // Safety: the ranges of the parts accept one split.
    let (block, middle, low) = unsafe { split_scalar(cp) };
    (block as Field).assert_max_bit_size::<12>();
    (middle as Field).assert_max_bit_size::<5>();
    (low as Field).assert_max_bit_size::<4>();
    assert(cp == (block * 512 + middle * 16 + low) as Field, "scalar value");
    let root = if block < 256 { block } else if block == 0x700 { 256 } else { 257 };
    let page = table[root] as Field + middle as Field;
    table[small_word(table[small_word(page)] as Field + low as Field)] as Field
}

struct CaseEntry { bytes: Field, length: Field, mode: Field }

unconstrained fn split_entry(entry: Field) -> CaseEntry {
    let entry = entry as u64;
    CaseEntry {
        bytes: (entry & 0xffffffffffff) as Field, length: ((entry >> 48) & 7) as Field, mode: (entry >> 51) as Field,
    }
}

unconstrained fn placed_bytes<let L: u32, let N: u32>(words: [Field; L], lengths: [Field; L]) -> ([u8; N], [bool; N]) {
    let mut out = [0; N];
    let mut live = [false; N];
    let mut used = 0;
    for i in 0..L {
        let bytes = words[i].to_le_bytes::<32>();
        for j in 0..lengths[i] as u32 {
            out[used] = bytes[j];
            live[used] = true;
            used = used + 1;
        }
    }
    (out, live)
}

unconstrained fn rest_after(window: Field, word: Field, power: Field) -> Field {
    ((window - word) as u128 / power as u128) as Field
}

// The words one after the other. Word i has lengths[i] <= 6 bytes, the first
// one lowest, and is below 256^lengths[i].
fn placed<let L: u32, let N: u32>(words: [Field; L], lengths: [Field; L]) -> BoundedVec<u8, N> {
    // Safety: each word is compared with the bytes at its place, the places
    // follow each other, and the bytes after the last one are zero.
    let (bytes, live) = unsafe { placed_bytes::<L, N>(words, lengths) };
    // The six bytes from each place.
    let mut windows = [0; N + 1];
    for j in 0..N {
        let k = N - 1 - j;
        let after = if k + 6 < N { bytes[k + 6] as Field } else { 0 };
        windows[k] = bytes[k] as Field + 256 * windows[k + 1] - BYTE_POWERS[6] * after;
    }
    let mut used: Field = 0;
    for i in 0..L {
        let window = windows[small_word(used)];
        let power = BYTE_POWERS[small_word(lengths[i])];
        // Safety: both parts are below 2^48, so this is the split at the length.
        let rest = unsafe { rest_after(window, words[i], power) };
        rest.assert_max_bit_size::<48>();
        assert(window == words[i] + power * rest, "case mapping bytes");
        used += lengths[i];
    }
    let mut count: Field = 0;
    for k in 0..N {
        if k > 0 { assert(live[k - 1] | !live[k], "case mapping length"); }
        assert(live[k] | (bytes[k] == 0), "case mapping length");
        count += live[k] as Field;
    }
    assert(count == used, "case mapping length");
    BoundedVec::from_parts_unchecked(bytes, small_word(used))
}

// The text is valid UTF-8 with zero padding.
fn mapped<let L: u32, let T: u32>(
    input: BoundedVec<u8, L>, table: [u64; T], upper: bool,
) -> BoundedVec<u8, L * 3> {
    let mut continues = [0; L + 1];
    for i in 0..L { continues[i] = CONTINUES[input.get_unchecked(i) as u32]; }
    let mut words = [0; L];
    let mut lengths = [0; L];
    let mut context = [2; L];
    let mut possible_final = [false; L];
    let mut cased = false;
    // The scalar value so far, its bytes and their number.
    let mut cp: Field = 0;
    let mut raw: Field = 0;
    let mut place: Field = 1;
    let mut length: Field = 0;
    for i in 0..L {
        let b = input.get_unchecked(i);
        let inner = continues[i];
        cp = 64 * inner * cp + SCALAR_BITS[b as u32];
        place = inner * (256 * place - 1) + 1;
        raw = inner * raw + place * b as Field;
        length = inner * length + 1;
        let emit = (i < input.len()) & (continues[i + 1] == 0);
        let entry = case_entry(table, if emit { cp } else { 0 });
        // Safety: the ranges of the parts accept one split.
        let parts = unsafe { split_entry(entry) };
        parts.bytes.assert_max_bit_size::<48>();
        parts.length.assert_max_bit_size::<3>();
        parts.mode.assert_max_bit_size::<2>();
        assert(entry == parts.bytes + BYTE_POWERS[6] * (parts.length + 8 * parts.mode), "case mapping entry");
        // Without a mapping the bytes stay.
        let same = parts.length == 0;
        if emit {
            words[i] = if same { raw } else { parts.bytes };
            lengths[i] = if same { length } else { parts.length };
            context[i] = parts.mode;
        }
        if !upper {
            possible_final[i] = emit & (cp == 0x3a3) & cased;
            cased = if context[i] == 2 { cased } else { context[i] == 1 };
        }
    }
    if !upper {
        let mut following = false;
        for j in 0..L {
            let i = L - 1 - j;
            if possible_final[i] & !following { words[i] = 0x82cf; lengths[i] = 2; }
            following = if context[i] == 2 { following } else { context[i] == 1 };
        }
    }
    // Each replacement has at most three times the bytes of its source.
    placed(words, lengths)
}

pub fn change_case<let R: u32, let L: u32, let D: u32, let G: u32, let T: u32>(
    opened: [Opened<L, D, G>; R], table: [u64; T], upper: bool,
) -> [TermCell; R] {
    let mut result = [unbound(); R];
    for i in 0..R {
        let a = crate::expr_term_contract::read(opened[i]);
        if is_string(a.cell.datatype()) {
            result[i] = tagged(mapped(a.lexical, table, upper), a.language);
        }
    }
    result
}

#[test]
unconstrained fn strings_without_a_value() {
    let check = |bytes: [u8; 5], len: u32| ill_typed(BoundedVec::from_parts_unchecked(bytes, len));
    for bytes in [[0xef, 0xbf, 0xbd, 0, 0], [97, 0xef, 0xbf, 0xbd, 98], [0xef, 0xbf, 0xbc, 0xef, 0xbe], [97, 0, 0, 0, 0]] {
        let mut len = 5;
        while bytes[len - 1] == 0 { len = len - 1; }
        assert(!check(bytes, len));
        // The padding is not text, but U+0000 is.
        if len < 5 { assert(check(bytes, len + 1)); }
    }
    assert(!check([0; 5], 0) & check([0; 5], 1) & check([0; 5], 5));
    assert(check([97, 0, 98, 0, 0], 3) & check([0, 97, 0, 0, 0], 2));
    for last in [0xbe, 0xbf] {
        assert(check([0xef, 0xbf, last, 0, 0], 3) & check([97, 0xef, 0xbf, last, 98], 5));
        assert(check([97, 98, 0xef, 0xbf, last], 5));
    }
    assert(!ill_typed(BoundedVec::<u8, 1>::from_array([97])));
}

#[test]
fn boolean_terms_are_the_encoded_ones() {
    for value in [false, true] {
        assert(crate::table::equal_cell(boolean(std::hint::black_box(value)), encoded(value)));
    }
}
