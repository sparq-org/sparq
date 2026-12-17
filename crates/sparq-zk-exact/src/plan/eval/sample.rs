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
