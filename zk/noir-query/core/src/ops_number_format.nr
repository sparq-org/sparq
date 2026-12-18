//! Canonical numeric lexical forms, including the engine's optional decimal part.
use std::collections::bounded_vec::BoundedVec;

// The exponent is the power of ten multiplying the integer mantissa.
// Decimal arithmetic preserves a written decimal point even for whole
// results. Rounding functions instead produce a scale-zero decimal.
pub(crate) fn render<let L: u32>(
    negative: bool, mut mantissa: u128, exponent: i32, fraction: bool, scientific: bool,
) -> BoundedVec<u8, L> {
    let mut reverse: [u8; 39] = [0; 39];
    let mut digits: u32 = 0;
    for i in 0..39 {
        reverse[i] = (mantissa % 10) as u8 + 48;
        digits = digits + ((mantissa > 0) | (i == 0)) as u32;
        mantissa = mantissa / 10;
    }
    let power = digits as i32 + exponent - 1;
    let point = if scientific { 1 } else { power + 1 };
    let whole = if point > 0 { point as u32 } else { 1 };
    let tail = if digits as i32 > point { (digits as i32 - point) as u32 } else { fraction as u32 };
    let dot = whole + negative as u32;
    let end = dot + (tail > 0) as u32 + tail;
    let abs = (if power < 0 { -power } else { power }) as u32;
    let width = 1 + (abs >= 10) as u32 + (abs >= 100) as u32;
    let len = end + if scientific { 1 + (power < 0) as u32 + width } else { 0 };
    assert(len <= L, "numeric spelling width");
    // Last mantissa digit ignoring the decimal point. Before a
    // sub-unit mantissa, leave space for "0" and any leading zeroes.
    let last = digits - 1 + negative as u32 + if point < 1 { (1 - point) as u32 } else { 0 };
    let mut out = [0; L];
    for i in 0..L {
        let limit = last + (i > dot) as u32;
        let index = if i <= limit { limit - i } else { digits };
        out[i] = if i >= len { 0 }
            else if (i == 0) & negative { 45 }
            else if scientific & (i == end) { 69 }
            else if scientific & (i > end) {
                let offset = len - i;
                if offset > width { 45 }
                else {
                    let divisor = if offset == 1 { 1 } else if offset == 2 { 10 } else { 100 };
                    ((abs / divisor) % 10) as u8 + 48
                }
            } else if i == dot { 46 }
            else if index < digits { reverse[index] }
            else { 48 };
    }
    BoundedVec::from_parts_unchecked(out, len)
}

#[test]
fn decimal_scale_and_exponent() {
    let text: BoundedVec<u8, 64> = render(false, 1, -36, true, false);
    assert_eq(text.len(), 38);
    assert_eq(text.get(37), 49);
    let scientific: BoundedVec<u8, 32> = render(true, 5, -324, true, true);
    assert_eq(scientific.len(), 9);
    for i in 0..9 { assert_eq(scientific.get(i), "-5.0E-324".as_bytes()[i]); }
    let number: BoundedVec<u8, 32> = render(true, 123, -2, false, false);
    for i in 0..5 { assert_eq(number.get(i), "-1.23".as_bytes()[i]); }
}
