// Numeric functions over constrained input lanes.
// Research grade; not externally audited.
use crate::expr_core::{
    check_numeric, DECIMAL, EXACT_LIMIT, FLOAT, floating, INTEGER, Lane, Numeric, SCALE,
    zero_numeric,
};
use sparq_ieee754::{f32, f64};
pub global ABS: u8 = 0;
pub global ROUND: u8 = 1;
pub global CEIL: u8 = 2;
pub global FLOOR: u8 = 3;

// SPARQL rounds ties toward positive infinity. Inspect the discarded
// bits directly so the predecessor of one half cannot round up on an
// intermediate addition. Use the same checked bits in both compilers:
// XPath's vendored float decoder and our direct dependency share an alias.
fn round_ieee(bits: u64, single: bool) -> u64 {
    let width = if single { 23_u64 } else { 52_u64 };
    let bias = if single { 127_u64 } else { 1023_u64 };
    let sign = bits & if single { 0x80000000 } else { 0x8000000000000000 };
    let magnitude = bits ^ sign;
    let exponent = magnitude >> width;
    let negative = sign != 0;
    if exponent >= bias + width {
        // Large integral values, infinities and NaNs retain their bits.
        bits
    } else if exponent < bias {
        let half = (bias - 1) << width;
        sign | if magnitude >= half + negative as u64 { bias << width } else { 0 }
    } else {
        // One integer step at this exponent. Keep even the inactive
        // shift within 1..=width. A carry rounds 1.5 to the next power of two.
        let shift = if (exponent >= bias) & (exponent < bias + width) {
            bias + width - exponent
        } else { 1 };
        let unit = 1_u64 << shift;
        let tail = magnitude & (unit - 1);
        let increment = tail >= (unit >> 1) + negative as u64;
        sign | ((magnitude - tail) + if increment { unit } else { 0 })
    }
}

pub fn numeric(a: (Lane<Numeric>, bool), function: u8) -> (Lane<Numeric>, bool) {
    assert(function <= FLOOR, "numeric function");
    let (a, error) = a;
    let mut n = if error { zero_numeric() } else { a.value };
    check_numeric(n);
    let mut capacity = a.capacity;
    if n.ty == INTEGER {
        // Rounding an integer leaves its magnitude unchanged. Keep the
        // separate sign so taking the magnitude of i64::MIN cannot wrap.
        n.negative = n.negative & (function != ABS);
    } else if n.ty == DECIMAL {
        if function == ABS {
            n.negative = false;
        } else if n.ty == DECIMAL {
            let mag = n.magnitude as u128;
            let scale = SCALE as u128;
            let q = mag / scale;
            let r = mag % scale;
            let increment = if function == ROUND {
                (r * 2 > scale) | ((r * 2 == scale) & !n.negative)
            } else if function == CEIL {
                (!n.negative) & (r != 0)
            } else {
                n.negative & (r != 0)
            };
            n.magnitude = (q + increment as u128) as Field * SCALE;
            capacity = capacity | !crate::term::field_lt(n.magnitude, EXACT_LIMIT);
            n.negative = n.negative & (n.magnitude != 0);
        }
    } else if function == ROUND {
        n = floating(n.ty, round_ieee(n.bits, n.ty == FLOAT));
    } else if n.ty == FLOAT {
        let value = f32::new(n.bits as u32);
        let bits = if function == ABS {
            value.abs().bits()
        } else if function == CEIL {
            value.ceil().bits()
        } else {
            value.floor().bits()
        };
        n = floating(FLOAT, bits as u64);
    } else {
        let value = f64::new(n.bits);
        let bits = if function == ABS {
            value.abs().bits()
        } else if function == CEIL {
            value.ceil().bits()
        } else {
            value.floor().bits()
        };
        n = floating(3, bits);
    }
    if error | capacity {
        n = zero_numeric();
    }
    (Lane { value: n, capacity }, error)
}
