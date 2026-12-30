//! Select the first eligible occurrence in the engine's scan order.
use super::*;

// Public tables keep input order. Every other admitted group has
// at most one possible RDF identity. The holder supplies no index.
pub(super) fn first(group: &[Bit], unique: &[Bit], values: &[Cell]) -> Result<Cell> {
    let mut have = Bit::FALSE;
    let mut result = Cell::empty();
    for ((member, first), x) in group.iter().zip(unique).zip(values) {
        let eligible = member & first & x.bound()?;
        result = Cell::choose(&(&eligible & !&have), x, &result)?;
        have |= eligible;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::ConstraintSystem;

    #[test]
    fn private_sample_masks_require_one_eligible_pick_or_none_for_empty() {
        // Exercise every possible first occurrence by rotating the input.
        // The holder no longer supplies a separate pick witness.
        for eligible in 0u8..8 {
            let mut outcomes = [false; 8];
            for start in 0..3 {
                let cs = ConstraintSystem::<Fr>::new_ref();
                let order = [0, 1, 2].map(|i| (i + start) % 3);
                let live = order.map(|i| {
                    Bit::new_witness(cs.clone(), || Ok(eligible & (1 << i) != 0)).unwrap()
                });
                let answer = first(&live, &[Bit::TRUE; 3], &order.map(Cell::graph)).unwrap();
                let mut picks = 0;
                for i in 0..3 {
                    if answer
                        .id
                        .is_eq(&Cell::graph(i).id)
                        .unwrap()
                        .value()
                        .unwrap()
                    {
                        picks |= 1 << i;
                    }
                }
                assert_eq!(answer.bound().unwrap().value().unwrap(), eligible != 0);
                assert!(cs.is_satisfied().unwrap());
                outcomes[picks] = true;
            }
            for picks in 0u8..8 {
                assert_eq!(
                    outcomes[usize::from(picks)],
                    (picks & !eligible) == 0 && picks.count_ones() == u32::from(eligible != 0)
                );
            }
        }
    }

    #[test]
    fn only_the_first_eligible_occurrence_can_be_returned() {
        for eligible in 0u8..8 {
            for choice in 0..=3 {
                let cs = ConstraintSystem::<Fr>::new_ref();
                let live: Vec<_> = (0..3)
                    .map(|i| Bit::new_witness(cs.clone(), || Ok(eligible & (1 << i) != 0)).unwrap())
                    .collect();
                let values = [Cell::graph(1), Cell::graph(2), Cell::graph(3)];
                let answer = first(&live, &[Bit::TRUE, Bit::TRUE, Bit::TRUE], &values).unwrap();
                answer
                    .id
                    .enforce_equal(&values.get(choice).cloned().unwrap_or_else(Cell::empty).id)
                    .unwrap();
                assert_eq!(
                    cs.is_satisfied().unwrap(),
                    choice == (eligible.trailing_zeros() as usize).min(3)
                );
            }
        }
    }
}
