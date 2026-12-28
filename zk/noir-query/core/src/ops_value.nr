//! SPARQL value comparisons over authenticated operands. The same
//! openings feed arithmetic, EBV and the direct members of an IN list.
use crate::expr_core::{Lane, truth, FLOAT};
use crate::expr_compare::{relation, EQ};
use crate::ops_calendar::{fraction_order, is_stamp, moment, Moment};
use crate::ops_lexical::Opened;
use crate::ops_number::{amount, plain, truth_value, Parsed};
use crate::suite_constants::{
    DT_BOOLEAN, DT_DATE, DT_DATETIME, DT_DOUBLE, DT_FLOAT, DT_LANGSTRING,
};
use crate::table::{same_term, TermCell};
use std::collections::bounded_vec::BoundedVec;

pub struct Value<let L: u32> {
    cell: TermCell,
    number: Parsed<L>,
    stamp: bool,
    xsd: bool,
}

pub fn read<let L: u32, let D: u32, let G: u32>(
    opened: Opened<L, D, G>, number: Parsed<L>,
) -> Value<L> {
    let dt = crate::expr_term_contract::read(opened).datatype;
    let prefix = "http://www.w3.org/2001/XMLSchema#".as_bytes();
    let mut xsd = true;
    for i in 0..prefix.len() {
        xsd = xsd & (crate::term_key::at(dt, i) == prefix[i]);
    }
    Value { cell: opened.original, number, stamp: is_stamp(dt), xsd }
}

pub fn constant<let L: u32, let D: u32, let G: u32>(opened: Opened<L, D, G>) -> Value<L> {
    read(opened, crate::ops_number::read([opened])[0])
}

fn floating(dt: Field) -> bool { (dt == DT_FLOAT) | (dt == DT_DOUBLE) }

fn magnitude<let L: u32>(n: Parsed<L>) -> (u64, u64) {
    if n.ieee.ty == FLOAT { (n.ieee.bits & 0x7fffffff, 0x7f800000) }
    else { (n.ieee.bits & 0x7fffffffffffffff, 0x7ff0000000000000) }
}

pub fn ebv<let L: u32>(x: Value<L>) -> (Lane<bool>, bool) {
    let n = x.number;
    let dt = x.cell.dt;
    if !x.cell.bound | (x.cell.kind != 3) { truth(false, true) }
    else if crate::ops_text::is_string(dt) { truth(n.text.len() != 0, false) }
    else if dt == DT_BOOLEAN { truth(truth_value(n.text).0, false) }
    else if n.exact {
        let mut nonzero = false;
        for i in 0..L {
            let b = n.text.get_unchecked(i);
            nonzero = nonzero | ((i < n.text.len()) & (b >= 49) & (b <= 57));
        }
        truth(plain(n) & nonzero, false)
    } else if floating(dt) {
        let (size, infinity) = magnitude(n);
        truth(n.valid & (size != 0) & (size <= infinity), false)
    } else { truth(false, true) }
}

fn temporal<let L: u32>(x: Value<L>) -> bool {
    (x.cell.dt == DT_DATE) | (x.cell.dt == DT_DATETIME) | x.stamp
}

fn compare_instants<let L: u32, let M: u32>(
    x: BoundedVec<u8, L>, a: Moment, y: BoundedVec<u8, M>, b: Moment, op: u8,
) -> (Lane<bool>, bool) {
    assert(a.valid & b.valid, "calendar range");
    let (equal, before) = fraction_order(x, a.fraction, a.end, y, b.fraction, b.end);
    crate::expr_compare::time_relation(
        a.second, b.second, equal, before, a.zoned != b.zoned, 50400, op,
    )
}

fn compare_time<let L: u32, let M: u32>(x: Value<L>, y: Value<M>, op: u8) -> (Lane<bool>, bool) {
    let a = moment(x.number.text, x.cell.dt == DT_DATE, x.stamp);
    let b = moment(y.number.text, y.cell.dt == DT_DATE, y.stamp);
    let tagged = (x.cell.dt == DT_LANGSTRING) | (y.cell.dt == DT_LANGSTRING);
    if (temporal(x) & !formed(a)) | (temporal(y) & !formed(b)) { truth(false, true) }
    else if !temporal(x) | !temporal(y) { truth(false, !tagged | (op != EQ)) }
    else if (x.cell.dt == DT_DATE) != (y.cell.dt == DT_DATE) { truth(false, op != EQ) }
    else { compare_instants(x.number.text, a, y.number.text, b, op) }
}

fn formed(a: Moment) -> bool { a.valid | a.beyond }

pub fn compare<let L: u32, let M: u32>(x: Value<L>, y: Value<M>, op: u8) -> (Lane<bool>, bool) {
    let a = x.cell;
    let b = y.cell;
    let u = x.number;
    let v = y.number;
    let same = same_term(a, b);
    let tagged = (a.dt == DT_LANGSTRING) | (b.dt == DT_LANGSTRING);
    if !a.bound | !b.bound { truth(false, true) }
    else if (a.kind != 3) | (b.kind != 3) { truth(same, op != EQ) }
    else if (op == EQ) & same {
        let (size, infinity) = magnitude(u);
        truth(!(floating(a.dt) & u.valid & (size > infinity)), false)
    } else if temporal(x) | temporal(y) { compare_time(x, y, op) }
    else if tagged & ((a.dt != b.dt) | (a.lang != b.lang)) { truth(false, op != EQ) }
    else if (a.dt == DT_BOOLEAN) | (b.dt == DT_BOOLEAN) {
        let (left, valid_a) = truth_value(u.text);
        let (right, valid_b) = truth_value(v.text);
        truth(relation(left == right, !left & right, left & !right, op),
            !valid_a | !valid_b | (a.dt != b.dt))
    } else if plain(u) & plain(v) {
        truth(crate::ops_decimal::lexical_relation(u.text, v.text, op), false)
    } else if u.valid & v.valid {
        if (L <= 72) & (M <= 72) {
            crate::ops_number::compare_bounded::<72>(amount(u), amount(v), op)
        } else { crate::ops_number::compare(amount(u), amount(v), op) }
    } else if (a.dt == b.dt) & (tagged | (x.xsd & !u.exact & !floating(a.dt))) {
        truth(crate::ops_text::relation(u.text, v.text, op), false)
    } else { truth(false, true) }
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
    let stamp = cell.dt == crate::suite_constants::DT_DATETIMESTAMP;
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
        truth(false, (op != EQ) | (parameter.dt != DT_LANGSTRING))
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
            (x.at.millis == ms) & !x.tail, x.at.millis < ms,
            x.at.zoned != (parameter.key_class == 3), 50400, op,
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
    valid: bool,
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
    let (n, valid) = crate::ops_decimal::parse(lexical(raw), crate::suite_constants::DT_DECIMAL);
    // Keep one conversion call site until Noir unrolls the two precisions.
    // Inlining both before specializing the expression can exhaust the compiler stack.
    let mut keys = [0; 2];
    for i in 0..2 {
        let single = i == 0;
        let bits = crate::ops_decimal::ieee::<L>(n, single);
        let wide = if single { crate::expr_arith::widen_float(bits) } else { bits };
        keys[i] = crate::term_key::float_key(true, false, wide).1;
    }
    DecimalImages { single: keys[0], double: keys[1], valid }
}

pub(crate) fn decimal_parameter(x: DecimalImages, other: TermCell) -> (Lane<bool>, bool) {
    if !other.bound { truth(false, true) }
    else if (other.kind != 3) | (other.dt == DT_LANGSTRING) | (other.key_class == 1) {
        truth(false, false)
    } else if other.key_class == 2 {
        let key = if other.dt == DT_FLOAT { x.single } else { x.double };
        truth(key == other.key, !x.valid)
    } else { truth(false, !x.valid | !crate::ops_key_number::nan(other)) }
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
        truth(false, (family != 1) | (parameter.key_class != 1))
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
    assert(a.valid & b.valid & (a.single == zero) & (b.single == zero));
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
    cell.dt = crate::suite_constants::DT_DATETIMESTAMP;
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

#[test(should_fail_with="calendar range")]
fn a_date_outside_the_timeline_has_no_order() {
    let far = date_value("999999999999-01-01".as_bytes(), DATE_NAME);
    let _less = compare(date_value("2024-01-01".as_bytes(), DATE_NAME), far, crate::expr_compare::LT);
}
