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
    // Blank nodes carry identity and scope, never a spelling.
    pub(crate) original: TermCell,
    pub(crate) raw: BoundedTermOpening<L, D, G>,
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

pub(crate) fn check_read<let L: u32, let D: u32, let G: u32>(
    expected: TermCell, raw: BoundedTermOpening<L, D, G>,
) {
    let cell = crate::ops_core_suite::table_cell(open_bounded_cell(raw, expected.scope));
    assert(equal_cell(cell, expected), "lexical opening differs from input cell");
}

// The join proves the pair map. Bind each selected preimage to the
// complete joined cell, even when several occurrences use the same source.
pub fn joined<let A: u32, let R: u32, let W: u32, let L: u32, let D: u32, let G: u32>(
    source: [Opened<L,D,G>; A], table: Table<R,W>, column: u32, pairs: [[u32; 2]; R], side: u32,
) -> [Opened<L,D,G>; R] {
    gather(source, [false; A], false, table, column, pairs, side).0
}

// The extra payload can be a numeric interpretation computed once per
// source row. Use exactly the same checked indices for it and its opening.
pub(crate) fn gather<T, let A: u32, let R: u32, let W: u32, let L: u32, let D: u32, let G: u32>(
    source: [Opened<L,D,G>; A], payload: [T; A], padding: T,
    table: Table<R,W>, column: u32, pairs: [[u32; 2]; R], side: u32,
) -> ([Opened<L,D,G>; R], [T; R]) {
    assert((side < 2) & (column < W) & (table.len <= R), "numeric join column");
    let raw = BoundedTermOpening {
        bound: false, kind: 0, lexical: [0;L], lexical_len: 0, datatype: [0;D],
        datatype_len: 0, language: [0;G], language_len: 0, key: [0;31],
    };
    let empty = Opened {constructed: [], identity_only: false, original: unbound(), raw, cell: unbound()};
    let mut out = [empty; R];
    let mut values = [padding; R];
    for r in 0..R {
        let active = r < table.len;
        let index = if active { pairs[r][side] } else { 0 };
        assert(index < A, "numeric join index");
        let value = source[index];
        assert(!active | equal_cell(value.original, table.rows[r][column]), "numeric join operand");
        out[r] = if active { value } else { empty };
        values[r] = if active { payload[index] } else { padding };
    }
    (out, values)
}

pub fn open<let R: u32, let V: u32, let L: u32, let D: u32, let G: u32>(
    table: Table<R, V>, column: u32, raw: [BoundedTermOpening<L, D, G>; R],
) -> [Opened<L, D, G>; R] {
    assert((column < V) & (table.len <= R), "lexical column");
    let mut out = [Opened { constructed: [], identity_only: false, original: unbound(), raw: raw[0], cell: unbound() }; R];
    for i in 0..R {
        let c = table.rows[i][column];
        let cell = if (i < table.len) & (c.kind != KIND_BLANK_NODE) { c } else { unbound() };
        check_read(cell, raw[i]);
        let identity_only = crate::expr_compare::identity_only(c.kind, c.dt == DT_LANGSTRING);
        let original = if (i < table.len) & (c.kind == KIND_BLANK_NODE) { c } else { cell };
        out[i] = Opened { constructed: [], identity_only, original, raw: raw[i], cell };
    }
    out
}

pub fn constant<let L: u32, let D: u32, let G: u32>(
    cell: TermCell, raw: BoundedTermOpening<L, D, G>,
) -> Opened<L, D, G> {
    // Native and WebAssembly compilers fold constant hashes differently.
    // Use the verifier's public term kind when framing all three strings.
    // The opening checks the kind too, so a match uses precisely the
    // lengths pinned in the query. Keep those constant for later readers.
    let same_kind = cell.kind == raw.kind;
    // An empty language stays constant all the same. Without a lane for it,
    // its identifier is a literal instead of a hash.
    let read = if raw.language_len == 0 {
        for byte in raw.language { assert(byte == 0, "byte padding"); }
        opened_as(cell, pinned(raw, [], same_kind))
    } else {
        opened_as(cell, pinned(raw, raw.language, same_kind))
    };
    assert(cell.bound & raw.bound, "unbound fixed operand");
    Opened { constructed: [], identity_only: read.0, original: read.1, raw, cell: read.2 }
}

fn pinned<let L: u32, let D: u32, let G: u32, let H: u32>(
    raw: BoundedTermOpening<L, D, G>, language: [u8; H], same_kind: bool,
) -> BoundedTermOpening<L, D, H> {
    BoundedTermOpening {
        bound: raw.bound, kind: raw.kind,
        lexical: raw.lexical, lexical_len: if same_kind { raw.lexical_len } else { 0 },
        datatype: raw.datatype, datatype_len: if same_kind { raw.datatype_len } else { 0 },
        language, language_len: if same_kind { raw.language_len } else { 0 }, key: raw.key,
    }
}

fn opened_as<let L: u32, let D: u32, let G: u32>(
    cell: TermCell, raw: BoundedTermOpening<L, D, G>,
) -> (bool, TermCell, TermCell) {
    let opened = open(Table { rows: [[cell]], len: 1 }, 0, [raw])[0];
    (opened.identity_only, opened.original, opened.cell)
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

// Zero has one canonical spelling, so its cell is fixed when the library is
// compiled. A count that the program fixes to zero then needs no hash at all.
pub(crate) fn integer(negative: bool, magnitude: Field) -> TermCell {
    let zero = comptime { computed_integer(false, 0) };
    let computed = computed_integer(negative, magnitude);
    if magnitude == 0 { zero } else { computed }
}

/// The cells of numbers up to A, which count rows. A table of their terms is
/// cheaper than one hash. It is fixed when the library is compiled.
pub(crate) fn counts<let A: u32, let R: u32>(numbers: [Field; R]) -> [TermCell; R] {
    if A < COUNTED {
        let mut terms = [0; A + 1];
        for n in 0..A + 1 { terms[n] = COUNTS[n]; }
        numbers.map(|n: Field| {
            let mut cell = integer(false, 0);
            cell.enc = terms[n as u32];
            cell.key = cell.key + n * 1000000000000000000;
            cell
        })
    } else { numbers.map(|n: Field| integer(false, n)) }
}
global COUNTED: u32 = 65;
global COUNTS: [Field; COUNTED] = {
    let mut terms = [0; COUNTED];
    for n in 0..COUNTED { terms[n] = computed_integer(false, n as Field).enc; }
    terms
};

fn computed_integer(negative: bool, magnitude: Field) -> TermCell {
    magnitude.assert_max_bit_size::<128>();
    let value = magnitude as u128;
    let sign = negative & (value != 0);
    let text = crate::ops_number_format::integer::<40>(sign, magnitude);
    literal(text, "http://www.w3.org/2001/XMLSchema#integer".as_bytes(),
        crate::term_key::computed_key(sign, value, 0).1)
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
fn integer_cells_match_their_computed_spelling(magnitude_byte: u8) {
    // Zero uses a cell fixed at compile time; every value must equal the cell
    // that its own digits produce.
    let magnitude = magnitude_byte as Field;
    for value in [0, magnitude] {
        assert(crate::table::equal_cell(integer(false, value), computed_integer(false, value)));
        assert(crate::table::equal_cell(integer(true, value), computed_integer(true, value)));
        let one_more = computed_integer(false, value + 1);
        assert(!crate::table::equal_cell(integer(false, value), one_more));
    }
    assert(crate::table::equal_cell(integer(true, 0), integer(false, 0)));
}

#[test]
fn counts_match_their_computed_spelling() {
    let mut numbers = [0; COUNTED];
    for n in 0..COUNTED { numbers[n] = n as Field; }
    let computed = numbers.map(|n: Field| computed_integer(false, n));
    // One table holds every number, and a larger input has none.
    for n in 0..COUNTED {
        assert(crate::table::equal_cell(counts::<COUNTED - 1, 1>([numbers[n]])[0], computed[n]));
    }
    assert(crate::table::equal_row(counts::<COUNTED, COUNTED>(numbers), computed));
}

#[test(should_fail)]
fn integer_cells_keep_the_magnitude_range() {
    let _cell = integer(false, 340282366920938463463374607431768211456);
}

#[test]
fn lexical_percent_encoding_retains_embedded_zero() {
    let text = BoundedVec::<u8, 9>::from_array([97, 0, 47, 95, 46, 126, 45, 90, 52]);
    let encoded = encode_for_uri(text);
    assert_eq(encoded.len(), 13);
    for i in 0..13 { assert_eq(encoded.get(i), "a%00%2F_.~-Z4".as_bytes()[i]); }
}

#[test(should_fail_with = "lexical opening differs from input cell")]
fn fixed_operand_checks_the_pinned_spelling() {
    let mut raw = crate::ops_core_reads::integer(1);
    let cell = crate::ops_core_suite::table_cell(open_bounded_cell(raw, 0));
    raw.lexical[0] = 50;
    let _opened = constant(cell, raw);
}

#[test]
fn fixed_operand_without_a_language_keeps_its_cell() {
    let raw = crate::ops_core_reads::integer(1);
    let cell = crate::ops_core_suite::table_cell(open_bounded_cell(raw, 0));
    let opened = constant(cell, raw);
    assert(equal_cell(opened.cell, cell) & equal_cell(opened.original, cell));
    assert(!opened.identity_only);
    assert(cell.lang == crate::suite_constants::LANG_EMPTY);
}

#[test(should_fail_with = "byte padding")]
fn fixed_operand_without_a_language_has_no_language_bytes() {
    let mut raw = crate::ops_core_reads::integer(1);
    let cell = crate::ops_core_suite::table_cell(open_bounded_cell(raw, 0));
    raw.language[0] = 101;
    let _opened = constant(cell, raw);
}

#[test(should_fail_with = "unbound fixed operand")]
fn fixed_operand_rejects_padding() {
    let _opened = constant(unbound(), crate::ops_core_profile::empty::<1>());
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
