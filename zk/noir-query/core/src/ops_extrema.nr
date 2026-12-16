//! MIN and MAX over authenticated terms. Only the comparison is
//! numeric. The selected value always retains its original RDF identity.
use crate::expr_core::FLOAT;
use crate::ops_decimal::lexical_relation;
use crate::ops_lexical::Opened;
use crate::ops_number::Parsed;
use crate::suite_constants::{
    CLASS_BOOLEAN, DT_BOOLEAN, DT_DATE, DT_DATETIME, DT_LANGSTRING, DT_STRING,
};
use crate::table::{Table, TermCell, unbound};
use std::collections::bounded_vec::BoundedVec;

struct Candidate<let L: u32> {
    cell: TermCell,
    text: BoundedVec<u8, L>,
    rank: u8,
    key: Field,
    exact: bool,
    position: u8,
    fraction: u32,
    end: u32,
    zoned: bool,
}

// The engine orders blank nodes and IRIs before literals. It partitions
// literals by kind before applying the appropriate within-kind comparison.
fn candidate<let L: u32>(c: TermCell, x: Parsed<L>, stamp: bool) -> Candidate<L> {
    let mut key: Field = 0;
    let mut position: u8 = 1;
    let mut rank: u8 = 8;
    let mut fraction = 0;
    let mut end = 0;
    let mut zoned = false;
    if c.kind == 2 { rank = 0; }
    else if c.kind == 1 { rank = 1; }
    else if x.valid | crate::ops_number::plain(x) {
        rank = 2;
        let bits = if x.ieee.ty == FLOAT { crate::expr_arith::widen_float(x.ieee.bits) }
            else { x.ieee.bits };
        // NaN sorts below negative infinity in the total order.
        let nan = (bits & 0x7fffffffffffffff) > 0x7ff0000000000000;
        if !nan { key = crate::term_key::float_key(true, false, bits).1; }
        if x.exact { position = x.position; }
    } else if c.dt == DT_BOOLEAN {
        rank = 3;
        let (class, checked) = crate::term_key::recompute(x.text, DT_BOOLEAN);
        assert(checked == c.key, "boolean key differs from lexical form");
        if class == CLASS_BOOLEAN { key = checked; }
    } else if (c.dt == DT_DATE) | (c.dt == DT_DATETIME) | stamp {
        let date = c.dt == DT_DATE;
        let parts = crate::term_key::calendar(x.text, date);
        let (seconds, fits) = crate::ops_calendar::instant(parts);
        if (parts.class != 0) & fits & (!stamp | parts.zoned) {
            rank = if date { 5 } else { 4 };
            let biased = (seconds as u64) ^ 0x8000000000000000;
            key = biased as Field;
            fraction = parts.fraction;
            end = parts.zone;
            zoned = parts.zoned;
        }
    } else if c.dt == DT_STRING { rank = 6; }
    else if c.dt == DT_LANGSTRING { rank = 7; }
    Candidate {
        cell: c, text: x.text, rank, key, exact: x.exact, position,
        fraction, end, zoned,
    }
}

// Compare every fractional digit, padding the shorter decimal with zeros.
// Only a tie at full precision reaches the timezone-presence tiebreak.
fn earlier<let L: u32>(x: Candidate<L>, y: Candidate<L>) -> bool {
    let mut equal = x.key == y.key;
    let mut before = x.key.lt(y.key);
    for i in 0..L {
        let a = x.fraction + i;
        let b = y.fraction + i;
        let av = if a < x.end { x.text.get(a) } else { 48 };
        let bv = if b < y.end { y.text.get(b) } else { 48 };
        before = before | (equal & (av < bv));
        equal = equal & (av == bv);
    }
    before | (equal & !x.zoned & y.zoned)
}

fn less<let L: u32>(x: Candidate<L>, y: Candidate<L>) -> bool {
    if x.rank != y.rank { x.rank < y.rank }
    else if x.rank == 0 { crate::table::row_less([x.cell], [y.cell]) }
    else if x.rank == 2 {
        if x.exact & y.exact { lexical_relation(x.text, y.text, crate::expr_compare::LT) }
        else if x.key != y.key { x.key.lt(y.key) }
        else { x.position < y.position }
    } else if (x.rank == 4) | (x.rank == 5) {
        earlier(x, y)
    } else if (x.rank == 3) & (x.key != 0) & (y.key != 0) {
        x.key.lt(y.key)
    } else {
        crate::expr_compare::string_compare(
            crate::expr_term::text::<L, L>(x.text).value,
            crate::expr_term::text::<L, L>(y.text).value, crate::expr_compare::LT,
        )
    }
}

pub fn extrema<let R: u32, let V: u32, let L: u32, let D: u32, let G: u32>(
    input: Table<R, V>, members: crate::ops_closed_group_plan::Members<R>,
    column: u32, opened: [Opened<L, D, G>; R], numbers: [Parsed<L>; R],
) -> (TermCell, TermCell) {
    assert((column < V) & (input.len <= R));
    let mut minimum = Candidate {
        cell: unbound(), text: BoundedVec::<u8, L>::new(), rank: 0, key: 0,
        exact: false, position: 1,
        fraction: 0, end: 0, zoned: false,
    };
    let mut maximum = minimum;
    for i in 0..R {
        let cell = input.rows[i][column];
        if members.selected[i] & cell.bound {
            let raw = crate::expr_term_contract::read(opened[i]);
            let next = candidate(cell, numbers[i], crate::ops_calendar::is_stamp(raw.datatype));
            // MIN takes the first equal value and MAX the last.
            if !minimum.cell.bound | less(next, minimum) { minimum = next; }
            if !maximum.cell.bound | !less(next, maximum) { maximum = next; }
        }
    }
    (minimum.cell, maximum.cell)
}

#[test]
fn exact_integer_and_decimal_can_straddle_the_same_double() {
    let position = |text: BoundedVec<u8, 24>| crate::term_float::ranked(text, false).3;
    assert(position(BoundedVec::from_array("9007199254740993".as_bytes())) == 2);
    assert(position(BoundedVec::from_array("-9007199254740993".as_bytes())) == 0);
    assert(position(BoundedVec::from_array("0.1".as_bytes())) == 0);
    assert(position(BoundedVec::from_array("0.5".as_bytes())) == 1);
    let a = BoundedVec::<u8, 48>::from_array("-1000000000000000000000000000000000000001".as_bytes());
    let b = BoundedVec::<u8, 48>::from_array("-1000000000000000000000000000000000000000".as_bytes());
    assert(lexical_relation(a, b, crate::expr_compare::LT));
    let c = BoundedVec::<u8, 8>::from_array("+01.0200".as_bytes());
    let d = BoundedVec::<u8, 4>::from_array("1.02".as_bytes());
    assert(lexical_relation(c, d, crate::expr_compare::EQ));
}

#[test(should_fail_with="boolean key differs from lexical form")]
fn extrema_rechecks_an_authenticated_boolean() {
    let mut raw = crate::ops_core_reads::integer(1);
    let dt = "http://www.w3.org/2001/XMLSchema#boolean".as_bytes();
    for i in 0..dt.len() { raw.datatype[i] = dt[i]; }
    raw.key = [0; 31];
    raw.key[0] = CLASS_BOOLEAN;
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let parsed = crate::ops_number::read([crate::ops_lexical::constant(cell, raw)]);
    let _value = candidate(cell, parsed[0], false);
}
