//! SPARQL value comparisons over authenticated operands. The same
//! openings feed arithmetic, EBV and the direct members of an IN list.
use crate::expr_core::{Lane, truth, FLOAT};
use crate::expr_compare::{relation, EQ};
use crate::ops_calendar::{fraction_order, moment, Moment};
use crate::ops_lexical::Opened;
use crate::ops_number::{plain, truth_value, Parsed};
use crate::suite_constants::{
    DT_BOOLEAN, DT_DATE, DT_DATETIME, DT_DATETIMESTAMP, DT_DOUBLE, DT_FLOAT, DT_LANGSTRING, DT_STRING,
};
use crate::table::{same_term, TermCell};
use std::collections::bounded_vec::BoundedVec;

pub struct Value<let L: u32> {
    cell: TermCell,
    number: Parsed<L>,
    // The spelling contains a character that no string value has.
    ill_typed: bool,
}

pub fn read<let L: u32, let D: u32, let G: u32>(
    opened: Opened<L, D, G>, number: Parsed<L>,
) -> Value<L> {
    Value { cell: opened.original, number, ill_typed: crate::ops_text::ill_typed(number.text) }
}

pub fn constant<let L: u32, let D: u32, let G: u32>(opened: Opened<L, D, G>) -> Value<L> {
    read(opened, crate::ops_number::read([opened])[0])
}

fn floating(dt: Field) -> bool { (dt == DT_FLOAT) | (dt == DT_DOUBLE) }

fn magnitude<let L: u32>(n: Parsed<L>) -> (u64, u64) {
    if n.ieee.ty == FLOAT { (n.ieee.bits & 0x7fffffff, 0x7f800000) }
    else { (n.ieee.bits & 0x7fffffffffffffff, 0x7ff0000000000000) }
}

// The effective Boolean value. A resource, a literal of another datatype and
// a literal without a value have none.
pub fn ebv<let L: u32>(x: Value<L>) -> (Lane<bool>, bool) {
    let n = x.number;
    let dt = x.cell.dt;
    if !x.cell.bound | (x.cell.kind != 3) { truth(false, true) }
    else if dt == DT_STRING { truth(n.text.len() != 0, x.ill_typed) }
    else if dt == DT_BOOLEAN {
        let (yes, valid) = truth_value(n.text);
        truth(yes, !valid)
    } else if n.exact {
        let mut nonzero = false;
        for i in 0..L {
            let b = n.text.get_unchecked(i);
            nonzero = nonzero | ((i < n.text.len()) & (b >= 49) & (b <= 57));
        }
        truth(nonzero, !plain(n))
    } else if floating(dt) {
        let (size, infinity) = magnitude(n);
        truth((size != 0) & (size <= infinity), !n.valid)
    } else { truth(false, true) }
}

fn clock(c: TermCell) -> bool { (c.dt == DT_DATETIME) | (c.dt == DT_DATETIMESTAMP) }

fn compare_instants<let L: u32, let M: u32>(
    x: BoundedVec<u8, L>, a: Moment, y: BoundedVec<u8, M>, b: Moment, op: u8,
) -> (Lane<bool>, bool) {
    assert(a.valid & b.valid, "calendar range");
    let (equal, before) = fraction_order(x, a.fraction, a.end, y, b.fraction, b.end);
    crate::expr_compare::time_relation(
        a.second, b.second, equal, before, op,
    )
}

fn formed(a: Moment) -> bool { a.valid | a.beyond }

// The operator table of SPARQL on two opened terms: a value comparison for
// two numbers, booleans, dates or dateTimes, and for two strings. Two other
// literals with values are different and have no order. A literal without a
// value compares only with itself.
pub fn compare<let L: u32, let M: u32>(x: Value<L>, y: Value<M>, op: u8) -> (Lane<bool>, bool) {
    let a = x.cell;
    let b = y.cell;
    let u = x.number;
    let v = y.number;
    let same = same_term(a, b);
    let (left, boolean_a) = truth_value(u.text);
    let (right, boolean_b) = truth_value(v.text);
    let boolean_a = boolean_a & (a.dt == DT_BOOLEAN);
    let boolean_b = boolean_b & (b.dt == DT_BOOLEAN);
    let number_a = plain(u) | (floating(a.dt) & u.valid);
    let number_b = plain(v) | (floating(b.dt) & v.valid);
    let date_a = a.dt == DT_DATE;
    let date_b = b.dt == DT_DATE;
    let at = moment(u.text, date_a, a.dt == DT_DATETIMESTAMP);
    let to = moment(v.text, date_b, b.dt == DT_DATETIMESTAMP);
    let time_a = (date_a | clock(a)) & formed(at);
    let time_b = (date_b | clock(b)) & formed(to);
    let string_a = (a.dt == DT_STRING) & !x.ill_typed;
    let string_b = (b.dt == DT_STRING) & !y.ill_typed;
    if !a.bound | !b.bound { truth(false, true) }
    else if (a.kind != 3) | (b.kind != 3) { truth(same, op != EQ) }
    else if (op == EQ) & same {
        let (size, infinity) = magnitude(u);
        truth(!(floating(a.dt) & u.valid & (size > infinity)), false)
    } else if plain(u) & plain(v) {
        truth(crate::ops_decimal::lexical_relation(u.text, v.text, op), false)
    } else if number_a & number_b { crate::ops_number::compare_direct(u, v, op) }
    else if boolean_a & boolean_b {
        truth(relation(left == right, !left & right, left & !right, op), false)
    } else if time_a & time_b & (date_a == date_b) {
        // A term has its own order also outside the timeline.
        if same { truth(relation(true, false, false, op), false) }
        else { compare_instants(u.text, at, v.text, to, op) }
    } else if string_a & string_b {
        truth(crate::ops_text::relation(u.text, v.text, op), false)
    } else {
        let valued_a = number_a | boolean_a | time_a | string_a | (a.dt == DT_LANGSTRING);
        let valued_b = number_b | boolean_b | time_b | string_b | (b.dt == DT_LANGSTRING);
        truth(false, (op != EQ) | !valued_a | !valued_b)
    }
}

// Whether an opened literal has a value that is not a number.
pub(crate) fn other_value<let L: u32>(cell: TermCell, text: BoundedVec<u8, L>) -> bool {
    let date = cell.dt == DT_DATE;
    let stamp = cell.dt == DT_DATETIMESTAMP;
    cell.bound & (cell.kind == 3) & (
        (cell.dt == DT_LANGSTRING)
            | ((cell.dt == DT_STRING) & !crate::ops_text::ill_typed(text))
            | ((cell.dt == DT_BOOLEAN) & truth_value(text).1)
            | ((date | stamp | (cell.dt == DT_DATETIME)) & formed(moment(text, date, stamp)))
    )
}

// Parse a keyless needle once for the entire public list. Moment
// retains the biased UTC second. A compact parameter has at most
// millisecond precision, so only nonzero trailing digits affect order.
pub(crate) struct TimeOperand<let L: u32> {
    cell: TermCell,
    text: BoundedVec<u8, L>,
    at: Moment,
    tail: bool,
}

pub(crate) fn read_time<let L: u32, let D: u32, let G: u32>(
    cell: TermCell, raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
) -> TimeOperand<L> {
    let text = lexical(raw);
    let date = cell.dt == DT_DATE;
    let stamp = cell.dt == DT_DATETIMESTAMP;
    let mut at = moment(text, date, stamp);
    let typed = date | stamp | (cell.dt == DT_DATETIME);
    at.valid = at.valid & typed;
    at.beyond = at.beyond & typed;
    let mut tail = false;
    for i in 0..L {
        tail = tail | (!date & (i >= at.fraction + 3) & (i < at.end)
            & (text.get_unchecked(i) != 48));
    }
    TimeOperand { cell, text, at, tail }
}

pub(crate) fn time_equality<let L: u32>(x: TimeOperand<L>, y: TimeOperand<L>) -> (Lane<bool>, bool) {
    if same_term(x.cell, y.cell) { truth(true, false) }
    else if !formed(x.at) | !formed(y.at) { truth(false, true) }
    else if (x.cell.dt == DT_DATE) != (y.cell.dt == DT_DATE) { truth(false, false) }
    else { compare_instants(x.text, x.at, y.text, y.at, EQ) }
}

pub(crate) fn time_parameter<let L: u32>(
    x: TimeOperand<L>, parameter: TermCell, op: u8,
) -> (Lane<bool>, bool) {
    let date = parameter.key_class == 8;
    let datetime = (parameter.key_class == 3) | (parameter.key_class == 4);
    if parameter.kind != 3 {
        truth(false, (op != EQ) | !parameter.bound)
    } else if (op == EQ) & same_term(x.cell, parameter) { truth(true, false) }
    else if !formed(x.at) { truth(false, true) }
    else if !date & !datetime {
        let valued = crate::ops_core_expr::valued(parameter);
        assert(!valued | !crate::ops_core_expr::keyless_time(parameter), "comparison without a lexical form");
        truth(false, (op != EQ) | !valued)
    } else if date != (x.cell.dt == DT_DATE) { truth(false, op != EQ) }
    else {
        assert(x.at.valid, "calendar range");
        let target = crate::ops_core_expr::temporal_payload_for_class(
            parameter.key, parameter.key_class,
        ) as u64;
        let time = (target ^ 0x8000000000000000) as i64;
        // The public key is a civil day or a signed millisecond count.
        let days = if date { time } else { 0 };
        assert((days >= -4000000) & (days <= 4000000));
        let rem = time % 1000;
        let before_epoch = rem < 0;
        let ms = if date { 0 } else { (rem + if before_epoch { 1000 } else { 0 }) as u32 };
        let whole = if date { days * 86400 }
            else { time / 1000 - before_epoch as i64 };
        crate::expr_compare::time_relation(
            x.at.second, (whole as u64) ^ 0x8000000000000000,
            (x.at.millis == ms) & !x.tail, x.at.millis < ms, op,
        )
    }
}

// The read checker has already authenticated the key and spelling. The
// noncompact class of a valid exact numeral proves it has nonzero digits
// beyond scale 18 or a magnitude outside the compact range. It cannot be
// equal to a compact exact number. IEEE promotion can still produce a tie.
pub(crate) struct DecimalImages {
    single: Field,
    double: Field,
}

fn lexical<let L: u32, let D: u32, let G: u32>(
    raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
) -> BoundedVec<u8, L> {
    assert(raw.lexical_len <= L);
    BoundedVec::from_parts_unchecked(raw.lexical, raw.lexical_len)
}

pub(crate) fn decimal_images<let L: u32, let D: u32, let G: u32>(
    raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
) -> DecimalImages {
    // Every spelling has both images, also one outside the exact tower.
    let parts = crate::term_float::parts(lexical(raw));
    let (_, _, bits, position) = crate::term_float::ranked_parts(parts, false);
    let single = crate::expr_arith::widen_float(
        crate::expr_arith::narrow_float(bits, position) as u64,
    );
    DecimalImages {
        single: crate::term_key::float_key(true, false, single).1,
        double: crate::term_key::float_key(true, false, bits).1,
    }
}

pub(crate) fn decimal_parameter(x: DecimalImages, other: TermCell) -> (Lane<bool>, bool) {
    if !other.bound { truth(false, true) }
    else if other.kind != 3 { truth(false, false) }
    else if other.key_class == 2 {
        let key = if other.dt == DT_FLOAT { x.single } else { x.double };
        truth(key == other.key, false)
    } else { truth(false, !crate::ops_core_expr::valued(other)) }
}

pub(crate) fn decimal_equality<let L: u32, let D: u32, let G: u32>(
    a: crate::suite_entry::BoundedTermOpening<L, D, G>,
    b: crate::suite_entry::BoundedTermOpening<L, D, G>,
) -> (Lane<bool>, bool) {
    truth(crate::ops_decimal::lexical_relation(lexical(a), lexical(b), EQ), false)
}

// Public numeric and calendar parameters with a compact key retain
// their reusable circuit. The read checker authenticates every private
// spelling. A non-keyable parameter uses the full pair comparison above.
pub(crate) fn compare_parameter<let L: u32, let D: u32, let G: u32>(
    cell: TermCell, raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
    parameter: TermCell, family: u8, op: u8,
) -> (Lane<bool>, bool) {
    if (op == EQ) & crate::ops_core_expr::keyless_exact(cell) {
        assert(parameter.key_class != 2, "comparison without a lexical form");
        truth(false, !parameter.bound
            | ((parameter.kind == 3) & !crate::ops_core_expr::valued(parameter)))
    } else if (op == EQ) | (family == 2) | (family == 3) {
        time_parameter(read_time(cell, raw), parameter, op)
    } else if family == 1 { compare_rank(cell, decimal_rank(raw), parameter, op) }
    else { truth(false, true) }
}

// The position of a decimal among the comparison keys, and its sign, which
// breaks a tie. Beyond the keys the position is that of the nearest end.
pub(crate) fn decimal_rank<let L: u32, let D: u32, let G: u32>(
    raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
) -> (Field, bool) {
    let (_, rank, negative) = crate::term_key::decimal_order(lexical(raw), crate::suite_constants::DT_DECIMAL, false);
    (rank, negative)
}

// `rank` is the decimal_rank of the cell's opening.
pub(crate) fn compare_rank(cell: TermCell, rank: (Field, bool), parameter: TermCell, op: u8) -> (Lane<bool>, bool) {
    let exact = crate::term_key::integer_datatype(cell.dt) | (cell.dt == crate::suite_constants::DT_DECIMAL);
    // Both sides lie between zero and twice the key offset.
    let target = if parameter.key_class == 1 { parameter.key - crate::ops_closed_numeric::PREFIX } else { 0 };
    let less = crate::term::bounded_lt::<241>(rank.0, target) | ((rank.0 == target) & rank.1);
    // An unavailable exact key cannot equal a full key.
    truth(relation(false, less, !less, op), !exact | (parameter.key_class != 1))
}

#[test]
fn decimal_images_round_in_both_public_widths() {
    // The first opening uses the bounded conversion. The second has
    // more fractional places than the bounded conversion supports.
    let mut narrow = crate::ops_core_profile::empty::<72>();
    narrow.lexical = [48; 72];
    narrow.lexical[1] = 46;
    narrow.lexical[71] = 49;
    narrow.lexical_len = 72;
    let mut wide = crate::ops_core_profile::empty::<75>();
    wide.lexical = [48; 75];
    wide.lexical[1] = 46;
    wide.lexical[74] = 49;
    wide.lexical_len = 75;
    let a = decimal_images(narrow);
    let b = decimal_images(wide);
    let zero = crate::term_key::float_key(true, false, 0).1;
    assert((a.single == zero) & (b.single == zero));
    assert_eq(a.double, crate::term_key::float_key(true, false, 0x316615e91d8f359d).1);
    assert_eq(b.double, crate::term_key::float_key(true, false, 0x30c69d9abe034955).1);
}

#[test]
fn ordered_parameters_retain_digits_beyond_the_comparison_key() {
    let mut cell = crate::table::unbound();
    cell.bound = true;
    cell.kind = 3;
    cell.key_class = 0x7f;
    cell.dt = crate::suite_constants::DT_DECIMAL;
    let mut raw = crate::ops_core_profile::empty::<21>();
    raw.lexical = "0.0000000000000000001".as_bytes();
    raw.lexical_len = 21;
    let mut target = cell;
    target.key_class = 1;
    target.key = crate::ops_closed_numeric::PREFIX + crate::ops_closed_numeric::OFFSET;
    let gt = crate::expr_compare::GT;
    assert(crate::expr_core::filter_accept(compare_parameter(cell, raw, target, 1, gt)));
    target.key = target.key + 1;
    assert(crate::expr_core::filter_accept(compare_parameter(
        cell, raw, target, 1, crate::expr_compare::LT,
    )));
    cell.dt = DT_DATETIME;
    let mut earlier = crate::ops_core_profile::empty::<25>();
    earlier.lexical = "1969-12-31T23:59:59.9991Z".as_bytes();
    earlier.lexical_len = 25;
    target.dt = DT_DATETIME;
    let public_text = std::collections::bounded_vec::BoundedVec::<u8, 24>::from_array(
        "1969-12-31T23:59:59.999Z".as_bytes(),
    );
    let parts = crate::term_key::calendar(public_text, false);
    target.key_class = parts.class;
    target.key = parts.key;
    assert(crate::expr_core::filter_accept(compare_parameter(cell, earlier, target, 3, gt)));
    cell.dt = DT_DATETIMESTAMP;
    cell.key_class = 0;
    assert(crate::expr_core::filter_accept(compare_parameter(cell, earlier, target, 3, gt)));
    earlier.lexical_len = 24;
    earlier.lexical[24] = 0;
    assert(compare_parameter(cell, earlier, target, 3, gt).1);
}

fn date_value<let N: u32>(text: [u8; N], datatype: [u8; 37]) -> Value<65> {
    let mut raw = crate::ops_core_profile::empty::<65>();
    raw.bound = true;
    raw.kind = 3;
    for i in 0..N { raw.lexical[i] = text[i]; }
    raw.lexical_len = N;
    for i in 0..37 { raw.datatype[i] = datatype[i]; }
    raw.datatype_len = 37;
    let key = crate::term_key::recompute(BoundedVec::<u8, N>::from_array(text), DT_DATE).1;
    raw.key = key.to_be_bytes::<31>();
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    constant(crate::ops_lexical::constant(cell, raw))
}

global DATE_NAME: [u8; 37] = "http://www.w3.org/2001/XMLSchema#date".as_bytes();

#[test]
fn a_date_outside_the_timeline_is_still_well_formed() {
    let far = date_value("999999999999-01-01".as_bytes(), DATE_NAME);
    let bad = date_value("999999999999-13-01".as_bytes(), DATE_NAME);
    let near = date_value("2024-01-01".as_bytes(), DATE_NAME);
    assert(crate::expr_core::filter_accept(compare(far, far, EQ)));
    assert(compare(far, bad, EQ).1 & compare(bad, near, EQ).1);
    let a = moment(far.number.text, true, false);
    assert(a.beyond & !a.valid);
    let mut text = far;
    text.cell.dt = DT_LANGSTRING;
    text.cell.enc = 1;
    let (result, error) = compare(text, far, EQ);
    assert(!result.value & !error & compare(text, far, crate::expr_compare::LT).1);
}

fn number_value<let N: u32>(text: [u8; N], datatype: [u8; 40], dt: Field) -> Value<65> {
    let mut raw = crate::ops_core_profile::empty::<65>();
    raw.bound = true;
    raw.kind = 3;
    for i in 0..N { raw.lexical[i] = text[i]; }
    raw.lexical_len = N;
    for i in 0..40 { raw.datatype[i] = datatype[i]; }
    raw.datatype_len = 40;
    let key = crate::term_key::recompute(BoundedVec::<u8, N>::from_array(text), dt).1;
    raw.key = key.to_be_bytes::<31>();
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    constant(crate::ops_lexical::constant(cell, raw))
}

#[test]
fn two_exact_numbers_compare_beyond_binary64() {
    let decimal = "http://www.w3.org/2001/XMLSchema#decimal".as_bytes();
    let integer = "http://www.w3.org/2001/XMLSchema#integer".as_bytes();
    let gt = crate::expr_compare::GT;
    let accept = |r: (Lane<bool>, bool)| crate::expr_core::filter_accept(r);
    let exact = crate::suite_constants::DT_DECIMAL;
    let a = number_value("1.0000000000000000001".as_bytes(), decimal, exact);
    let b = number_value("1.00000000000000000010".as_bytes(), decimal, exact);
    let one = number_value("1".as_bytes(), integer, crate::suite_constants::DT_INTEGER);
    assert(accept(compare(a, b, EQ)) & accept(compare(a, one, gt)));
    assert(!accept(compare(a, one, EQ)));
    let odd = number_value("9007199254740993".as_bytes(), integer, crate::suite_constants::DT_INTEGER);
    let even = number_value("9007199254740992".as_bytes(), integer, crate::suite_constants::DT_INTEGER);
    assert(accept(compare(odd, even, gt)) & !accept(compare(odd, even, EQ)));
}

#[test(should_fail_with="calendar range")]
fn a_date_outside_the_timeline_has_no_order() {
    let far = date_value("999999999999-01-01".as_bytes(), DATE_NAME);
    let _less = compare(date_value("2024-01-01".as_bytes(), DATE_NAME), far, crate::expr_compare::LT);
}
