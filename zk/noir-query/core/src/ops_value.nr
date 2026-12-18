//! SPARQL value comparisons over authenticated operands. The same
//! openings feed arithmetic, EBV and the direct members of an IN list.
use crate::expr_core::{Lane, truth, FLOAT};
use crate::expr_compare::{relation, EQ};
use crate::ops_calendar::{fraction_order, is_stamp, moment};
use crate::ops_lexical::Opened;
use crate::ops_number::{amount, plain, truth_value, Parsed};
use crate::suite_constants::{
    DT_BOOLEAN, DT_DATE, DT_DATETIME, DT_DOUBLE, DT_FLOAT, DT_LANGSTRING,
};
use crate::table::{same_term, TermCell};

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

fn compare_time<let L: u32, let M: u32>(x: Value<L>, y: Value<M>, op: u8) -> (Lane<bool>, bool) {
    let a = moment(x.number.text, x.cell.dt == DT_DATE, x.stamp);
    let b = moment(y.number.text, y.cell.dt == DT_DATE, y.stamp);
    let tagged = (x.cell.dt == DT_LANGSTRING) | (y.cell.dt == DT_LANGSTRING);
    if (temporal(x) & !a.valid) | (temporal(y) & !b.valid) { truth(false, true) }
    else if !temporal(x) | !temporal(y) { truth(false, !tagged | (op != EQ)) }
    else if (x.cell.dt == DT_DATE) != (y.cell.dt == DT_DATE) { truth(false, op != EQ) }
    else {
        let (equal, before) = fraction_order(
            x.number.text, a.fraction, a.end, y.number.text, b.fraction, b.end,
        );
        crate::expr_compare::time_relation(
            a.second, b.second, equal, before, a.zoned != b.zoned, 50400, op,
        )
    }
}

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
        crate::ops_number::compare(amount(u), amount(v), op)
    } else if (a.dt == b.dt) & (tagged | (x.xsd & !u.exact & !floating(a.dt))) {
        truth(crate::ops_text::relation(u.text, v.text, op), false)
    } else { truth(false, true) }
}

// Public numeric and calendar parameters with a compact key retain
// their reusable circuit. The read checker authenticates every private
// spelling. A non-keyable parameter uses the full pair comparison above.
pub(crate) fn compare_parameter<let L: u32, let D: u32, let G: u32>(
    cell: TermCell, raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
    parameter: TermCell, family: u8, op: u8,
) -> (Lane<bool>, bool) {
    assert(raw.lexical_len <= L);
    let text = std::collections::bounded_vec::BoundedVec::from_parts_unchecked(
        raw.lexical, raw.lexical_len,
    );
    if family == 1 {
        let integer = crate::term_key::integer_datatype(cell.dt);
        let (_, rank, negative) = crate::term_key::decimal_order(text, cell.dt, integer);
        let target = parameter.key - crate::ops_closed_numeric::PREFIX;
        let less = rank.lt(target) | ((rank == target) & negative);
        // An unavailable exact key cannot equal a full key.
        truth(relation(false, less, !less, op),
            !(integer | (cell.dt == crate::suite_constants::DT_DECIMAL))
            | (parameter.key_class != 1))
    } else if (family == 2) | (family == 3) {
        let date = family == 2;
        let parts = crate::term_key::calendar(text, date);
        let (second, fits) = crate::ops_calendar::instant(parts);
        let target = crate::ops_core_expr::temporal_payload_for_class(
            parameter.key, parameter.key_class,
        ) as u64;
        let time = (target ^ 0x8000000000000000) as i64;
        // The public key is a civil day or a signed millisecond count.
        let days = if date & (parameter.key_class == 8) { time } else { 0 };
        assert((days >= -4000000) & (days <= 4000000));
        let rem = time % 1000;
        let before_epoch = rem < 0;
        let ms = if date { 0 } else { (rem + if before_epoch { 1000 } else { 0 }) as u32 };
        let whole = if date { days * 86400 }
            else { time / 1000 - before_epoch as i64 };
        let mut tail = false;
        for i in 0..L {
            tail = tail | (!date & (i >= parts.fraction + 3) & (i < parts.zone)
                & (text.get_unchecked(i) != 48));
        }
        let (value, ambiguous) = crate::expr_compare::time_relation(
            (second as u64) ^ 0x8000000000000000, (whole as u64) ^ 0x8000000000000000,
            (parts.millis == ms) & !tail, parts.millis < ms,
            parts.zoned != (parameter.key_class == 3), 50400, op,
        );
        let stamp = cell.dt == crate::suite_constants::DT_DATETIMESTAMP;
        let valid = if date { (cell.dt == DT_DATE) & (parameter.key_class == 8) }
            else { ((cell.dt == DT_DATETIME) | (stamp & parts.zoned))
                & ((parameter.key_class == 3) | (parameter.key_class == 4)) };
        (value, ambiguous | !fits | !valid | (parts.class == 0))
    } else { truth(false, true) }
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
