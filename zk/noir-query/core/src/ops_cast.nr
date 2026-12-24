//! Casts of one authenticated column. Every requested cast of a row reads
//! the same whitespace-free text, digits, rounded images and shortest
//! spellings. Each cast then only selects its result and hashes the term.
use crate::expr_arith::widen_float;
use crate::expr_core::FLOAT;
use crate::ops_decimal as fixed;
use crate::ops_lexical::{literal, Opened};
use crate::ops_number::{
    empty, ieee_key, ieee_literal, interpret, Interpreted, parse_float_parts, Parsed, trimmed, truth_value,
};
use crate::ops_number_format::{digits, render, Scales, Shortest, special};
use crate::suite_constants::{DT_BOOLEAN, DT_DECIMAL, DT_FLOAT, DT_STRING};
use crate::table::{Table, TermCell, unbound};
use crate::term_float::Parts;
use std::collections::bounded_vec::BoundedVec;

// TermOp in plan.rs.
global INTEGER: u8 = 82;
global DECIMAL: u8 = 83;
global SINGLE: u8 = 84;
global DOUBLE: u8 = 85;
global BOOLEAN: u8 = 86;
global STRING: u8 = 87;

/// One row of a cast column. The numeric value is the ordinary read of
/// the cell. The other fields interpret a string without its whitespace.
pub struct Reading<let L: u32> {
    text: BoundedVec<u8, L>,
    form: Interpreted<L>,
}

fn read_one<let L: u32, let D: u32, let G: u32>(source: Opened<L, D, G>) -> Reading<L> {
    let a = crate::expr_term_contract::read(source);
    let string = a.cell.datatype() == DT_STRING;
    let mut text = crate::expr_date::trim(a.lexical);
    if !string { text = a.lexical; }
    // Every other datatype keeps the grammar that its key was checked by.
    let form = interpret(source, text, if string { DT_DECIMAL } else { a.cell.datatype() });
    Reading { text, form }
}

fn padding<let L: u32>() -> Reading<L> {
    let mut form: Interpreted<L> = std::mem::zeroed();
    form.value = empty();
    Reading { text: BoundedVec::new(), form }
}

pub fn read<let R: u32, let L: u32, let D: u32, let G: u32>(
    source: [Opened<L, D, G>; R],
) -> [Reading<L>; R] {
    let mut out = [padding(); R];
    for r in 0..R { out[r] = read_one(source[r]); }
    out
}

/// Read each source row once. The checked join map places it in every
/// joined row, which is compared with the complete source cell.
pub fn joined<let A: u32, let R: u32, let W: u32, let L: u32, let D: u32, let G: u32>(
    source: [Opened<L, D, G>; A], table: Table<R, W>, column: u32,
    pairs: [[u32; 2]; R], side: u32,
) -> ([Opened<L, D, G>; R], [Reading<L>; R]) {
    crate::ops_lexical::gather(source, read(source), padding(), table, column, pairs, side)
}

/// The numeric view shared with arithmetic on the same column.
pub fn numbers<let R: u32, let L: u32>(input: [Reading<L>; R]) -> [Parsed<L>; R] {
    let mut out = [empty(); R];
    for r in 0..R { out[r] = input[r].form.value; }
    out
}

fn wants<let N: u32>(ops: [u8; N], op: u8) -> bool {
    let mut found = false;
    for i in 0..N { found = found | (ops[i] == op); }
    found
}

// A double is printed in its shortest form before the binary32 rounding.
// Give those digits the same shape as an opened spelling.
fn printed_parts<let L: u32>(n: Shortest) -> Parts<L> {
    let mut digits: [u8; L] = [0; L];
    let mut rest = n.mantissa;
    let mut significant: u32 = 0;
    for i in 0..20 {
        digits[19 - i] = (rest % 10) as u8;
        significant = significant + (rest > 0) as u32;
        rest = rest / 10;
    }
    assert(rest == 0, "shortest mantissa");
    Parts {
        negative: n.negative, valid: !n.special, digits, count: 20, significant,
        effective: n.exponent, point: false, exponent: false,
        inf: n.special & !n.nan, nan: n.nan,
    }
}

fn widened<let L: u32, let M: u32>(p: Parts<L>) -> Parts<M> {
    std::static_assert(M >= L, "digit capacity");
    let mut digits: [u8; M] = [0; M];
    for i in 0..L { digits[i] = p.digits[i]; }
    Parts {
        negative: p.negative, valid: p.valid, digits, count: p.count, significant: p.significant,
        effective: p.effective, point: p.point, exponent: p.exponent, inf: p.inf, nan: p.nan,
    }
}

fn copy<let L: u32, let W: u32>(text: BoundedVec<u8, L>) -> BoundedVec<u8, W> {
    std::static_assert(W >= L, "cast text capacity");
    let mut bytes = [0; W];
    for i in 0..L { bytes[i] = text.get_unchecked(i); }
    BoundedVec::from_parts_unchecked(bytes, text.len())
}

fn exponential(n: Shortest) -> BoundedVec<u8, 32> {
    if n.special { special(n, false) }
    else { render(n.negative, n.mantissa, n.exponent, false, true) }
}

// The whole part of a double below 2^128, and whether it has one.
fn whole_part(bits: u64) -> (u128, bool) {
    let exp = (bits >> 52) & 2047;
    let mantissa = (bits & 0xfffffffffffff) + 0x10000000000000;
    let bounded = exp <= 1150;
    let small = if exp < 1023 { 0 }
        else if exp < 1075 { mantissa >> (1075 - exp) } else { mantissa };
    // The mantissa has 53 bits, so the shifted value has at most 128.
    let left = if bounded & (exp >= 1075) { exp - 1075 } else { 0 };
    let mut whole = small as Field;
    let mut factor = 2;
    for i in 0..7 {
        if (left >> i) & 1 == 1 { whole = whole * factor; }
        factor = factor * factor;
    }
    (if bounded { whole as u128 } else { 0 }, bounded)
}

// W bounds the longest plain spelling and M the digits of either numeric
// source. Both come from the public opening width. The operations are
// program constants, so an unused conversion leaves no constraints.
fn row<let L: u32, let N: u32, let W: u32, let M: u32>(
    input: Reading<L>, ops: [u8; N], scales: Scales,
) -> [TermCell; N] {
    std::static_assert((W >= L + 64) & (W >= 328) & (M >= 20), "cast capacities");
    let form = input.form;
    let value = form.value;
    let number = value.number;
    let numeric = wants(ops, DECIMAL) | wants(ops, SINGLE) | wants(ops, DOUBLE);
    let dt = value.cell.dt;
    let string = dt == DT_STRING;
    let (yes, known) = truth_value(input.text);
    let boolean = (dt == DT_BOOLEAN) & known;
    let exact = value.valid & value.exact;
    let real = value.valid & !value.exact;
    let float = dt == DT_FLOAT;
    // The engine keeps the spelling of a string within its 64-bit range.
    let whole = string & form.decimal & !form.digits.point & fixed::short_integer(number);
    // A valid integer or decimal which the exact tower cannot hold. It is
    // never zero, and only its Boolean and string casts have a result.
    let beyond = form.beyond & value.exact;
    if numeric | wants(ops, INTEGER) { assert(!beyond, "exact number range"); }
    let bits = value.ieee.bits;
    let wide = if value.ieee.ty == FLOAT { widen_float(bits) } else { bits };

    let mut out = [unbound(); N];
    // Without a numeric target, the plain spelling is already the string.
    let direct = wants(ops, STRING) & !numeric;
    let plain = numeric | direct;
    let mut long: Shortest = std::mem::zeroed();
    if plain {
        long = if direct { digits(bits, value.ieee.ty == FLOAT, scales) } else { digits(wide, false, scales) };
    }

    let mut narrow = 0;
    if wants(ops, SINGLE) {
        let source = if real { printed_parts::<M>(long) } else { widened::<L, M>(form.digits) };
        narrow = parse_float_parts(source, true).0.bits;
    }
    if float { narrow = bits; }
    let mut short: Shortest = std::mem::zeroed();
    if wants(ops, SINGLE) | (wants(ops, STRING) & numeric) {
        // binary32 values print their own shortest digits as a string, and
        // so does a string cast to float. No other row reads this spelling.
        short = digits(narrow, true, scales);
    }
    let mut least: fixed::Value = fixed::zero();
    if wants(ops, DECIMAL) | wants(ops, STRING) { least = trimmed(number); }

    // The plain spelling shared by the numeric targets.
    let mut text: BoundedVec<u8, W> = BoundedVec::new();
    if plain {
        let n = if string | direct { least } else { number };
        let (negative, mantissa, exponent, fraction) = if boolean { (false, yes as u128, 0, true) }
            else if real { (long.negative, long.mantissa, long.exponent, long.integral) }
            else { (n.negative, n.magnitude, -(n.scale as i32), string | (n.integer & (n.magnitude != 0) & fixed::short_integer(n))) };
        text = render(negative, mantissa, exponent, fraction & !direct, false);
    }
    // The spelling shared by the two IEEE targets, except for a string
    // which prints its own shortest exponential digits in either width.
    let unusual = real & long.special;
    let mut floating = text;
    if boolean {
        floating = copy(BoundedVec::<u8, 5>::from_parts_unchecked(
            if yes { "1.0E0".as_bytes() } else { [48, 69, 48, 0, 0] }, if yes { 5 } else { 3 },
        ));
    } else if unusual { floating = copy(special::<4>(long, true)); }
    else if string { floating = copy(input.text); }
    // Lowercase inf is outside the lexical space, so it has no key.
    let keyed = !unusual | long.nan;

    for i in 0..N {
        let op = ops[i];
        if op == INTEGER {
            let (truncated, bounded) = whole_part(wide);
            let n = if real {
                fixed::Value { integer: true, negative: wide >> 63 == 1, magnitude: truncated, scale: 0 }
            } else if boolean {
                fixed::Value { integer: true, negative: false, magnitude: yes as u128, scale: 0 }
            } else { fixed::truncate(number) };
            let finite = real & ((wide >> 52) & 2047 != 2047);
            let integral = string & !form.digits.point;
            assert(!(finite & (!bounded | !fixed::fits(n))) & !(integral & form.beyond), "exact number range");
            if boolean | exact | finite | (integral & form.decimal) {
                out[i] = crate::ops_lexical::integer(n.negative, n.magnitude as Field);
            }
        } else if op == DECIMAL {
            let one = crate::term_key::computed_key(false, yes as u128, 0);
            let key = if boolean { one }
                else if real { crate::term_key::shortest_key(long.negative, long.mantissa, long.exponent) }
                else { form.key };
            assert(!(string & form.beyond), "exact number range");
            if boolean | exact | (real & !long.special) | (string & form.decimal) {
                out[i] = literal(text, "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(), key);
            }
        } else if (op == SINGLE) | (op == DOUBLE) {
            let single = op == SINGLE;
            let mut spelling = floating;
            if string & !whole { spelling = copy(exponential(if single { short } else { long })); }
            let one: u64 = if single { 0x3f800000 } else { 0x3ff0000000000000 };
            let image = if boolean { if yes { one } else { 0 } } else if single { narrow } else { wide };
            if boolean | value.valid | (string & form.real) {
                out[i] = ieee_literal(spelling, single, ieee_key(keyed, single, image));
            }
        } else if op == BOOLEAN {
            let nonzero = if value.exact { number.magnitude != 0 }
                else { ((wide & 0x7fffffffffffffff) != 0) & !long_nan(wide) };
            if value.valid | beyond | ((boolean | string) & known) {
                out[i] = crate::ops_text::boolean(if value.valid { nonzero } else { yes | beyond });
            }
        } else {
            assert(op == STRING, "cast operation");
            out[i] = string_cast(value, text, direct, least, long, short, boolean, yes);
        }
    }
    out
}

fn long_nan(bits: u64) -> bool { (bits & 0x7fffffffffffffff) > 0x7ff0000000000000 }

fn string_cast<let L: u32, let W: u32>(
    value: Parsed<L>, plain: BoundedVec<u8, W>, direct: bool, least: fixed::Value, long: Shortest,
    short: Shortest, boolean: bool, yes: bool,
) -> TermCell {
    let single = value.cell.dt == DT_FLOAT;
    let real = value.valid & !value.exact;
    // A double drops the decimal point which a numeric cast adds to a
    // whole value. Such a value has at most fifteen digits and a sign.
    let whole = !direct & real & !single & long.integral;
    let mut bytes = plain.storage();
    let len = plain.len() - if whole { 2 } else { 0 };
    for i in 0..18 { if whole & (i >= len) { bytes[i] = 0; } }
    let mut text: BoundedVec<u8, W> = BoundedVec::from_parts_unchecked(bytes, len);
    if !direct & (!real | single) {
        let (negative, mantissa, exponent) = if value.exact {
            (least.negative, least.magnitude, -(least.scale as i32))
        } else { (short.negative, short.mantissa, short.exponent) };
        // Binary32 has at most 45 fractional places, or 39 whole digits.
        text = copy(render::<L + 64>(negative, mantissa, exponent, false, false));
    }
    if real & long.special { text = copy(special::<4>(long, false)); }
    else if boolean {
        text = copy(BoundedVec::<u8, 5>::from_parts_unchecked(
            if yes { [116, 114, 117, 101, 0] } else { "false".as_bytes() }, if yes { 4 } else { 5 },
        ));
    } else if !value.valid { text = copy(value.text); }
    if value.cell.bound { crate::ops_lexical::string(text) } else { unbound() }
}

/// Each listed cast of each row, in the order of ops.
pub fn project<let R: u32, let L: u32, let N: u32, let W: u32, let M: u32>(
    input: [Reading<L>; R], ops: [u8; N], scales: Scales,
) -> [[TermCell; R]; N] {
    let mut out = [[unbound(); R]; N];
    for r in 0..R {
        let cells = row::<L, N, W, M>(input[r], ops, scales);
        for i in 0..N { out[i][r] = cells[i]; }
    }
    out
}

// A deliberately small public table: every tested double lies in [1, 2) or
// is a special value. The exact scale for exponent zero is 2^-54 * 10^17.
fn one_binade() -> Scales {
    [[762939453125, 137438953472, 617]; 2046]
}

fn opening<let L: u32, let D: u32>(
    text: [u8; L], datatype: [u8; D],
) -> crate::suite_entry::BoundedTermOpening<65, 41, 1> {
    let mut raw = crate::ops_core_profile::empty::<65>();
    raw.bound = true;
    raw.kind = 3;
    for i in 0..L { raw.lexical[i] = text[i]; }
    raw.lexical_len = L;
    for i in 0..D { raw.datatype[i] = datatype[i]; }
    raw.datatype_len = D;
    let dt = crate::term_ids::datatype(BoundedVec::<u8, D>::from_array(datatype));
    let key = crate::term_key::recompute(BoundedVec::<u8, L>::from_array(text), dt).1;
    raw.key = key.to_be_bytes::<31>();
    raw
}

fn cell_of<let L: u32, let D: u32, let G: u32>(
    raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
) -> TermCell {
    crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0))
}

fn checked<let L: u32, let D: u32>(text: [u8; L], datatype: [u8; D]) -> [Reading<65>; 1] {
    let raw = opening(text, datatype);
    read(crate::ops_lexical::open(Table { rows: [[cell_of(raw)]], len: 1 }, 0, [raw]))
}

fn typed<let L: u32, let D: u32>(text: [u8; L], datatype: [u8; D]) -> TermCell {
    cell_of(opening(text, datatype))
}

global XSD_INTEGER: [u8; 40] = "http://www.w3.org/2001/XMLSchema#integer".as_bytes();
global XSD_DECIMAL: [u8; 40] = "http://www.w3.org/2001/XMLSchema#decimal".as_bytes();
global XSD_FLOAT: [u8; 38] = "http://www.w3.org/2001/XMLSchema#float".as_bytes();
global XSD_DOUBLE: [u8; 39] = "http://www.w3.org/2001/XMLSchema#double".as_bytes();
global XSD_STRING: [u8; 39] = "http://www.w3.org/2001/XMLSchema#string".as_bytes();

fn same(a: TermCell, b: TermCell) { assert(crate::table::equal_cell(a, b), "cast result"); }

#[test]
fn casts_share_a_typed_decimal_reading() {
    let row = checked("-12.300".as_bytes(), XSD_DECIMAL);
    let cells = project::<1, 65, 5, 328, 65>(row, [82, 83, 85, 86, 87], one_binade());
    same(cells[0][0], typed("-12".as_bytes(), XSD_INTEGER));
    same(cells[1][0], typed("-12.300".as_bytes(), XSD_DECIMAL));
    same(cells[2][0], typed("-12.300".as_bytes(), XSD_DOUBLE));
    same(cells[3][0], crate::ops_text::boolean(true));
    same(cells[4][0], typed("-12.3".as_bytes(), XSD_STRING));
    // Arithmetic on the same column receives the ordinary numeric read.
    let n = numbers(row)[0];
    assert(n.valid & n.exact & (n.number.magnitude == 12300) & (n.number.scale == 3));
}

#[test]
fn casts_remove_whitespace_from_strings_only() {
    let row = checked(" 7\t".as_bytes(), XSD_STRING);
    let cells = project::<1, 65, 5, 328, 65>(row, [83, 87, 82, 84, 86], one_binade());
    same(cells[0][0], typed("7.0".as_bytes(), XSD_DECIMAL));
    same(cells[1][0], typed(" 7\t".as_bytes(), XSD_STRING));
    same(cells[2][0], typed("7".as_bytes(), XSD_INTEGER));
    same(cells[3][0], typed("7".as_bytes(), XSD_FLOAT));
    // Only 0, 1 and the two Boolean words are Boolean strings.
    same(cells[4][0], unbound());
    assert(!numbers(row)[0].valid);
    // A decimal point excludes an integer. The key keeps the exact value.
    let row = checked("1.50".as_bytes(), XSD_STRING);
    let cells = project::<1, 65, 4, 328, 65>(row, [82, 83, 84, 85], one_binade());
    same(cells[0][0], unbound());
    same(cells[1][0], typed("1.5".as_bytes(), XSD_DECIMAL));
    same(cells[2][0], typed("1.5E0".as_bytes(), XSD_FLOAT));
    same(cells[3][0], typed("1.5E0".as_bytes(), XSD_DOUBLE));
}

#[test]
fn casts_print_each_floating_width_once() {
    let row = checked("1.1".as_bytes(), XSD_FLOAT);
    let cells = project::<1, 65, 5, 328, 65>(row, [82, 83, 84, 85, 87], one_binade());
    same(cells[0][0], typed("1".as_bytes(), XSD_INTEGER));
    same(cells[1][0], typed("1.100000023841858".as_bytes(), XSD_DECIMAL));
    same(cells[2][0], typed("1.100000023841858".as_bytes(), XSD_FLOAT));
    same(cells[3][0], typed("1.100000023841858".as_bytes(), XSD_DOUBLE));
    same(cells[4][0], typed("1.1".as_bytes(), XSD_STRING));
    let alone = project::<1, 65, 1, 328, 65>(row, [87], one_binade());
    same(alone[0][0], cells[4][0]);
    let row = checked("-INF".as_bytes(), XSD_DOUBLE);
    let cells = project::<1, 65, 4, 328, 65>(row, [82, 83, 84, 87], one_binade());
    same(cells[0][0], unbound());
    same(cells[1][0], unbound());
    same(cells[2][0], typed("-inf".as_bytes(), XSD_FLOAT));
    same(cells[3][0], typed("-INF".as_bytes(), XSD_STRING));
    let row = checked("1".as_bytes(), XSD_DOUBLE);
    let cells = project::<1, 65, 2, 328, 65>(row, [85, 87], one_binade());
    same(cells[0][0], typed("1.0".as_bytes(), XSD_DOUBLE));
    same(cells[1][0], typed("1".as_bytes(), XSD_STRING));
}

#[test(should_fail_with = "lexical opening differs from input cell")]
fn cast_reading_rejects_altered_whitespace() {
    let mut raw = opening(" 7 ".as_bytes(), XSD_STRING);
    let table = Table { rows: [[cell_of(raw)]], len: 1 };
    raw.lexical[2] = 9;
    let _row = read(crate::ops_lexical::open(table, 0, [raw]));
}

#[test(should_fail_with = "numeric key differs from lexical form")]
fn cast_reading_rechecks_the_decimal_key() {
    let mut raw = opening("-12.300".as_bytes(), XSD_DECIMAL);
    raw.lexical[2] = 51;
    let table = Table { rows: [[cell_of(raw)]], len: 1 };
    let _row = read(crate::ops_lexical::open(table, 0, [raw]));
}

#[test(should_fail_with = "IEEE key differs from lexical form")]
fn cast_reading_rechecks_the_ieee_key() {
    let mut raw = opening("1.1".as_bytes(), XSD_FLOAT);
    raw.lexical[2] = 50;
    let table = Table { rows: [[cell_of(raw)]], len: 1 };
    let _row = read(crate::ops_lexical::open(table, 0, [raw]));
}

#[test(should_fail_with = "numeric join operand")]
fn cast_reading_rejects_another_row() {
    let first = opening("-12.300".as_bytes(), XSD_DECIMAL);
    let second = opening("-12.301".as_bytes(), XSD_DECIMAL);
    let table = Table { rows: [[cell_of(first)], [cell_of(second)]], len: 2 };
    let opened = crate::ops_lexical::open(table, 0, [first, second]);
    let _rows = joined([opened[0]], table, 0, [[0, 0]; 2], 0);
}

#[test]
fn printed_digits_round_like_their_spelling() {
    // 1 + 2^-24 is a binary32 tie. Its double spelling decides the result.
    let long = digits(0x3ff0000010000000, false, one_binade());
    assert((long.mantissa == 10000000596046448) & (long.exponent == -16));
    let (n, valid, _) = parse_float_parts(printed_parts::<20>(long), true);
    assert(valid & (n.bits == 0x3f800001));
}

#[test(should_fail_with = "IEEE upper midpoint")]
fn printed_digits_reject_another_image() {
    let long = digits(0x3ff0000010000000, false, one_binade());
    let _position = crate::ops_sequence_numeric::checked_image(printed_parts::<20>(long), 0x3f800000, true);
}

#[test]
fn integer_casts_use_the_whole_exact_range() {
    let ops = [82];
    let integer = |row| project::<1, 65, 1, 328, 65>(row, ops, one_binade())[0][0];
    same(integer(checked("9223372036854775809".as_bytes(), XSD_INTEGER)), typed("9223372036854775809".as_bytes(), XSD_INTEGER));
    same(integer(checked(" -00009223372036854775809".as_bytes(), XSD_STRING)), typed("-9223372036854775809".as_bytes(), XSD_INTEGER));
    same(integer(checked("1E19".as_bytes(), XSD_DOUBLE)), typed("10000000000000000000".as_bytes(), XSD_INTEGER));
    same(integer(checked("-170141183460469231731687303715884105728".as_bytes(), XSD_DOUBLE)),
        typed("-170141183460469231731687303715884105728".as_bytes(), XSD_INTEGER));
    same(integer(checked("-1.9".as_bytes(), XSD_DOUBLE)), typed("-1".as_bytes(), XSD_INTEGER));
    same(integer(checked("INF".as_bytes(), XSD_DOUBLE)), unbound());
    // The engine writes a decimal point only for a 64-bit integer.
    let decimal = |row| project::<1, 65, 1, 328, 65>(row, [83], one_binade())[0][0];
    same(decimal(checked("9223372036854775807".as_bytes(), XSD_INTEGER)), typed("9223372036854775807.0".as_bytes(), XSD_DECIMAL));
    same(decimal(checked("9223372036854775808".as_bytes(), XSD_INTEGER)), typed("9223372036854775808".as_bytes(), XSD_DECIMAL));
}

#[test]
fn a_longer_integer_still_has_a_boolean_and_a_string() {
    let text = "170141183460469231731687303715884105728".as_bytes();
    let cells = project::<1, 65, 2, 328, 65>(checked(text, XSD_INTEGER), [86, 87], one_binade());
    same(cells[0][0], crate::ops_text::boolean(true));
    same(cells[1][0], typed(text, XSD_STRING));
}

fn refused_cast<let L: u32, let D: u32>(text: [u8; L], datatype: [u8; D], op: u8) {
    let _cells = project::<1, 65, 1, 328, 65>(checked(text, datatype), [op], one_binade());
}

#[test(should_fail_with = "exact number range")]
fn integer_cast_refuses_a_longer_integer() {
    refused_cast("170141183460469231731687303715884105728".as_bytes(), XSD_INTEGER, 82);
}

#[test(should_fail_with = "exact number range")]
fn integer_cast_refuses_a_longer_string() {
    refused_cast("170141183460469231731687303715884105728".as_bytes(), XSD_STRING, 82);
}

#[test(should_fail_with = "exact number range")]
fn integer_cast_refuses_a_large_double() {
    refused_cast("170141183460469231731687303715884105728".as_bytes(), XSD_DOUBLE, 82);
}

#[test(should_fail_with = "exact number range")]
fn decimal_cast_refuses_a_longer_string() {
    refused_cast("0.1701411834604692317316873037158841057281".as_bytes(), XSD_STRING, 83);
}

#[test(should_fail_with = "exact number range")]
fn double_cast_refuses_a_longer_integer() {
    refused_cast("170141183460469231731687303715884105728".as_bytes(), XSD_INTEGER, 85);
}
