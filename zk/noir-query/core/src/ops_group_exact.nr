// Preserve each exact operand's lexical scale through the shared decimal
// arithmetic. Integration with the expression lane will use its promoting
// accumulator for IEEE members and exact overflow.
use crate::ops_decimal as fixed;
use crate::suite_constants::DT_DECIMAL;
use crate::table::{TermCell, Table, unbound};
use crate::suite_entry::BoundedTermOpening;
use std::collections::bounded_vec::BoundedVec;

pub struct Column<let A: u32, let L: u32> {
    pub(crate) opened: bool,
    pub(crate) valid: [bool; A],
    pub(crate) values: [fixed::Value; A],
}

pub fn empty<let A: u32, let L: u32>() -> Column<A, L> {
    Column { opened: false, valid: [false; A], values: [fixed::zero(); A] }
}

pub fn read<let A: u32, let V: u32, let L: u32, let D: u32, let G: u32>(
    input: Table<A, V>, column: u32, raw: [BoundedTermOpening<L, D, G>; A],
) -> Column<A, L> {
    std::static_assert(L >= 40, "aggregate lexical width");
    assert(column < V, "numeric operand column");
    let mut data = empty::<A, L>();
    data.opened = true;
    for i in 0..A {
        let cell = input.rows[i][column];
        let exact = (cell.dt == DT_DECIMAL) | crate::term_key::integer_datatype(cell.dt);
        let consume = cell.bound & (cell.kind == 3) & exact;
        crate::ops_sequence::check_read(if consume { cell } else { unbound() }, raw[i]);
        let text = BoundedVec::from_parts_unchecked(raw[i].lexical, raw[i].lexical_len);
        // The arithmetic depends only on the signed lexical and datatype.
        // A comparison key may be unable to represent the operand.
        let (value, valid) = fixed::parse(text, cell.dt);
        data.values[i] = value;
        data.valid[i] = consume & valid;
    }
    data
}

// An indexed join has already proved a bijection between compatible
// pairs and active output rows. Check the complete cell before gathering
// its numerical interpretation, including for repeated occurrences.
pub fn read_joined<let A: u32, let V: u32, let L: u32, let D: u32, let G: u32,
    let R: u32, let W: u32>(
    source: Table<A, V>, column: u32, raw: [BoundedTermOpening<L, D, G>; A],
    joined: Table<R, W>, operand: u32, pairs: [[u32; 2]; R], side: u32,
) -> Column<R, L> {
    assert((side < 2) & (operand < W), "numeric join column");
    let input = read(source, column, raw);
    let mut data = empty::<R, L>();
    data.opened = true;
    for r in 0..R {
        let active = r < joined.len;
        let index = pairs[r][side];
        assert(!active | ((index < source.len) & (index < A)), "numeric join index");
        if A > 0 {
            let i = if active { index } else { 0 };
            let equal = crate::table::equal_cell(source.rows[i][column], joined.rows[r][operand]);
            assert(!active | equal, "numeric join operand");
            data.valid[r] = active & input.valid[i];
            data.values[r] = if active { input.values[i] } else { fixed::zero() };
        }
    }
    data
}

pub(crate) fn integer(n: u32) -> fixed::Value {
    fixed::Value { integer: true, negative: false, magnitude: n as u128, scale: 0 }
}

// Keep at least one fractional digit for a written decimal point. Dec
// integers above i64 instead have scale zero and datatype xsd:decimal.
pub(crate) fn encode<let L: u32>(mut n: fixed::Value) -> TermCell {
    let fractional = n.scale > 0;
    if n.magnitude == 0 { n.scale = 0; }
    for _ in 0..38 {
        if (n.scale > 0) & (n.magnitude % 10 == 0) {
            n.magnitude = n.magnitude / 10;
            n.scale = n.scale - 1;
        }
    }
    // At most 39 whole digits, sign and ".0", or a scale of at
    // most L - 1 with a sign, leading zero and decimal point.
    let text = crate::ops_number_format::render::<L + 2>(
        n.negative, n.magnitude, -(n.scale as i32), fractional, false,
    );
    let datatype = if n.integer { "http://www.w3.org/2001/XMLSchema#integer".as_bytes() }
        else { "http://www.w3.org/2001/XMLSchema#decimal".as_bytes() };
    // The normalized i128 magnitude times 10^18 fits below the key
    // offset. Any remaining places beyond 18 are significant.
    let mut scaled = n.magnitude as Field;
    for i in 0..18 {
        if i >= n.scale { scaled = scaled * 10; }
    }
    let key = if n.scale > 18 {
        crate::suite_constants::CLASS_UNREPRESENTABLE as Field * crate::ops_closed_numeric::PREFIX
    } else {
        crate::suite_constants::CLASS_DECIMAL as Field * crate::ops_closed_numeric::PREFIX
            + crate::ops_closed_numeric::OFFSET + if n.negative { -scaled } else { scaled }
    };
    let term = crate::term::open_term(3, text, BoundedVec::<u8, 40>::from_array(datatype),
        BoundedVec::<u8, 0>::new(), key.to_be_bytes::<31>(), 0);
    crate::ops_closed_group_plan::normalize(crate::ops_core_suite::table_cell(term))
}

fn check_decimal<let N: u32>(magnitude: u128, negative: bool, scale: u32, expected: [u8; N]) {
    let n = fixed::Value { integer: false, negative, magnitude, scale };
    let cell = encode::<65>(n);
    let text = BoundedVec::from_parts_unchecked(expected, N);
    let (_, key) = crate::term_key::decimal(text, DT_DECIMAL, false);
    let literal = crate::term::open_term(3, text,
        BoundedVec::<u8, 40>::from_array("http://www.w3.org/2001/XMLSchema#decimal".as_bytes()),
        BoundedVec::<u8, 0>::new(), key.to_be_bytes::<31>(), 0);
    let want = crate::ops_closed_group_plan::normalize(crate::ops_core_suite::table_cell(literal));
    assert(crate::table::equal_cell(cell, want));
}

#[test]
fn order_review_derived_decimal_spelling_and_key() {
    check_decimal(0, false, 32, "0.0".as_bytes());
    check_decimal(12300, true, 2, "-123.0".as_bytes());
    check_decimal(1203, false, 3, "1.203".as_bytes());
    check_decimal(10, true, 19, "-0.000000000000000001".as_bytes());
    check_decimal(1, false, 19, "0.0000000000000000001".as_bytes());
    check_decimal(1_u128 << 127, true, 0, "-170141183460469231731687303715884105728".as_bytes());
    let mut negative = [48; 67];
    negative[0] = 45;
    negative[2] = 46;
    negative[66] = 49;
    check_decimal(1, true, 64, negative);
}
