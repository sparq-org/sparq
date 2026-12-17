//! Row-aligned preimages for private scalar operands. The byte string, kind,
//! datatype and language must jointly reproduce the authenticated RDF cell.
use crate::expr_core::{lane, StringLane};
use crate::expr_term_contract::{CheckedLexicalOpening, LexicalOpening};
use crate::suite_constants::{DT_LANGSTRING, DT_STRING, KIND_BLANK_NODE};
use crate::suite_entry::{BoundedTermOpening, open_bounded_cell};
use crate::table::{equal_cell, Table, TermCell, unbound};
use std::collections::bounded_vec::BoundedVec;

pub struct Opened<let L: u32, let D: u32, let G: u32> {
    constructed: [u8; 0],
    pub(crate) identity_only: bool,
    // Blank nodes have identity and scope but no exposed spelling.
    pub(crate) original: TermCell,
    raw: BoundedTermOpening<L, D, G>,
    cell: TermCell,
}

impl<let L: u32, let D: u32, let G: u32> CheckedLexicalOpening<L, D, G> for Opened<L, D, G> {
    fn open_lexical(self) -> LexicalOpening<L, D, G> {
        let r = self.raw;
        LexicalOpening {
            cell: crate::ops_core_expr::term_contract(self.cell),
            lexical: BoundedVec::from_parts_unchecked(r.lexical, r.lexical_len),
            datatype: BoundedVec::from_parts_unchecked(r.datatype, r.datatype_len),
            language: BoundedVec::from_parts_unchecked(r.language, r.language_len),
        }
    }
}

pub fn open<let R: u32, let V: u32, let L: u32, let D: u32, let G: u32>(
    table: Table<R, V>, column: u32, raw: [BoundedTermOpening<L, D, G>; R],
) -> [Opened<L, D, G>; R] {
    assert((column < V) & (table.len <= R), "lexical column");
    let mut out = [Opened { constructed: [], identity_only: false, original: unbound(), raw: raw[0], cell: unbound() }; R];
    for i in 0..R {
        let c = table.rows[i][column];
        // No operation here exposes the internal spelling of a blank node.
        let expected = if (i < table.len) & (c.kind != KIND_BLANK_NODE) { c } else { unbound() };
        let cell = crate::ops_core_suite::table_cell(open_bounded_cell(raw[i], 0));
        assert(equal_cell(cell, expected), "lexical opening differs from input cell");
        let identity_only = crate::expr_compare::identity_only(c.kind, c.dt == DT_LANGSTRING);
        let original = if (i < table.len) & (c.kind == KIND_BLANK_NODE) { c } else { cell };
        out[i] = Opened { constructed: [], identity_only, original, raw: raw[i], cell };
    }
    out
}

pub fn constant<let L: u32, let D: u32, let G: u32>(
    cell: TermCell, raw: BoundedTermOpening<L, D, G>,
) -> Opened<L, D, G> {
    open(Table { rows: [[cell]], len: 1 }, 0, [raw])[0]
}

pub(crate) fn bytes<let N: u32>(s: StringLane<N>) -> BoundedVec<u8, N> {
    BoundedVec::from_parts_unchecked(s.bytes, s.len)
}

pub(crate) fn literal<let N: u32, let D: u32>(
    value: BoundedVec<u8, N>, datatype: [u8; D], key: Field,
) -> TermCell {
    let dt = BoundedVec::<u8, D>::from_array(datatype);
    crate::ops_core_suite::table_cell(crate::term::open_term(
        3, value, dt, BoundedVec::<u8, 0>::new(), key.to_be_bytes::<31>(), 0,
    ))
}

pub(crate) fn string<let N: u32>(value: BoundedVec<u8, N>) -> TermCell {
    let (_, key) = crate::term_key::string_key(value);
    literal(value, "http://www.w3.org/2001/XMLSchema#string".as_bytes(), key)
}

fn iri<let N: u32>(value: BoundedVec<u8, N>) -> TermCell {
    let empty = BoundedVec::<u8, 0>::new();
    crate::ops_core_suite::table_cell(crate::term::open_term(1, value, empty, empty, [0; 31], 0))
}

pub fn make_iri<let R: u32, let L: u32, let D: u32, let G: u32, let B: u32>(
    opened: [Opened<L, D, G>; R], base: [u8; B], len: u32,
) -> [TermCell; R] {
    let base = crate::expr_term::from_bytes(base, len);
    let mut result = [unbound(); R];
    for r in 0..R {
        let (value, err) = crate::expr_term::resolve_iri((lane(opened[r]), false), base);
        if !err { result[r] = iri(bytes(value.value)); }
    }
    result
}

fn length<let N: u32>(value: BoundedVec<u8, N>) -> TermCell {
    // The checked lexical adapter validated UTF-8, so each non-continuation
    // byte begins exactly one scalar value, including an embedded U+0000.
    let mut count: Field = 0;
    for i in 0..N {
        let first = (value.get_unchecked(i) & 192) != 128;
        count = count + ((i < value.len()) & first) as Field;
    }
    integer(false, count)
}

pub(crate) fn integer(negative: bool, magnitude: Field) -> TermCell {
    let n = crate::expr_core::exact(crate::expr_core::INTEGER, negative, magnitude * crate::expr_core::SCALE);
    let (term, _) = crate::expr_to_term::numeric::<crate::ops_closed_extend::SuiteEncoder>((lane(n), false));
    crate::ops_closed_extend::table_cell(term.value)
}

fn hex(n: u8) -> u8 {
    if n < 10 { n + 48 } else { n + 55 }
}

// XPath's fixed-str adapter skips zeros. RDF strings use an explicit length.
fn encode_for_uri<let N: u32>(value: BoundedVec<u8, N>) -> BoundedVec<u8, N * 3> {
    // Each step writes a full triplet. A short step leaves zeroes which
    // the next step overwrites. At iteration i, used <= 3*i by construction.
    let mut out = [0; N * 3];
    let mut used: u32 = 0;
    for i in 0..N {
        let b = value.get_unchecked(i);
        let unreserved = ((b >= 97) & (b <= 122)) | ((b >= 65) & (b <= 90))
            | ((b >= 48) & (b <= 57)) | (b == 45) | (b == 46) | (b == 95) | (b == 126);
        let escape = (i < value.len()) & !unreserved;
        out[used] = if escape { 37 } else { b };
        out[used + 1] = if escape { hex(b >> 4) } else { 0 };
        out[used + 2] = if escape { hex(b & 15) } else { 0 };
        used = used + (i < value.len()) as u32 + 2 * escape as u32;
    }
    BoundedVec::from_parts_unchecked(out, used)
}

// Operation numbers are fixed in the plan and emitted as program constants.
pub fn project<let R: u32, let L: u32, let D: u32, let G: u32>(
    opened: [Opened<L, D, G>; R], op: u8,
) -> [TermCell; R] {
    assert((op >= 32) & (op <= 36), "lexical operation");
    let mut result = [unbound(); R];
    for r in 0..R {
        let input = (lane(opened[r]), false);
        if op == 32 {
            let (text, error) = crate::expr_term::str_value(input);
            if !error { result[r] = string(bytes(text.value)); }
        } else if op == 33 {
            let (tag, error) = crate::expr_term::lang(input);
            if !error { result[r] = string(bytes(tag.value)); }
        } else if op == 34 {
            let (datatype, error) = crate::expr_term::datatype(input);
            if !error { result[r] = iri(bytes(datatype.value.lexical)); }
        } else {
            let a = crate::expr_term_contract::read(opened[r]);
            let dt = a.cell.datatype();
            if (dt == DT_STRING) | (dt == DT_LANGSTRING) {
                result[r] = if op == 35 { length(a.lexical) }
                    else { string(encode_for_uri(a.lexical)) };
            }
        }
    }
    result
}

#[test]
fn lexical_percent_encoding_retains_embedded_zero() {
    let text = BoundedVec::<u8, 9>::from_array([97, 0, 47, 95, 46, 126, 45, 90, 52]);
    let encoded = encode_for_uri(text);
    assert_eq(encoded.len(), 13);
    for i in 0..13 { assert_eq(encoded.get(i), "a%00%2F_.~-Z4".as_bytes()[i]); }
}

#[test(should_fail_with = "lexical opening differs from input cell")]
fn lexical_last_byte_must_match_iri_identity() {
    let mut raw = crate::ops_core_profile::empty::<256>();
    raw.bound = true;
    raw.kind = 1;
    raw.lexical_len = 256;
    raw.lexical = [97; 256];
    let cell = crate::ops_core_suite::table_cell(open_bounded_cell(raw, 0));
    raw.lexical[255] = 98;
    let _opened = open(Table { rows: [[cell]], len: 1 }, 0, [raw]);
}
