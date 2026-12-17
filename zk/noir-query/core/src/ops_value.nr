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
