//! A private SAMPLE proves one eligible occurrence, without ranking the others.
use super::*;
use rand::{rngs::OsRng, seq::SliceRandom};

impl Database {
    pub(super) fn sample(
        &self,
        cs: &Cs,
        group: &[Bit],
        first: &[Bit],
        values: &[Cell],
    ) -> Result<Cell> {
        let eligible = group
            .iter()
            .zip(first)
            .zip(values)
            .map(|((member, unique), x)| Ok(member & unique & x.bound()?))
            .collect::<Result<Vec<_>>>()?;
        let choice = if cs.is_none() {
            let mut members = vec![];
            for (i, bit) in eligible.iter().enumerate() {
                if bit.value()? {
                    members.push(i);
                }
            }
            let i = members.choose(&mut OsRng).copied().unwrap_or(usize::MAX);
            self.samples.borrow_mut().push(i);
            i
        } else {
            self.samples.borrow_mut().pop().unwrap_or(usize::MAX)
        };
        let picks = (0..values.len())
            .map(|i| {
                if cs.is_none() {
                    Ok(Bit::constant(i == choice))
                } else {
                    Bit::new_witness(cs.clone(), || Ok(i == choice))
                }
            })
            .collect::<Result<Vec<_>>>()?;
        check(&eligible, &picks)?;
        let mut result = Cell::empty();
        for (pick, value) in picks.iter().zip(values) {
            result = Cell::choose(pick, value, &result)?;
        }
        Ok(result)
    }
}

fn check(eligible: &[Bit], picks: &[Bit]) -> Result<()> {
    let mut any = Bit::FALSE;
    let mut count = constant(0);
    for (member, pick) in eligible.iter().zip(picks) {
        any |= member;
        Wire::from(pick & !member).require_zero()?;
        count += Wire::from(pick.clone());
    }
    (count - Wire::from(any)).require_zero()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::ConstraintSystem;

    #[test]
    fn private_sample_masks_require_one_eligible_pick_or_none_for_empty() {
        for eligible in 0u8..8 {
            for picks in 0u8..8 {
                let cs = ConstraintSystem::<Fr>::new_ref();
                let bits = |mask: u8| {
                    (0..3)
                        .map(|i| Bit::new_witness(cs.clone(), || Ok(mask & (1 << i) != 0)).unwrap())
                        .collect::<Vec<_>>()
                };
                check(&bits(eligible), &bits(picks)).unwrap();
                assert_eq!(
                    cs.is_satisfied().unwrap(),
                    (picks & !eligible) == 0 && picks.count_ones() == u32::from(eligible != 0)
                );
            }
        }
    }
}
