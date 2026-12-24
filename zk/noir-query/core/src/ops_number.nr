//! Numeric projections use the authenticated lexical bytes. Reading the
//! value again preserves signed zero, scale and lexical integer identity.
use crate::expr_core::{lane, Numeric, FLOAT, DOUBLE, floating};
use crate::ops_decimal as fixed;
use crate::expr_arith as arithmetic;
use crate::ops_number_format::{Scales, render};
use crate::ops_lexical::{Opened, literal};
use crate::suite_constants::{
    DT_FLOAT, DT_DOUBLE, DT_INTEGER, DT_DECIMAL, DT_STRING, DT_BOOLEAN,
};
use crate::table::{TermCell, unbound};
use crate::term_key::{decimal, integer_datatype, equals};
use std::collections::bounded_vec::BoundedVec;

pub struct Parsed<let L: u32> {
    cell: TermCell,
    pub(crate) text: BoundedVec<u8, L>,
    pub(crate) ieee: Numeric,
    pub(crate) exact: bool,
    pub(crate) position: u8,
    pub(crate) number: fixed::Value,
    pub(crate) valid: bool,
    identity: bool,
}

fn parse_float<let L: u32>(text: BoundedVec<u8, L>, single: bool) -> (Numeric, bool, u8) {
    parse_float_parts(crate::term_float::parts(text), single)
}

fn parse_float_parts<let L: u32>(parts: crate::term_float::Parts<L>, single: bool) -> (Numeric, bool, u8) {
    let (valid, nan, bits, position) = crate::term_float::ranked_parts(parts, single);
    let special: u64 = if single { 0x7fc00000 } else { 0x7ff8000000000000 };
    (floating(if single { FLOAT } else { DOUBLE }, if nan { special } else { bits }), valid, position)
}

fn empty<let L: u32>() -> Parsed<L> {
    Parsed {
        cell: unbound(), text: BoundedVec::new(), ieee: floating(DOUBLE, 0),
        exact: false, number: fixed::zero(), valid: false, identity: false, position: 1,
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
        let exact = integer_datatype(dt) | (dt == DT_DECIMAL);
        // A credential commits to the key, but its class must also
        // agree with the spelling beyond the arithmetic mantissa.
        let digits = crate::term_float::parts(a.lexical);
        let (number, good, key) = if L <= 72 { fixed::from_parts(digits, dt) }
            else { fixed::parse_keyed(a.lexical, dt) };
        assert(!exact | (key == a.cell.key()), "numeric key differs from lexical form");
        // Reuse this correctly rounded conversion for mixed arithmetic
        // and for the substrate's promotion after exact overflow.
        let (mut ieee, valid, position) = parse_float_parts(digits, dt == DT_FLOAT);
        if (dt == DT_FLOAT) | (dt == DT_DOUBLE) {
            let expected = ieee_key(valid, dt == DT_FLOAT, ieee.bits);
            assert(expected == a.cell.key(), "IEEE key differs from lexical form");
        }
        if good & exact & (number.magnitude == 0) { ieee = floating(DOUBLE, 0); }
        values[i] = Parsed {
            cell: crate::ops_closed_extend::table_cell(a.cell),
            text: a.lexical, number, ieee, exact, position, identity: source[i].identity_only,
            valid: if exact { good } else { valid & ((dt == DT_FLOAT) | (dt == DT_DOUBLE)) },
        };
    }
    values
}

fn finite(bits: u64) -> bool {
    (bits & 0x7ff0000000000000) != 0x7ff0000000000000
}

fn ieee_key(valid: bool, single: bool, bits: u64) -> Field {
    let wide = if single { arithmetic::widen_float(bits) } else { bits };
    let nan = (wide & 0x7fffffffffffffff) > 0x7ff0000000000000;
    crate::term_key::float_key(valid, nan, wide).1
}

fn ieee_term<let L: u32>(text: BoundedVec<u8, L>, single: bool, bits: u64) -> TermCell {
    // A numeric cast prints infinities as lowercase inf. Those lexicals
    // have no XSD comparison key, unlike INF from arithmetic.
    let valid = !equals(text, "inf".as_bytes()) & !equals(text, "-inf".as_bytes());
    let key = ieee_key(valid, single, bits);
    if single {
        literal(text, "http://www.w3.org/2001/XMLSchema#float".as_bytes(), key)
    } else {
        literal(text, "http://www.w3.org/2001/XMLSchema#double".as_bytes(), key)
    }
}

fn ieee_result(value: Numeric, scales: Scales) -> TermCell {
    render_ieee(value, scales, crate::ops_number_format::ARITHMETIC)
}

fn render_ieee(value: Numeric, scales: Scales, style: u8) -> TermCell {
    let single = value.ty == FLOAT;
    let text = crate::ops_number_format::floating::<32>(
        value.bits, single, scales, style,
    );
    ieee_term(text, single, value.bits)
}

fn decimal_term<let L: u32>(text: BoundedVec<u8, L>) -> TermCell {
    let (_, key) = decimal(text, DT_DECIMAL, false);
    literal(text, "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(), key)
}

fn trimmed(mut n: fixed::Value) -> fixed::Value {
    // A nonzero u128 has at most 38 fractional trailing zeros.
    if n.magnitude == 0 { n.scale = 0; }
    for _ in 0..38 {
        if (n.scale > 0) & (n.magnitude % 10 == 0) {
            n.magnitude = n.magnitude / 10;
            n.scale = n.scale - 1;
        }
    }
    n
}

fn decimal_spelling<let L: u32>(value: fixed::Value, fraction: bool) -> BoundedVec<u8, L> {
    let n = trimmed(value);
    render(n.negative, n.magnitude, -(n.scale as i32), fraction, false)
}

fn exact_result<let L: u32>(value: fixed::Value) -> TermCell {
    let n = trimmed(value);
    assert(!n.integer | (n.scale == 0), "fractional computed integer");
    let text = render::<L>(n.negative, n.magnitude, -(n.scale as i32), value.scale > 0, false);
    let dt = if n.integer { "http://www.w3.org/2001/XMLSchema#integer".as_bytes() }
        else { "http://www.w3.org/2001/XMLSchema#decimal".as_bytes() };
    literal(text, dt, crate::term_key::computed_key(n.negative, n.magnitude, n.scale))
}

fn unary<let L: u32>(input: Parsed<L>, op: u8, scales: Scales) -> TermCell {
    if op == 76 { input.cell }
    else {
        let (value, overflow) = fixed::unary(input.number, op);
        if input.exact & !overflow { exact_result::<L + 42>(value) }
        else {
            let operand = (lane(input.ieee), false);
            let (result, _) = if op == 77 { arithmetic::unary(operand, true) }
                else { crate::expr_numeric::numeric(operand, op - 78) };
            ieee_result(result.value, scales)
        }
    }
}

// Intermediate operands in a predicate have no RDF identity. Keep the
// arithmetic value until the comparison, including the SPARQL error bit.
pub struct Amount {
    exact: bool,
    number: fixed::Value,
    ieee: Numeric,
    valid: bool,
    identity: bool,
    intermediate: bool,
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
        ieee: value, valid, identity: false, intermediate: false,
        known_single: Option::some(single),
    }
}

pub fn amount<let L: u32>(input: Parsed<L>) -> Amount {
    Amount {
        exact: input.exact, number: input.number, ieee: input.ieee,
        valid: input.valid, identity: input.identity, intermediate: false, known_single: Option::none(),
    }
}

fn as_float(a: Amount, single: bool) -> Numeric {
    as_float_bounded::<0>(a, single)
}

// L is a public upper bound on the decimal scales of both operands.
// Zero selects the general conversion for unbounded intermediates.
fn as_float_bounded<let L: u32>(a: Amount, single: bool) -> Numeric {
    if !single & (a.ieee.ty == FLOAT) {
        floating(DOUBLE, arithmetic::widen_float(a.ieee.bits))
    } else if a.known_single.is_some() {
        if single { floating(FLOAT, a.known_single.unwrap()) } else { a.ieee }
    } else if a.exact & (a.intermediate | single) {
        let bits = fixed::ieee::<L>(a.number, single);
        floating(if single { FLOAT } else { DOUBLE }, bits)
    } else { a.ieee }
}

fn promote_pair<let L: u32>(x: Amount, y: Amount) -> (Numeric, Numeric) {
    let single = !(x.exact & y.exact) & (x.exact | (x.ieee.ty == FLOAT))
        & (y.exact | (y.ieee.ty == FLOAT));
    (as_float_bounded::<L>(x, single), as_float_bounded::<L>(y, single))
}

pub fn calculate(x: Amount, y: Amount, operation: u8) -> Amount {
    calculate_bounded::<0>(x, y, operation)
}

fn calculate_bounded<let L: u32>(x: Amount, y: Amount, operation: u8) -> Amount {
    assert(operation <= arithmetic::DIV);
    let exact = x.exact & y.exact;
    let zero = exact & (operation == arithmetic::DIV) & (y.number.magnitude == 0);
    let valid = x.valid & y.valid & !zero;
    let (number, overflow) = fixed::binary(x.number, y.number, operation);
    let keep = exact & !overflow;
    let ieee = if valid & !keep {
        let (a, b) = promote_pair::<L>(x, y);
        assert((a.ty == b.ty) & ((a.ty == FLOAT) | (a.ty == DOUBLE)), "promoted pair");
        arithmetic::ieee_binary(a.bits, b.bits, a.ty == FLOAT, operation)
    } else { floating(DOUBLE, 0) };
    Amount { exact: keep, number, ieee, valid, intermediate: true, known_single: Option::none(), identity: false }
}

pub fn compare(x: Amount, y: Amount, op: u8) -> (crate::expr_core::Lane<bool>, bool) {
    compare_bounded::<0>(x, y, op)
}

pub(crate) fn compare_bounded<let L: u32>(
    x: Amount, y: Amount, op: u8,
) -> (crate::expr_core::Lane<bool>, bool) {
    let (result, _) = fixed::compare(x.number, y.number, op);
    if (op == crate::expr_compare::EQ) & ((x.identity & y.valid) | (x.valid & y.identity)) {
        crate::expr_core::truth(false, false)
    } else if !x.valid | !y.valid { crate::expr_core::truth(false, true) }
    else if x.exact & y.exact { crate::expr_core::truth(result, false) }
    else {
        let (a, b) = promote_pair::<L>(x, y);
        // The SPARQL operators return false for every unordered
        // comparison. A NaN operand is distinct from an expression error.
        crate::expr_compare::ieee_compare(a, b, op)
    }
}

// The engine first tries Dec::parse and checked arithmetic for a
// comparison. Keep this alongside the promoted value. If *either* side
// loses exactness, both sides must use the ordinary numeric tower.
pub struct Operand<let L: u32> {
    beyond: bool,
    text: BoundedVec<u8, L>,
    value: Amount,
    decimal: fixed::Value,
    available: bool,
    // Derived solely from lexical slot widths, folded public literals
    // and the operator tree. Never inspect a private scale to choose a gadget.
    short_scale: bool,
}

pub fn folded(
    mut value: Amount, identity: bool, available: bool, negative: bool, magnitude: u128, scale: u32,
) -> Operand<1> {
    value.identity = identity;
    Operand {
        short_scale: value.number.scale <= 72,
        value, decimal: fixed::Value { integer: false, negative, magnitude, scale }, available,
        beyond: false, text: BoundedVec::new(),
    }
}

pub fn operand<let L: u32>(input: Parsed<L>) -> Operand<L> {
    let valid = input.exact & (input.cell.key_class != crate::suite_constants::CLASS_NONE);
    let (decimal, available) = fixed::normalized(input.text, valid);
    Operand {
        short_scale: L <= 72,
        value: amount(input), decimal, available, text: input.text, beyond: valid & !input.valid,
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
    let (decimal, overflow) = if operation == arithmetic::DIV { (fixed::zero(), true) }
        else { fixed::binary(x.decimal, y.decimal, operation) };
    Operand {
        value, decimal, short_scale, available: x.available & y.available & !overflow,
        beyond: false, text: BoundedVec::new(),
    }
}

// Direct pairs use ops_value::compare. With at least one computed
// operand only the direct term can have a valid beyond-tower spelling.
fn promoted<let L: u32, let M: u32>(
    x: Operand<L>, y: Operand<M>, op: u8,
) -> (crate::expr_core::Lane<bool>, bool) {
    if x.beyond & y.value.valid & y.value.exact {
        crate::expr_core::truth(fixed::lexical_amount(x.text, y.value.number, false, op), false)
    } else if y.beyond & x.value.valid & x.value.exact {
        crate::expr_core::truth(fixed::lexical_amount(y.text, x.value.number, true, op), false)
    } else if x.short_scale & y.short_scale {
        compare_bounded::<72>(x.value, y.value, op)
    } else { compare(x.value, y.value, op) }
}

pub fn relation<let L: u32, let M: u32>(
    x: Operand<L>, y: Operand<M>, op: u8,
) -> (crate::expr_core::Lane<bool>, bool) {
    let (result, overflow) = fixed::compare(x.decimal, y.decimal, op);
    if x.available & y.available & !overflow { crate::expr_core::truth(result, false) }
    else { promoted(x, y, op) }
}

// IN compares values after promotion, even when an argument was computed.
pub fn member<let L: u32, let M: u32>(
    x: Operand<L>, y: Operand<M>,
) -> (crate::expr_core::Lane<bool>, bool) {
    promoted(x, y, crate::expr_compare::EQ)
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
    if !v.valid { unbound() }
    else if v.exact { exact_result::<L + M + 42>(v.number) }
    else { ieee_result(v.ieee, scales) }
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
    representable: bool, single: u64, double: u64,
) -> [TermCell; R] {
    let inputs = read(source);
    let mut results = [unbound(); R];
    let target = BoundedVec::<u8, M>::from_array(constant);
    for r in 0..R {
        let x = inputs[r];
        if plain(x) {
            results[r] = crate::ops_text::boolean(fixed::lexical_relation(x.text, target, op));
        } else if x.valid & representable {
            let y = if x.ieee.ty == FLOAT { floating(FLOAT, single) } else { floating(DOUBLE, double) };
            results[r] = predicate(crate::expr_compare::ieee_compare(x.ieee, y, op));
        } else if (op == crate::expr_compare::EQ) & x.identity {
            results[r] = crate::ops_text::boolean(false);
        }
    }
    results
}

pub fn project<let R: u32, let L: u32>(
    input: [Parsed<L>; R], op: u8, scales: Scales,
) -> [TermCell; R] {
    assert((op >= 76) & (op <= 87));
    let mut result = [unbound(); R];
    for i in 0..R {
        if op >= 82 { result[i] = cast(input[i], op, scales); }
        else if (op == 76) & plain(input[i]) { result[i] = input[i].cell; }
        else if input[i].valid { result[i] = unary(input[i], op, scales); }
    }
    result
}

pub(crate) fn truth_value<let L: u32>(text: BoundedVec<u8, L>) -> (bool, bool) {
    let yes = equals(text, "true".as_bytes()) | equals(text, [49]);
    let no = equals(text, "false".as_bytes()) | equals(text, [48]);
    (yes, yes | no)
}

fn exact_integer(number: fixed::Value) -> TermCell {
    let whole = fixed::truncate(number);
    if fixed::fits_integer(whole) {
        crate::ops_lexical::integer(whole.negative, whole.magnitude as Field)
    } else { unbound() }
}

fn integer_cast(n: Numeric) -> TermCell {
    let bits = arithmetic::to_double(n);
    let exp = (bits >> 52) & 2047;
    let mantissa = (bits & 0xfffffffffffff) + 0x10000000000000;
    let whole = if exp < 1023 { 0 }
        else if exp < 1075 { mantissa >> (1075 - exp) }
        else if exp <= 1086 { mantissa << (exp - 1075) } else { 0 };
    if exp <= 1086 {
        exact_integer(fixed::Value {
            integer: true, negative: bits >> 63 == 1, magnitude: whole as u128, scale: 0,
        })
    } else { unbound() }
}

fn decimal_cast_text<let L: u32>(n: fixed::Value) -> BoundedVec<u8, L> {
    let fraction = n.integer & (n.magnitude != 0);
    render(n.negative, n.magnitude, -(n.scale as i32), fraction, false)
}

fn boolean_cast<let L: u32>(
    input: Parsed<L>, text: BoundedVec<u8, L>, accepted: bool,
) -> TermCell {
    if input.valid {
        let bits = arithmetic::to_double(input.ieee) & 0x7fffffffffffffff;
        let truth = if input.exact { input.number.magnitude != 0 }
            else { (bits > 0) & (bits <= 0x7ff0000000000000) };
        crate::ops_text::boolean(truth)
    } else {
        let (b, valid) = truth_value(text);
        if accepted & valid { crate::ops_text::boolean(b) } else { unbound() }
    }
}

fn string_cast<let L: u32>(input: Parsed<L>, boolean: bool, b: bool, scales: Scales) -> TermCell {
    let n = input.ieee;
    if !input.cell.bound { unbound() }
    else if boolean { crate::ops_lexical::string(bool_text(b)) }
    else if !input.valid { crate::ops_lexical::string(input.text) }
    else if input.exact {
        crate::ops_lexical::string(decimal_spelling::<L + 42>(input.number, false))
    } else {
        let text = crate::ops_number_format::floating::<328>(
            n.bits, n.ty == FLOAT, scales, crate::ops_number_format::PLAIN,
        );
        crate::ops_lexical::string(text)
    }
}

fn bool_text(b: bool) -> BoundedVec<u8, 5> {
    let bytes = if b { [116, 114, 117, 101, 0] } else { "false".as_bytes() };
    BoundedVec::from_parts_unchecked(bytes, if b { 4 } else { 5 })
}

fn floating_cast<let L: u32>(
    input: Parsed<L>, text: BoundedVec<u8, L>, single: bool, boolean: bool, b: bool, scales: Scales,
) -> TermCell {
    let n = input.ieee;
    if boolean {
        let value = if b { "1.0E0".as_bytes() } else { [48, 69, 48, 0, 0] };
        let bytes = BoundedVec::<u8, 5>::from_parts_unchecked(value, if b { 5 } else { 3 });
        let one: u64 = if single { 0x3f800000 } else { 0x3ff0000000000000 };
        ieee_term(bytes, single, if b { one } else { 0 })
    } else if input.valid & input.exact {
        let bytes = decimal_cast_text::<L + 42>(input.number);
        let bits = as_float(amount(input), single).bits;
        ieee_term(bytes, single, bits)
    } else if input.valid {
        let wide = arithmetic::to_double(n);
        let bytes = crate::ops_number_format::floating::<328>(
            wide, false, scales, crate::ops_number_format::PLAIN_MIN_ONE,
        );
        if single & (n.ty == DOUBLE) {
            // Read the same shortest digits in the shorter exponential
            // spelling to obtain the key of the printed float.
            let compact = crate::ops_number_format::floating::<32>(
                wide, false, scales, crate::ops_number_format::EXPONENTIAL,
            );
            let (narrow, _, _) = parse_float(compact, true);
            ieee_term(bytes, single, narrow.bits)
        } else {
            ieee_term(bytes, single, if single { n.bits } else { wide })
        }
    } else if input.cell.dt == DT_STRING {
        let (value, valid, _) = parse_float(text, single);
        let (integer, integral) = fixed::parse(text, DT_INTEGER);
        if !valid { unbound() }
        else if integral & integer.integer { ieee_term(text, single, value.bits) }
        else {
            let bytes = crate::ops_number_format::floating::<32>(
                value.bits, single, scales, crate::ops_number_format::EXPONENTIAL,
            );
            ieee_term(bytes, single, value.bits)
        }
    } else { unbound() }
}

fn cast<let L: u32>(input: Parsed<L>, op: u8, scales: Scales) -> TermCell {
    let dt = input.cell.dt;
    let (b, ok) = truth_value(input.text);
    let boolean = (dt == DT_BOOLEAN) & ok;
    let string = dt == DT_STRING;
    let text = crate::expr_date::trim(input.text);
    let n = input.ieee;
    if op == 87 {
        string_cast(input, boolean, b, scales)
    } else if op == 86 {
        boolean_cast(input, text, boolean | string)
    } else if op == 82 {
        if boolean { crate::ops_lexical::integer(false, b as Field) }
        else if input.valid & input.exact { exact_integer(input.number) }
        else if input.valid { integer_cast(n) }
        else if string {
            let (integer, valid) = fixed::parse(text, DT_INTEGER);
            if valid { exact_integer(integer) } else { unbound() }
        } else { unbound() }
    } else if op == 83 {
        if boolean {
            decimal_term(render::<8>(false, b as u128, 0, true, false))
        } else if input.valid & input.exact {
            decimal_term(decimal_cast_text::<L + 42>(input.number))
        } else if input.valid {
            let bits = arithmetic::to_double(n);
            if finite(bits) {
                decimal_term(crate::ops_number_format::floating::<328>(
                    bits, false, scales, crate::ops_number_format::PLAIN_MIN_ONE,
                ))
            } else { unbound() }
        } else if string {
            let (number, valid) = fixed::parse(text, DT_DECIMAL);
            if valid {
                decimal_term(decimal_spelling::<L + 42>(number, true))
            } else { unbound() }
        } else { unbound() }
    } else {
        floating_cast(input, text, op == 84, boolean, b, scales)
    }
}

#[test]
fn decimal_product_keeps_digits_beyond_key_precision() {
    let (tiny, valid) = fixed::parse(
        BoundedVec::<u8, 20>::from_array("0.000000000000000001".as_bytes()), DT_DECIMAL,
    );
    let (result, failed) = fixed::binary(tiny, tiny, arithmetic::MUL);
    assert(valid & !failed);
    let text = BoundedVec::<u8, 38>::from_array("0.000000000000000000000000000000000001".as_bytes());
    assert(crate::table::equal_cell(exact_result::<64>(result), decimal_term(text)));
    let (two, _) = fixed::parse(BoundedVec::<u8, 1>::from_array([50]), DT_INTEGER);
    let (three, _) = fixed::parse(BoundedVec::<u8, 1>::from_array([51]), DT_INTEGER);
    let (third, _) = fixed::binary(two, three, arithmetic::DIV);
    let expected = BoundedVec::<u8, 20>::from_array("0.666666666666666667".as_bytes());
    assert(crate::table::equal_cell(exact_result::<64>(third), decimal_term(expected)));
}

#[test]
fn private_numeric_predicate_promotion_and_error() {
    let integer = |m: u128| Amount {
        exact: true,
        number: fixed::Value { integer: true, negative: false, magnitude: m, scale: 0 },
        ieee: floating(DOUBLE, 0), valid: true, intermediate: true, known_single: Option::none(), identity: false,
    };
    let one = integer(1);
    let five = integer(5);
    let two = integer(2);
    let exact = known(true, 0, false, 4611686293305294849, 0, 0x5e800001, 0x43d0000010000000);
    assert(as_float(exact, true).bits == 0x5e800001);
    assert(as_float(exact, false).bits == 0x43d0000010000000);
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
    assert(!large.exact & (large.ieee.bits == 0x43e0000000000000));
}

#[test]
fn arithmetic_relation_precedes_integer_promotion() {
    let integer = |n: u128| {
        let decimal = fixed::Value { integer: false, negative: false, magnitude: n, scale: 0 };
        let mut promoted = decimal;
        promoted.integer = true;
        let value = Amount {
            exact: true, number: promoted, ieee: floating(DOUBLE, 0), valid: true,
            intermediate: true, known_single: Option::none(), identity: false,
        };
        Operand {
            value, decimal, short_scale: true, available: true, beyond: false, text: BoundedVec::<u8, 1>::new(),
        }
    };
    let x = integer(9223372036854775807);
    let one = integer(1);
    let a = combine(x, one, arithmetic::ADD);
    let b = combine(x, integer(2), arithmetic::ADD);
    let same = relation(a, b, crate::expr_compare::EQ);
    assert(!same.0.value & !same.1);
    assert(crate::expr_core::filter_accept(member(a, b)));
    let divided = combine(a, one, arithmetic::DIV);
    assert(crate::expr_core::filter_accept(relation(divided, b, crate::expr_compare::EQ)));
    let text = BoundedVec::<u8, 64>::from_array("10.12000000000000000000000000000000000000000000".as_bytes());
    let (trimmed, ok) = fixed::normalized(text, true);
    assert(ok & (trimmed.scale == 2) & (trimmed.magnitude == 1012));
}

// SUM and AVG share their promoted total. An absent variable is
// skipped. A failed operand expression invalidates the entire aggregate.
pub struct Total {
    value: Amount,
    count: u32,
}

fn counter(n: u32) -> Amount {
    Amount {
        exact: true, valid: true, identity: false, intermediate: true, known_single: Option::none(),
        number: fixed::Value { integer: true, negative: false, magnitude: n as u128, scale: 0 },
        ieee: floating(DOUBLE, 0),
    }
}

// Partitions prove that each live row has exactly one destination.
// Route in input order, preserving rounding and promotion within each group.
pub fn accumulate<let A: u32, let L: u32, let R: u32>(
    input: [Parsed<L>; A], members: crate::ops_closed_group_plan::Members<A>,
    groups: [[bool; A]; R],
) -> [Total; R] {
    let mut totals = [Total { value: counter(0), count: 0 }; R];
    for i in 0..A {
        let slot = crate::ops_closed_group_plan::destination(groups, i);
        let mut total = totals[slot];
        // A blank node has no lexical opening but is a bound non-number.
        let present = input[i].cell.bound | input[i].identity;
        if members.selected[i] & present {
            total.value = calculate_bounded::<L>(total.value, amount(input[i]), arithmetic::ADD);
            total.count = total.count + 1;
        } else if members.selected[i] & members.errors[i] {
            total.value.valid = false;
        }
        totals[slot] = total;
    }
    totals
}

pub fn aggregate<let L: u32>(total: Total, average: bool, scales: Scales) -> TermCell {
    let v = if average & (total.count > 0) {
        calculate_bounded::<L>(total.value, counter(total.count), arithmetic::DIV)
    } else { total.value };
    if !v.valid { unbound() }
    else if v.exact { exact_result::<L + 42>(v.number) }
    else if average { ieee_result(v.ieee, scales) }
    else { render_ieee(v.ieee, scales, crate::ops_number_format::CANONICAL) }
}

#[test]
fn private_total_separates_missing_and_failed_members() {
    let one = Parsed {
        cell: crate::ops_lexical::integer(false, 1),
        text: BoundedVec::<u8, 1>::from_array([49]), ieee: floating(DOUBLE, 0x3ff0000000000000),
        exact: true, number: counter(1).number, valid: true, identity: false, position: 1,
    };
    let mut absent = one;
    absent.cell = unbound();
    absent.valid = false;
    let mut members = crate::ops_closed_group_plan::Members {
        selected: [true, true], errors: [false, false],
    };
    let split = accumulate([one, absent, one, one], crate::ops_closed_group_plan::Members {
        selected: [true; 4], errors: [false, true, false, false],
    }, [[false, true, true, false], [true, false, false, true]]);
    assert(!split[0].value.valid & (split[0].count == 1));
    assert(split[1].value.valid & (split[1].count == 2) & (split[1].value.number.magnitude == 2));
    let plain = accumulate([one, absent], members, [[true, true]])[0];
    assert(plain.value.valid & (plain.count == 1) & (plain.value.number.magnitude == 1));
    members.errors[1] = true;
    let expression = accumulate([one, absent], members, [[true, true]])[0];
    assert(!expression.value.valid);
    absent.identity = true;
    members.errors[1] = false;
    let mixed = accumulate([one, absent], members, [[true, true]])[0];
    assert(!mixed.value.valid);
    members.selected = [false; 2];
    let empty = accumulate([one, absent], members, [[true, true]])[0];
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
    ), false, true, false, 1, 40);
    let sum = combine(x, x, arithmetic::ADD);
    let product = combine(x, x, arithmetic::MUL);
    for item in [sum, product] {
        let v = item.value.number;
        let bits = crate::term_float::from_decimal(v.magnitude, v.scale, false, false);
        let real = folded(known(true, 3, false, 0, 0, 0, bits), false, false, false, 0, 0);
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
