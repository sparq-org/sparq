//! A batch of any size changes the overlay in one pass, with the result of one triple at a time
//! (#8165).

use super::{Id, TripleStore};
use std::cell::Cell;
use std::collections::BTreeSet;

thread_local! {
    pub(super) static ROWS_MOVED: Cell<usize> = const { Cell::new(0) };
}

/// Pseudo-random numbers below `n`.
fn random(seed: u64) -> impl FnMut(usize) -> usize {
    let mut state = seed * 2 + 1;
    move |n| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) as usize % n
    }
}

#[test]
fn random_batches_agree_with_sets() {
    for seed in 0..if cfg!(miri) { 20 } else { 2000 } {
        let mut random = random(seed);
        // Few ids: batches repeat triples, and delete and insert the same ones.
        let mut batch = |most: usize| -> Vec<[Id; 3]> {
            let size = random(most + 1);
            (0..size)
                .map(|_| [0; 3].map(|_: Id| 1 + random(4) as Id))
                .collect()
        };
        let base: BTreeSet<_> = batch(40).into_iter().collect();
        let mut store = TripleStore::from_triples(base.iter().copied().collect());
        let mut triples = base.clone();
        for step in 0..6 {
            let (inserts, deletes) = (batch(20), batch(20));
            store.apply_delta(&inserts, &deletes);
            for t in &deletes {
                triples.remove(t);
            }
            triples.extend(inserts);
            let at = format!("seed {seed}, step {step}");
            let overlay = store.overlay.clone().unwrap_or_default();
            assert!(overlay.added.iter().eq(triples.difference(&base)), "{at}");
            let deleted: BTreeSet<_> = overlay.deleted.into_iter().collect();
            assert!(deleted.iter().eq(base.difference(&triples)), "{at}");
            assert_eq!(store.len(), triples.len(), "{at}");
            assert_eq!(store.has_overlay(), triples != base, "{at}");
        }
    }
}

#[test]
fn a_batch_moves_each_pending_row_once() {
    let many = if cfg!(miri) { 200 } else { 5000 };
    let mut random = random(1);
    let mut batch = || -> Vec<[Id; 3]> {
        (0..many)
            .map(|_| [0; 3].map(|_: Id| random(1 << 30) as Id))
            .collect()
    };
    let mut store = TripleStore::from_triples(Vec::new());
    let (first, second) = (batch(), batch());
    for (inserts, deletes) in [(&first, &vec![]), (&second, &vec![]), (&vec![], &first)] {
        let pending = store.len();
        ROWS_MOVED.set(0);
        store.apply_delta(inserts, deletes);
        let moved = ROWS_MOVED.get();
        // Nearly all rows are behind the first change, and at least half of them stay.
        assert!(
            (pending / 3..=pending).contains(&moved),
            "{moved} moves of {pending} rows"
        );
    }
    assert_eq!(store.len(), many);
}
