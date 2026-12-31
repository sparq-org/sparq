//! A batch of changes moves the pending rows once, and has the effect of its single changes.

use super::{insert_sorted, remove_sorted, Id, TripleStore};
use std::collections::BTreeSet;

fn random(state: &mut u64, below: u64) -> u64 {
    // xorshift64: fixed seed, so a failure repeats.
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state % below
}

fn rows(state: &mut u64, most: u64) -> Vec<[Id; 3]> {
    let count = random(state, most + 1);
    (0..count).map(|_| [0; 3].map(|_| random(state, 5) as Id + 1)).collect()
}

#[test]
fn rows_go_into_and_out_of_a_sorted_list() {
    let mut state = 0x9E37_79B9_7F4A_7C15;
    for _ in 0..if cfg!(miri) { 20 } else { 2_000 } {
        let mut model: BTreeSet<_> = rows(&mut state, 60).into_iter().collect();
        let mut sorted: Vec<_> = model.iter().copied().collect();
        let new = rows(&mut state, 40);
        model.extend(&new);
        insert_sorted(&mut sorted, new);
        assert!(sorted.iter().eq(&model));
        let mut old = rows(&mut state, 40);
        old.retain(|row| model.contains(row));
        model.retain(|row| !old.contains(row));
        remove_sorted(&mut sorted, old);
        assert!(sorted.iter().eq(&model));
    }
}

#[test]
fn a_batch_has_the_effect_of_its_single_changes() {
    let mut state = 0x2545_F491_4F6C_DD1D;
    for _ in 0..if cfg!(miri) { 5 } else { 300 } {
        let base = rows(&mut state, 60);
        let (mut batch, mut single) = (TripleStore::from_triples(base.clone()), TripleStore::from_triples(base));
        for _ in 0..4 {
            let (inserts, deletes) = (rows(&mut state, 30), rows(&mut state, 30));
            batch.apply_delta(&inserts, &deletes);
            for delete in deletes {
                single.apply_delta(&[], &[delete]);
            }
            for insert in inserts {
                single.apply_delta(&[insert], &[]);
            }
            let pending = |store: &TripleStore| {
                let overlay = store.overlay.as_ref()?;
                Some((overlay.added.clone(), overlay.deleted.clone()))
            };
            assert_eq!(pending(&batch), pending(&single));
        }
    }
}
