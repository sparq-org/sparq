//! `ops_value::compare` against the comparison of the two spellings.
use crate::expr_compare::{EQ, LT};
use crate::expr_core::{Lane, truth};
use crate::ops_calendar::moment;
use crate::ops_number::{plain, truth_value};
use crate::ops_value::{compare, fixed, Operand};
use crate::suite_constants::{
    DT_BOOLEAN, DT_DATE, DT_DATETIME, DT_DATETIMESTAMP, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_INTEGER,
    DT_LANGSTRING, DT_STRING,
};
use crate::table::{same_term, TermCell};
use std::collections::bounded_vec::BoundedVec;

pub(crate) struct Term<let L: u32> {
    pub(crate) cell: TermCell,
    pub(crate) raw: crate::suite_entry::BoundedTermOpening<L, 53, 2>,
    text: BoundedVec<u8, L>,
    opened: crate::ops_lexical::Opened<L, 53, 2>,
    number: crate::ops_number::Parsed<L>,
    pub(crate) at: crate::ops_calendar::Moment,
    pub(crate) ill_typed: bool,
}

// A name of an XSD datatype, padded with zeros.
fn xsd<let N: u32>(name: str<N>) -> ([u8; 53], u32) {
    let mut out = [0; 53];
    let space = "http://www.w3.org/2001/XMLSchema#".as_bytes();
    for i in 0..33 { out[i] = space[i]; }
    for i in 0..N { out[33 + i] = name.as_bytes()[i]; }
    (out, 33 + N)
}

fn named(dt: Field) -> ([u8; 53], u32) {
    if dt == DT_BOOLEAN { xsd("boolean") } else if dt == DT_DATE { xsd("date") }
    else if dt == DT_DATETIME { xsd("dateTime") } else if dt == DT_DATETIMESTAMP { xsd("dateTimeStamp") }
    else if dt == DT_DECIMAL { xsd("decimal") } else if dt == DT_DOUBLE { xsd("double") }
    else if dt == DT_FLOAT { xsd("float") } else if dt == DT_INTEGER { xsd("integer") }
    else if dt == DT_STRING { xsd("string") }
    else { ("http://www.w3.org/1999/02/22-rdf-syntax-ns#langString".as_bytes(), 53) }
}

pub(crate) struct Spelling<let L: u32> { lexical: [u8; L], len: u32, dt: Field }

pub(crate) fn literal<let N: u32, let L: u32>(value: str<N>, dt: Field) -> Spelling<L> {
    let bytes = value.as_bytes();
    let mut lexical = [0; L];
    for i in 0..N { lexical[i] = bytes[i]; }
    Spelling { lexical, len: N, dt }
}

// One copy for all lengths, which keeps the tests quick to compile.
#[inline_never]
pub(crate) unconstrained fn term<let L: u32>(value: Spelling<L>) -> Term<L> {
    let Spelling { lexical, len: lexical_len, dt } = value;
    let mut raw = crate::suite_entry::BoundedTermOpening::<L, 53, 2> {
        bound: true, kind: 3, lexical, lexical_len, datatype: [0; 53], datatype_len: 0,
        language: [0; 2], language_len: 0, key: [0; 31],
    };
    let (name, len) = named(dt);
    raw.datatype = name;
    raw.datatype_len = len;
    if dt == DT_LANGSTRING { raw.language = "en".as_bytes(); raw.language_len = 2; }
    let text = BoundedVec::from_parts_unchecked(raw.lexical, lexical_len);
    raw.key = crate::term_key::recompute(text, dt).1.to_be_bytes::<31>();
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let opened = crate::ops_lexical::constant(cell, raw);
    Term {
        cell, raw, text, opened, number: crate::ops_number::read([opened])[0],
        at: moment(text, dt == DT_DATE, dt == DT_DATETIMESTAMP), ill_typed: crate::ops_text::ill_typed(text),
    }
}

// The comparison of two spellings, byte by byte and digit by digit.
#[inline_never]
pub(crate) unconstrained fn spelled<let L: u32, let M: u32>(x: Term<L>, y: Term<M>, op: u8) -> (Lane<bool>, bool) {
    let (a, b) = (x.cell, y.cell);
    let relation = crate::expr_compare::relation;
    let floating = |dt: Field| (dt == DT_FLOAT) | (dt == DT_DOUBLE);
    let (u, v) = (x.number, y.number);
    let same = same_term(a, b);
    let (left, boolean_a) = truth_value(x.text);
    let (right, boolean_b) = truth_value(y.text);
    let boolean_a = boolean_a & (a.dt == DT_BOOLEAN);
    let boolean_b = boolean_b & (b.dt == DT_BOOLEAN);
    let number_a = plain(u) | (floating(a.dt) & u.valid);
    let number_b = plain(v) | (floating(b.dt) & v.valid);
    let timed = |dt: Field| (dt == DT_DATE) | (dt == DT_DATETIME) | (dt == DT_DATETIMESTAMP);
    let (at, to) = (x.at, y.at);
    let time_a = timed(a.dt) & (at.valid | at.beyond);
    let time_b = timed(b.dt) & (to.valid | to.beyond);
    let string_a = (a.dt == DT_STRING) & !x.ill_typed;
    let string_b = (b.dt == DT_STRING) & !y.ill_typed;
    if number_a & number_b {
        if plain(u) & plain(v) { truth(crate::ops_decimal::lexical_relation(x.text, y.text, op), false) }
        else { crate::ops_number::compare_direct(u, v, op) }
    } else if (op == EQ) & same { truth(true, false) }
    else if boolean_a & boolean_b {
        truth(relation(left == right, !left & right, left & !right, op), false)
    } else if time_a & time_b & ((a.dt == DT_DATE) == (b.dt == DT_DATE)) {
        let (equal, before) = crate::ops_calendar::fraction_order(x.text, at, y.text, to);
        crate::expr_compare::time_relation(at.second, to.second, equal, before, op)
    } else if string_a & string_b {
        let p = crate::expr_term::text::<L + M, L>(x.text).value;
        let q = crate::expr_term::text::<L + M, M>(y.text).value;
        truth(crate::expr_compare::string_compare(p, q, op), false)
    } else {
        let valued_a = number_a | boolean_a | time_a | string_a | (a.dt == DT_LANGSTRING);
        let valued_b = number_b | boolean_b | time_b | string_b | (b.dt == DT_LANGSTRING);
        truth(false, (op != EQ) | !valued_a | !valued_b)
    }
}

#[inline_never]
unconstrained fn compared<let W: u32>(x: Operand<W>, y: Operand<W>, op: u8) -> (Lane<bool>, bool) {
    compare(x, y, op)
}

#[inline_never]
unconstrained fn operand<let L: u32, let W: u32>(x: Term<L>) -> Operand<W> { fixed(x.opened) }

unconstrained fn agree<let L: u32, let M: u32, let A: u32, let B: u32, let W: u32>(
    left: [Spelling<L>; A], right: [Spelling<M>; B], _words: [bool; W],
) {
    let mut terms = [term(right[0]); B];
    for j in 1..B { terms[j] = term(right[j]); }
    let mut values: [Operand<W>; B] = [operand(terms[0]); B];
    for j in 1..B { values[j] = operand(terms[j]); }
    for i in 0..A {
        let x = term(left[i]);
        let value: Operand<W> = operand(x);
        for j in 0..B {
            for op in 0..5 {
                let (result, error) = compared(value, values[j], op as u8);
                let (expected, failed) = spelled(x, terms[j], op as u8);
                assert(error == failed, "comparison error");
                assert(error | (result.value == expected.value), "comparison value");
            }
        }
    }
}

pub(crate) fn numbers<let L: u32>() -> [Spelling<L>; 26] {
    [
        literal("0", DT_INTEGER), literal("-0", DT_INTEGER), literal("-0.0", DT_DECIMAL),
        literal("1", DT_INTEGER), literal("+01.00", DT_DECIMAL), literal("-1", DT_INTEGER),
        literal("-1.5", DT_DECIMAL), literal("-1.05", DT_DECIMAL), literal("1.5", DT_DECIMAL),
        literal(".5", DT_DECIMAL), literal("-.5", DT_DECIMAL), literal("10", DT_INTEGER),
        literal("9007199254740993", DT_INTEGER), literal("9007199254740992", DT_INTEGER),
        literal("170141183460469231731687303715884105729", DT_INTEGER),
        literal("0.0000000000000000000000001", DT_DECIMAL),
        literal("0.00000000000000000000000010", DT_DECIMAL),
        literal("0.1", DT_DECIMAL), literal("0.1", DT_FLOAT), literal("0.1", DT_DOUBLE),
        literal("-0", DT_DOUBLE), literal("INF", DT_FLOAT), literal("-INF", DT_DOUBLE),
        literal("NaN", DT_DOUBLE), literal("9007199254740993", DT_DOUBLE), literal("1e-1", DT_INTEGER),
    ]
}

pub(crate) fn others<let L: u32>() -> [Spelling<L>; 25] {
    [
        literal("true", DT_BOOLEAN), literal("1", DT_BOOLEAN), literal("0", DT_BOOLEAN),
        literal("yes", DT_BOOLEAN), literal("", DT_STRING), literal("a", DT_STRING),
        literal("ab", DT_STRING), literal("b", DT_STRING), literal("é", DT_STRING),
        literal("0123456789012345678901234567890", DT_STRING),
        literal("01234567890123456789012345678901", DT_STRING),
        literal("0123456789012345678901234567890a", DT_STRING),
        literal("a\0", DT_STRING), literal("a", DT_LANGSTRING), literal("b", DT_LANGSTRING),
        literal("2024-02-29", DT_DATE), literal("2024-02-29Z", DT_DATE), literal("2024-02-30", DT_DATE),
        literal("2024-02-29T00:00:00", DT_DATETIME), literal("2024-02-29T00:00:00.000001Z", DT_DATETIME),
        literal("2024-02-29T01:00:00.0000010+01:00", DT_DATETIMESTAMP),
        literal("2024-02-29T00:00:00", DT_DATETIMESTAMP), literal("2024-02-29T00:00:00.00000100000001Z", DT_DATETIME),
        literal("-0044-03-15", DT_DATE), literal("1", DT_INTEGER),
    ]
}

#[test]
unconstrained fn numbers_agree_with_their_digits() {
    agree(numbers::<65>(), numbers::<65>(), [false; 3]);
}

#[test]
unconstrained fn long_numbers_agree_with_their_digits() {
    let far: [Spelling<75>; 9] = [
        literal("100000000000000000000000000000000000000000000000000000000000000000000000000", DT_INTEGER),
        literal("-10000000000000000000000000000000000000000000000000000000000000000000000000", DT_INTEGER),
        literal("999999999999999999999999999999999999999999999999999999999999999999999999.9", DT_DECIMAL),
        literal(".00000000000000000000000000000000000000000000000000000000000000000000000001", DT_DECIMAL),
        literal("-.0000000000000000000000000000000000000000000000000000000000000000000000001", DT_DECIMAL),
        literal("0", DT_INTEGER), literal("0.1", DT_DECIMAL), literal("-1.5", DT_DECIMAL),
        literal("0.1", DT_FLOAT),
    ];
    agree(far, far, [false; 5]);
    agree(far, numbers::<65>(), [false; 4]);
}

#[test]
unconstrained fn other_literals_agree_with_their_spellings() {
    agree(others::<65>(), others::<65>(), [false; 3]);
}

#[test]
unconstrained fn long_literals_agree_with_their_spellings() {
    let long: [Spelling<137>; 6] = [
        literal("0123456789012345678901234567890", DT_STRING),
        literal("01234567890123456789012345678901", DT_STRING),
        literal("a", DT_STRING), literal("true", DT_BOOLEAN),
        literal("2024-02-29T01:00:00.0000010+01:00", DT_DATETIMESTAMP),
        literal("2024-02-29T00:00:00.00000000000000000000000000000000000000000000000000000000000000000000000000000001Z", DT_DATETIME),
    ];
    agree(long, others::<65>(), [false; 5]);
    agree(long, long, [false; 5]);
}

fn accepts(input: (Lane<bool>, bool)) -> bool { crate::expr_core::filter_accept(input) }

fn read<let N: u32>(value: str<N>, dt: Field) -> Operand<3> {
    // Safety: a test of the comparison can use any operand.
    let term = unsafe { term::<65>(literal(value, dt)) };
    fixed(term.opened)
}

#[test]
fn a_resource_equals_only_itself() {
    let mut cell = crate::table::unbound();
    let one = read("1", DT_INTEGER);
    let row = crate::ops_core_profile::empty::<65>();
    let input = crate::table::Table { rows: [[cell]], len: 0 };
    let opened = crate::ops_lexical::open(input, 0, [row]);
    let absent: Operand<3> = crate::ops_value::operands(opened, crate::ops_number::read(opened))[0];
    assert(compare(one, absent, EQ).1 & compare(absent, absent, EQ).1);
    let mut raw = row;
    raw.bound = true;
    raw.kind = 1;
    raw.lexical[0] = 97;
    raw.lexical_len = 1;
    cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let iri: Operand<3> = fixed(crate::ops_lexical::constant(cell, raw));
    assert(accepts(compare(iri, iri, EQ)) & compare(iri, iri, LT).1);
    let (value, error) = compare(iri, one, EQ);
    assert(!value.value & !error);
}

#[test]
fn a_date_outside_the_timeline_is_still_well_formed() {
    let far = read("999999999999-01-01", DT_DATE);
    let bad = read("999999999999-13-01", DT_DATE);
    let near = read("2024-01-01", DT_DATE);
    assert(accepts(compare(far, far, EQ)) & accepts(compare(far, far, crate::expr_compare::LE)));
    assert(compare(far, bad, EQ).1 & compare(bad, near, EQ).1);
    let tagged = read("a", DT_LANGSTRING);
    let (result, error) = compare(tagged, far, EQ);
    assert(!result.value & !error & compare(tagged, far, LT).1);
}

#[test(should_fail_with="calendar range")]
fn a_date_outside_the_timeline_has_no_order() {
    let _less = compare(read("2024-01-01", DT_DATE), read("999999999999-01-01", DT_DATE), LT);
}

#[test(should_fail_with="calendar range")]
fn a_date_outside_the_timeline_equals_no_other() {
    let _equal = compare(read("2024-01-01", DT_DATE), read("999999999999-01-01", DT_DATE), EQ);
}
