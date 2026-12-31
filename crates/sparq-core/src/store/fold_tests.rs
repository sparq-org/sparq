//! Pending changes merged into a new base ([`TripleStore::fold`]).

use super::{Id, PermData, TripleStore, BUILT};
use proptest::prelude::*;

/// Every order, its spare room and the statistics are those of a store built from scratch.
fn check(store: &TripleStore, triples: impl IntoIterator<Item = [Id; 3]>) {
    let rebuilt = TripleStore::from_triples(triples.into_iter().collect());
    assert!(!store.has_overlay());
    for perm in super::Perm::ALL {
        let [PermData::Owned(rows), PermData::Owned(expected)] =
            [&store, &&rebuilt].map(|s| &s.perms[perm as usize])
        else {
            panic!("both are in memory")
        };
        assert_eq!(rows, expected, "{perm:?}");
        assert_eq!(rows.capacity(), rows.len(), "{perm:?}");
    }
    assert_eq!(store.pred_stats, rebuilt.pred_stats);
    assert!(store.has_exact_pred_stats() == BUILT.contains(&super::Perm::Pso));
}

fn row() -> impl Strategy<Value = [Id; 3]> {
    (1u32..12, 1u32..6, 1u32..12).prop_map(|(s, p, o)| [s, p, o])
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(if cfg!(miri) { 4 } else { 256 }))]

    #[test]
    fn a_fold_equals_a_new_build(
        base in prop::collection::btree_set(row(), 0..200),
        rounds in prop::collection::vec((prop::collection::vec(row(), 0..8), prop::collection::vec(row(), 0..8)), 1..4),
    ) {
        let mut triples = base;
        let mut store = TripleStore::from_triples(triples.iter().copied().collect());
        for (inserts, deletes) in rounds {
            let shared = store.fork();
            let before: Vec<_> = shared.scan(&[None; 3]).rows.into_owned();
            store.apply_delta(&inserts, &deletes);
            triples.retain(|t| !deletes.contains(t));
            triples.extend(inserts);
            store.fold();
            check(&store, triples.iter().copied());
            // A fork keeps the old base.
            prop_assert_eq!(shared.scan(&[None; 3]).rows, before);
        }
    }
}

/// The orders sorted while `run` works.
#[cfg(feature = "parallel")]
fn builds(run: impl FnOnce()) -> usize {
    super::PERM_PATHS.set((0, 0));
    run();
    let (small, large) = super::PERM_PATHS.get();
    small + large
}

#[cfg(feature = "parallel")]
#[test]
fn the_triples_are_sorted_again_only_when_most_are_new() {
    // The larger store is merged by several threads.
    for subjects in [100, super::SERIAL_PERM_ROWS as Id] {
        let triples: Vec<_> = (1..=subjects).flat_map(|s| [[s, 1, s + 1], [s, 2, 7]]).collect();
        let old = triples.len() as Id;
        for (new, sorted) in [(0, 0), (old, 0), (old + 1, 1)] {
            let mut store = TripleStore::from_triples(triples.clone());
            let added = (0..new).map(|s| [s + 1, 3, s + 1]);
            store.apply_delta(&added.clone().collect::<Vec<_>>(), &[triples[0]]);
            assert_eq!(store.overlay_len(), new as usize + 1);
            assert_eq!(builds(|| store.fold()), sorted, "{new} new, {old} old");
            check(&store, triples[1..].iter().copied().chain(added));
        }
    }
}

#[test]
fn a_predicate_without_triples_has_no_statistics() {
    let triples: Vec<_> = (1..=20).map(|s| [s, 1, 5]).chain([[1, 2, 6]]).collect();
    let mut store = TripleStore::from_triples(triples.clone());
    store.apply_delta(&[[1, 3, 6]], &[[1, 2, 6]]);
    store.fold();
    assert_eq!(store.pred_stat(2), None);
    assert_eq!(store.pred_stat(3).map(|stat| stat.count), Some(1));
    check(&store, triples[..20].iter().copied().chain([[1, 3, 6]]));

    // Without changes nothing happens.
    let base = std::sync::Arc::clone(&store.perms);
    store.fold();
    assert!(std::sync::Arc::ptr_eq(&base, &store.perms));
}

#[test]
fn a_compressed_base_is_folded_too() {
    let triples: Vec<_> = (1..=2_000).map(|s| [s, s % 3 + 1, s / 2 + 1]).collect();
    let mut store = TripleStore::from_triples_compressed(triples.clone());
    store.apply_delta(&[[5, 9, 9]], &[triples[7]]);
    store.fold();
    let kept = triples.iter().copied().filter(|t| *t != triples[7]);
    check(&store, kept.chain([[5, 9, 9]]));
}

/// A damaged directory can hold orders that differ. The fold takes the subject order for all.
#[cfg(feature = "mmap")]
#[test]
fn an_opened_base_is_built_again() {
    let dir = std::env::temp_dir().join(format!("sparq_store_fold_{}", std::process::id()));
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let triples: Vec<_> = (1..=100).map(|s| [s, 1, s + 1]).collect();
    TripleStore::from_triples(triples.clone()).save(&dir).unwrap();
    TripleStore::from_triples((1..=100).map(|s| [s, 2, 9]).collect()).save(&other).unwrap();
    let pos = format!("perm{}.bin", super::Perm::Pos as usize);
    std::fs::rename(other.join(&pos), dir.join(&pos)).unwrap();
    let mut store = TripleStore::open(&dir, None).unwrap();
    store.apply_delta(&[[5, 9, 9]], &[]);
    store.fold();
    check(&store, triples.into_iter().chain([[5, 9, 9]]));
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}
