//! Round signed integers to nearest binary64, ties to even. In the admitted
//! interval every promoted result is itself integral, so we can use an exact
//! field product or sum between the operand and result rounding steps.
use super::*;
use crate::plan::promotion;
use ark_ff::Field;

pub(super) struct Integral {
    n: Wire,
    bits: Vec<Bit>,
}

impl Integral {
    // All unscaled magnitudes are below 2^66. Biasing by that power of two
    // leaves the low 66 bits in two's complement. This also proves that
    // dividing an active integer cell by the scaling unit was exact.
    pub(super) fn new(n: Wire) -> Result<Self> {
        let bits = (&n + Fr::from(1u128 << 66)).bounded_bits(67)?;
        Ok(Self { n, bits })
    }

    pub(super) fn fits(&self) -> Result<Bit> {
        let high = Bit::le_bits_to_fp(&self.bits[63..])?;
        Ok(high.is_eq(&constant(7))? | high.is_eq(&constant(8))?)
    }

    fn rounded(&self) -> Result<Wire> {
        // For exponent e, discard e-52 bits. The highest bit that differs
        // from the sign selects the last applicable candidate. An exact
        // negative power of two uses the next smaller spacing, with zero
        // discarded bits set. The low bits measure distance from the lower
        // multiple even when n is negative.
        let negative = !&self.bits[66];
        let mut nearest = self.n.clone();
        let mut sticky = Bit::FALSE;
        for e in 53..66 {
            let drop = e - 52;
            let guard = &self.bits[drop - 1];
            let up = guard & (&sticky | &self.bits[drop]);
            let lower = &self.n - Bit::le_bits_to_fp(&self.bits[..drop])?;
            let rounded = lower + Wire::from(up) * Fr::from(1u64 << drop);
            nearest = (&negative ^ &self.bits[e]).select(&rounded, &nearest)?;
            sticky |= guard;
        }
        Ok(nearest)
    }

    fn operand(x: &Cell, active: &Bit) -> Result<(Self, Bit, Bit)> {
        let int = active & x.is(INT)?;
        let double = active & x.is(promotion::DOUBLE)?;
        // Whole decimals carry the same exact scale. They contribute to
        // a promoted peer but never cause integer overflow themselves.
        let whole = active & x.is(DEC_ZERO)?;
        let n = (&int | &double | whole).select(&x.value, &constant(0))?
            * Fr::from(SCALE).inverse().expect("nonzero scale");
        let value = Self::new(n)?;
        let wide = int & !value.fits()?;
        Ok((value, wide, double))
    }
}

fn promoted(v: Wire) -> Cell {
    Cell {
        id: &v + promotion::base(),
        kind: constant(promotion::DOUBLE),
        value: v,
        sure: true,
    }
}

pub(super) fn binary(op: char, x: &Cell, y: &Cell, exact: Wire, active: &Bit) -> Result<Cell> {
    let (left, wide_x, dx) = Integral::operand(x, active)?;
    let (right, wide_y, dy) = Integral::operand(y, active)?;
    // Integer literals outside i64 enter the decimal tier at scale zero.
    // Only overflow of two in-tier integer operands promotes to binary64.
    let decimal = x.is(DEC)? | y.is(DEC)?;
    let whole = !&decimal & (x.is(DEC_ZERO)? | y.is(DEC_ZERO)? | wide_x | wide_y);
    let ordinary = Cell::number(exact, decimal.clone(), whole.clone())?;
    let int_pair = active & !(&decimal | &whole | &dx | &dy);
    let apply = |a: &Wire, b: &Wire| match op {
        '+' => a + b,
        '-' => a - b,
        '*' => a * b,
        _ => unreachable!(),
    };
    let raw = Integral::new(apply(&left.n, &right.n))?;
    let use_double = dx | dy | (int_pair & !raw.fits()?);
    let rounded = Integral::new(apply(&left.rounded()?, &right.rounded()?))?.rounded()?;
    Cell::choose(&use_double, &promoted(rounded * Fr::from(SCALE)), &ordinary)
}

pub(super) fn unary(x: &Cell, active: &Bit, v: Wire, abs: bool) -> Result<Cell> {
    let (operand, wide, double) = Integral::operand(x, active)?;
    let fractional = x.is(DEC)? & Bit::constant(abs);
    let whole = !&fractional & (x.is(DEC)? | x.is(DEC_ZERO)? | wide);
    let min = operand.n.is_eq(&Wire::Constant(Fr::from(i64::MIN)))?;
    let promote = double | (min & x.is(INT)? & Bit::constant(abs));
    let ordinary = Cell::number(v.clone(), fractional, whole)?;
    Cell::choose(&promote, &promoted(v), &ordinary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::ConstraintSystem;

    #[test]
    fn binary64_guard_sticky_and_parity() {
        for e in 53..66 {
            let step = 1i128 << (e - 52);
            for delta in [0, 1, step / 2 - 1, step / 2, step / 2 + 1, 3 * step / 2] {
                for sign in [-1, 1] {
                    let n = sign * ((1i128 << e) + delta);
                    let expected = Fr::from((n as f64) as i128);
                    let cs = ConstraintSystem::new_ref();
                    let x = Integral::new(alloc(&cs, Fr::from(n)).unwrap()).unwrap();
                    assert_eq!(x.fits().unwrap().value().unwrap(), i64::try_from(n).is_ok());
                    let got = x.rounded().unwrap();
                    assert_eq!(got.value().unwrap(), expected, "{n}");
                    assert!(cs.is_satisfied().unwrap());
                    got.enforce_equal(&Wire::Constant(expected + Fr::from(1)))
                        .unwrap();
                    assert!(!cs.is_satisfied().unwrap());
                }
            }
        }
        let cs = ConstraintSystem::new_ref();
        Integral::new(alloc(&cs, Fr::from(1u128 << 66)).unwrap()).unwrap();
        assert!(!cs.is_satisfied().unwrap());
    }
}
