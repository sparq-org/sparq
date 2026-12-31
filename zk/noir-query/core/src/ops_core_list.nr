//! One column value against a whole list of public constants, as IN reads it.
//! The result is true if one constant is equal to the value. Otherwise it is an
//! error if one comparison is an error, and false if none is.
//!
//! The holder names one equal constant, and the circuit compares that one. Or
//! no constant is equal: then a product over all of them is not zero. Only an
//! IEEE value against the exact constants needs an order, because rounding
//! makes it equal to a range of them.
use crate::ops_closed_numeric::{OFFSET, PREFIX};
use crate::ops_core_expr::{keyless_exact, keyless_time, numeric_class, temporal_payload_for_class, valued};
use crate::ops_key_number::{mixed, nan};
use crate::ops_value::{DecimalImages, TimeConstant, TimeOperand};
use crate::suite_constants::{DT_BOOLEAN, DT_DATE, DT_DATETIME, DT_DOUBLE, DT_FLOAT};
use crate::table::TermCell;

/// The constants of one list, which all rows share.
pub(crate) struct List<let N: u32> {
    // The identity of each term.
    enc: [Field; N],
    tag: [Field; N],
    // Its value as one number. Two values of one kind are equal if these are,
    // and an exact number equals an IEEE one if its image does.
    point: [Field; N],
    float: [bool; N],
    double: [bool; N],
    // The points of all exact numbers in ascending order, between two ends.
    exact: [Field; N + 2],
    // Whether the list has a constant of each of these kinds.
    any: bool,
    unbound: bool,
    literal: bool,
    invalid: bool,
    long: bool,
    date: Times,
    clock: Times,
}

// Whether a list has a date or a dateTime with a key, or one without.
struct Times { near: bool, far: bool }

// No constant and no value have the same one of these.
global NO_CONSTANT: Field = 2;
global NO_VALUE: Field = 1;
// The ends around all points of exact numbers, which start with a one.
pub(crate) global LOWEST: Field = 0;
pub(crate) global HIGHEST: Field = PREFIX * 2;

// A term has one identity for each kind and scope.
fn tag(cell: TermCell) -> Field { cell.scope as Field * 16 + cell.kind as Field * 2 + cell.bound as Field }

// An instant is far below 2^100, and a number above it.
fn instant(at: Field, date: bool) -> Field {
    at + 0x10000000000000000000000000 * if date { 8 } else { 3 }
}

unconstrained fn sorted<let N: u32>(points: [Field; N], exact: [bool; N]) -> [Field; N + 2] {
    let mut out = [HIGHEST; N + 2];
    out[0] = LOWEST;
    let mut len = 1;
    for i in 0..N {
        if exact[i] {
            let mut at = len;
            while (at > 1) & points[i].lt(out[at - 1]) {
                out[at] = out[at - 1];
                at -= 1;
            }
            out[at] = points[i];
            len += 1;
        }
    }
    out
}

unconstrained fn position<let M: u32>(sorted: [Field; M], point: Field) -> u32 {
    let mut out = 0;
    for i in 0..M { if sorted[i] == point { out = i; } }
    out
}

unconstrained fn order_of<let N: u32>(constants: [TimeConstant; N], count: u32) -> [Field; N + 2] {
    sorted(constants.map(|c: TimeConstant| c.cell.key), exact(constants, count))
}

fn exact<let N: u32>(constants: [TimeConstant; N], count: u32) -> [bool; N] {
    let mut out = [false; N];
    // The class of a public constant fixes its datatype.
    for i in 0..N { out[i] = (i < count) & (constants[i].cell.key_class == 1); }
    out
}

/// `constants` are checked public parameters. The first `count` of them are in
/// the list.
pub(crate) fn list<let N: u32>(constants: [TimeConstant; N], count: u32) -> List<N> {
    // Safety: the order and one place for every exact number are checked.
    let order = unsafe { order_of(constants, count) };
    ordered_list(constants, count, order)
}

pub(crate) fn ordered_list<let N: u32>(
    constants: [TimeConstant; N], count: u32, order: [Field; N + 2],
) -> List<N> {
    let mut out: List<N> = std::mem::zeroed();
    out.date = Times { near: false, far: false };
    out.clock = Times { near: false, far: false };
    let exact = exact(constants, count);
    for i in 0..N {
        let c = constants[i].cell;
        let used = i < count;
        let ieee = used & (c.key_class == 2);
        let truth = used & (c.key_class == 5);
        let timed = used & constants[i].timed;
        let date = c.dt == DT_DATE;
        let literal = used & (c.kind == 3);
        let timeless = keyless_time(c);
        let far = literal & timeless & valued(c);
        let float = c.dt == DT_FLOAT;
        let double = c.dt == DT_DOUBLE;
        out.enc[i] = c.enc;
        out.tag[i] = if used { tag(c) } else { -1 };
        out.point[i] = if exact[i] | ieee | truth { c.key }
            else if timed { instant(constants[i].at, date) } else { NO_CONSTANT };
        out.float[i] = ieee & float;
        out.double[i] = ieee & double;
        assert(ieee == (out.float[i] | out.double[i]), "class of a constant");
        // Any other constant of this class is an exact number.
        out.long = out.long | (literal & (c.key_class == 0x7f) & !timeless & !float & !double);
        out.any = out.any | used;
        out.unbound = out.unbound | (used & !c.bound);
        out.literal = out.literal | literal;
        out.invalid = out.invalid | (literal & !valued(c));
        out.date.near = out.date.near | (timed & date);
        out.clock.near = out.clock.near | (timed & !date);
        out.date.far = out.date.far | (far & date);
        out.clock.far = out.clock.far | (far & !date);
    }
    out.exact = order;
    assert(order[0] == LOWEST, "lower end of the constants");
    assert(order[N + 1] == HIGHEST, "upper end of the constants");
    for i in 0..N + 1 { (out.exact[i + 1] - out.exact[i]).assert_max_bit_size::<242>(); }
    for i in 0..N {
        // Safety: the number at this place is compared.
        let at = unsafe { position(out.exact, out.point[i]) };
        assert(!exact[i] | (out.exact[at] == out.point[i]), "exact constant");
    }
    out
}

// The key of the binary64 or binary32 number nearest to an exact number.
unconstrained fn image(cell: TermCell, single: bool) -> Field {
    let mut value = cell;
    let size = cell.key - PREFIX - OFFSET;
    let negative = !size.lt(OFFSET);
    if negative { value.key = PREFIX + OFFSET - size; }
    let mut low: u64 = 0;
    let mut high: u64 = if single { 0x7f800000 } else { 0x7ff0000000000000 };
    let mut bits = 0;
    let mut found = false;
    let mut other = cell;
    other.key_class = 2;
    other.dt = if single { DT_FLOAT } else { DT_DOUBLE };
    while !found & (low <= high) {
        let middle = (low + high) / 2;
        bits = if single { crate::expr_arith::widen_float(middle) } else { middle };
        other.key = crate::term_key::float_key(true, false, bits).1;
        let (same, less) = mixed(value, other);
        if same { found = true; }
        else if less { high = if middle == 0 { found = true; 0 } else { middle - 1 }; }
        else { low = middle + 1; }
    }
    crate::term_key::float_key(true, false, bits + if negative { 0x8000000000000000 } else { 0 }).1
}

/// What the holder says about one value.
pub(crate) struct Claim {
    // The constant that is equal to it, if there is one.
    pub(crate) found: bool,
    pub(crate) at: u32,
    // The place of an IEEE value between the exact constants. If one of them is
    // equal, it is at this place.
    pub(crate) place: u32,
    // Both images of an exact value with a key.
    pub(crate) float: Field,
    pub(crate) double: Field,
}

// What one value is compared by.
struct Needle {
    exact: bool,
    ieee: bool,
    enc: Field,
    tag: Field,
    point: Field,
    // The images of an exact number. Otherwise they are the point.
    float: Field,
    double: Field,
}

unconstrained fn search<let N: u32>(list: List<N>, x: Needle, value: TermCell) -> (bool, u32, u32) {
    let mut found = false;
    let mut at = 0;
    let mut place = 0;
    for i in 0..N {
        let own = if list.float[i] { x.float } else if list.double[i] { x.double } else { x.point };
        if ((x.enc == list.enc[i]) & (x.tag == list.tag[i])) | (own == list.point[i]) {
            found = true;
            at = i;
        }
    }
    if x.ieee & !found {
        for i in 1..N + 1 {
            if (list.exact[i] != HIGHEST) & !found {
                let (same, less) = mixed(number(value, list.exact[i], 1), value);
                if same {
                    found = true;
                    at = position(list.point, list.exact[i]);
                }
                if same | less { place = i; }
            }
        }
    }
    (found, at, place)
}

fn number(cell: TermCell, key: Field, class: u8) -> TermCell {
    let mut out = cell;
    out.key = key;
    out.key_class = class;
    out
}

fn exact_key(cell: TermCell) -> bool { numeric_class(cell) & (cell.key_class == 1) }

/// `cell` has a checked key, or an opening with these images and this instant.
/// The result and its error.
pub(crate) fn contains<let N: u32, let L: u32>(
    list: List<N>, cell: TermCell, images: DecimalImages, time: TimeOperand<L>,
) -> (bool, bool) {
    // Safety: the check accepts one image, one result and one error.
    let (float, double) = unsafe {
        if exact_key(cell) { (image(cell, true), image(cell, false)) } else { (0, 0) }
    };
    let x = needle(cell, images, time, float, double);
    // Safety: as above.
    let (found, at, place) = unsafe { search(list, x, cell) };
    check(list, cell, images, time, Claim { found, at, place, float, double })
}

fn needle<let L: u32>(
    cell: TermCell, images: DecimalImages, time: TimeOperand<L>, float: Field, double: Field,
) -> Needle {
    let numeric = numeric_class(cell);
    let exact = exact_key(cell);
    let ieee = numeric & (cell.key_class == 2);
    let long = keyless_exact(cell);
    let date = cell.dt == DT_DATE;
    let near = timed(cell);
    let far = keyless_time(cell);
    let truth = (cell.dt == DT_BOOLEAN) & (cell.key_class == 5);

    let word = temporal_payload_for_class(if near { cell.key } else { 0 }, if near { cell.key_class } else { 0 });
    let count = (word - 0x8000000000000000) * if date { 86400000 } else { 1 };
    let read = (time.at.second as Field - 0x8000000000000000) * 1000 + time.at.millis as Field;
    let point = if exact | ieee | truth { cell.key }
        else if near { instant(count, date) }
        else if far & time.at.valid & time.at.precise { instant(read, date) }
        else { NO_VALUE };

    Needle {
        exact, ieee,
        enc: cell.enc,
        // NaN is not equal to itself.
        tag: if cell.bound & !nan(cell) { tag(cell) } else { -2 },
        point,
        float: if exact { float } else if long { images.single } else { point },
        double: if exact { double } else if long { images.double } else { point },
    }
}

// A date or a dateTime with a key.
fn timed(cell: TermCell) -> bool {
    ((cell.dt == DT_DATE) | (cell.dt == DT_DATETIME))
        & ((cell.key_class == 3) | (cell.key_class == 4) | (cell.key_class == 8))
}

pub(crate) fn check<let N: u32, let L: u32>(
    list: List<N>, cell: TermCell, images: DecimalImages, time: TimeOperand<L>, claim: Claim,
) -> (bool, bool) {
    let Claim { found, at, place, float, double } = claim;
    let x = needle(cell, images, time, float, double);
    let exact = x.exact;
    let ieee = x.ieee;

    let below = list.exact[place];
    let above = list.exact[place + 1];
    let first = ieee & (below != LOWEST);
    let second = ieee & (above != HIGHEST);
    let zero: Field = PREFIX + OFFSET;
    let none: Field = PREFIX * 2 + OFFSET;
    let mut wide = cell;
    wide.key = if exact { double } else if ieee { cell.key } else { none };
    wide.dt = if exact { DT_DOUBLE } else { cell.dt };
    let mut narrow = cell;
    narrow.key = if exact { float } else if ieee { cell.key } else { none };
    narrow.dt = if exact { DT_FLOAT } else { cell.dt };
    let left = if exact { cell.key } else if first { below } else { zero };
    let right = if exact { cell.key } else if second { above } else { zero };
    let (same, less) = mixed(number(cell, left, 1), wide);
    let (also, under) = mixed(number(cell, right, 1), narrow);
    assert(!exact | same, "binary64 image of an exact number");
    assert(!exact | also, "binary32 image of an exact number");
    assert(found | !first | less, "exact number below");
    assert(found | !second | !(also | under), "exact number above");

    let mut product: Field = 1;
    for i in 0..N {
        // Five is no square, so the first factor is zero only for one identity.
        let a = x.enc - list.enc[i];
        let b = x.tag - list.tag[i];
        let own = x.point + list.float[i] as Field * (x.float - x.point) + list.double[i] as Field * (x.double - x.point);
        std::as_witness(a);
        std::as_witness(b);
        let identity = a * a - 5 * b * b;
        std::as_witness(identity);
        let gap = own - list.point[i];
        std::as_witness(gap);
        product *= identity;
        product *= gap;
    }
    assert(found | (product != 0), "constant of the list");
    if found {
        let own = if list.float[at] { x.float } else if list.double[at] { x.double } else { x.point };
        assert(((x.enc == list.enc[at]) & (x.tag == list.tag[at])) | (own == list.point[at])
            | (first & same & (below == list.point[at])), "constant of the list");
    }

    // Keys do not decide these, unless a constant is equal.
    let near = timed(cell);
    let far = keyless_time(cell);
    let formed = crate::ops_value::formed(time.at);
    let times = if cell.dt == DT_DATE { list.date } else { list.clock };
    let floating = numeric_class(cell) & !exact & !keyless_exact(cell);
    assert(found | !(floating & list.long), "comparison without a lexical form");
    assert(found | !((near | (far & formed)) & times.far), "comparison without a lexical form");
    assert(found | !(far & formed & !time.at.valid & times.near), "calendar range");
    let known = if far { formed } else { valued(cell) };
    let error = (list.any & !cell.bound) | list.unbound
        | ((cell.kind == 3) & if known { list.invalid } else { list.literal });
    (found, error & !found)
}
