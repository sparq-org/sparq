// Research grade; not externally audited.
use crate::expr_core::{check_numeric, DECIMAL, INTEGER, Lane, Numeric, SCALE};
use crate::expr_term_contract::{
    CLASS_BOOLEAN, CLASS_DECIMAL, DT_BOOLEAN, DT_DECIMAL, DT_INTEGER, KIND_LITERAL, LANG_EMPTY,
    TermCell,
};
use std::collections::bounded_vec::BoundedVec;

// Static integration seam: implement ONLY by calling lane A's term::open_term
// with these bytes, empty language, credential zero and the supplied key.
// The live integration test instantiates that constructor from a pinned snapshot.
// Replace this seam with a direct term::open_term call when the lanes are combined.
pub trait ComputedTermEncoder {
    fn literal(
        lexical: BoundedVec<u8, 64>,
        datatype: BoundedVec<u8, 64>,
        key: [u8; 31],
    ) -> TermCell;
}
pub fn unbound() -> TermCell {
    TermCell { bound: false, kind: 0, enc: 0, key_class: 0, key: 0, dt: 0, lang: 0, credential: 0 }
}
fn padded<let N: u32>(bytes: [u8; N]) -> BoundedVec<u8, 64> {
    assert(N <= 64, "computed lexical capacity");
    let mut out = BoundedVec::new();
    for b in bytes {
        out.push(b);
    }
    out
}
fn encode<E>(
    lexical: BoundedVec<u8, 64>,
    datatype: BoundedVec<u8, 64>,
    key: Field,
    dt: Field,
    class: u8,
) -> TermCell
where
    E: ComputedTermEncoder,
{
    let cell = E::literal(lexical, datatype, key.to_be_bytes::<31>());
    assert(
        cell.bound()
            & (cell.kind() == KIND_LITERAL)
            & (cell.key_class() == class)
            & (cell.key() == key)
            & (cell.datatype() == dt)
            & (cell.credential() == 0)
            & (cell.language() == LANG_EMPTY),
        "computed term contract",
    );
    cell
}
pub fn boolean<E>(input: (Lane<bool>, bool)) -> (Lane<TermCell>, bool)
where
    E: ComputedTermEncoder,
{
    let (a, error) = input;
    let key = CLASS_BOOLEAN as Field
        * 0x1000000000000000000000000000000000000000000000000000000000000
        + if a.value {
            0x10000000000000000000000000000000000000000000000000000000000
        } else {
            0
        };
    let lexical = if a.value {
        padded("true".as_bytes())
    } else {
        padded("false".as_bytes())
    };
    let value = if error | a.capacity {
        unbound()
    } else {
        encode::<E>(
            lexical,
            padded("http://www.w3.org/2001/XMLSchema#boolean".as_bytes()),
            key,
            DT_BOOLEAN,
            CLASS_BOOLEAN,
        )
    };
    (Lane { value, capacity: a.capacity }, error)
}
// No lexical witness: repeated quotient/remainder constraints determine every
// digit. At most 34 significant scaled digits plus sign/dot fit this bucket.
pub fn numeric_lexical(input: Numeric) -> BoundedVec<u8, 64> {
    check_numeric(input);
    assert(input.ty <= DECIMAL, "computed numeric term type");
    let magnitude = input.magnitude as u128;
    decimal_digits(input.negative, input.ty == DECIMAL, magnitude / (SCALE as u128), magnitude % (SCALE as u128))
}

fn decimal_digits(negative: bool, decimal: bool, mut whole: u128, mut fraction: u128) -> BoundedVec<u8, 64> {
    let mut out = BoundedVec::new();
    if negative {
        out.push(45);
    }
    let mut reverse = [0; 34];
    let mut len: u32 = 0;
    for i in 0..34 {
        if (whole != 0) | (i == 0) {
            reverse[i] = (whole % 10) as u8 + 48;
            whole = whole / 10;
            len = len + 1;
        }
    }
    assert(whole == 0, "computed numeric lexical capacity");
    for i in 0..34 {
        if i < len {
            out.push(reverse[len - 1 - i]);
        }
    }
    if decimal {
        out.push(46);
        let mut divisor: u128 = 100000000000000000;
        for i in 0..18 {
            if (fraction != 0) | (i == 0) {
                out.push((fraction / divisor) as u8 + 48);
                fraction = fraction % divisor;
            }
            divisor = divisor / 10;
        }
    }
    out
}
fn encode_scaled<E>(lexical: BoundedVec<u8, 64>, decimal: bool, key: Field) -> TermCell
where
    E: ComputedTermEncoder,
{
    let (datatype, dt) = if !decimal {
        (padded("http://www.w3.org/2001/XMLSchema#integer".as_bytes()), DT_INTEGER)
    } else {
        (padded("http://www.w3.org/2001/XMLSchema#decimal".as_bytes()), DT_DECIMAL)
    };
    encode::<E>(lexical, datatype, key, dt, CLASS_DECIMAL)
}

// Split a bounded magnitude at 64 bits. The high limb is at most 70
// bits and its remainder is smaller than the divisor, so the second
// dividend always fits in u128. Both quotient steps are constrained.
pub(crate) fn div_small(magnitude: Field, divisor: u64) -> (Field, u64) {
    assert(divisor != 0, "division by zero");
    let low = magnitude as u64;
    let high = (magnitude - low as Field) / 18446744073709551616;
    high.assert_max_bit_size::<70>();
    let upper = high as u128;
    let d = divisor as u128;
    let lower = (upper % d) * 18446744073709551616 + (low as u128);
    let q = (upper / d) as Field * 18446744073709551616 + (lower / d) as Field;
    (q, (lower % d) as u64)
}

pub(crate) fn aggregate<E>(key: Field, decimal: bool) -> TermCell
where
    E: ComputedTermEncoder,
{
    key.assert_max_bit_size::<240>();
    let bias = crate::ops_closed_numeric::OFFSET;
    let negative = crate::term::bounded_lt::<240>(key, bias);
    let magnitude = if negative { bias - key } else { key - bias };
    let (whole, fraction) = div_small(magnitude, SCALE as u64);
    whole.assert_max_bit_size::<75>();
    assert(decimal | (fraction == 0), "aggregate integer key is fractional");
    let lexical = decimal_digits(negative, decimal, whole as u128, fraction as u128);
    encode_scaled::<E>(lexical, decimal, key + crate::ops_closed_numeric::PREFIX)
}

pub fn numeric<E>(input: (Lane<Numeric>, bool)) -> (Lane<TermCell>, bool)
where
    E: ComputedTermEncoder,
{
    let (a, error) = input;
    // Floating term serialization is outside this checkpoint's numeric bucket.
    let capacity = a.capacity | (!error & (a.value.ty > DECIMAL));
    let value = if error | capacity {
        unbound()
    } else {
        let n = a.value;
        let bias: Field = 0x800000000000000000000000000000000000000000000000000000000000;
        let key = CLASS_DECIMAL as Field
            * 0x1000000000000000000000000000000000000000000000000000000000000
            + if n.negative {
                bias - n.magnitude
            } else {
                bias + n.magnitude
            };
        encode_scaled::<E>(numeric_lexical(n), n.ty != INTEGER, key)
    };
    (Lane { value, capacity }, error)
}

// Existing RDF cells retain their lexical identity (including unary plus).
// Code generation selects this path for a cell-valued DAG edge, even when its
// static datatype is numeric; numeric() is for newly computed values only.
pub fn term(input: (Lane<TermCell>, bool)) -> (Lane<TermCell>, bool) {
    let (a, e) = input;
    let error = e | !a.value.bound();
    (
        Lane {
            value: if error | a.capacity {
                unbound()
            } else {
                a.value
            },
            capacity: a.capacity,
        }, error,
    )
}
