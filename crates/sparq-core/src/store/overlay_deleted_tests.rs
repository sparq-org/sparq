//! Deletion projection behavior, ownership, and invalidation (#4246).

use super::{Id, Overlay, Perm, TripleStore, BUILT};
use std::borrow::Cow;

/// Deletions that outweigh what a read returns. Under Miri this is still four blocks.
#[cfg(not(feature = "overlay-deleted-projections"))]
const MANY: Id = if cfg!(miri) { 512 } else { 4096 };

fn triples() -> Vec<[Id; 3]> {
    (1..=12)
        .flat_map(|s| (1..=4).map(move |p| [s, p, s + p]))
        .collect()
}

fn sweep(store: &TripleStore, reference: &[[Id; 3]]) {
    let rebuilt = TripleStore::from_triples(reference.to_vec());
    // Every built permutation, every leading-prefix length, present/absent keys.
    for &perm in BUILT {
        for triple in reference.iter().copied().chain([[0; 3], [Id::MAX; 3]]) {
            for lead in 0..=3 {
                let mut pattern = [None; 3];
                for &col in &perm.order()[..lead] {
                    pattern[col] = Some(triple[col]);
                }
                let actual = store.scan_perm(&pattern, perm).unwrap();
                let expected = rebuilt.scan_perm(&pattern, perm).unwrap();
                assert_eq!(actual.rows, expected.rows, "{perm:?} {pattern:?}");
                assert_eq!(store.estimate(&pattern), rebuilt.estimate(&pattern));
            }
        }
    }
    for perm in Perm::ALL {
        if !BUILT.contains(&perm) {
            assert!(store.scan_perm(&[None; 3], perm).is_none());
            #[cfg(feature = "overlay-deleted-projections")]
            if let Some(ov) = &store.overlay {
                assert!(ov.deleted_by_perm[perm as usize].get().is_none());
            }
        }
    }
    assert_eq!(store.len(), reference.len());
    for &t in reference {
        assert!(store.contains(t));
    }
}

#[cfg(feature = "overlay-deleted-projections")]
#[test]
fn deleted_cache_is_lazy_reused_and_accounted() {
    let mut store = TripleStore::from_triples(triples());
    store.apply_delta(&[], &[[1, 1, 2], [2, 2, 4], [3, 3, 6]]);
    let ov = store.overlay.as_ref().unwrap();
    assert!(ov.deleted_by_perm.iter().all(|s| s.get().is_none()));
    let cold_heap = ov.heap_bytes();
    let mut expected_heap = cold_heap;
    for &perm in BUILT {
        // An untouched exact range still needs its correction before borrowing base.
        let pattern = [Some(12), Some(4), Some(16)];
        let scan = store.scan_perm(&pattern, perm).unwrap();
        assert_eq!(scan.rows.len(), 1);
        assert!(matches!(scan.rows, Cow::Borrowed(_)));
        let rows = ov.deleted_by_perm[perm as usize]
            .get()
            .expect("scan uses cached deletion count");
        assert_eq!(rows.len(), 3);
        assert!(rows.windows(2).all(|w| w[0] < w[1]));
        let pointer = rows.as_ptr();
        // The requested slot is stable across subsequent counts and scans.
        for _ in 0..5 {
            assert_eq!(ov.count_correction(perm, [0; 3], [Id::MAX; 3]), (0, 3));
            assert_eq!(
                ov.deleted_by_perm[perm as usize].get().unwrap().as_ptr(),
                pointer
            );
        }
        expected_heap += size_of_val(rows.as_ref());
        assert_eq!(ov.heap_bytes(), expected_heap);
        for other in Perm::ALL {
            if other as usize > perm as usize {
                assert!(ov.deleted_by_perm[other as usize].get().is_none());
            }
        }
    }
    let empty = Overlay::default();
    assert_eq!(empty.deleted_count(Perm::Spo, [0; 3], [Id::MAX; 3]), 0);
    assert!(empty.deleted_by_perm.iter().all(|s| s.get().is_none()));
}

#[test]
fn deleted_cache_matches_rebuild_after_mixed_deltas() {
    let mut reference = triples();
    let mut store = TripleStore::from_triples(reference.clone());
    sweep(&store, &reference);
    // Growing deletions, undeleting base, retracting additions, duplicate/no-op
    // updates and delete-then-insert of the same row all traverse warmed caches.
    let batches = [
        (vec![[20, 2, 22]], vec![[1, 1, 2], [2, 2, 4]]),
        (vec![[1, 1, 2]], vec![[3, 3, 6], [20, 2, 22]]),
        (vec![[4, 4, 8], [4, 4, 8]], vec![[4, 4, 8], [99; 3]]),
        (vec![[2, 2, 4], [3, 3, 6]], vec![]),
    ];
    for (inserts, deletes) in batches {
        store.apply_delta(&inserts, &deletes);
        reference.retain(|t| !deletes.contains(t));
        reference.extend(inserts);
        reference.sort_unstable();
        reference.dedup();
        // Correct rows/counts, not merely empty-slot observations, pin invalidation.
        sweep(&store, &reference);
    }
    assert!(!store.has_overlay());
}

#[test]
fn deleted_cache_survives_insert_only_and_noop_deltas() {
    let mut reference = triples();
    let mut store = TripleStore::from_triples(reference.clone());
    store.apply_delta(&[], &[[1, 1, 2], [2, 2, 4]]);
    reference.retain(|t| *t != [1, 1, 2] && *t != [2, 2, 4]);
    sweep(&store, &reference);
    let pointers: Vec<_> = BUILT
        .iter()
        .map(|&p| {
            store.overlay.as_ref().unwrap().deleted_by_perm[p as usize]
                .get()
                .unwrap()
                .as_ptr()
        })
        .collect();
    for (inserts, deletes) in [
        (vec![[20, 2, 22]], vec![]), // actual added-set change with tombstones present
        (vec![[20, 2, 22], [3, 3, 6]], vec![[1, 1, 2], [99; 3]]), // all no-ops
        (vec![], vec![[20, 2, 22]]), // retract an addition, not a base deletion
        (vec![], vec![]),
    ] {
        store.apply_delta(&inserts, &deletes);
        for (&perm, &pointer) in BUILT.iter().zip(&pointers) {
            assert_eq!(
                store.overlay.as_ref().unwrap().deleted_by_perm[perm as usize]
                    .get()
                    .expect("unchanged tombstones retain their projection")
                    .as_ptr(),
                pointer,
            );
        }
        reference.retain(|t| !deletes.contains(t));
        reference.extend(inserts);
        reference.sort_unstable();
        reference.dedup();
        sweep(&store, &reference); // also pins the independent added-cache invalidation
    }
}

#[test]
fn deleted_cache_actual_tombstone_changes_invalidate_before_publication() {
    let mut reference = triples();
    let mut store = TripleStore::from_triples(reference.clone());
    store.apply_delta(&[], &[[1, 1, 2]]);
    reference.retain(|t| *t != [1, 1, 2]);
    for (inserts, deletes) in [
        (vec![], vec![[2, 2, 4]]),          // grow the deleted set
        (vec![[1, 1, 2]], vec![]),          // undelete an existing tombstone
        (vec![[3, 3, 6]], vec![[3, 3, 6]]), // changes during batch, even if net unchanged
    ] {
        sweep(&store, &reference);
        store.apply_delta(&inserts, &deletes);
        assert!(store
            .overlay
            .as_ref()
            .unwrap()
            .deleted_by_perm
            .iter()
            .all(|s| s.get().is_none()));
        reference.retain(|t| !deletes.contains(t));
        reference.extend(inserts);
        reference.sort_unstable();
        reference.dedup();
        sweep(&store, &reference);
    }
}

#[test]
fn deleted_cache_inclusive_bounds_and_empty_ranges() {
    let mut ov = Overlay::default();
    ov.deleted.extend([[0, 1, 2], [2, 3, 4], [Id::MAX; 3]]);
    for perm in Perm::ALL {
        let order = perm.order();
        for &t in &ov.deleted {
            let row = [t[order[0]], t[order[1]], t[order[2]]];
            assert_eq!(ov.deleted_count(perm, row, row), 1);
        }
        assert_eq!(ov.deleted_count(perm, [0; 3], [Id::MAX; 3]), 3);
        assert_eq!(ov.deleted_count(perm, [42; 3], [42; 3]), 0);
    }
}

#[test]
fn deleted_cache_compressed_base_matches_rebuild() {
    let mut reference = triples();
    let mut store = TripleStore::from_triples_compressed(reference.clone());
    store.apply_delta(&[[20, 2, 22]], &[[1, 1, 2], [2, 2, 4]]);
    reference.retain(|t| *t != [1, 1, 2] && *t != [2, 2, 4]);
    reference.push([20, 2, 22]);
    sweep(&store, &reference);
    store.apply_delta(&[[1, 1, 2]], &[[3, 3, 6]]);
    reference.push([1, 1, 2]);
    reference.retain(|t| *t != [3, 3, 6]);
    sweep(&store, &reference);
}

#[test]
fn forks_share_whole_read_projections_and_invalidate_independently() {
    let mut original = TripleStore::from_triples(triples());
    original.apply_delta(&[[21, 1, 2]], &[[1, 1, 2], [3, 1, 4], [4, 2, 6], [5, 1, 6]]);
    let cold_fork = original.fork();
    for &perm in BUILT {
        original.scan_perm(&[None; 3], perm).unwrap();
    }
    assert!(cold_fork
        .overlay
        .as_ref()
        .unwrap()
        .deleted_by_perm
        .iter()
        .all(|s| s.get().is_none()));
    let warm_fork = original.fork();
    let cloned_overlay = original.overlay.clone().unwrap();
    for &perm in BUILT {
        let slot = perm as usize;
        let original_rows = original.overlay.as_ref().unwrap().deleted_by_perm[slot]
            .get()
            .unwrap();
        let fork_rows = warm_fork.overlay.as_ref().unwrap().deleted_by_perm[slot]
            .get()
            .unwrap();
        let clone_rows = cloned_overlay.deleted_by_perm[slot].get().unwrap();
        assert_eq!(original_rows, fork_rows);
        assert!(std::sync::Arc::ptr_eq(original_rows, fork_rows));
        assert!(std::sync::Arc::ptr_eq(original_rows, clone_rows));
        if perm != Perm::Spo {
            let added = original.overlay.as_ref().unwrap().added_by_perm[slot]
                .get()
                .unwrap();
            let shared = warm_fork.overlay.as_ref().unwrap().added_by_perm[slot]
                .get()
                .unwrap();
            assert!(std::sync::Arc::ptr_eq(added, shared));
        }
    }
    original.apply_delta(&[[1, 1, 2]], &[[2, 2, 4]]);
    for &perm in BUILT {
        for frozen in [&cold_fork, &warm_fork] {
            assert_eq!(
                frozen
                    .scan_perm(&[Some(1), Some(1), Some(2)], perm)
                    .unwrap()
                    .rows
                    .len(),
                0
            );
            assert_eq!(
                frozen
                    .scan_perm(&[Some(2), Some(2), Some(4)], perm)
                    .unwrap()
                    .rows
                    .len(),
                1
            );
        }
        assert_eq!(
            original
                .scan_perm(&[Some(1), Some(1), Some(2)], perm)
                .unwrap()
                .rows
                .len(),
            1
        );
        assert_eq!(
            original
                .scan_perm(&[Some(2), Some(2), Some(4)], perm)
                .unwrap()
                .rows
                .len(),
            0
        );
    }
}

#[cfg(feature = "overlay-deleted-projections")]
#[test]
fn deleted_cache_concurrent_first_reads_share_initialized_projection() {
    let mut store = TripleStore::from_triples(triples());
    store.apply_delta(&[], &[[1, 1, 2], [2, 2, 4]]);
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    BUILT
                        .iter()
                        .map(|&perm| {
                            assert_eq!(store.scan_perm(&[None; 3], perm).unwrap().rows.len(), 46);
                            let rows = store.overlay.as_ref().unwrap().deleted_by_perm
                                [perm as usize]
                                .get()
                                .unwrap();
                            (rows.as_ptr() as usize, rows.clone())
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut results = handles.into_iter().map(|h| h.join().unwrap());
        assert_eq!(results.next().unwrap(), results.next().unwrap());
    });
}

#[test]
fn deleted_cache_graph_snapshot_retains_warm_generation() {
    use crate::Graph;
    use oxrdf::{NamedNode, Term};
    let term = |s| Term::from(NamedNode::new(s).unwrap());
    let a = [term("urn:a"), term("urn:p"), term("urn:o")];
    let b = [term("urn:b"), term("urn:p"), term("urn:o")];
    let mut graph = Graph::load_str(
        "<urn:a> <urn:p> <urn:o> . <urn:b> <urn:p> <urn:o> .",
        "turtle",
    )
    .unwrap();
    graph.apply_delta(&[], std::slice::from_ref(&a)).unwrap();
    for &perm in BUILT {
        assert_eq!(
            graph.store.scan_perm(&[None; 3], perm).unwrap().rows.len(),
            1
        );
    }
    let snapshot = graph.snapshot();
    graph
        .apply_delta(std::slice::from_ref(&a), std::slice::from_ref(&b))
        .unwrap();
    for (terms, snapshot_len, current_len) in [(a, 0, 1), (b, 1, 0)] {
        let pattern = terms.map(|t| Some(graph.dict.lookup(&t)));
        assert_eq!(snapshot.store.estimate(&pattern), snapshot_len);
        assert_eq!(graph.store.estimate(&pattern), current_len);
        for &perm in BUILT {
            assert_eq!(
                snapshot.store.scan_perm(&pattern, perm).unwrap().rows.len(),
                snapshot_len
            );
            assert_eq!(
                graph.store.scan_perm(&pattern, perm).unwrap().rows.len(),
                current_len
            );
        }
    }
}

#[cfg(not(feature = "overlay-deleted-projections"))]
thread_local! {
    pub(super) static DELETIONS_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(not(feature = "overlay-deleted-projections"))]
#[test]
fn range_reads_after_bulk_reinserts_count_the_remaining_deletions() {
    use crate::compress::DECODED_BLOCKS;
    use std::ops::ControlFlow;

    let refreshed: Vec<_> = (1..=2 * MANY).map(|s| [s, 1, s]).collect();
    let live: Vec<_> = (1..=512).map(|s| [s, 2, s]).collect();
    let base = [refreshed.as_slice(), &live].concat();
    for mut store in [
        TripleStore::from_triples(base.clone()),
        TripleStore::from_triples_compressed(base),
    ] {
        // A bulk refresh leaves only a small fraction of the deletions.
        store.apply_delta(&refreshed[80..], &refreshed);
        assert_eq!(store.overlay_len(), 80);
        let pat = [None, Some(2), None];
        DELETIONS_SCANNED.take();
        DECODED_BLOCKS.take();
        assert_eq!(store.estimate(&pat), live.len());
        assert_eq!(DELETIONS_SCANNED.take(), 80);
        assert!(DECODED_BLOCKS.take() <= 2, "only boundary blocks are needed");

        let scan = store.scan(&pat);
        assert!(scan
            .rows
            .iter()
            .map(|row| scan.to_spo(row))
            .eq(live.iter().copied()));
        assert_eq!(DELETIONS_SCANNED.take(), 80);
        let flow = store.scan_batches(&pat, None, |batch| {
            assert_eq!(batch.to_spo(&batch.rows[0]), live[0]);
            ControlFlow::Break(())
        });
        assert!(flow.is_break());
        assert_eq!(DELETIONS_SCANNED.take(), 80);

        // Point reads must distinguish a remaining deletion from a reinsertion.
        for s in [1, 81, 2 * MANY] {
            let pat = [Some(s), Some(1), None];
            let expected: Vec<_> = (s > 80).then_some([s, 1, s]).into_iter().collect();
            assert_eq!(store.estimate(&pat), expected.len());
            assert_eq!(store.scan(&pat).rows, expected);
            let mut rows = Vec::new();
            let flow = store.scan_batches(&pat, None, |batch| {
                rows.extend_from_slice(&batch.rows);
                ControlFlow::Continue(())
            });
            assert!(flow.is_continue());
            assert_eq!(rows, expected);
        }
    }
}

#[cfg(not(feature = "overlay-deleted-projections"))]
#[test]
fn compressed_multiblock_estimates_include_overlay_changes() {
    let width = (crate::compress::BLOCK * 2 + 1) as Id;
    let mut deleted: Vec<_> = (1..=if cfg!(miri) { width } else { width * 16 }).map(|s| [s, 1, s]).collect();
    let mut base = deleted.clone();
    for s in 1..=4 {
        base.extend((1..=width).map(|o| [s, 2, o]));
        // Cover a partial deletion, a fully deleted range and an untouched one.
        deleted.extend(
            (1..=width)
                .filter(|o| s == 2 || (s == 1 && o % 3 == 0))
                .map(|o| [s, 2, o]),
        );
    }
    let mut store = TripleStore::from_triples_compressed(base);
    store.apply_delta(&[[3, 2, width + 1]], &deleted);
    for (s, expected) in [(1, width - width / 3), (2, 0), (3, width + 1), (4, width)] {
        assert_eq!(store.estimate(&[Some(s), Some(2), None]), expected as usize);
    }
}

#[cfg(not(feature = "overlay-deleted-projections"))]
#[test]
fn range_counts_scan_deletions_when_the_range_is_comparable() {
    let deleted: Vec<_> = (1..=MANY).map(|s| [s, 1, s]).collect();
    let mut base = deleted.clone();
    base.extend((1..=MANY / 4 * 3).map(|s| [s, 2, s]));
    let mut store = TripleStore::from_triples(base);
    store.apply_delta(&[], &deleted);
    let pat = [None, Some(2), None];
    DELETIONS_SCANNED.take();
    assert_eq!(store.estimate(&pat), MANY as usize / 4 * 3);
    assert_eq!(DELETIONS_SCANNED.take(), deleted.len());
    assert!(matches!(store.scan(&pat).rows, Cow::Borrowed(_)));
    assert_eq!(DELETIONS_SCANNED.take(), deleted.len());
}

#[cfg(not(feature = "overlay-deleted-projections"))]
#[test]
fn broad_compressed_batches_count_unrelated_deletions_once() {
    use crate::compress::DECODED_BLOCKS;
    use std::ops::ControlFlow;

    let deleted: Vec<_> = (1..=MANY).map(|s| [s, 1, s]).collect();
    let live: Vec<_> = (1..=2 * MANY).map(|s| [s, 2, s]).collect();
    let mut store = TripleStore::from_triples_compressed([&deleted[..], &live[..]].concat());
    let scan = |store: &TripleStore| {
        DECODED_BLOCKS.take();
        let mut rows = Vec::new();
        let flow = store.scan_batches(&[None, Some(2), None], None, |batch| {
            rows.extend(batch.rows.iter().map(|row| batch.to_spo(row)));
            ControlFlow::Continue(())
        });
        assert!(flow.is_continue());
        assert_eq!(rows, live);
        DECODED_BLOCKS.take()
    };
    let clean = scan(&store);
    store.apply_delta(&[], &deleted);
    DELETIONS_SCANNED.take();
    assert_eq!(scan(&store), clean);
    assert_eq!(DELETIONS_SCANNED.take(), deleted.len());
}

#[cfg(not(feature = "overlay-deleted-projections"))]
#[test]
fn bound_lookups_after_deletions_match_a_rebuild() {
    use std::ops::ControlFlow;

    let n = MANY;
    let deleted: Vec<_> = (1..=n).map(|s| [s, 1, s + 10000]).collect();
    let live: Vec<_> = (1..=2 * n).map(|s| [s, 1, s + 20000]).collect();
    let base = [live.as_slice(), &deleted].concat();
    let reference = TripleStore::from_triples(live);
    for mut store in [
        TripleStore::from_triples(base.clone()),
        TripleStore::from_triples_compressed(base),
    ] {
        store.apply_delta(&[], &deleted);
        for s in [1, 16, n, n + 1, 2 * n, 2 * n + 1] {
            for pat in [
                [Some(s), Some(1), None],
                [None, Some(1), Some(s + 10000)],
                [None, Some(1), Some(s + 20000)],
                [Some(s), None, Some(s + 10000)],
            ] {
                let expected = reference.scan(&pat);
                assert_eq!(store.scan(&pat).rows, expected.rows);
                let mut rows = Vec::new();
                let flow = store.scan_batches(&pat, None, |batch| {
                    rows.extend_from_slice(&batch.rows);
                    ControlFlow::Continue(())
                });
                assert!(flow.is_continue());
                assert_eq!(rows, *expected.rows);
                assert_eq!(store.estimate(&pat), expected.rows.len());
            }
        }
        assert_eq!(store.estimate(&[None, Some(1), None]), reference.len());
    }
}

#[test]
fn deletion_projection_follows_passes_per_order() {
    for d in [1usize, 2, 7, 8, 17] {
        let base = triples();
        let mut store = TripleStore::from_triples(base.clone());
        store.apply_delta(&[], &base[..d]);
        let cold = store.heap_bytes();
        let passes = if cfg!(feature = "overlay-deleted-projections") {
            0
        } else {
            d.ilog2()
        };
        for &perm in BUILT {
            let ov = store.overlay.as_ref().unwrap();
            let slot = &ov.deleted_by_perm[perm as usize];
            for i in 0..passes {
                if i % 2 == 0 {
                    assert_eq!(ov.deleted_count(perm, [0; 3], [Id::MAX; 3]), d);
                } else {
                    let rows = ov.deleted_rows(perm, [0; 3], [0; 3]);
                    assert!(matches!(rows, Cow::Owned(_)));
                    assert!(rows.is_empty());
                }
                assert!(slot.get().is_none());
            }
            assert!(matches!(
                ov.deleted_rows(perm, [0; 3], [0; 3]),
                Cow::Borrowed(_)
            ));
            assert_eq!(slot.get().unwrap().len(), d);
        }
        assert!(store.heap_bytes() >= cold + BUILT.len() * size_of_val(&base[..d]));
        let fork = store.fork();
        store.apply_delta(&[[100; 3]], &[]);
        assert!(store.overlay.as_ref().unwrap().deleted_by_perm[0]
            .get()
            .is_some());
        store.apply_delta(&[], &base[d..d + 1]);
        let ov = store.overlay.as_ref().unwrap();
        assert!(ov.deleted_by_perm[0].get().is_none());
        assert_eq!(ov.passes[0].0.load(super::Relaxed), 0);
        assert_eq!(
            store.scan(&[None; 3]).rows[..base.len() - d - 1],
            base[d + 1..]
        );
        assert_eq!(fork.scan(&[None; 3]).rows, &base[d..]);
    }
}

#[cfg(not(feature = "overlay-deleted-projections"))]
#[test]
fn partial_sorts_advance_the_projection_threshold() {
    let deleted = triples();
    let mut ov = Overlay::default();
    ov.deleted.extend(&deleted[..16]);
    // Sorting twelve of sixteen costs two extra passes. One count
    // reaches the threshold and the next read must borrow.
    let rows = ov.deleted_rows(Perm::Spo, [0; 3], deleted[11]);
    assert!(matches!(rows, Cow::Owned(_)));
    assert_eq!(*rows, deleted[..12]);
    assert_eq!(ov.deleted_count(Perm::Spo, deleted[12], deleted[15]), 4);
    assert!(ov.deleted_by_perm[0].get().is_none());
    let rows = ov.deleted_rows(Perm::Spo, deleted[12], deleted[15]);
    assert!(matches!(rows, Cow::Borrowed(_)));
    assert_eq!(*rows, deleted[12..16]);
}

#[cfg(not(feature = "overlay-deleted-projections"))]
#[test]
fn concurrent_partial_reads_share_the_pass_count() {
    let mut store = TripleStore::from_triples(triples());
    store.apply_delta(&[], &[[1, 1, 2], [2, 2, 4]]);
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for s in [1, 2] {
            let (store, start) = (&store, &start);
            scope.spawn(move || {
                start.wait();
                let scan = store.scan(&[Some(s), None, None]);
                let expected: Vec<_> = (1..=4).filter(|&p| p != s).map(|p| [s, p, s + p]).collect();
                assert_eq!(scan.rows, expected);
            });
        }
    });
    let rows = store.overlay.as_ref().unwrap().deleted_by_perm[Perm::Spo as usize]
        .get()
        .unwrap();
    assert_eq!(rows.as_ref(), [[1, 1, 2], [2, 2, 4]]);
}

#[test]
fn bulk_undelete_releases_sparse_buckets() {
    let base: Vec<_> = (0..if cfg!(miri) { 1024 } else { 8192 }).map(|s| [s, 1, s]).collect();
    let mut store = TripleStore::from_triples(base.clone());
    store.apply_delta(&[[9000, 1, 1]], &base);
    let capacity = |store: &TripleStore| store.overlay.as_ref().unwrap().deleted.capacity();
    assert!(capacity(&store) >= base.len());
    store.apply_delta(&base[80..], &[]);
    assert!((160..=320).contains(&capacity(&store)));
    store.apply_delta(&base[..80], &base[80..]);
    store.apply_delta(&base[80..], &[]);
    assert_eq!(capacity(&store), 0);
    assert_eq!(store.overlay_len(), 1);
}

#[test]
fn merge_tolerates_inconsistent_base_rows() {
    let base = [[2; 3], [4; 3]];
    for (add, del) in [
        (vec![], vec![[3; 3]]),
        (vec![[2; 3]], vec![]),
        (vec![], vec![[1; 3], [3; 3], [5; 3]]),
    ] {
        let ov = Overlay {
            added: add,
            deleted: del.into_iter().collect(),
            ..Overlay::default()
        };
        let rows = ov.merge(Cow::Borrowed(&base), Perm::Spo, [0; 3], [Id::MAX; 3]);
        assert_eq!(*rows, base);
    }
}

#[cfg(feature = "mmap")]
#[test]
fn ordered_batches_keep_the_tail_when_a_deleted_row_is_missing() {
    use super::PermData;
    use crate::compress::BLOCK;
    use std::ops::ControlFlow;
    use std::sync::Arc;

    // The update was checked against SPO. Give POS a different last
    // row, a shorter range, or an extra row at the end of a block.
    let base: Vec<_> = (1..=600).map(|i| [2 * i, 1, 2 * i]).collect();
    for compressed in [false, true] {
        for (size, missing, replace) in [
            (600, 599, true),
            (600, 598, true),
            (600, 599, false),
            (BLOCK + 1, BLOCK, true),
            (BLOCK, 0, true),
            (2, 0, false),
            (1, 0, true),
        ] {
            let mut store = TripleStore::from_triples(base[..size].to_vec());
            let deleted = base[missing];
            let mut rows: Vec<_> = base[..size].iter().map(|&[s, p, o]| [p, o, s]).collect();
            rows.remove(missing);
            if replace {
                rows.push([1, 2000, 2000]);
            }
            if size == BLOCK {
                rows.push([1, 2002, 2002]);
            }
            Arc::get_mut(&mut store.perms).unwrap()[Perm::Pos as usize] = PermData::Owned(rows);
            let dir = std::env::temp_dir().join(oxrdf::BlankNode::default().as_str());
            store.save_with(&dir, compressed).unwrap();
            let mut store = TripleStore::open(&dir, None).unwrap();
            store.apply_delta(&[], &[deleted]);
            assert_eq!(store.estimate(&[None, Some(1), Some(deleted[2])]), 0);
            let pattern = [None; 3];
            let expected = store.scan_perm(&pattern, Perm::Pos).unwrap();
            let mut seen = Vec::new();
            let flow = store.scan_perm_batches(&pattern, Perm::Pos, |batch| {
                seen.extend_from_slice(&batch.rows);
                ControlFlow::Continue(())
            });
            assert_eq!(flow, Some(ControlFlow::Continue(())));
            assert_eq!(
                seen.len(),
                expected.rows.len(),
                "{compressed} {size} {missing}"
            );
            assert_eq!(seen, *expected.rows);
            let flow = store.scan_perm_batches(&pattern, Perm::Pos, |batch| {
                if batch.rows.last() == expected.rows.last() {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            });
            assert_eq!(flow, Some(ControlFlow::Break(())));
            drop(store);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn short_run_splits_at_the_base_block_boundary() {
    use crate::compress::BLOCK;
    use std::ops::ControlFlow;
    let base: Vec<_> = (0..(BLOCK + 5) as Id).map(|s| [s, 1, 1]).collect();
    let mut store = TripleStore::from_triples(base.clone());
    store.apply_delta(&[], &base[1..BLOCK - 2]);
    let mut batches = Vec::new();
    let flow = store.scan_perm_batches(&[None; 3], Perm::Spo, |batch| {
        batches.push(batch.rows.to_vec());
        ControlFlow::Continue(())
    });
    assert_eq!(flow, Some(ControlFlow::Continue(())));
    assert_eq!(
        batches,
        [
            vec![base[0], base[BLOCK - 2], base[BLOCK - 1]],
            base[BLOCK..].to_vec()
        ]
    );
}

#[test]
fn ordered_batches_lend_whole_runs_and_stop_at_each_boundary() {
    use std::ops::ControlFlow;
    let base: Vec<_> = (0..600).map(|s| [2 * s, 1, 1]).collect();
    let mut store = TripleStore::from_triples(base.clone());
    let original = store.fork();
    let raw = original.scan(&[None; 3]);
    let ptr = raw.rows.as_ptr_range();
    // The first long run crosses a block boundary. Include short runs,
    // buffered additions, a long deleted stretch and a borrowed tail.
    store.apply_delta(&[[191, 1, 1], [319, 1, 1], [329, 1, 1]], &base[166..400]);
    let mut batches = Vec::new();
    let flow = store.scan_perm_batches(&[None; 3], Perm::Spo, |batch| {
        assert!(!batch.rows.is_empty());
        batches.push((ptr.contains(&batch.rows.as_ptr()), batch.rows.to_vec()));
        ControlFlow::Continue(())
    });
    assert_eq!(flow, Some(ControlFlow::Continue(())));
    assert!(batches
        .iter()
        .any(|(lent, rows)| *lent && rows == &base[96..160]));
    assert!(batches
        .iter()
        .any(|(lent, rows)| *lent && rows == &base[400..]));
    for stop in 1..=batches.len() {
        let mut calls = 0;
        let flow = store.scan_perm_batches(&[None; 3], Perm::Spo, |batch| {
            assert_eq!(batch.rows, batches[calls].1);
            calls += 1;
            if calls == stop {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        assert_eq!(calls, stop);
        assert_eq!(flow, Some(ControlFlow::Break(())));
    }
    for p in Perm::ALL {
        let mut pat = [None; 3];
        if store.has_perm(p) {
            pat[p.order()[1]] = Some(1);
        }
        assert!(store.scan_perm(&pat, p).is_none());
        assert_eq!(
            store.scan_perm_batches(&pat, p, |_| panic!("declined")),
            None
        );
    }
}

#[test]
fn partial_batches_do_not_wait_through_deleted_blocks() {
    use crate::compress::{BLOCK, DECODED_BLOCKS};
    use std::ops::ControlFlow;
    let base: Vec<_> = (0..4 * BLOCK as Id).map(|s| [s, 1, 1]).collect();
    for mut store in [
        TripleStore::from_triples(base.clone()),
        TripleStore::from_triples_compressed(base.clone()),
    ] {
        // The next survivor starts the second block. Even a one-row
        // delay would put it in the first batch on a raw index.
        let deleted: Vec<_> = base[1..BLOCK]
            .iter()
            .chain(&base[BLOCK + 1..])
            .copied()
            .collect();
        store.apply_delta(&[], &deleted);
        DECODED_BLOCKS.take();
        let flow = store.scan_perm_batches(&[None; 3], Perm::Spo, |batch| {
            assert_eq!(*batch.rows, base[..1]);
            ControlFlow::Break(())
        });
        assert_eq!(flow, Some(ControlFlow::Break(())));
        assert_eq!(DECODED_BLOCKS.take(), usize::from(store.is_compressed()));
    }
}

#[test]
fn random_pending_ranges_match_fresh_indexes() {
    use std::ops::ControlFlow;
    let mut seed = 12345u32;
    let mut rand = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 8
    };
    // Under Miri the base still fills more than one block.
    let (scale, samples) = if cfg!(miri) { (4, 1) } else { (1, 2) };
    let mut base: Vec<_> = (0..700 / scale)
        .map(|_| [2 * (rand() % 300 + 1), rand() % 7, rand() % 37])
        .collect();
    base.sort_unstable();
    base.dedup();
    for (d, a, clustered) in [
        (1usize, 0, false),
        (0, 1, false),
        (7, 13, true),
        (91 / scale, 48 / scale, false),
        (421 / scale, 373 / scale, true),
        (451 / scale, 379 / scale, false),
    ] {
        let mut del = base.clone();
        if clustered {
            del = base[..d / 2]
                .iter()
                .chain(&base[base.len() - d.div_ceil(2)..])
                .copied()
                .collect();
        } else {
            for i in 0..d {
                let j = i + rand() as usize % (base.len() - i);
                del.swap(i, j);
            }
            del.truncate(d);
        }
        let mut add: Vec<_> = (0..a)
            .map(|i| {
                let key = if clustered {
                    (i % 2) as Id * 280 + rand() % 20
                } else {
                    rand() % 300
                };
                [2 * key + 1, rand() % 7, rand() % 37]
            })
            .collect();
        if a > 1 {
            add.extend([[0; 3], [999; 3]]);
        }
        let fresh = TripleStore::from_triples(
            base.iter()
                .filter(|t| !del.contains(t))
                .chain(&add)
                .copied()
                .collect(),
        );
        for mut store in [
            TripleStore::from_triples(base.clone()),
            TripleStore::from_triples_compressed(base.clone()),
        ] {
            store.apply_delta(&add, &del);
            for &t in base.iter().chain(&add) {
                assert_eq!(store.contains(t), fresh.contains(t));
            }
            for &perm in BUILT.iter().step_by(scale) {
                for (i, t) in base
                    .iter()
                    .step_by(80 * scale)
                    .chain(del.iter().take(samples))
                    .chain(add.iter().take(samples))
                    .chain(&[[0; 3], [999; 3]])
                    .enumerate()
                {
                    // Every triple gives the same pattern without a leading column.
                    for lead in usize::from(i > 0)..=3 {
                        let mut pat = [None; 3];
                        for &i in &perm.order()[..lead] {
                            pat[i] = Some(t[i]);
                        }
                        let pending = add
                            .iter()
                            .chain(&del)
                            .any(|r| (0..3).all(|i| pat[i].is_none_or(|x| x == r[i])));
                        assert_eq!(store.has_pending(&pat), pending);
                        let expected = fresh.scan_perm(&pat, perm).unwrap();
                        assert_eq!(store.estimate(&pat), expected.rows.len());
                        assert_eq!(store.scan_perm(&pat, perm).unwrap().rows, expected.rows);
                        let mut rows = Vec::new();
                        let flow = store.scan_perm_batches(&pat, perm, |batch| {
                            assert_eq!(batch.perm, perm);
                            assert!(!batch.rows.is_empty());
                            rows.extend_from_slice(&batch.rows);
                            ControlFlow::Continue(())
                        });
                        assert_eq!(flow, Some(ControlFlow::Continue(())));
                        assert_eq!(rows, *expected.rows);
                        let plain = fresh.scan(&pat);
                        super::tests::assert_scan_batches(
                            &store,
                            &pat,
                            None,
                            plain.perm,
                            &plain.rows,
                        );
                        if !pending && !store.is_compressed() {
                            assert!(matches!(store.scan(&pat).rows, Cow::Borrowed(_)));
                        }
                    }
                }
            }
        }
    }
}
