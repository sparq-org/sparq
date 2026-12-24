// Research grade; not externally audited.
use crate::expr_arith::{promoted_type, to_double, to_float};
use crate::expr_core::{
    BOOLEAN, check_numeric, check_string, DATE, DATETIME, DECIMAL, FLOAT, Lane, lane, logical_not,
    logical_or, NUMERIC, Numeric, Scalar, STRING, StringLane, TERM,
};
use crate::expr_term_contract::TermCell;
use sparq_ieee754::{f32, f64};

pub global EQ: u8 = 0;
pub global LT: u8 = 1;
pub global LE: u8 = 2;
pub global GT: u8 = 3;
pub global GE: u8 = 4;

// A local clock denotes the closed interval of all timezone offsets
// from -14h through +14h. Equal endpoints are still indeterminate.
// The extra width preserves the upper endpoint across the u64 boundary.
pub(crate) fn time_relation(
    x: u64, y: u64, same_fraction: bool, earlier_fraction: bool,
    mixed: bool, window: u64, op: u8,
) -> (Lane<bool>, bool) {
    let delta: u128 = if mixed { window as u128 } else { 0 };
    let a = x as u128;
    let b = y as u128;
    let lt = (a + delta < b) | ((a + delta == b) & earlier_fraction);
    let gt = (a > b + delta) | ((a == b + delta) & !same_fraction & !earlier_fraction);
    let error = mixed & !lt & !gt;
    crate::expr_core::truth(relation(!mixed & (x == y) & same_fraction, lt, gt, op), error)
}

pub(crate) fn relation(eq: bool, lt: bool, gt: bool, op: u8) -> bool {
    assert(op <= GE, "comparison name");
    if op == EQ {
        eq
    } else if op == LT {
        lt
    } else if op == LE {
        lt | eq
    } else if op == GT {
        gt
    } else {
        gt | eq
    }
}
fn single_relation(a: u32, b: u32, op: u8) -> bool {
    let x = f32::new(a);
    let y = f32::new(b);
    relation(x.eq(y), x.lt(y), x.gt(y), op)
}

fn double_relation(a: u64, b: u64, op: u8) -> bool {
    let x = f64::new(a);
    let y = f64::new(b);
    relation(x.eq(y), x.lt(y), x.gt(y), op)
}

// The exact decimal path has already rounded both values once to
// the common IEEE type. Recheck the selected format before using bits.
pub(crate) fn ieee_compare(x: Numeric, y: Numeric, op: u8) -> (Lane<bool>, bool) {
    check_numeric(x);
    check_numeric(y);
    assert((x.ty == y.ty) & ((x.ty == FLOAT) | (x.ty == crate::expr_core::DOUBLE)), "IEEE pair");
    let value = if x.ty == FLOAT { single_relation(x.bits as u32, y.bits as u32, op) }
        else { double_relation(x.bits, y.bits, op) };
    crate::expr_core::truth(value, false)
}

pub fn numeric_compare(
    a: (Lane<Numeric>, bool),
    b: (Lane<Numeric>, bool),
    op: u8,
) -> (Lane<bool>, bool) {
    let (a, ae) = a;
    let (b, be) = b;
    let error = ae | be;
    // Error payloads are never evaluated as a number.
    let x = if error {
        crate::expr_core::zero_numeric()
    } else {
        a.value
    };
    let y = if error {
        crate::expr_core::zero_numeric()
    } else {
        b.value
    };
    check_numeric(x);
    check_numeric(y);
    let ty = promoted_type(x.ty, y.ty, false);
    let mut value = false;
    if ty <= DECIMAL {
        let eq = (x.magnitude == y.magnitude) & (x.negative == y.negative);
        let lt = if x.negative != y.negative {
            x.negative
        } else if x.negative {
            y.magnitude.lt(x.magnitude)
        } else {
            x.magnitude.lt(y.magnitude)
        };
        value = relation(eq, lt, !eq & !lt, op);
    } else if ty == FLOAT {
        value = single_relation(to_float(x), to_float(y), op);
    } else {
        value = double_relation(to_double(x), to_double(y), op);
    }
    (Lane { value: value & !error, capacity: a.capacity | b.capacity }, error)
}
pub fn same_term(a: (Lane<TermCell>, bool), b: (Lane<TermCell>, bool)) -> (Lane<bool>, bool) {
    let (a, ae) = a;
    let (b, be) = b;
    let error = ae | be | !a.value.bound() | !b.value.bound();
    (Lane { value: identity(a.value, b.value) & !error, capacity: a.capacity | b.capacity }, error)
}

// Explicit byte lengths preserve U+0000. The upstream str<N> comparison infers
// length from NUL padding, so it cannot express this calling convention.
pub fn string_compare<let L: u32>(a: StringLane<L>, b: StringLane<L>, op: u8) -> bool {
    let (less, equal) = string_order(a,b);
    relation(equal, less, !equal & !less, op)
}

pub(crate) fn string_order<let L: u32>(a: StringLane<L>, b: StringLane<L>) -> (bool, bool) {
    check_string(a);
    check_string(b);
    let mut equal = true;
    let mut less = false;
    for i in 0..L {
        if equal & (i < a.len) & (i < b.len) {
            less = a.bytes[i] < b.bytes[i];
            equal = a.bytes[i] == b.bytes[i];
        }
    }
    if equal {
        less = a.len < b.len;
        equal = a.len == b.len;
    }
    (less, equal)
}

// Resources and language-tagged strings can be distinguished from a
// number by identity alone, in either operand order.
pub(crate) fn identity_only(kind: u8, tagged: bool) -> bool {
    (kind == 1) | (kind == 2) | tagged
}

// Scalars reach this function only through CheckedOpening or computed typed
// lanes. Key comparisons are valid within a class, never across class tags.
pub fn value_compare<let L: u32>(
    a: (Lane<Scalar<L>>, bool),
    b: (Lane<Scalar<L>>, bool),
    op: u8,
) -> (Lane<bool>, bool) {
    assert(op <= GE, "comparison name");
    let (a, ae) = a;
    let (b, be) = b;
    let x = a.value;
    let y = b.value;
    let mut error = ae | be | !x.term.bound() | !y.term.bound();
    let capacity = a.capacity | b.capacity;
    let mut value = false;
    if (x.tag == NUMERIC) & (y.tag == NUMERIC) {
        error = error | !x.valid | !y.valid;
        let (v, e) = numeric_compare((lane(x.number), error), (lane(y.number), error), op);
        value = v.value;
        error = e;
    } else if (x.tag == BOOLEAN) & (y.tag == BOOLEAN) {
        error = error | !x.valid | !y.valid;
        value = relation(
            x.boolean == y.boolean,
            !x.boolean & y.boolean,
            x.boolean & !y.boolean,
            op,
        );
    } else if (x.tag == STRING) & (y.tag == STRING) {
        error = error | !x.valid | !y.valid;
        if op == EQ {
            if (x.string.lang == 0) & (y.string.lang == 0) {
                value = string_compare(x.string, y.string, EQ);
            } else {
                // Language and lexical form are both part of RDF identity.
                value = identity(x.term, y.term);
            }
        } else {
            error = error | (x.string.lang != 0) | (y.string.lang != 0);
            value = string_compare(x.string, y.string, op);
        }
    } else if ((x.tag == DATE) | (x.tag == DATETIME)) & (x.tag == y.tag) {
        error = error | !x.valid | !y.valid;
        x.temporal.key.assert_max_bit_size::<64>();
        y.temporal.key.assert_max_bit_size::<64>();
        let (order, ambiguous) = time_relation(
            x.temporal.key as u64, y.temporal.key as u64, true, false,
            x.temporal.key_class != y.temporal.key_class, 50400000, op,
        );
        value = order.value;
        error = error | ambiguous;
    } else if op == EQ {
        let identical = identity(x.term, y.term);
        // Specific datatype mappings above take precedence, including NaN and
        // invalid lexical forms. Only the RDF-term fallback uses identity.
        value = identical;
        // Mixed typed literals without a common comparison raise an
        // expression error. Negation and membership must preserve it.
        let literals = (x.term.kind() == 3) & (y.term.kind() == 3);
        let unsupported = (x.tag == TERM) | (y.tag == TERM);
        let temporal = ((x.tag == DATE) | (x.tag == DATETIME))
            & ((y.tag == DATE) | (y.tag == DATETIME));
        let distinct = temporal
            | identity_only(x.term.kind(), (x.tag == STRING) & (x.string.lang != 0))
            | identity_only(y.term.kind(), (y.tag == STRING) & (y.string.lang != 0));
        error = error | (literals & !identical & (unsupported | !x.valid | !y.valid | !distinct));
    } else {
        error = true;
    }
    (Lane { value: value & !error & !capacity, capacity }, error)
}
pub fn in_list<let L: u32, let N: u32>(
    lhs: (Lane<Scalar<L>>, bool),
    args: [(Lane<Scalar<L>>, bool); N],
) -> (Lane<bool>, bool) {
    // Empty membership ignores a SPARQL error, but cannot clear a capacity
    // refusal from an already computed input lane.
    let mut result = (Lane { value: false, capacity: lhs.0.capacity }, false);
    for i in 0..N {
        result = logical_or(result, value_compare(lhs, args[i], EQ));
    }
    result
}
pub fn not_in_list<let L: u32, let N: u32>(
    lhs: (Lane<Scalar<L>>, bool),
    args: [(Lane<Scalar<L>>, bool); N],
) -> (Lane<bool>, bool) {
    logical_not(in_list(lhs, args))
}

fn identity(a: TermCell, b: TermCell) -> bool {
    (a.bound() == b.bound())
        & (a.kind() == b.kind())
        & (a.enc() == b.enc())
        & (a.credential() == b.credential())
}
