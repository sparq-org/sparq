//! Match an authenticated NUMERIC4 quantity against the typed interval
//! reconstructed from a released final product.
use super::*;
use crate::plan::product::{Product, LIMIT};

pub(in crate::plan) struct Operand {
    value: Wire,
    kind: Wire,
}

// The signed lexical order key retains every written fractional zero.
// Those zeros affect whether multiplying the i128 mantissas overflows.
// Only a DEC has a nonempty fraction. Exclude the class and datatype
// bytes and mask out the alternate inline-integer key layout.
fn square_limit(key: &[Wire], decimal: &Bit) -> Result<Wire> {
    let mut fraction = Bit::FALSE;
    let mut scale = constant(0);
    let mut pos = 0;
    for word in key {
        let bits = word.bounded_bits(240)?;
        for octet in bits.chunks_exact(8).rev() {
            if (1..=sparq_merkle_suite::columns::WIDE_TEXT_BYTES).contains(&pos) {
                let byte = Bit::le_bits_to_fp(octet)?;
                scale += Wire::from(&fraction & byte.is_neq(&constant(0))?);
                fraction |= decimal & byte.is_eq(&constant(u64::from(b'.')))?;
            }
            pos += 1;
        }
    }
    let mut limit = constant(0);
    for i in 0..=18 {
        let threshold = i128::MAX.isqrt() * 10_i128.pow(18 - i);
        limit += Wire::from(scale.is_eq(&constant(i.into()))?) * Fr::from(threshold);
    }
    Ok(limit)
}

fn at_least(a: &Wire, b: &Wire) -> Result<Bit> {
    // Inputs and tier thresholds are below twice LIMIT in magnitude.
    Ok((a - b + Fr::from(2 * LIMIT)).bounded_bits(125)?[124].clone())
}

impl Operand {
    pub(in crate::plan) fn matches(&self, bounds: &[Wire]) -> Result<Bit> {
        Ok(self.kind.is_eq(&bounds[0])?
            & at_least(&self.value, &bounds[1])?
            & at_least(&bounds[2], &self.value)?)
    }
}

impl Database {
    pub(in crate::plan) fn products(
        &self,
        product: Product,
        rows: &[Row],
        var: Var,
    ) -> Result<Vec<Operand>> {
        let keys = &self.quantity_keys[&product.page];
        if rows.len() != keys.len() {
            return Err(ark_relations::gr1cs::SynthesisError::Unsatisfiable);
        }
        rows.iter()
            .zip(keys)
            .map(|(row, key)| {
                let x = row.get(var);
                let double = constant(promotion::DOUBLE);
                if !product.square() {
                    return Ok(Operand {
                        value: x.value,
                        kind: double,
                    });
                }
                let negative = !at_least(&x.value, &constant(0))?;
                let value = negative.select(&(constant(0) - &x.value), &x.value)?;
                // An integer outside i64 starts in the scale-zero decimal tier.
                let integer = x.is(INT)?
                    & at_least(
                        &x.value,
                        &Wire::Constant(Fr::from(i128::from(i64::MIN) * SCALE)),
                    )?
                    & at_least(
                        &Wire::Constant(Fr::from(i128::from(i64::MAX) * SCALE)),
                        &x.value,
                    )?;
                let decimal = x.is(DEC)?;
                let exact = integer.select(
                    &constant(INT),
                    &decimal.select(&constant(DEC), &constant(DEC_ZERO))?,
                )?;
                let max = integer.select(
                    &Wire::Constant(Fr::from(i128::from(i64::MAX.isqrt()) * SCALE)),
                    &square_limit(key, &decimal)?,
                )?;
                let kind = at_least(&max, &value)?.select(&exact, &double)?;
                Ok(Operand { value, kind })
            })
            .collect()
    }
}
