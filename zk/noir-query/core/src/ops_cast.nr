//! Casts of one authenticated column. Every requested cast of a row reads
//! the same whitespace-free text, digits and rounded images. The sources are
//! those of SPARQL 17.5, and every result has its canonical XSD 1.1 form.
use crate::expr_arith::{narrow_float, widened};
use crate::expr_core::FLOAT;
use crate::ops_decimal as fixed;
use crate::ops_lexical::{literal, Opened};
use crate::ops_number::{
    empty, ieee_key, ieee_literal, interpret, Interpreted, parse_float_parts, Parsed, plain, truth_value,
};
use crate::ops_number_format::{canonical, digits, name_special, scientific, spell, whole, Scales, Shortest};
use crate::suite_constants::{DT_BOOLEAN, DT_DATETIME, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_STRING};
use crate::table::{Table, TermCell, unbound};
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

// A valid decimal spelling without leading zeros, trailing zeros of the
// fraction or a needless sign. The flag states whether the value is within
// the exact tower at its least scale.
// The text is a decimal or empty, whatever condition surrounds a call. So no
// check depends on that condition, and the compiler keeps this long body out of
// the loops of its callers.
#[no_predicates]
fn exact_text<let N: u32, let W: u32>(
    text: BoundedVec<u8, N>, point: bool,
) -> (BoundedVec<u8, W>, bool) {
    std::static_assert(W >= N + 3, "canonical text capacity");
    let mut dot = false;
    let mut started = false;
    let mut nonzero = false;
    // The digits so far, and those up to the last one that is kept.
    let mut value: Field = 0;
    let mut count: Field = 0;
    let mut kept: Field = 0;
    let mut kept_count: Field = 0;
    let mut start: u32 = 0;
    let mut end: u32 = 0;
    let mut fraction = false;
    for i in 0..N {
        let live = i < text.len();
        let b = text.get_unchecked(i);
        dot = dot | (live & (b == 46));
        let lead = live & !started & !dot & ((b == 48) | (b == 43) | (b == 45));
        started = started | (live & !lead);
        let digit = started & live & (b != 46);
        nonzero = nonzero | (digit & (b != 48));
        if digit { value = value * 10 + b as Field - 48; }
        count = count + (digit & nonzero) as Field;
        if lead { start = i + 1; }
        let keep = digit & (!dot | (b != 48));
        if lead | keep { end = i + 1; }
        if keep { kept = value; kept_count = count; fraction = dot; }
    }
    let negative = nonzero & (text.get_unchecked(0) == 45);
    let zero = if start < text.len() { text.get(start) == 46 } else { true };
    let prefix = negative as u32 + zero as u32;
    let len = prefix + end - start;
    let whole = point & !fraction;
    let mut out = [0; W];
    for i in 0..W {
        let body = (i >= prefix) & (i < len);
        let b = text.get_unchecked(if body { start + i - prefix } else { 0 });
        out[i] = if body { b }
            else if i < prefix { if negative & (i == 0) { 45 } else { 48 } }
            else if whole & (i == len) { 46 }
            else if whole & (i == len + 1) { 48 }
            else { 0 };
    }
    // A mantissa of at most 39 digits is far below the field modulus.
    let short = (kept_count as u32) <= 39;
    let limit = 0x7fffffffffffffffffffffffffffffff + negative as Field;
    let fits = short & !crate::term::bounded_lt::<240>(limit, if short { kept } else { 0 });
    (BoundedVec::from_parts_unchecked(out, len + 2 * whole as u32), fits)
}

// The exact value m * 2^e of a finite double, split at the units place.
struct Binary {
    negative: bool,
    finite: bool,
    mantissa: u64,
    // The places after or before the binary point. One of them is zero.
    down: u32,
    up: u32,
}

fn binary(wide: u64) -> Binary {
    let exp = ((wide >> 52) & 2047) as u32;
    let raw = wide & 0xfffffffffffff;
    let finite = exp != 2047;
    let live = if finite & (exp != 0) { exp } else { 1 };
    Binary {
        negative: wide >> 63 == 1, finite,
        mantissa: if finite { raw + if exp == 0 { 0 } else { 0x10000000000000 } } else { 0 },
        down: if live < 1075 { 1075 - live } else { 0 },
        up: if live < 1075 { 0 } else { live - 1075 },
    }
}

// The integer m * 2^up, and whether up is at most 127. A larger shift has a
// normal mantissa, so its value is at least 2^180.
fn shifted_up(n: Binary) -> (Field, bool) {
    let bounded = n.up <= 127;
    let bits = (if bounded { n.up } else { 0 } as Field).to_le_bits::<7>();
    let mut value = n.mantissa as Field;
    let mut factor: Field = 2;
    for i in 0..7 {
        if bits[i] { value = value * factor; }
        factor = factor * factor;
    }
    (value, bounded)
}

// The value without its fraction, and whether it is an exact integer.
fn whole_part(n: Binary) -> (Field, bool) {
    let (large, bounded) = shifted_up(n);
    let small = if n.down <= 52 { n.mantissa >> n.down as u64 } else { 0 };
    let value = if n.down == 0 { large } else { small as Field };
    let limit = 0x7fffffffffffffffffffffffffffffff + n.negative as Field;
    (value, bounded & !crate::term::bounded_lt::<240>(limit, value))
}

// A double has at most 309 whole digits. Use eleven limbs of thirty digits.
global LIMBS: u32 = 11;
global LIMB: Field = 1000000000000000000000000000000;

// The limbs of 2^(32 a), for every a that a double needs.
global BINARY_POWERS: [Field; 341] = comptime {
    let mut table: [Field; 341] = [0; 341];
    let mut limbs: [u128; 11] = [0; 11];
    limbs[0] = 1;
    for a in 0..31 {
        for i in 0..11 { table[a * 11 + i] = limbs[i] as Field; }
        for _ in 0..2 {
            let mut carry: u128 = 0;
            for i in 0..11 {
                let sum = limbs[i] * 65536 + carry;
                limbs[i] = sum % 1000000000000000000000000000000;
                carry = sum / 1000000000000000000000000000000;
            }
        }
    }
    table
};

unconstrained fn limb_carry(value: Field) -> Field {
    // The value is below 2^187. Divide its two halves of 96 bits.
    let bytes = value.to_be_bytes::<32>();
    let mut rest: u128 = 0;
    let mut quotient: Field = 0;
    for i in 0..32 {
        rest = rest * 256 + bytes[i] as u128;
        quotient = quotient * 256 + (rest / 1000000000000000000000000000000) as Field;
        rest = rest % 1000000000000000000000000000000;
    }
    quotient
}

unconstrained fn digits_hint<let N: u32>(value: Field) -> [u8; N] {
    let mut out: [u8; N] = [0; N];
    let mut rest = value as u128;
    for i in 0..N {
        out[N - 1 - i] = (rest % 10) as u8;
        rest = rest / 10;
    }
    out
}

// Exactly N decimal digits of a value, most significant first.
fn decimal_digits<let N: u32>(value: Field) -> [u8; N] {
    std::static_assert(N <= 30, "limb digits");
    // Safety: the digits are checked and their sum cannot wrap.
    let digits: [u8; N] = unsafe { digits_hint(value) };
    let mut sum: Field = 0;
    for i in 0..N {
        assert(digits[i] < 10, "decimal digit");
        sum = sum * 10 + digits[i] as Field;
    }
    assert(sum == value, "decimal digits");
    digits
}

// The sign, 330 whole digits, the point and 18 fractional digits.
global REAL_TEXT: u32 = 350;

// The closest decimal with at most 18 fractional digits, on a tie the one
// closer to zero, as a padded spelling and as a comparison key.
fn closest_decimal(n: Binary) -> ([u8; REAL_TEXT], Field) {
    // Below 2^-114 every value rounds to zero, and so do these terms.
    let down = if n.down <= 114 { n.down } else { 114 };
    let mut units: [u128; 115] = [1; 115];
    for i in 1..115 { units[i] = units[i - 1] * 2; }
    let unit = units[down];
    let small = if n.down == 0 { 0 } else { n.mantissa as u128 * 1000000000000000000 };
    // The ceiling of the scaled value minus one half.
    let scaled = if n.down == 0 { 0 } else { (small + unit / 2 - 1) / unit };
    let quantum: u128 = 1000000000000000000;
    let places = decimal_digits::<18>((scaled % quantum) as Field);
    let mut powers: [Field; 32] = [1; 32];
    for i in 1..32 { powers[i] = powers[i - 1] * 2; }
    let row = n.up / 32;
    let factor = if n.down == 0 { n.mantissa as Field * powers[n.up % 32] } else { 0 };
    let mut out = [48; REAL_TEXT];
    out[0] = if n.negative { 45 } else { 48 };
    let mut carry: Field = if n.down == 0 { 0 } else { (scaled / quantum) as Field };
    for i in 0..LIMBS {
        // Each product is below 2^185 and each carry below 2^86.
        let sum = factor * BINARY_POWERS[row * LIMBS + i] + carry;
        // Safety: the digits below bound the rest, so the split is unique.
        carry = unsafe { limb_carry(sum) };
        carry.assert_max_bit_size::<86>();
        let digits = decimal_digits::<30>(sum - carry * LIMB);
        for j in 0..30 { out[1 + (LIMBS - 1 - i) * 30 + j] = digits[j] + 48; }
    }
    assert(carry == 0, "whole digits");
    out[331] = 46;
    for j in 0..18 { out[332 + j] = places[j] + 48; }
    let (large, bounded) = shifted_up(n);
    let magnitude = if n.down == 0 { large * 1000000000000000000 } else { scaled as Field };
    let limit = crate::ops_closed_numeric::OFFSET;
    let overflow = !bounded | !crate::term::bounded_lt::<240>(magnitude, limit);
    let ((_, key), _, _) = crate::term_key::finish_decimal(
        DT_DECIMAL, n.negative, true, magnitude != 0, magnitude, overflow,
    );
    (out, key)
}

// W bounds the spelling of a cast to a decimal. The operations are program
// constants, so an unused conversion leaves no constraints.
fn row<let L: u32, let N: u32, let W: u32>(
    input: Reading<L>, ops: [u8; N], scales: Scales,
) -> [TermCell; N] {
    let form = input.form;
    let value = form.value;
    let dt = value.cell.dt;
    let string = dt == DT_STRING;
    let (yes, known) = truth_value(input.text);
    let boolean = (dt == DT_BOOLEAN) & known;
    let exact = value.valid & value.exact;
    let real = value.valid & !value.exact;
    // A valid integer or decimal outside the exact tower has only a string.
    let beyond = form.beyond & value.exact;
    let mut only_string = true;
    for i in 0..N { only_string = only_string & (ops[i] == STRING); }
    if !only_string { assert(!beyond, "exact number range"); }

    let float = value.ieee.ty == FLOAT;
    let bits = value.ieee.bits;
    let wide = widened(bits, float);
    let measured = binary(if real { wide } else { 0 });
    let mut short: Shortest = std::mem::zeroed();
    let mut long: Shortest = std::mem::zeroed();
    let mut narrow = bits;
    let mut image = wide;
    if wants(ops, SINGLE) {
        // Digits and bits each round once to the nearest float.
        if exact | string {
            narrow = parse_float_parts(form.digits, true).0.bits;
            if exact & (value.number.magnitude == 0) { narrow = 0; }
        } else if !float { narrow = narrow_float(bits, 1) as u64; }
        if boolean { narrow = if yes { 0x3f800000 } else { 0 }; }
        short = digits(narrow, true, scales);
    }
    if wants(ops, DOUBLE) {
        if boolean { image = if yes { 0x3ff0000000000000 } else { 0 }; }
        long = digits(image, false, scales);
    }

    let mut out = [unbound(); N];
    for i in 0..N {
        let op = ops[i];
        if op == INTEGER {
            let (truncated, fits) = whole_part(measured);
            let whole = string & !form.digits.point;
            assert(!(real & measured.finite & !fits) & !(whole & form.beyond), "exact number range");
            let n = fixed::truncate(value.number);
            let (negative, magnitude) = if boolean { (false, yes as Field) }
                else if real { (measured.negative, truncated) }
                else { (n.negative, n.magnitude as Field) };
            if boolean | exact | (real & measured.finite) | (whole & form.decimal) {
                out[i] = crate::ops_lexical::integer(negative, magnitude);
            }
        } else if op == DECIMAL {
            std::static_assert((W >= L + 3) & (W >= REAL_TEXT + 3), "decimal text capacity");
            let (digits, real_key) = closest_decimal(measured);
            let valid = boolean | exact | (real & measured.finite)
                | (string & (form.decimal | form.beyond));
            let mut bytes: [u8; W - 3] = [0; W - 3];
            for j in 0..W - 3 {
                bytes[j] = if real { if j < REAL_TEXT { digits[j] } else { 0 } }
                    else if boolean { if j == 0 { yes as u8 + 48 } else { 0 } }
                    else if j < L { input.text.get_unchecked(j) } else { 0 };
            }
            // Only a valid spelling has digits.
            let len = if !valid { 0 } else if real { REAL_TEXT } else if boolean { 1 } else { input.text.len() };
            let (text, fits) = exact_text::<W - 3, W>(BoundedVec::from_parts_unchecked(bytes, len), true);
            assert(!string | fits, "exact number range");
            let key = if boolean { crate::term_key::computed_key(false, yes as u128, 0).1 }
                else if real { real_key } else { form.key };
            if valid { out[i] = literal(text, "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(), key); }
        } else if (op == SINGLE) | (op == DOUBLE) {
            let single = op == SINGLE;
            let text = canonical::<32>(if single { short } else { long });
            let bits = if single { narrow } else { image };
            if boolean | value.valid | (string & form.real) {
                out[i] = ieee_literal(text, single, ieee_key(true, single, bits));
            }
        } else if op == BOOLEAN {
            let nonzero = if value.exact { value.number.magnitude != 0 }
                else { ((wide & 0x7fffffffffffffff) != 0) & !long_nan(wide) };
            if value.valid | ((boolean | string) & known) {
                out[i] = crate::ops_text::boolean(if value.valid { nonzero } else { yes });
            }
        } else {
            assert(op == STRING, "cast operation");
            // A float or a double prints the digits of its own width.
            let own = if wants(ops, SINGLE) & wants(ops, DOUBLE) { if float { short } else { long } }
                else { digits(bits, float, scales) };
            out[i] = string_cast(value, own, wide, boolean, yes);
        }
    }
    out
}

fn long_nan(bits: u64) -> bool { (bits & 0x7fffffffffffffff) > 0x7ff0000000000000 }

fn copy<let L: u32, let W: u32>(text: BoundedVec<u8, L>) -> BoundedVec<u8, W> {
    std::static_assert(W >= L, "cast text capacity");
    let mut bytes = [0; W];
    for i in 0..L { bytes[i] = text.get_unchecked(i); }
    BoundedVec::from_parts_unchecked(bytes, text.len())
}

fn string_cast<let L: u32>(
    value: Parsed<L>, own: Shortest, wide: u64, boolean: bool, yes: bool,
) -> TermCell {
    let dt = value.cell.dt;
    let exact = plain(value);
    let real = value.valid & !value.exact;
    let string = dt == DT_STRING;
    let iri = value.cell.bound & (value.cell.kind == 1);
    let (date, dated) = if dt == DT_DATETIME { crate::ops_calendar::canonical::<L, L + 32>(value.text) }
        else { (BoundedVec::new(), false) };
    // Plain digits from one millionth up to one million, and for zero.
    let size = wide & 0x7fffffffffffffff;
    let usual = (size == 0) | ((size >= 0x3eb0c6f7a0b5ed8d) & (size < 0x412e848000000000));
    let mut text: BoundedVec<u8, L + 32> = copy(value.text);
    let decimal = BoundedVec::from_parts_unchecked(value.text.storage(), if exact { value.text.len() } else { 0 });
    let (spelling, _) = exact_text::<L, L + 32>(decimal, false);
    if exact { text = spelling; }
    else if real {
        let spelling = if usual { whole(own.negative, own.mantissa, own.exponent) }
            else { scientific(own.negative, own.mantissa, own.exponent) };
        text = copy(name_special(spell::<32>(spelling), own));
    } else if boolean {
        text = copy(BoundedVec::<u8, 5>::from_parts_unchecked(
            if yes { [116, 114, 117, 101, 0] } else { "false".as_bytes() }, if yes { 4 } else { 5 },
        ));
    } else if dated { text = date; }
    // A literal of another datatype keeps its lexical form.
    let source = string | (dt == DT_BOOLEAN) | (dt == DT_DATETIME) | (dt == DT_DECIMAL) | (dt == DT_FLOAT)
        | (dt == DT_DOUBLE) | crate::term_key::integer_datatype(dt);
    let other = value.cell.bound & (value.cell.kind == 3) & !source;
    if exact | real | boolean | dated | iri | other | (string & !crate::ops_text::ill_typed(value.text)) {
        crate::ops_lexical::string(text)
    } else { unbound() }
}

/// Each listed cast of each row, in the order of ops.
pub fn project<let R: u32, let L: u32, let N: u32, let W: u32>(
    input: [Reading<L>; R], ops: [u8; N], scales: Scales,
) -> [[TermCell; R]; N] {
    let mut out = [[unbound(); R]; N];
    for r in 0..R {
        let cells = row::<L, N, W>(input[r], ops, scales);
        for i in 0..N { out[i][r] = cells[i]; }
    }
    out
}

// A small public table for the tests: every double lies in [1, 16) or is a
// special value. The scale for exponent e is 2^(e - 54) * 10^17.
fn one_binade() -> Scales {
    let scale = |e: u64| crate::ops_number_format::pack_scale(762939453125, 137438953472 >> e, true);
    let high: Field = 0x2000000000000000000000000000000;
    // Exponent 0 is entry 1022, the first one of its pair.
    let mut scales: Scales = [scale(0) + high * scale(1); 1023];
    scales[512] = scale(2) + high * scale(3);
    scales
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
    let cells = project::<1, 65, 5, 353>(row, [82, 83, 85, 86, 87], one_binade());
    same(cells[0][0], typed("-12".as_bytes(), XSD_INTEGER));
    same(cells[1][0], typed("-12.3".as_bytes(), XSD_DECIMAL));
    same(cells[2][0], typed("-1.23E1".as_bytes(), XSD_DOUBLE));
    same(cells[3][0], crate::ops_text::boolean(true));
    same(cells[4][0], typed("-12.3".as_bytes(), XSD_STRING));
    // Arithmetic on the same column receives the ordinary numeric read.
    let n = numbers(row)[0];
    assert(n.valid & n.exact & (n.number.magnitude == 12300) & (n.number.scale == 3));
}

#[test]
fn casts_remove_whitespace_from_strings_only() {
    let row = checked(" 7\t".as_bytes(), XSD_STRING);
    let cells = project::<1, 65, 5, 353>(row, [83, 87, 82, 84, 86], one_binade());
    same(cells[0][0], typed("7.0".as_bytes(), XSD_DECIMAL));
    same(cells[1][0], typed(" 7\t".as_bytes(), XSD_STRING));
    same(cells[2][0], typed("7".as_bytes(), XSD_INTEGER));
    same(cells[3][0], typed("7.0E0".as_bytes(), XSD_FLOAT));
    // Only 0, 1 and the two Boolean words are Boolean strings.
    same(cells[4][0], unbound());
    assert(!numbers(row)[0].valid);
    // A decimal point excludes an integer. The key keeps the exact value.
    let row = checked("1.50".as_bytes(), XSD_STRING);
    let cells = project::<1, 65, 4, 353>(row, [82, 83, 84, 85], one_binade());
    same(cells[0][0], unbound());
    same(cells[1][0], typed("1.5".as_bytes(), XSD_DECIMAL));
    same(cells[2][0], typed("1.5E0".as_bytes(), XSD_FLOAT));
    same(cells[3][0], typed("1.5E0".as_bytes(), XSD_DOUBLE));
}

#[test]
fn casts_print_each_floating_width_once() {
    let row = checked("1.1".as_bytes(), XSD_FLOAT);
    let cells = project::<1, 65, 5, 353>(row, [82, 83, 84, 85, 87], one_binade());
    same(cells[0][0], typed("1".as_bytes(), XSD_INTEGER));
    same(cells[1][0], typed("1.10000002384185791".as_bytes(), XSD_DECIMAL));
    same(cells[2][0], typed("1.1E0".as_bytes(), XSD_FLOAT));
    same(cells[3][0], typed("1.100000023841858E0".as_bytes(), XSD_DOUBLE));
    same(cells[4][0], typed("1.1".as_bytes(), XSD_STRING));
    let alone = project::<1, 65, 1, 353>(row, [87], one_binade());
    same(alone[0][0], cells[4][0]);
    let row = checked("-INF".as_bytes(), XSD_DOUBLE);
    let cells = project::<1, 65, 4, 353>(row, [82, 83, 84, 87], one_binade());
    same(cells[0][0], unbound());
    same(cells[1][0], unbound());
    same(cells[2][0], typed("-INF".as_bytes(), XSD_FLOAT));
    same(cells[3][0], typed("-INF".as_bytes(), XSD_STRING));
    let row = checked("1".as_bytes(), XSD_DOUBLE);
    let cells = project::<1, 65, 2, 353>(row, [85, 87], one_binade());
    same(cells[0][0], typed("1.0E0".as_bytes(), XSD_DOUBLE));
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
fn a_double_rounds_once_to_a_float() {
    // 1 + 2^-24 is a tie between two floats. Its canonical digits are not.
    let row = checked("1.000000059604644775390625".as_bytes(), XSD_DOUBLE);
    let cells = project::<1, 65, 1, 353>(row, [84], one_binade());
    same(cells[0][0], typed("1.0E0".as_bytes(), XSD_FLOAT));
}

fn real_decimal<let L: u32>(text: [u8; L]) -> TermCell {
    project::<1, 65, 1, 353>(checked(text, XSD_DOUBLE), [83], one_binade())[0][0]
}

#[test]
fn casts_of_a_real_to_a_decimal_use_its_exact_value() {
    same(real_decimal("1E23".as_bytes()), typed("99999999999999991611392.0".as_bytes(), XSD_DECIMAL));
    same(real_decimal("-0".as_bytes()), typed("0.0".as_bytes(), XSD_DECIMAL));
    same(real_decimal("4.9E-324".as_bytes()), typed("0.0".as_bytes(), XSD_DECIMAL));
    // 2^-19 is a tie at the last place. The other two values are not.
    same(real_decimal("0.0000019073486328125".as_bytes()), typed("0.000001907348632812".as_bytes(), XSD_DECIMAL));
    same(real_decimal("-0.0000019073486328125".as_bytes()), typed("-0.000001907348632812".as_bytes(), XSD_DECIMAL));
    same(real_decimal("0.0000019073486328127".as_bytes()), typed("0.000001907348632813".as_bytes(), XSD_DECIMAL));
    // The largest double has 309 digits, more than a key can hold.
    let largest = "179769313486231570814527423731704356798070567525844996598917476803157260780028538760589558632766878171540458953514382464234321326889464182768467546703537516986049910576551282076245490090389328944075868508455133942304583236903222948165808559332123348274797826204144723168738177180919299881250404026184124858368.0".as_bytes();
    let (_, key) = crate::term_key::decimal(BoundedVec::<u8, 311>::from_array(largest), DT_DECIMAL, false);
    same(real_decimal("1.7976931348623157E308".as_bytes()), literal(BoundedVec::<u8, 311>::from_array(largest), XSD_DECIMAL, key));
}

#[test]
fn a_string_cast_uses_the_value_or_the_lexical_form() {
    let string = |row| project::<1, 65, 1, 353>(row, [87], one_binade())[0][0];
    same(string(checked("007.50".as_bytes(), XSD_DECIMAL)), typed("7.5".as_bytes(), XSD_STRING));
    same(string(checked("-0.0".as_bytes(), XSD_DECIMAL)), typed("0".as_bytes(), XSD_STRING));
    same(string(checked("-0".as_bytes(), XSD_DOUBLE)), typed("-0".as_bytes(), XSD_STRING));
    same(string(checked("1".as_bytes(), "http://www.w3.org/2001/XMLSchema#boolean".as_bytes())), typed("true".as_bytes(), XSD_STRING));
    same(string(checked("2024-02-28T24:00:00+00:00".as_bytes(), "http://www.w3.org/2001/XMLSchema#dateTime".as_bytes())),
        typed("2024-02-29T00:00:00Z".as_bytes(), XSD_STRING));
    same(string(checked("2024-02-28".as_bytes(), "http://www.w3.org/2001/XMLSchema#date".as_bytes())), typed("2024-02-28".as_bytes(), XSD_STRING));
    same(string(checked("x".as_bytes(), "http://www.w3.org/2001/XMLSchema#date".as_bytes())), typed("x".as_bytes(), XSD_STRING));
    same(string(checked("2024-02-28T24:00:00Z".as_bytes(), "urn:datatype".as_bytes())),
        typed("2024-02-28T24:00:00Z".as_bytes(), XSD_STRING));
    same(string(checked("x".as_bytes(), XSD_INTEGER)), unbound());
    same(string(checked("300".as_bytes(), "http://www.w3.org/2001/XMLSchema#byte".as_bytes())), unbound());
    same(string(checked([97, 0], XSD_STRING)), unbound());
    same(string(checked([0xef, 0xbf, 0xbf], XSD_STRING)), unbound());
    same(string(checked([0xef, 0xbf, 0xbd], XSD_STRING)), typed([0xef, 0xbf, 0xbd], XSD_STRING));
}

#[test]
fn integer_casts_use_the_whole_exact_range() {
    let ops = [82];
    let integer = |row| project::<1, 65, 1, 353>(row, ops, one_binade())[0][0];
    same(integer(checked("9223372036854775809".as_bytes(), XSD_INTEGER)), typed("9223372036854775809".as_bytes(), XSD_INTEGER));
    same(integer(checked(" -00009223372036854775809".as_bytes(), XSD_STRING)), typed("-9223372036854775809".as_bytes(), XSD_INTEGER));
    same(integer(checked("1E19".as_bytes(), XSD_DOUBLE)), typed("10000000000000000000".as_bytes(), XSD_INTEGER));
    same(integer(checked("-170141183460469231731687303715884105728".as_bytes(), XSD_DOUBLE)),
        typed("-170141183460469231731687303715884105728".as_bytes(), XSD_INTEGER));
    same(integer(checked("-1.9".as_bytes(), XSD_DOUBLE)), typed("-1".as_bytes(), XSD_INTEGER));
    same(integer(checked("INF".as_bytes(), XSD_DOUBLE)), unbound());
    let decimal = |row| project::<1, 65, 1, 353>(row, [83], one_binade())[0][0];
    same(decimal(checked(" 1".as_bytes(), XSD_INTEGER)), unbound());
    same(decimal(checked("9223372036854775807".as_bytes(), XSD_INTEGER)), typed("9223372036854775807.0".as_bytes(), XSD_DECIMAL));
    same(decimal(checked("9223372036854775808".as_bytes(), XSD_INTEGER)), typed("9223372036854775808.0".as_bytes(), XSD_DECIMAL));
}

#[test]
fn a_longer_integer_still_has_a_string() {
    let text = "170141183460469231731687303715884105728".as_bytes();
    let cells = project::<1, 65, 1, 353>(checked(text, XSD_INTEGER), [87], one_binade());
    same(cells[0][0], typed(text, XSD_STRING));
}

fn refused_cast<let L: u32, let D: u32>(text: [u8; L], datatype: [u8; D], op: u8) {
    let _cells = project::<1, 65, 1, 353>(checked(text, datatype), [op], one_binade());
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
fn boolean_cast_refuses_a_longer_integer() {
    refused_cast("170141183460469231731687303715884105728".as_bytes(), XSD_INTEGER, 86);
}

#[test(should_fail_with = "exact number range")]
fn double_cast_refuses_a_longer_integer() {
    refused_cast("170141183460469231731687303715884105728".as_bytes(), XSD_INTEGER, 85);
}
