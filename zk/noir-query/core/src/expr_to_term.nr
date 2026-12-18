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
    scaled_lexical::<34>(input.negative, input.ty == DECIMAL,
        magnitude / (SCALE as u128), magnitude % (SCALE as u128))
}

fn scaled_lexical<let N: u32>(negative: bool, decimal: bool, mut whole: u128, mut fraction: u128) -> BoundedVec<u8, 64> {
    let mut out = BoundedVec::new();
    if negative {
        out.push(45);
    }
    let mut reverse = [0; N];
    let mut len: u32 = 0;
    for i in 0..N {
        if (whole != 0) | (i == 0) {
            reverse[i] = (whole % 10) as u8 + 48;
            whole = whole / 10;
            len = len + 1;
        }
    }
    assert(whole == 0, "computed numeric lexical capacity");
    for i in 0..N {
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
        let key = if n.negative { OFFSET - n.magnitude } else { OFFSET + n.magnitude };
        exact_term::<E>(numeric_lexical(n), n.ty != INTEGER, key)
    };
    (Lane { value, capacity }, error)
}

global OFFSET: Field = 0x800000000000000000000000000000000000000000000000000000000000;

fn exact_term<E>(lexical: BoundedVec<u8, 64>, decimal: bool, key: Field) -> TermCell
where
    E: ComputedTermEncoder,
{
    let (datatype, dt) = if decimal {
        (padded("http://www.w3.org/2001/XMLSchema#decimal".as_bytes()), DT_DECIMAL)
    } else {
        (padded("http://www.w3.org/2001/XMLSchema#integer".as_bytes()), DT_INTEGER)
    };
    let prefix = CLASS_DECIMAL as Field * 0x1000000000000000000000000000000000000000000000000000000000000;
    encode::<E>(lexical, datatype, prefix + key, dt, CLASS_DECIMAL)
}

// Group totals can exceed the scalar expression lane. Dividing the bounded
// magnitude by 10^18 yields a signed decimal mantissa and 60 fraction bits.
pub(crate) fn aggregate<E>(key: Field, decimal: bool) -> TermCell
where
    E: ComputedTermEncoder,
{
    key.assert_max_bit_size::<240>();
    let negative = key.lt(OFFSET);
    let magnitude = if negative { OFFSET - key } else { key - OFFSET };
    magnitude.assert_max_bit_size::<187>();
    let text = if decimal {
        let (whole, fraction) = crate::expr_arith::divmod(magnitude, SCALE);
        scaled_lexical::<39>(negative, true, whole as u128, fraction as u128)
    } else {
        // A u128 times the scale fits in the field. Recomposition proves
        // both that the division is exact and that the quotient fits.
        let whole = (magnitude / SCALE) as u128;
        assert(whole as Field * SCALE == magnitude, "fractional aggregate integer");
        crate::ops_number_format::render::<64>(negative, whole, 0, false, false)
    };
    exact_term::<E>(text, decimal, key)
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
