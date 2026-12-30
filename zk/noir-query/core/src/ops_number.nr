//! Numeric projections use the authenticated lexical bytes. Reading the
//! value again preserves signed zero, scale and lexical integer identity.
use crate::expr_core::{lane, Numeric, FLOAT, DOUBLE, floating};
use crate::ops_decimal as fixed;
use crate::expr_arith as arithmetic;
use crate::ops_number_format::{Scales, digits, name_special, plain as decimal_spelling, scientific, spell};
use crate::ops_lexical::{Opened, literal};
use crate::suite_constants::{
    DT_FLOAT, DT_DOUBLE, DT_INTEGER, DT_DECIMAL,
};
use crate::table::{TermCell, unbound};
use crate::term_key::{decimal, integer_datatype, equals};
use std::collections::bounded_vec::BoundedVec;

pub struct Parsed<let L: u32> {
    pub(crate) cell: TermCell,
    pub(crate) text: BoundedVec<u8, L>,
    pub(crate) ieee: Numeric,
    pub(crate) exact: bool,
    pub(crate) position: u8,
    pub(crate) number: fixed::Value,
    pub(crate) valid: bool,
    pub(crate) digits: crate::term_float::Parts<L>,
    identity: bool,
}

pub(crate) fn parse_float_parts<let L: u32>(parts: crate::term_float::Parts<L>, single: bool) -> (Numeric, bool, u8) {
    let (valid, nan, bits, position) = crate::term_float::ranked_parts(parts, single);
    let special: u64 = if single { 0x7fc00000 } else { 0x7ff8000000000000 };
    (floating(if single { FLOAT } else { DOUBLE }, if nan { special } else { bits }), valid, position)
}

pub(crate) fn empty<let L: u32>() -> Parsed<L> {
    Parsed {
        cell: unbound(), text: BoundedVec::new(), ieee: floating(DOUBLE, 0),
        digits: std::mem::zeroed(), exact: false, number: fixed::zero(), valid: false, identity: false, position: 1,
    }
}

pub fn joined<let A: u32, let R: u32, let W: u32, let L: u32, let D: u32, let G: u32>(
    source: [Opened<L,D,G>; A], table: crate::table::Table<R,W>, column: u32,
    pairs: [[u32; 2]; R], side: u32,
) -> ([Opened<L,D,G>; R], [Parsed<L>; R]) {
    crate::ops_lexical::gather(source, read(source), empty(), table, column, pairs, side)
}

pub fn read<let R: u32, let L: u32, let D: u32, let G: u32>(
    source: [Opened<L, D, G>; R],
) -> [Parsed<L>; R] {
    let mut values = [empty(); R];
    for i in 0..R {
        let a = crate::expr_term_contract::read(source[i]);
        let dt = a.cell.datatype();
        values[i] = interpret(source[i], a.lexical, dt).value;
    }
    values
}

// The decimal and IEEE readings of one checked spelling.
pub(crate) struct Interpreted<let L: u32> {
    pub(crate) value: Parsed<L>,
    pub(crate) digits: crate::term_float::Parts<L>,
    // The spelling is a decimal within the exact tower, with this key.
    pub(crate) decimal: bool,
    // The spelling is a decimal, but its value is outside that tower.
    pub(crate) beyond: bool,
    pub(crate) key: Field,
    // The spelling is an IEEE value, including the infinities and NaN.
    pub(crate) real: bool,
}

// text is the opened spelling. A cast can remove whitespace around a string,
// which has neither an exact nor an IEEE comparison key to check.
pub(crate) fn interpret<let L: u32, let D: u32, let G: u32>(
    source: Opened<L, D, G>, text: BoundedVec<u8, L>, form: Field,
) -> Interpreted<L> {
    let a = crate::expr_term_contract::read(source);
    let dt = a.cell.datatype();
    let exact = integer_datatype(dt) | (dt == DT_DECIMAL);
    // A credential commits to the key, but its class must also
    // agree with the spelling beyond the arithmetic mantissa.
    let mut digits = crate::term_float::parts(text);
    if L > crate::term_image::MAX_DIGITS {
        // Text that is neither a number nor cast to one can be any digits.
        let numeric = exact | (dt == DT_FLOAT) | (dt == DT_DOUBLE);
        digits.valid = digits.valid & (numeric | (form != dt));
    }
    let (number, good, key, formed) = if L <= 72 { fixed::from_parts(digits, form) }
        else { fixed::parse_keyed(text, form) };
    assert(!exact | (key == a.cell.key()), "numeric key differs from lexical form");
    // Reuse this correctly rounded conversion for mixed arithmetic.
    let (mut ieee, valid, position) = parse_float_parts(digits, dt == DT_FLOAT);
    if (dt == DT_FLOAT) | (dt == DT_DOUBLE) {
        let expected = ieee_key(valid, dt == DT_FLOAT, ieee.bits);
        assert(expected == a.cell.key(), "IEEE key differs from lexical form");
    }
    if good & exact & (number.magnitude == 0) { ieee = floating(DOUBLE, 0); }
    let value = Parsed {
        cell: crate::ops_closed_extend::table_cell(a.cell),
        text: a.lexical, number, ieee, exact, position, digits, identity: source.identity_only,
        valid: if exact { good } else { valid & ((dt == DT_FLOAT) | (dt == DT_DOUBLE)) },
    };
    Interpreted { value, digits, decimal: good, beyond: formed & !good, key, real: valid }
}

pub(crate) fn ieee_key(valid: bool, single: bool, bits: u64) -> Field {
    ieee_class_key(valid, single, bits).1
}

fn ieee_class_key(valid: bool, single: bool, bits: u64) -> (u8, Field) {
    let wide = arithmetic::widened(bits, single);
    let nan = (wide & 0x7fffffffffffffff) > 0x7ff0000000000000;
    crate::term_key::float_key(valid, nan, wide)
}

pub(crate) fn ieee_literal<let L: u32>(text: BoundedVec<u8, L>, single: bool, key: Field) -> TermCell {
    if single {
        literal(text, "http://www.w3.org/2001/XMLSchema#float".as_bytes(), key)
    } else {
        literal(text, "http://www.w3.org/2001/XMLSchema#double".as_bytes(), key)
    }
}

unconstrained fn trailing_zeros(n: fixed::Value) -> u32 {
    let mut count = 0;
    let mut rest = n.magnitude;
    for _ in 0..38 {
        if (count < n.scale) & (rest != 0) & (rest % 10 == 0) {
            rest = rest / 10;
            count = count + 1;
        }
    }
    count
}

// The value without the trailing zeros of its fraction.
pub(crate) fn trimmed(mut n: fixed::Value) -> fixed::Value {
    if n.magnitude == 0 { n.scale = 0; }
    // Safety: the division is exact, and the last digit that remains is
    // checked. Hence there is one count that is accepted.
    let zeros = unsafe { trailing_zeros(n) };
    assert(zeros <= n.scale, "trailing zeros");
    let (rest, tail) = fixed::tail(n.magnitude, zeros);
    assert(tail == 0, "trailing zeros");
    n.magnitude = rest;
    n.scale = n.scale - zeros;
    assert((n.scale == 0) | (rest % 10 != 0), "trailing zeros");
    n
}

// A computed number is exact or an IEEE value. Both have one text, one hash
// and one key, which all are computed for zero if the value is an error.
fn cell<let W: u32>(v: Amount, scales: Scales) -> TermCell {
    let exact = v.valid & v.exact;
    let real = v.valid & !v.exact;
    let n = trimmed(if exact { v.number } else { fixed::zero() });
    assert(!n.integer | (n.scale == 0), "fractional computed integer");
    let single = real & (v.ieee.ty == FLOAT);
    let bits = if real { v.ieee.bits } else { 0 };
    let own = digits(bits, single, scales);
    let spelling = if exact { decimal_spelling(n.negative, n.magnitude as Field, n.scale, !n.integer) }
        else { scientific(own.negative, own.mantissa, own.exponent) };
    // A special value has the digits of zero, so its spelling needs no condition.
    let text: BoundedVec<u8, W> = name_special(spell(spelling), own);
    let (name, dt) = if exact {
        if n.integer { ("integer".as_bytes(), DT_INTEGER) } else { ("decimal".as_bytes(), DT_DECIMAL) }
    } else if single { ("float\0\0".as_bytes(), DT_FLOAT) } else { ("double\0".as_bytes(), DT_DOUBLE) };
    let mut datatype = [0; 40];
    let space = "http://www.w3.org/2001/XMLSchema#".as_bytes();
    for i in 0..33 { datatype[i] = space[i]; }
    for i in 0..7 { datatype[33 + i] = name[i]; }
    let width = if exact { 40 } else if single { 38 } else { 39 };
    let key = if exact { crate::term_key::computed_key(n.negative, n.magnitude, n.scale) }
        else { ieee_class_key(true, single, bits) };
    let result = crate::term::computed_literal(
        text, BoundedVec::from_parts_unchecked(datatype, width), dt, key,
    );
    if v.valid { result } else { unbound() }
}

// An exact value has at most 39 digits. S bounds its decimal places, and
// both forms have at most two more bytes than digits. The scientific form of
// an IEEE value has at most 24 bytes.
fn computed<let S: u32>(v: Amount, scales: Scales) -> TermCell {
    if S > 40 { cell::<S + 2>(v, scales) } else { cell::<42>(v, scales) }
}

fn unary<let L: u32>(input: Parsed<L>, op: u8, scales: Scales) -> TermCell {
    if op == 76 { input.cell }
    else {
        let (value, overflow) = fixed::unary(input.number, op);
        assert(!input.exact | !overflow, "exact number range");
        let operand = (lane(input.ieee), false);
        let (result, _) = if op == 77 { arithmetic::unary(operand, true) }
            else { crate::expr_numeric::numeric(operand, op - 78) };
        let mut computed_value = amount(input);
        computed_value.number = value;
        computed_value.ieee = result.value;
        computed::<L>(computed_value, scales)
    }
}

// Intermediate operands in a predicate have no RDF identity. Keep the
// arithmetic value until the comparison, including the SPARQL error bit.
// An exact value never becomes a double. beyond marks a number that the
// exact tower cannot hold: it is not valid, and any use of it is refused.
pub struct Amount {
    exact: bool,
    number: fixed::Value,
    ieee: Numeric,
    valid: bool,
    beyond: bool,
    intermediate: bool,
    // The side of the binary64 image on which an exact operand lies.
    position: u8,
    known_single: Option<u64>,
}

// Each argument is generated from the public plan. Keep the separately
// rounded binary32 image to avoid double rounding when mixed with float.
pub fn known(
    valid: bool, rank: u8, negative: bool, magnitude: u128, scale: u32, single: u64, double: u64,
) -> Amount {
    let value = if rank == 2 { floating(FLOAT, single) } else { floating(DOUBLE, double) };
    Amount {
        exact: rank < 2,
        number: fixed::Value { integer: rank == 0, negative, magnitude, scale },
        ieee: value, valid, beyond: false, intermediate: false, position: 1,
        known_single: Option::some(single),
    }
}

pub fn amount<let L: u32>(input: Parsed<L>) -> Amount {
    Amount {
        exact: input.exact, number: input.number, ieee: input.ieee,
        valid: input.valid, beyond: plain(input) & !input.valid,
        intermediate: false, position: input.position, known_single: Option::none(),
    }
}

// Convert an exact result only if the pair can need its IEEE value. An
// exact operand promotes only against an IEEE one. Test the other operand
// here, so a public exact literal removes the circuit.
fn converts(a: Amount, other: Amount) -> bool {
    a.exact & !other.exact & a.intermediate
}

// The conversions hold for the input that stands in where none is needed. So a
// private condition around a call costs nothing, and a public one removes it.
// Each selects its operand itself. A selection under a private condition can
// give any value where that condition fails, and these checks ignore it.
#[no_predicates]
fn widen(x: Amount, y: Amount, wide_x: bool, wide_y: bool) -> u64 {
    arithmetic::widen_float(if wide_x { x.ieee.bits } else if wide_y { y.ieee.bits } else { 0 })
}
#[no_predicates]
fn narrow(x: Amount, y: Amount, narrow_x: bool, narrow_y: bool) -> u64 {
    arithmetic::narrow_float(if narrow_x { x.ieee.bits } else if narrow_y { y.ieee.bits } else { 0 },
        if narrow_x { x.position } else if narrow_y { y.position } else { 1 }) as u64
}
#[no_predicates]
fn exact_image<let L: u32>(x: Amount, y: Amount, image_x: bool, image_y: bool, single: bool) -> u64 {
    fixed::ieee::<L>(if image_x { x.number } else if image_y { y.number } else { fixed::zero() }, single)
}

// The type of a pair of which one operand is not exact. At most one operand
// is converted, so each kind of conversion serves the pair once. Zero selects
// the general conversion for unbounded intermediates. An input or a folded
// literal already carries its double image.
fn promote_pair<let L: u32>(x: Amount, y: Amount) -> (Numeric, Numeric) {
    let single = !(x.exact & y.exact) & (x.exact | (x.ieee.ty == FLOAT))
        & (y.exact | (y.ieee.ty == FLOAT));
    // Two operands of the type float promote to that type.
    let widens = |a: Amount| !single & !a.exact & (a.ieee.ty == FLOAT);
    let (wide_x, wide_y) = (widens(x), widens(y));
    let wide = if wide_x | wide_y { widen(x, y, wide_x, wide_y) } else { 0 };
    // Two exact operands never promote to a single float.
    let narrows = |a: Amount| single & a.exact & !a.intermediate & a.known_single.is_none();
    let (narrow_x, narrow_y) = (narrows(x), narrows(y));
    let narrow = if narrow_x | narrow_y { narrow(x, y, narrow_x, narrow_y) } else { 0 };
    let (image_x, image_y) = (converts(x, y), converts(y, x));
    let image = if image_x | image_y { exact_image::<L>(x, y, image_x, image_y, single) } else { 0 };
    let promoted = |a: Amount, widened: bool, narrowed: bool, converted: bool| {
        if widened { floating(DOUBLE, wide) }
        else if single & a.known_single.is_some() { floating(FLOAT, a.known_single.unwrap()) }
        else if narrowed { floating(FLOAT, narrow) }
        else if converted { floating(if single { FLOAT } else { DOUBLE }, image) }
        else { a.ieee }
    };
    (promoted(x, wide_x, narrow_x, image_x), promoted(y, wide_y, narrow_y, image_y))
}

pub fn calculate(x: Amount, y: Amount, operation: u8) -> Amount {
    calculate_bounded::<0>(x, y, operation)
}

fn calculate_bounded<let L: u32>(x: Amount, y: Amount, operation: u8) -> Amount {
    assert(operation <= arithmetic::DIV);
    let exact = x.exact & y.exact;
    let zero = exact & (operation == arithmetic::DIV) & y.valid & (y.number.magnitude == 0);
    let (number, overflow) = fixed::binary(x.number, y.number, operation);
    let valid = x.valid & y.valid & !zero & !(exact & overflow);
    // A type error takes precedence over a number outside the tower.
    let beyond = numeric(x) & numeric(y) & !zero & !valid;
    let ieee = if valid & !exact {
        let (a, b) = promote_pair::<L>(x, y);
        assert((a.ty == b.ty) & ((a.ty == FLOAT) | (a.ty == DOUBLE)), "promoted pair");
        arithmetic::ieee_binary(a.bits, b.bits, a.ty == FLOAT, operation)
    } else { floating(DOUBLE, 0) };
    Amount {
        exact, number, ieee, valid, beyond, intermediate: true, position: 1, known_single: Option::none(),
    }
}

fn numeric(x: Amount) -> bool { x.valid | x.beyond }

pub fn compare(x: Amount, y: Amount, op: u8) -> (crate::expr_core::Lane<bool>, bool) {
    compare_bounded::<0>(x, y, op)
}

pub(crate) fn compare_bounded<let L: u32>(
    x: Amount, y: Amount, op: u8,
) -> (crate::expr_core::Lane<bool>, bool) {
    let result = fixed::compare(x.number, y.number, op);
    if !numeric(x) | !numeric(y) { crate::expr_core::truth(false, true) }
    else {
        // An IEEE comparison uses the image of an operand outside the tower.
        let held = |a: Amount, b: Amount| a.valid | (!a.intermediate & !b.exact);
        assert(held(x, y) & held(y, x), "exact number range");
        compare_valid::<L>(x, y, op, result)
    }
}

fn compare_valid<let L: u32>(
    x: Amount, y: Amount, op: u8, result: bool,
) -> (crate::expr_core::Lane<bool>, bool) {
    if x.exact & y.exact { crate::expr_core::truth(result, false) }
    else {
        let (a, b) = promote_pair::<L>(x, y);
        // The SPARQL operators return false for every unordered
        // comparison. A NaN operand is distinct from an expression error.
        crate::expr_compare::ieee_compare(a, b, op)
    }
}

/// Compare two literals of which each is a number and one is not exact.
pub(crate) fn compare_direct<let L: u32, let M: u32>(
    x: Parsed<L>, y: Parsed<M>, op: u8,
) -> (crate::expr_core::Lane<bool>, bool) {
    let (a, b) = promote_pair::<0>(amount(x), amount(y));
    crate::expr_compare::ieee_compare(a, b, op)
}

pub struct Operand<let L: u32> {
    beyond: bool,
    text: BoundedVec<u8, L>,
    value: Amount,
    // Derived solely from lexical slot widths, folded public literals
    // and the operator tree. Never inspect a private scale to choose a gadget.
    short_scale: bool,
    // The operand is a term with a value that is not a number. A public one
    // states it. The cell and the spelling decide it for an opened one.
    identity: bool,
    cell: TermCell,
}

pub fn folded(value: Amount, identity: bool) -> Operand<1> {
    Operand {
        identity, cell: unbound(),
        short_scale: value.number.scale <= 72, value, beyond: false, text: BoundedVec::new(),
    }
}

pub fn operand<let L: u32>(input: Parsed<L>) -> Operand<L> {
    Operand {
        short_scale: L <= 72, value: amount(input), text: input.text,
        beyond: plain(input) & !input.valid, identity: input.identity, cell: input.cell,
    }
}

pub fn combine<let L: u32, let M: u32>(
    x: Operand<L>, y: Operand<M>, operation: u8,
) -> Operand<1> {
    let short = x.short_scale & y.short_scale;
    let value = if short { calculate_bounded::<72>(x.value, y.value, operation) }
        else { calculate(x.value, y.value, operation) };
    // Addition and subtraction take the larger scale. Multiplication
    // can add the scales. Exact division produces at most 18 places.
    let short_scale = (operation == arithmetic::DIV) | (short & (operation != arithmetic::MUL));
    Operand {
        value, short_scale, beyond: false, text: BoundedVec::new(), identity: false, cell: unbound(),
    }
}

fn other_value<let L: u32>(x: Operand<L>) -> bool {
    x.identity | crate::ops_value::other_value(x.cell, x.text)
}

// Direct pairs use ops_value::compare. With at least one computed
// operand only the direct term can have a valid beyond-tower spelling.
pub fn relation<let L: u32, let M: u32>(
    x: Operand<L>, y: Operand<M>, op: u8,
) -> (crate::expr_core::Lane<bool>, bool) {
    let unlike = if op == crate::expr_compare::EQ {
        (other_value(x) & numeric(y.value)) | (numeric(x.value) & other_value(y))
    } else { false };
    if unlike { crate::expr_core::truth(false, false) }
    else if x.beyond & y.value.valid & y.value.exact {
        crate::expr_core::truth(fixed::lexical_amount(x.text, y.value.number, false, op), false)
    } else if y.beyond & x.value.valid & x.value.exact {
        crate::expr_core::truth(fixed::lexical_amount(y.text, x.value.number, true, op), false)
    } else if x.short_scale & y.short_scale {
        compare_bounded::<72>(x.value, y.value, op)
    } else { compare(x.value, y.value, op) }
}

pub fn predicate(input: (crate::expr_core::Lane<bool>, bool)) -> TermCell {
    let (value, error) = input;
    assert(!value.capacity);
    if error { unbound() } else { crate::ops_text::boolean(value.value) }
}

fn binary_one<let L: u32, let M: u32>(
    left: Parsed<L>, right: Parsed<M>, op: u8, scales: Scales,
) -> TermCell {
    let reverse = op > 73;
    let operation = if op == 74 { arithmetic::SUB }
        else if op == 75 { arithmetic::DIV } else { op - 70 };
    let a = amount(left);
    let b = amount(right);
    let x = if reverse { b } else { a };
    let y = if reverse { a } else { b };
    let v = if (L <= 72) & (M <= 72) { calculate_bounded::<72>(x, y, operation) }
        else { calculate(x, y, operation) };
    assert(!v.beyond, "exact number range");
    // A product can add the places of its factors. A quotient has at most 18.
    if operation == arithmetic::DIV { computed::<0>(v, scales) }
    else if operation == arithmetic::MUL { computed::<L + M>(v, scales) }
    else if L > M { computed::<L>(v, scales) }
    else { computed::<M>(v, scales) }
}

pub fn binary<let R: u32, let L: u32, let M: u32>(
    a: [Parsed<L>; R], b: [Parsed<M>; R], op: u8, scales: Scales,
) -> [TermCell; R] {
    assert((op >= 70) & (op <= 75));
    let mut result = [unbound(); R];
    for i in 0..R { result[i] = binary_one(a[i], b[i], op, scales); }
    result
}

pub(crate) fn plain<let L: u32>(a: Parsed<L>) -> bool {
    a.exact & (a.cell.key_class != 0)
}

// The public plain literal and its two rounded images are committed
// by the plan. Exact operands compare directly in decimal value space.
pub fn compare_literal<let R: u32, let L: u32, let D: u32, let G: u32, let M: u32>(
    source: [Opened<L, D, G>; R], constant: [u8; M], op: u8,
    single: u64, double: u64,
) -> [TermCell; R] {
    let inputs = read(source);
    let mut results = [unbound(); R];
    let limit = crate::ops_position::number(crate::term_float::parts(BoundedVec::<u8, M>::from_array(constant)), true);
    for r in 0..R {
        let x = inputs[r];
        if plain(x) {
            let value: [Field; (L + M) / 31 + 2] = crate::ops_position::number(x.digits, true);
            results[r] = crate::ops_text::boolean(crate::ops_position::compare(value, limit, op));
        } else if x.valid & !x.exact {
            let y = if x.ieee.ty == FLOAT { floating(FLOAT, single) } else { floating(DOUBLE, double) };
            results[r] = predicate(crate::expr_compare::ieee_compare(x.ieee, y, op));
        } else if (op == crate::expr_compare::EQ)
            & (x.identity | crate::ops_value::other_value(x.cell, x.text)) {
            results[r] = crate::ops_text::boolean(false);
        }
    }
    results
}

pub fn project<let R: u32, let L: u32>(
    input: [Parsed<L>; R], op: u8, scales: Scales,
) -> [TermCell; R] {
    assert((op >= 76) & (op <= 81));
    let mut result = [unbound(); R];
    for i in 0..R {
        if (op == 76) & plain(input[i]) { result[i] = input[i].cell; }
        else {
            assert(input[i].valid | !plain(input[i]), "exact number range");
            if input[i].valid { result[i] = unary(input[i], op, scales); }
        }
    }
    result
}

pub(crate) fn truth_value<let L: u32>(text: BoundedVec<u8, L>) -> (bool, bool) {
    let yes = equals(text, "true".as_bytes()) | equals(text, [49]);
    let no = equals(text, "false".as_bytes()) | equals(text, [48]);
    (yes, yes | no)
}

fn decimal_term<let L: u32>(text: BoundedVec<u8, L>) -> TermCell {
    let (_, key) = decimal(text, DT_DECIMAL, false);
    literal(text, "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(), key)
}

fn exact_amount(number: fixed::Value) -> Amount {
    let mut value = counter(0);
    value.number = number;
    value
}

#[test]
fn decimal_product_keeps_digits_beyond_key_precision() {
    let (tiny, valid) = fixed::parse(
        BoundedVec::<u8, 20>::from_array("0.000000000000000001".as_bytes()), DT_DECIMAL,
    );
    let (result, failed) = fixed::binary(tiny, tiny, arithmetic::MUL);
    assert(valid & !failed);
    let text = BoundedVec::<u8, 38>::from_array("0.000000000000000000000000000000000001".as_bytes());
    assert(crate::table::equal_cell(computed::<64>(exact_amount(result), no_scales()), decimal_term(text)));
    let (two, _) = fixed::parse(BoundedVec::<u8, 1>::from_array([50]), DT_INTEGER);
    let (three, _) = fixed::parse(BoundedVec::<u8, 1>::from_array([51]), DT_INTEGER);
    let (third, _) = fixed::binary(two, three, arithmetic::DIV);
    let expected = BoundedVec::<u8, 20>::from_array("0.666666666666666667".as_bytes());
    assert(crate::table::equal_cell(computed::<64>(exact_amount(third), no_scales()), decimal_term(expected)));
}

#[test]
fn private_numeric_predicate_promotion_and_error() {
    let integer = |m: u128| Amount {
        exact: true,
        number: fixed::Value { integer: true, negative: false, magnitude: m, scale: 0 },
        ieee: floating(DOUBLE, 0), valid: true, beyond: false, intermediate: true, position: 1, known_single: Option::none(),
    };
    let one = integer(1);
    let five = integer(5);
    let two = integer(2);
    let exact = known(true, 0, false, 4611686293305294849, 0, 0x5e800001, 0x43d0000010000000);
    let real = |bits: u64, ty: u8| {
        let mut out = counter(0);
        out.exact = false;
        out.ieee = floating(ty, bits);
        out
    };
    let single = real(0x3f800000, FLOAT);
    let double = real(0x3ff0000000000000, DOUBLE);
    for swap in [false, true] {
        let promoted = |other: Amount| {
            let (a, b) = if swap { promote_pair::<0>(other, exact) } else { promote_pair::<0>(exact, other) };
            let (a, b) = if swap { (b, a) } else { (a, b) };
            assert(b.bits == other.ieee.bits);
            a.bits
        };
        assert(promoted(single) == 0x5e800001);
        assert(promoted(double) == 0x43d0000010000000);
        let (a, b) = if swap { promote_pair::<0>(double, single) } else { promote_pair::<0>(single, double) };
        assert((a.bits == 0x3ff0000000000000) & (b.bits == 0x3ff0000000000000));
    }
    let first = calculate(five, two, arithmetic::SUB);
    let second = calculate(first, one, arithmetic::SUB);
    let ok = compare(second, two, crate::expr_compare::EQ);
    assert(crate::expr_core::filter_accept(ok));
    let error = compare(one, calculate(one, integer(0), arithmetic::DIV), crate::expr_compare::EQ);
    assert(error.1);
    assert(crate::expr_core::filter_accept(crate::expr_core::logical_or(error, ok)));
    let mut real = one;
    real.exact = false;
    real.ieee = floating(FLOAT, 0x3f800000);
    assert(crate::expr_core::filter_accept(compare(one, real, crate::expr_compare::EQ)));
    real.ieee = floating(DOUBLE, 0x7ff8000000000000);
    let (unordered, error) = compare(real, two, crate::expr_compare::EQ);
    assert(!unordered.value & !error);
    let max = integer(9223372036854775807);
    let large = calculate(max, one, arithmetic::ADD);
    assert(large.exact & large.valid & large.number.integer & (large.number.magnitude == 9223372036854775808));
    let last = integer(0x7fffffffffffffffffffffffffffffff);
    let lost = calculate(last, one, arithmetic::ADD);
    assert(lost.beyond & !lost.valid);
    // An error in either operand, or a later zero divisor, remains one.
    let mut absent = one;
    absent.valid = false;
    for v in [calculate(lost, absent, arithmetic::MUL), calculate(lost, integer(0), arithmetic::DIV)] {
        assert(!v.beyond & !v.valid);
    }
    assert(calculate(lost, real, arithmetic::ADD).beyond);
    // The mantissa of a quotient has at least one fractional place.
    assert(calculate(last, one, arithmetic::DIV).beyond);
    let quotient = calculate(last, integer(10), arithmetic::DIV);
    assert(quotient.valid & (quotient.number.scale == 1) & (quotient.number.magnitude == last.number.magnitude));
    assert(compare(absent, lost, crate::expr_compare::EQ).1);
}

#[test]
fn promotion_converts_only_a_decimal_without_an_image() {
    let max = known(true, 0, false, 9223372036854775807, 0, 0x5f000000, 0x43e0000000000000);
    let one = known(true, 0, false, 1, 0, 0x3f800000, 0x3ff0000000000000);
    let single = known(true, 2, false, 0, 0, 0x3f800000, 0x3ff0000000000000);
    let sum = calculate(one, one, arithmetic::ADD);
    // A computed decimal has no image. A literal and an input have one.
    assert(converts(sum, single) & !converts(sum, one) & !converts(one, single));
    assert(!converts(one, sum) & !converts(single, sum));
    // Two exact operands stay exact beyond 64 bits.
    let big = calculate(calculate(max, one, arithmetic::SUB), max, arithmetic::ADD);
    assert(big.exact & big.number.integer & (big.number.magnitude == 18446744073709551613));
    for literal in [one, max] {
        assert(crate::expr_core::filter_accept(compare(big, literal, crate::expr_compare::GT)));
        assert(crate::expr_core::filter_accept(compare(literal, big, crate::expr_compare::LT)));
        assert(!crate::expr_core::filter_accept(compare(big, literal, crate::expr_compare::EQ)));
    }
    // A computed decimal against a float takes the binary32 image.
    let two = known(true, 2, false, 0, 0, 0x40000000, 0x4000000000000000);
    assert(crate::expr_core::filter_accept(compare(sum, two, crate::expr_compare::EQ)));
    assert(!crate::expr_core::filter_accept(compare(sum, single, crate::expr_compare::EQ)));
}

#[test]
fn a_relation_refuses_a_computed_value_outside_the_tower() {
    let integer = |n: u128| folded(known(true, 0, false, n, 0, 0, 0), false);
    let x = integer(9223372036854775807);
    let one = integer(1);
    let a = combine(x, one, arithmetic::ADD);
    let b = combine(x, integer(2), arithmetic::ADD);
    let same = relation(a, b, crate::expr_compare::EQ);
    assert(!same.0.value & !same.1);
    assert(crate::expr_core::filter_accept(relation(a, a, crate::expr_compare::EQ)));
    let divided = combine(a, one, arithmetic::DIV);
    assert(crate::expr_core::filter_accept(relation(divided, b, crate::expr_compare::LT)));
}

#[test(should_fail_with = "exact number range")]
fn a_relation_with_a_lost_operand_fails() {
    let integer = |n: u128| folded(known(true, 0, false, n, 0, 0, 0), false);
    let lost = combine(integer(0x7fffffffffffffffffffffffffffffff), integer(1), arithmetic::ADD);
    let _ = relation(lost, integer(1), crate::expr_compare::GT);
}

// SUM and AVG share their promoted total. An absent variable is
// skipped. A failed operand expression invalidates the entire aggregate.
// Without one, a partial sum outside the exact tower is refused.
pub struct Total {
    value: Amount,
    count: u32,
}

fn counter(n: u32) -> Amount {
    Amount {
        exact: true, valid: true, beyond: false, intermediate: true, position: 1, known_single: Option::none(),
        number: fixed::Value { integer: true, negative: false, magnitude: n as u128, scale: 0 },
        ieee: floating(DOUBLE, 0),
    }
}

// Partitions prove that each live row has exactly one destination.
// Route in input order, preserving rounding and promotion within each group.
pub fn accumulate<let A: u32, let L: u32, let R: u32>(
    input: [Parsed<L>; A], members: crate::ops_closed_group_plan::Members<A>,
    groups: crate::ops_closed_group_plan::Groups<A, R>,
) -> [Total; R] {
    let mut totals = [Total { value: counter(0), count: 0 }; R];
    for i in 0..A {
        let slot = groups.slot[i];
        let mut total = totals[slot];
        // A blank node has no lexical opening but is a bound non-number.
        let present = input[i].cell.bound | input[i].identity;
        if members.selected[i] & present {
            total.value = calculate_bounded::<L>(total.value, amount(input[i]), arithmetic::ADD);
            total.count = total.count + 1;
        } else if members.selected[i] & members.errors[i] {
            total.value.valid = false;
            total.value.beyond = false;
        }
        totals[slot] = total;
    }
    totals
}

pub fn aggregate<let L: u32>(total: Total, average: bool, scales: Scales) -> TermCell {
    // AVG of no values is zero, whatever the operands failed on.
    let v = if average & (total.count == 0) { counter(0) } else if average {
        calculate_bounded::<L>(total.value, counter(total.count), arithmetic::DIV)
    } else { total.value };
    assert(!v.beyond, "exact number range");
    computed::<L>(v, scales)
}

fn one_group<let A: u32>() -> crate::ops_closed_group_plan::Groups<A, 1> {
    crate::ops_closed_group_plan::Groups::new([0; A], A)
}

#[test]
fn private_total_separates_missing_and_failed_members() {
    let one = Parsed {
        cell: crate::ops_lexical::integer(false, 1),
        text: BoundedVec::<u8, 1>::from_array([49]), ieee: floating(DOUBLE, 0x3ff0000000000000),
        exact: true, number: counter(1).number, valid: true, identity: false, position: 1,
        digits: crate::term_float::parts(BoundedVec::<u8, 1>::from_array([49])),
    };
    let mut absent = one;
    absent.cell = unbound();
    absent.valid = false;
    let mut members = crate::ops_closed_group_plan::Members {
        selected: [true, true], errors: [false, false],
    };
    let groups: crate::ops_closed_group_plan::Groups<4, 2> = crate::ops_closed_group_plan::Groups::new([1, 0, 0, 1], 4);
    let split = accumulate([one, absent, one, one], crate::ops_closed_group_plan::Members {
        selected: [true; 4], errors: [false, true, false, false],
    }, groups);
    assert(!split[0].value.valid & (split[0].count == 1));
    assert(split[1].value.valid & (split[1].count == 2) & (split[1].value.number.magnitude == 2));
    let plain = accumulate([one, absent], members, one_group())[0];
    assert(plain.value.valid & (plain.count == 1) & (plain.value.number.magnitude == 1));
    members.errors[1] = true;
    let expression = accumulate([one, absent], members, one_group())[0];
    assert(!expression.value.valid);
    let failed = accumulate([absent], crate::ops_closed_group_plan::Members {
        selected: [true], errors: [true],
    }, one_group())[0];
    assert(!failed.value.valid & (failed.count == 0));
    let scales = no_scales();
    let zero = aggregate::<1>(failed, true, scales);
    assert(crate::table::same_term(zero, crate::ops_lexical::integer(false, 0)));
    assert(!aggregate::<1>(failed, false, scales).bound);
    assert(!aggregate::<1>(expression, true, scales).bound);
    absent.identity = true;
    members.errors[1] = false;
    let mixed = accumulate([one, absent], members, one_group())[0];
    assert(!mixed.value.valid);
    members.selected = [false; 2];
    let empty = accumulate([one, absent], members, one_group())[0];
    assert(empty.value.valid & (empty.count == 0) & (empty.value.number.magnitude == 0));
}

#[test(should_fail_with="numeric key differs from lexical form")]
fn numeric_validity_rechecks_an_authenticated_key() {
    let mut raw = crate::ops_core_reads::integer(1);
    raw.lexical[0] = 120;
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let _parsed = read([crate::ops_lexical::constant(cell, raw)]);
}

#[test]
fn promotion_after_arithmetic_preserves_scale_boundaries() {
    // The two operands fit short slots. The product needs a wider
    // conversion even though both input magnitudes are small.
    let x = folded(known(true, 1, false, 1, 40,
        crate::term_float::from_decimal(1, 40, false, true),
        crate::term_float::from_decimal(1, 40, false, false),
    ), false);
    let sum = combine(x, x, arithmetic::ADD);
    let product = combine(x, x, arithmetic::MUL);
    for item in [sum, product] {
        let v = item.value.number;
        let bits = crate::term_float::from_decimal(v.magnitude, v.scale, false, false);
        let real = folded(known(true, 3, false, 0, 0, 0, bits), false);
        assert(crate::expr_core::filter_accept(relation(item, real, crate::expr_compare::EQ)));
        assert(crate::expr_core::filter_accept(relation(real, item, crate::expr_compare::EQ)));
    }
    assert(sum.value.exact & (sum.value.number.magnitude == 2) & (sum.value.number.scale == 40));
    assert(product.value.exact & (product.value.number.magnitude == 1) & (product.value.number.scale == 80));
}

#[test(should_fail_with="numeric join operand")]
fn repeated_numeric_read_rejects_an_unrelated_cell() {
    let raw = crate::ops_core_reads::integer(1);
    let other = crate::ops_core_reads::integer(2);
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let different = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(other, 0));
    let table = crate::table::Table { rows: [[cell], [different]], len: 2 };
    let opened = crate::ops_lexical::open(table, 0, [raw, other]);
    let _values = joined([opened[0]], table, 0, [[0, 0]; 2], 0);
}

fn long_integer<let N: u32>(text: [u8; N]) -> [Parsed<65>; 1] {
    let mut raw = crate::ops_core_reads::integer(1);
    for i in 0..N { raw.lexical[i] = text[i]; }
    raw.lexical_len = N;
    raw.key = decimal(BoundedVec::<u8, N>::from_array(text), DT_INTEGER, true).1.to_be_bytes::<31>();
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    read([crate::ops_lexical::constant(cell, raw)])
}

fn no_scales() -> Scales {
    // The scale of one, which also serves zero and special values.
    let one = crate::ops_number_format::pack_scale(762939453125, 137438953472, true);
    [one * (1 + 0x2000000000000000000000000000000); 1023]
}

#[test]
fn integer_results_keep_their_type_beyond_64_bits() {
    let one = long_integer("1".as_bytes());
    let sum = binary(long_integer("9223372036854775807".as_bytes()), one, 70, no_scales())[0];
    assert(crate::table::equal_cell(sum, crate::ops_lexical::integer(false, 9223372036854775808)));
    let least = long_integer("-170141183460469231731687303715884105728".as_bytes());
    let up = binary(least, one, 70, no_scales())[0];
    assert(crate::table::equal_cell(up, crate::ops_lexical::integer(true, 0x7fffffffffffffffffffffffffffffff)));
    assert(crate::table::equal_cell(project(least, 81, no_scales())[0], least[0].cell));
    // Unary plus returns the term itself, whatever its size.
    let large = long_integer("170141183460469231731687303715884105728".as_bytes());
    assert(!large[0].valid & crate::table::equal_cell(project(large, 76, no_scales())[0], large[0].cell));
}

#[test(should_fail_with="exact number range")]
fn sum_beyond_the_exact_range_is_refused() {
    let last = long_integer("170141183460469231731687303715884105727".as_bytes());
    let _sum = binary(last, long_integer("1".as_bytes()), 70, no_scales());
}

#[test(should_fail_with="exact number range")]
fn arithmetic_on_a_longer_integer_is_refused() {
    let large = long_integer("170141183460469231731687303715884105728".as_bytes());
    let _sum = binary(large, long_integer("1".as_bytes()), 71, no_scales());
}

#[test(should_fail_with="exact number range")]
fn absolute_value_of_the_least_integer_is_refused() {
    let _abs = project(long_integer("-170141183460469231731687303715884105728".as_bytes()), 78, no_scales());
}

#[test(should_fail_with="exact number range")]
fn total_beyond_the_exact_range_is_refused() {
    let last = long_integer("170141183460469231731687303715884105727".as_bytes())[0];
    let members = crate::ops_closed_group_plan::Members { selected: [true; 2], errors: [false; 2] };
    let total = accumulate([last, last], members, one_group())[0];
    let _sum = aggregate::<65>(total, false, no_scales());
}

#[test]
fn computed_cells_match_their_literals() {
    let xsd = |v: Amount, text: BoundedVec<u8, 24>| {
        let cell = computed::<1>(v, no_scales());
        let expected = if v.exact {
            if v.number.integer { crate::ops_lexical::integer(v.number.negative, v.number.magnitude as Field) }
            else { decimal_term(text) }
        } else { ieee_literal(text, v.ieee.ty == FLOAT, ieee_key(true, v.ieee.ty == FLOAT, v.ieee.bits)) };
        assert(crate::table::equal_cell(cell, expected));
        let mut lost = v;
        lost.valid = false;
        assert(crate::table::equal_cell(computed::<1>(lost, no_scales()), unbound()));
    };
    let real = |ty: u8, bits: u64| {
        let mut v = counter(0);
        v.exact = false;
        v.ieee = floating(ty, bits);
        v
    };
    let mut half = counter(5);
    half.number.integer = false;
    half.number.scale = 1;
    half.number.negative = true;
    let mut whole = half;
    whole.number.magnitude = 50;
    xsd(counter(120), BoundedVec::new());
    xsd(half, BoundedVec::from_parts([45, 48, 46, 53, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 4));
    xsd(whole, BoundedVec::from_parts([45, 53, 46, 48, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 4));
    let text = |bytes: [u8; 6], len: u32| {
        let mut out = [0; 24];
        for i in 0..6 { out[i] = bytes[i]; }
        BoundedVec::from_parts(out, len)
    };
    xsd(real(DOUBLE, 0x3ff0000000000000), text("1.0E0\0".as_bytes(), 5));
    xsd(real(FLOAT, 0x3f800000), text("1.0E0\0".as_bytes(), 5));
    xsd(real(DOUBLE, 0x8000000000000000), text("-0.0E0".as_bytes(), 6));
    xsd(real(FLOAT, 0xff800000), text("-INF\0\0".as_bytes(), 4));
    xsd(real(DOUBLE, 0x7ff8000000000000), text("NaN\0\0\0".as_bytes(), 3));
}
