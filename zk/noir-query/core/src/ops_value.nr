//! SPARQL value comparisons over authenticated operands. The same
//! openings feed arithmetic, EBV and the direct members of an IN list.
use crate::expr_core::{Lane, truth, FLOAT};
use crate::expr_compare::{relation, EQ};
use crate::ops_calendar::{moment, Moment};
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

pub(crate) fn formed(a: Moment) -> bool { a.valid | a.beyond }

// What a comparison reads of a term, without its spelling. A term is read once,
// also if it is compared with many others.
pub struct Operand<let W: u32> {
    cell: TermCell,
    // What the term is compared as. Zero for a term without a value.
    family: u8,
    exact: bool,
    double: bool,
    nan: bool,
    // A date or time outside the timeline.
    beyond: bool,
    // The position among the values of its family. An IEEE number has none.
    words: [Field; W],
    // The positions of a number's binary64 and binary32 images.
    wide: Field,
    narrow: Field,
}

global NUMBER: u8 = 1;
global BOOLEAN: u8 = 2;
global DAY: u8 = 3;
global TIME: u8 = 4;
global STRING: u8 = 5;
// It has a value but no order, and equals only itself.
global TAGGED: u8 = 6;

// The position of a binary64 number. Both signs of zero have the same.
fn image(bits: u64) -> Field {
    let negative = bits >= 0x8000000000000000;
    let size = bits as Field - negative as Field * 0x8000000000000000;
    0x8000000000000000 + if negative { -size } else { size }
}

fn operand<let L: u32, let D: u32, let G: u32, let W: u32>(
    opened: Opened<L, D, G>, n: Parsed<L>,
) -> Operand<W> {
    let cell = opened.original;
    let dt = cell.dt;
    let literal = cell.bound & (cell.kind == 3);
    let exact = plain(n);
    let single = dt == DT_FLOAT;
    let (yes, boolean) = truth_value(n.text);
    let day = dt == DT_DATE;
    let at = moment(n.text, day, dt == DT_DATETIMESTAMP);
    let family = if !literal { 0 }
        else if exact | (floating(dt) & n.valid) { NUMBER }
        else if (dt == DT_BOOLEAN) & boolean { BOOLEAN }
        else if (day | clock(cell)) & formed(at) { if day { DAY } else { TIME } }
        else if (dt == DT_STRING) & !crate::ops_text::ill_typed(n.text) { STRING }
        else if dt == DT_LANGSTRING { TAGGED }
        else { 0 };
    let mut truths = [0; W];
    truths[0] = yes as Field;
    let words = if family == NUMBER { crate::ops_position::number(n.digits, exact) }
        else if family == STRING { crate::ops_position::string(n.text) }
        else if family == BOOLEAN { truths }
        else { crate::ops_position::moment(n.text, at) };
    // An exact number beside a float rounds to that type.
    let short = if single { n.ieee.bits }
        else if exact { crate::expr_arith::narrow_float(n.ieee.bits, n.position) as u64 } else { 0 };
    let narrow = crate::expr_arith::widen_float(short);
    let (size, infinity) = magnitude(n);
    Operand {
        cell, family, exact, words, double: dt == DT_DOUBLE,
        nan: floating(dt) & (size > infinity),
        beyond: ((family == DAY) | (family == TIME)) & !at.valid,
        wide: image(if single { narrow } else { n.ieee.bits }), narrow: image(narrow),
    }
}

pub fn operands<let R: u32, let L: u32, let D: u32, let G: u32, let W: u32>(
    opened: [Opened<L, D, G>; R], numbers: [Parsed<L>; R],
) -> [Operand<W>; R] {
    let mut out = [std::mem::zeroed(); R];
    for r in 0..R { out[r] = operand(opened[r], numbers[r]); }
    out
}

pub fn fixed<let L: u32, let D: u32, let G: u32, let W: u32>(opened: Opened<L, D, G>) -> Operand<W> {
    operand(opened, crate::ops_number::read([opened])[0])
}

// The rows of a join read each source row once, as `ops_number::joined`.
pub fn joined<let A: u32, let R: u32, let C: u32, let L: u32, let D: u32, let G: u32, let W: u32>(
    source: [Opened<L, D, G>; A], table: crate::table::Table<R, C>, column: u32,
    pairs: [[u32; 2]; R], side: u32,
) -> ([Opened<L, D, G>; R], [Parsed<L>; R], [Operand<W>; R]) {
    let read = crate::ops_number::read(source);
    let values = operands(source, read);
    let padding = (crate::ops_number::empty(), std::mem::zeroed());
    let mut payload = [padding; A];
    for i in 0..A { payload[i] = (read[i], values[i]); }
    let (opened, rows) = crate::ops_lexical::gather(source, payload, padding, table, column, pairs, side);
    (opened, rows.map(|(number, _)| number), rows.map(|(_, value)| value))
}

// The operator table of SPARQL on two opened terms: a value comparison for
// two numbers, booleans, dates or dateTimes, and for two strings. Two other
// literals with values are different and have no order. A literal without a
// value compares only with itself.
pub fn compare<let W: u32>(x: Operand<W>, y: Operand<W>, op: u8) -> (Lane<bool>, bool) {
    let same = same_term(x.cell, y.cell);
    let alike = (x.family == y.family) & (x.family != 0) & (x.family != TAGGED);
    let literals = (x.cell.kind == 3) & (y.cell.kind == 3);
    // A term has its own order also outside the timeline.
    assert(!alike | same | !(x.beyond | y.beyond), "calendar range");
    let single = !x.double & !y.double;
    let mut a = x.words;
    let mut b = y.words;
    if (x.family == NUMBER) & !(x.exact & y.exact) {
        a = [0; W];
        b = [0; W];
        a[0] = if single { x.narrow } else { x.wide };
        b[0] = if single { y.narrow } else { y.wide };
    }
    if !x.cell.bound | !y.cell.bound { truth(false, true) }
    else if !literals { truth(same, op != EQ) }
    else if alike { truth(crate::ops_position::compare(a, b, op) & !x.nan & !y.nan, false) }
    else if (op == EQ) & same { truth(true, false) }
    else { truth(false, (op != EQ) | (x.family == 0) | (y.family == 0)) }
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
    pub(crate) at: Moment,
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
    TimeOperand { cell, text, at }
}

pub(crate) fn time_equality<let L: u32>(x: TimeOperand<L>, y: TimeOperand<L>) -> (Lane<bool>, bool) {
    if same_term(x.cell, y.cell) { truth(true, false) }
    else if !formed(x.at) | !formed(y.at) { truth(false, true) }
    else if (x.cell.dt == DT_DATE) != (y.cell.dt == DT_DATE) { truth(false, false) }
    else {
        assert(x.at.valid & y.at.valid, "calendar range");
        let instant = |v: TimeOperand<L>| -> [Field; L / 72 + 2] { crate::ops_position::moment(v.text, v.at) };
        truth(instant(x) == instant(y), false)
    }
}

/// A public date or dateTime constant. `at` counts milliseconds from the start
/// of the Unix epoch, and is zero for any other term.
pub(crate) struct TimeConstant {
    pub(crate) cell: TermCell,
    date: bool,
    pub(crate) timed: bool,
    pub(crate) at: Field,
}

/// It accepts any term with a checked key. Call it outside the condition of a
/// row: all rows then share the result.
pub(crate) fn time_constant(cell: TermCell) -> TimeConstant {
    let date = cell.key_class == 8;
    let timed = date | (cell.key_class == 3) | (cell.key_class == 4);
    let class = if timed { cell.key_class } else { 0 };
    let word = crate::ops_core_expr::temporal_payload_for_class(if timed { cell.key } else { 0 }, class);
    // The key holds a civil day or a millisecond count, biased by 2^63.
    let count = if timed { word - 0x8000000000000000 } else { 0 };
    TimeConstant { cell, date, timed, at: count * if date { 86400000 } else { 1 } }
}

pub(crate) fn time_parameter<let L: u32>(
    x: TimeOperand<L>, y: TimeConstant, op: u8,
) -> (Lane<bool>, bool) {
    let parameter = y.cell;
    if parameter.kind != 3 {
        truth(false, (op != EQ) | !parameter.bound)
    } else if (op == EQ) & same_term(x.cell, parameter) { truth(true, false) }
    else if !formed(x.at) { truth(false, true) }
    else if !y.timed {
        let valued = crate::ops_core_expr::valued(parameter);
        assert(!valued | !crate::ops_core_expr::keyless_time(parameter), "comparison without a lexical form");
        truth(false, (op != EQ) | !valued)
    } else if y.date != (x.cell.dt == DT_DATE) { truth(false, op != EQ) }
    else {
        assert(x.at.valid, "calendar range");
        // Later digits of the seconds move the instant behind its millisecond.
        let at = (x.at.second as Field - 0x8000000000000000) * 1000 + x.at.millis as Field;
        let same = at == y.at;
        // Both are far below 2^91 on either side of zero.
        let less = if op == EQ { false } else {
            let shift: Field = 0x80000000000000000000000;
            crate::term::bounded_lt::<92>(at + shift, y.at + shift)
        };
        let equal = same & x.at.precise;
        truth(relation(equal, less, !equal & !less, op), false)
    }
}

// The read checker has already authenticated the key and spelling. The
// noncompact class of a valid exact numeral proves it has nonzero digits
// beyond scale 18 or a magnitude outside the compact range. It cannot be
// equal to a compact exact number. IEEE promotion can still produce a tie.
pub(crate) struct DecimalImages {
    pub(crate) single: Field,
    pub(crate) double: Field,
}

fn lexical<let L: u32, let D: u32, let G: u32>(
    raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
) -> BoundedVec<u8, L> {
    assert(raw.lexical_len <= L);
    BoundedVec::from_parts_unchecked(raw.lexical, raw.lexical_len)
}

/// Both images of an exact number, also of one outside the exact tower. `float`
/// is set for an xsd:float, which has none here. The read checker does the same
/// conversion for every row, so all of them share it.
pub(crate) fn decimal_images<let L: u32, let D: u32, let G: u32>(
    raw: crate::suite_entry::BoundedTermOpening<L, D, G>, float: bool,
) -> DecimalImages {
    let (_, _, bits, position) = crate::term_float::ranked_parts(number_parts(raw), float);
    let bits = if float { 0 } else { bits };
    let single = crate::expr_arith::widen_float(
        crate::expr_arith::narrow_float(bits, position) as u64,
    );
    DecimalImages {
        single: crate::term_key::float_key(true, false, single).1,
        double: crate::term_key::float_key(true, false, bits).1,
    }
}

/// The digits of an exact number. Two numbers are equal if these are.
pub(crate) fn decimal_words<let L: u32, let D: u32, let G: u32>(
    raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
) -> [Field; 2 * (L / 72) + 2] {
    let parts = number_parts(raw);
    crate::ops_position::number(parts, !parts.exponent)
}

// A column with one of these also has its instant read. One walk serves both.
fn number_parts<let L: u32, let D: u32, let G: u32>(
    raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
) -> crate::term_float::Parts<L> {
    let text = lexical(raw);
    crate::term_float::number_parts(text, crate::term_calendar::scan(text).number())
}

pub(crate) fn decimal_parameter(x: DecimalImages, other: TermCell) -> (Lane<bool>, bool) {
    if !other.bound { truth(false, true) }
    else if other.kind != 3 { truth(false, false) }
    else if other.key_class == 2 {
        let key = if other.dt == DT_FLOAT { x.single } else { x.double };
        truth(key == other.key, false)
    } else { truth(false, !crate::ops_core_expr::valued(other)) }
}

// Public numeric and calendar parameters with a compact key retain
// their reusable circuit. The read checker authenticates every private
// spelling. A non-keyable parameter uses the full pair comparison above.
// `rank` and `time` are the decimal_rank and the read_time of the cell, and
// `constant` is the parameter.
pub(crate) fn compare_parameter<let L: u32>(
    cell: TermCell, rank: (Field, bool), time: TimeOperand<L>, constant: TimeConstant, family: u8, op: u8,
) -> (Lane<bool>, bool) {
    let parameter = constant.cell;
    if (op == EQ) & crate::ops_core_expr::keyless_exact(cell) {
        assert(parameter.key_class != 2, "comparison without a lexical form");
        truth(false, !parameter.bound
            | ((parameter.kind == 3) & !crate::ops_core_expr::valued(parameter)))
    } else if (op == EQ) | (family == 2) | (family == 3) {
        time_parameter(time, constant, op)
    } else if family == 1 { compare_rank(cell, rank, parameter, op) }
    else { truth(false, true) }
}

// The position of a decimal among the comparison keys, and its sign, which
// breaks a tie. Beyond the keys the position is that of the nearest end.
pub(crate) fn decimal_rank<let L: u32, let D: u32, let G: u32>(
    raw: crate::suite_entry::BoundedTermOpening<L, D, G>, clock: bool,
) -> (Field, bool) {
    // One walk serves the number and an instant, if the column has it read.
    let text = lexical(raw);
    let number = if clock { crate::term_calendar::scan(text).number() } else { crate::term_number::read(text) };
    let (_, rank, negative) = crate::term_key::decimal_number(number, crate::suite_constants::DT_DECIMAL, false);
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
    let a = decimal_images(narrow, false);
    let b = decimal_images(wide, false);
    let zero = crate::term_key::float_key(true, false, 0).1;
    assert((a.single == zero) & (b.single == zero));
    assert_eq(a.double, crate::term_key::float_key(true, false, 0x316615e91d8f359d).1);
    assert_eq(b.double, crate::term_key::float_key(true, false, 0x30c69d9abe034955).1);
}

pub(crate) fn compared<let L: u32, let D: u32, let G: u32>(
    cell: TermCell, raw: crate::suite_entry::BoundedTermOpening<L, D, G>, parameter: TermCell, family: u8, op: u8,
) -> (Lane<bool>, bool) {
    compare_parameter(cell, decimal_rank(raw, true), read_time(cell, raw), time_constant(parameter), family, op)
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
    assert(crate::expr_core::filter_accept(compared(cell, raw, target, 1, gt)));
    target.key = target.key + 1;
    assert(crate::expr_core::filter_accept(compared(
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
    let parts = crate::term_calendar::calendar(public_text, false);
    target.key_class = parts.class;
    target.key = parts.key;
    assert(crate::expr_core::filter_accept(compared(cell, earlier, target, 3, gt)));
    cell.dt = DT_DATETIMESTAMP;
    cell.key_class = 0;
    assert(crate::expr_core::filter_accept(compared(cell, earlier, target, 3, gt)));
    earlier.lexical_len = 24;
    earlier.lexical[24] = 0;
    assert(compared(cell, earlier, target, 3, gt).1);
}
