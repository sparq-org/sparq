//! Retained-journal durability and independent per-file crash prefixes.

use super::*;
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("sparq-journal-{}", random_id()));
        std::fs::create_dir(&path).unwrap();
        Self(std::fs::canonicalize(path).unwrap())
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        fault::disarm();
        crash::stop();
        std::fs::remove_dir_all(&self.0).ok();
    }
}
fn name(i: u8) -> Term {
    NamedNode::new(format!("http://example/g{i}"))
        .unwrap()
        .into()
}
fn triple(i: u8) -> [Term; 3] {
    [name(i + 10), name(100), name(101)]
}
fn slot(i: u8) -> Option<Term> {
    (i != 0).then(|| name(i))
}
type Model = BTreeMap<u8, BTreeSet<u8>>;
fn seed(dir: &Path) -> (Graph, Model) {
    let mut graph = Graph::new();
    let mut model = Model::new();
    for i in 0..4 {
        let op = TxnOp::Insert {
            slot: slot(i),
            triple: triple(0),
        };
        graph.redo_txn_ops(std::iter::once(op)).unwrap();
        model.insert(i, BTreeSet::from([0]));
    }
    graph.save(dir).unwrap();
    (Graph::open(dir).unwrap(), model)
}
fn state(graph: &Graph) -> BTreeMap<String, BTreeSet<String>> {
    fn triples(g: &Graph) -> BTreeSet<String> {
        g.iter_ids()
            .map(|ids| ids.map(|id| g.dict.term(id).to_string()).join(" "))
            .collect()
    }
    let mut state = BTreeMap::from([(String::new(), triples(graph))]);
    for (name, sub) in graph.named() {
        state.insert(name.to_string(), triples(sub));
    }
    state
}
fn expected(model: &Model) -> BTreeMap<String, BTreeSet<String>> {
    model
        .iter()
        .map(|(i, values)| {
            (
                slot(*i).map_or(String::new(), |n| n.to_string()),
                values
                    .iter()
                    .map(|v| triple(*v).map(|term| term.to_string()).join(" "))
                    .collect(),
            )
        })
        .collect()
}
fn resolve(model: &mut Model, actions: &[(u8, u8, u8)]) -> Vec<TxnOp> {
    let mut ops = Vec::new();
    for &(kind, i, value) in actions {
        match kind {
            0 | 1 => {
                if kind == 0 {
                    model.entry(i).or_default().insert(value);
                    ops.push(TxnOp::Insert {
                        slot: slot(i),
                        triple: triple(value),
                    });
                } else {
                    if let Some(values) = model.get_mut(&i) {
                        values.remove(&value);
                    }
                    ops.push(TxnOp::Delete {
                        slot: slot(i),
                        triple: triple(value),
                    });
                }
            }
            2 => {
                if let Some(values) = model.get_mut(&i) {
                    for value in std::mem::take(values) {
                        ops.push(TxnOp::Delete {
                            slot: slot(i),
                            triple: triple(value),
                        });
                    }
                }
            }
            3 if i != 0 => {
                model.remove(&i);
                ops.push(TxnOp::Drop(name(i)));
            }
            4 if i != 0 => {
                model.entry(i).or_default();
                ops.push(TxnOp::Create(name(i)));
            }
            5 if i != 0 => {
                model.insert(i, BTreeSet::from([value]));
                ops.extend([
                    TxnOp::Drop(name(i)),
                    TxnOp::Create(name(i)),
                    TxnOp::Insert {
                        slot: slot(i),
                        triple: triple(value),
                    },
                ]);
            }
            _ => {}
        }
    }
    ops
}
fn commit(graph: &mut Graph, ops: &[TxnOp]) {
    graph.commit_txn_ops(ops).unwrap();
    graph.finish_txn().unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn crash_prefixes_recover_whole_updates(
        frames in prop::collection::vec(prop::collection::vec((0u8..6, 0u8..5, 0u8..6), 1..6), 2..25),
        cut in any::<usize>(), mode in 0u8..4, persist in any::<u64>(),
    ) {
        let tmp = TempDir::new();
        let (mut graph, mut model) = seed(&tmp.0);
        crash::start(&tmp.0);
        let mut previous = model.clone();
        for (i, actions) in frames.iter().enumerate() {
            previous = model.clone();
            let ops = resolve(&mut model, actions);
            if i + 1 != frames.len() {
                commit(&mut graph, &ops);
                if i % 7 == 6 { graph.clear_txn().unwrap(); }
                continue;
            }
            if mode == 0 && !ops.is_empty() {
                let journal = TxnJournal::path(&tmp.0);
                fault::fail_when(move |step, p| step == "sync-data" && p == journal);
                prop_assert!(graph.commit_txn_ops(&ops).is_err());
                fault::disarm();
            } else {
                graph.commit_txn_ops(&ops).unwrap();
                if mode == 1 {
                    let count = cut % (ops.len() + 1);
                    graph.redo_txn_ops(ops.into_iter().take(count)).unwrap();
                } else {
                    graph.finish_txn().unwrap();
                    if mode == 3 {
                        let mut steps = cut % 12;
                        fault::crash_at(move |_, _| {
                            if steps == 0 { true } else { steps -= 1; false }
                        });
                        let _ = graph.clear_txn();
                        fault::disarm();
                    }
                }
            }
        }
        graph.poison_txn(); // Drop the handles without a clean-close checkpoint.
        drop(graph);
        crash::crash(&tmp.0, persist);
        if mode == 1 {
            crash::start(&tmp.0);
            let mut steps = cut % 12;
            fault::crash_at(move |_, _| {
                if steps == 0 { true } else { steps -= 1; false }
            });
            let recovery = Graph::open(&tmp.0);
            fault::disarm();
            if let Ok(mut graph) = recovery {
                graph.poison_txn();
            }
            crash::crash(&tmp.0, persist.rotate_left(17));
        }
        let reopened = Graph::open(&tmp.0).unwrap();
        let actual = state(&reopened);
        prop_assert!(actual == expected(&model) || (mode == 0 && actual == expected(&previous)),
            "recovered {:?}, expected {:?} (or pre-commit {:?})", actual, model, previous);
        drop(reopened);
        prop_assert_eq!(state(&Graph::open(&tmp.0).unwrap()), actual);
    }
}

#[test]
fn one_sync_per_materialized_update() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    // Warm the first-append entry barrier inherited from the durability port.
    commit(
        &mut graph,
        &[TxnOp::Insert {
            slot: None,
            triple: triple(1),
        }],
    );
    graph.clear_txn().unwrap();
    for actions in [
        vec![(0, 0, 2)],
        vec![(0, 0, 3), (0, 1, 3), (0, 2, 3)],
        vec![(5, 1, 4), (4, 4, 0)],
    ] {
        crash::start(&tmp.0);
        let ops = resolve(&mut model, &actions);
        commit(&mut graph, &ops);
        assert_eq!(
            crash::syncs(),
            1,
            "one journal sync regardless of slot count or existence ops"
        );
        println!("sync-count checkpointed: {}", crash::syncs());
        crash::stop();
    }
    graph.close().unwrap();
}

#[test]
fn direct_writes_sync_without_a_journal_frame() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    for i in 0..4 {
        let target = if i == 0 {
            &mut graph
        } else {
            &mut graph.named[i - 1].1
        };
        target.apply_delta(&[triple(1)], &[]).unwrap();
        model.get_mut(&(i as u8)).unwrap().insert(1);
    }
    crash::start(&tmp.0);
    for i in 0..4 {
        let target = if i == 0 {
            &mut graph
        } else {
            &mut graph.named[i - 1].1
        };
        let before = crash::syncs();
        target.apply_delta(&[triple(2)], &[triple(0)]).unwrap();
        assert_eq!(
            crash::syncs() - before,
            1,
            "a direct write syncs its own WAL"
        );
        let values = model.get_mut(&(i as u8)).unwrap();
        values.remove(&0);
        values.insert(2);
    }
    assert_eq!(TxnJournal::path(&tmp.0).metadata().unwrap().len(), 0);
    graph.poison_txn();
    drop(graph);
    crash::crash(&tmp.0, 0);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn checkpoint_triggers_and_direct_write_ordering() {
    let tmp = TempDir::new();
    let (mut graph, _) = seed(&tmp.0);
    let op = TxnOp::Insert {
        slot: Some(name(1)),
        triple: triple(1),
    };
    commit(&mut graph, &[op]);
    assert!(TxnJournal::path(&tmp.0).metadata().unwrap().len() > 0);
    // Direct child writes must checkpoint the retained parent journal first.
    graph.apply_delta_to_named(0, &[], &[triple(1)]).unwrap();
    assert_eq!(TxnJournal::path(&tmp.0).metadata().unwrap().len(), 0);
    let snapshot = state(&graph);
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), snapshot);

    let mut graph = Graph::open(&tmp.0).unwrap();
    commit(
        &mut graph,
        &[TxnOp::Insert {
            slot: None,
            triple: triple(2),
        }],
    );
    graph.compact().unwrap();
    assert_eq!(TxnJournal::path(&tmp.0).metadata().unwrap().len(), 0);
    commit(
        &mut graph,
        &[TxnOp::Insert {
            slot: None,
            triple: triple(3),
        }],
    );
    graph.close().unwrap();
    assert_eq!(TxnJournal::path(&tmp.0).metadata().unwrap().len(), 0);
    let mut graph = Graph::open(&tmp.0).unwrap();
    commit(
        &mut graph,
        &[TxnOp::Insert {
            slot: None,
            triple: triple(4),
        }],
    );
    drop(graph);
    assert_eq!(TxnJournal::path(&tmp.0).metadata().unwrap().len(), 0);
}

#[test]
fn checkpoint_sync_failures_freeze_without_retry_and_recover() {
    let _serial = io_fault::lock();
    for journal in [false, true] {
        let tmp = TempDir::new();
        let (mut graph, _) = seed(&tmp.0);
        commit(
            &mut graph,
            &[
                TxnOp::Insert {
                    slot: None,
                    triple: triple(1),
                },
                TxnOp::Insert {
                    slot: Some(name(1)),
                    triple: triple(2),
                },
            ],
        );
        let snapshot = state(&graph);
        let path = if journal {
            TxnJournal::path(&tmp.0)
        } else {
            Wal::path(&tmp.0.join("named/0"))
        };
        let guard = io_fault::fail_sync_for(&path);
        assert!(graph.clear_txn().is_err());
        assert!(graph.is_frozen());
        assert!(!std::fs::read(TxnJournal::path(&tmp.0)).unwrap().is_empty());
        drop(guard);
        assert!(graph.clear_txn().is_err());
        assert!(graph.apply_delta(&[triple(3)], &[]).is_err());
        drop(graph);
        assert_eq!(state(&Graph::open(&tmp.0).unwrap()), snapshot);
    }
}

#[test]
fn replay_drop_create_over_a_later_slot_wal() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    for actions in [vec![(0, 1, 1)], vec![(3, 1, 0)], vec![(4, 1, 0), (0, 1, 2)]] {
        let ops = resolve(&mut model, &actions);
        commit(&mut graph, &ops);
    }
    let journal = TxnJournal::path(&tmp.0);
    fault::fail_when(move |step, path| step == "sync-data" && path == journal);
    // All WALs and the latest incarnation's manifest are durable, but every old
    // frame remains. Recovery must recognize the published incarnation and
    // keep its WAL without replaying the old DROP against it.
    assert!(graph.clear_txn().is_err());
    assert_eq!(fault::disarm(), 1);
    assert!(read_named_manifest(&tmp.0)
        .unwrap()
        .unwrap()
        .entries
        .iter()
        .any(|(slot, n)| *n == name(1) && *slot >= 3));
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn checkpoints_append_layout_changes_and_reopen_wal_only_slots() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    let path = tmp.0.join(NAMED_MANIFEST);
    commit(&mut graph, &resolve(&mut model, &[(0, 4, 1)]));
    graph.clear_txn().unwrap();
    let original = std::fs::read(&path).unwrap();
    commit(&mut graph, &resolve(&mut model, &[(5, 4, 2), (4, 5, 0)]));
    graph.clear_txn().unwrap();
    let appended = std::fs::read(&path).unwrap();
    assert!(appended.len() > original.len() && appended.starts_with(&original));
    assert!(!tmp.0.join("named/3").exists(), "the first incarnation was dropped");
    let files = |slot: &str| {
        std::fs::read_dir(tmp.0.join(NAMED_SUBDIR).join(slot))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(files("4"), BTreeSet::from([STORE_MARKER.into(), "wal.log".into()]));
    assert_eq!(files("5"), BTreeSet::from([STORE_MARKER.into()]));
    graph.close().unwrap();

    let reader = Graph::open_read_only(&tmp.0).unwrap();
    assert_eq!(state(&reader), expected(&model));
    assert_eq!(Graph::open(&tmp.0).err().unwrap().kind(), std::io::ErrorKind::WouldBlock);
    drop(reader);
    let mut reopened = Graph::open(&tmp.0).unwrap();
    assert_eq!(state(&reopened), expected(&model));
    assert_eq!(files("5"), BTreeSet::from([STORE_MARKER.into()]));

    // A WAL-only child can subsequently own an independent transaction.
    let index = reopened.named_graph_index(&name(5)).unwrap();
    commit(&mut reopened.named[index].1, &[TxnOp::Insert {
        slot: None,
        triple: triple(3),
    }]);
    model.get_mut(&5).unwrap().insert(3);
    reopened.compact().unwrap();
    reopened.close().unwrap();
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn decimal_guard_survives_named_wal_replay_and_packing() {
    let tmp = TempDir::new();
    let mut graph = Graph::open_or_create(&tmp.0, &Graph::new()).unwrap();
    let tiny = oxrdf::Literal::new_typed_literal(format!("0.{}1", "0".repeat(324)), xsd::DECIMAL);
    let insert = TxnOp::Insert {
        slot: slot(1),
        triple: [name(10), name(100), tiny.into()],
    };
    commit(&mut graph, &[insert]);
    graph.close().unwrap();

    let child_dir = tmp.0.join(NAMED_SUBDIR).join("0");
    for base in [ChildBase::Wal, ChildBase::Packed] {
        assert_eq!(read_marker(&child_dir).unwrap().unwrap().base, base);
        let reader = Graph::open_read_only(&tmp.0).unwrap();
        assert!(!reader.has_decimal_needing_exact_comparison());
        let child = reader.named_graph(&name(1)).unwrap();
        assert!(child.has_decimal_needing_exact_comparison(), "{base:?}");
        let id = child.iter_ids().next().unwrap()[2];
        assert_eq!(child.numeric_value(id), None, "{base:?}");
        drop(reader);
        if base == ChildBase::Wal {
            Graph::open(&tmp.0).unwrap().compact().unwrap();
        }
    }
}

#[test]
fn replay_recovers_before_during_and_after_manifest_append() {
    for publication in ["old", "torn", "complete", "published"] {
        let tmp = TempDir::new();
        let (mut graph, mut model) = seed(&tmp.0);
        commit(&mut graph, &resolve(&mut model, &[(0, 4, 1)]));
        graph.clear_txn().unwrap();
        let path = tmp.0.join(NAMED_MANIFEST);
        let previous = std::fs::metadata(&path).unwrap().len();
        commit(&mut graph, &resolve(&mut model, &[(2, 1, 0), (5, 4, 2), (0, 5, 3)]));
        let cut = if publication == "published" { TxnJournal::path(&tmp.0) } else { path.clone() };
        fault::fail_when(move |step, path| step == "sync-data" && path == cut);
        assert!(graph.clear_txn().is_err());
        assert_eq!(fault::disarm(), 1);
        drop(graph);

        // The retained redo still covers these updates. Model the original
        // manifest, a prefix of the append, or the fully synced publication.
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        let complete = file.metadata().unwrap().len();
        assert!(complete > previous + 12);
        let length = match publication {
            "old" => previous,
            "torn" => complete - 1,
            _ => complete,
        };
        file.set_len(length).unwrap();
        drop(file);
        let reader = Graph::open_read_only(&tmp.0).unwrap();
        assert_eq!(state(&reader), expected(&model));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), length);
        drop(reader);
        assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
        assert_eq!(TxnJournal::path(&tmp.0).metadata().unwrap().len(), 0);
        assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
    }
}

#[test]
fn older_manifest_damage_is_rejected_even_with_redo() {
    for append_in_progress in [false, true] {
        let tmp = TempDir::new();
        let (mut graph, mut model) = seed(&tmp.0);
        let path = tmp.0.join(NAMED_MANIFEST);
        commit(&mut graph, &resolve(&mut model, &[(0, 4, 1)]));
        graph.clear_txn().unwrap();
        let base_len = std::fs::metadata(&path).unwrap().len() as usize;
        commit(&mut graph, &resolve(&mut model, &[(0, 5, 2)]));
        graph.clear_txn().unwrap();
        let first_append_len = std::fs::metadata(&path).unwrap().len() as usize;
        assert!(first_append_len > base_len + 12);
        commit(&mut graph, &resolve(&mut model, &[(0, 6, 3)]));
        graph.clear_txn().unwrap();
        commit(&mut graph, &resolve(&mut model, &[(0, 7, 4)]));
        if append_in_progress {
            let cut = path.clone();
            fault::fail_when(move |step, p| step == "sync-data" && p == cut);
            assert!(graph.clear_txn().is_err());
            assert_eq!(fault::disarm(), 1);
        }
        graph.poison_txn();
        drop(graph);
        let mut damaged = std::fs::read(&path).unwrap();
        damaged[first_append_len - 12] ^= 1;
        std::fs::write(&path, &damaged).unwrap();
        let journal = TxnJournal::path(&tmp.0);
        let redo = std::fs::read(&journal).unwrap();
        assert!(!redo.is_empty());

        for open in [Graph::open_read_only, Graph::open] {
            assert_eq!(open(&tmp.0).err().unwrap().kind(), std::io::ErrorKind::InvalidData);
            assert_eq!(std::fs::read(&path).unwrap(), damaged);
            assert_eq!(std::fs::read(&journal).unwrap(), redo);
            assert!(tmp.0.join("named/4").is_dir());
            assert!(tmp.0.join("named/5").is_dir());
        }
    }
}

#[test]
fn manifest_append_repair_requires_the_recorded_redo_range() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    let path = tmp.0.join(NAMED_MANIFEST);
    commit(&mut graph, &resolve(&mut model, &[(0, 4, 1)]));
    graph.clear_txn().unwrap();
    // Plan another allocation from the same manifest, with a different name.
    let other = [TxnOp::Insert { slot: Some(name(6)), triple: triple(2) }];
    let mut journal = TxnJournal::new(&tmp.0, true);
    journal.layout = txn_layout::Layout::plan(&graph, &tmp.0, &other).unwrap();
    let unrelated = journal.frame(&other).unwrap();
    commit(&mut graph, &resolve(&mut model, &[(0, 5, 2)]));
    let cut = path.clone();
    fault::fail_when(move |step, p| step == "sync-data" && p == cut);
    assert!(graph.clear_txn().is_err());
    assert_eq!(fault::disarm(), 1);
    drop(graph);
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    let complete = file.metadata().unwrap().len();
    file.set_len(complete - 1).unwrap();
    drop(file);
    let path_journal = TxnJournal::path(&tmp.0);
    let redo = std::fs::read(&path_journal).unwrap();
    // A complete frame of the same length, for a different update.
    assert_ne!(unrelated, redo);
    assert_eq!(unrelated.len(), redo.len());
    std::fs::write(&path_journal, &unrelated).unwrap();
    assert!(Graph::open_read_only(&tmp.0).is_err());
    assert!(Graph::open(&tmp.0).is_err());
    assert_eq!(std::fs::metadata(&path).unwrap().len(), complete - 1);
    assert_eq!(std::fs::read(&path_journal).unwrap(), unrelated);
    std::fs::write(&path_journal, &redo).unwrap();
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn churn_folds_named_manifest_history_without_reusing_slots() {
    let tmp = TempDir::new();
    Graph::new().save(&tmp.0).unwrap();
    let mut graph = Graph::open(&tmp.0).unwrap();
    let path = tmp.0.join(NAMED_MANIFEST);
    let name: Term = NamedNode::new(format!("https://example.test/{}", "g".repeat(512)))
        .unwrap()
        .into();
    for i in 0..32 {
        commit(&mut graph, &[
            TxnOp::Drop(name.clone()),
            TxnOp::Insert { slot: Some(name.clone()), triple: triple(i) },
        ]);
        graph.clear_txn().unwrap();
        assert_eq!(graph.named().len(), 1);
        assert!(std::fs::metadata(&path).unwrap().len() < 6 * 1024);
        assert_eq!(std::fs::read_dir(tmp.0.join(NAMED_SUBDIR)).unwrap().count(), 1);
    }
    let current = read_named_manifest(&tmp.0).unwrap().unwrap();
    assert_eq!(current.next_slot, 32);
    assert_eq!(current.entries, [(31, name.clone())]);
    let final_state = state(&graph);
    graph.close().unwrap();
    let mut graph = Graph::open(&tmp.0).unwrap();
    assert_eq!(state(&graph), final_state);
    commit(&mut graph, &[TxnOp::Drop(name.clone()), TxnOp::Create(name.clone())]);
    graph.close().unwrap();
    let current = read_named_manifest(&tmp.0).unwrap().unwrap();
    assert_eq!(current.entries, [(32, name)]);
}

#[cfg(unix)]
#[test]
fn unwritable_manifest_can_be_replaced_on_checkpoint_and_repair() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new();
    let dir = &tmp.0;
    let (mut graph, mut model) = seed(dir);
    let path = dir.join(NAMED_MANIFEST);
    let mode = |bits| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(bits)).unwrap();
    let deny_write = || {
        mode(0o420); // Owner can read, only group can write.
        assert!(!path.metadata().unwrap().permissions().readonly());
        match std::fs::OpenOptions::new().write(true).open(&path) {
            Err(e) => {
                assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
                false
            }
            Ok(_) => {
                // Privileged test runners can bypass mode bits. Exercise the
                // same failure at the write open when that happens.
                let cut = path.clone();
                fault::deny_when(move |step, p| step == "manifest-open-write" && p == cut);
                true
            }
        }
    };

    commit(&mut graph, &resolve(&mut model, &[(0, 4, 1)]));
    graph.clear_txn().unwrap();
    // Exercise the injected fallback even when ordinary permissions allow append.
    mode(0o600);
    let cut = path.clone();
    fault::deny_when(move |step, p| step == "manifest-open-write" && p == cut);
    commit(&mut graph, &resolve(&mut model, &[(0, 5, 2)]));
    graph.clear_txn().unwrap();
    assert_eq!(fault::disarm(), 1);
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);

    commit(&mut graph, &resolve(&mut model, &[(0, 6, 3)]));
    let cut = path.clone();
    fault::fail_when(move |step, p| step == "sync-data" && p == cut);
    assert!(graph.clear_txn().is_err());
    assert_eq!(fault::disarm(), 1);
    drop(graph);
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(file.metadata().unwrap().len() - 1).unwrap();
    drop(file);
    let injected = deny_write();
    assert_eq!(state(&Graph::open(dir).unwrap()), expected(&model));
    assert_eq!(fault::disarm(), usize::from(injected));
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o420);
}

#[cfg(unix)]
#[test]
fn compact_child_logs_require_write_access_at_writable_open() {
    use std::io::ErrorKind::PermissionDenied;
    use std::os::unix::fs::PermissionsExt;

    for base in [ChildBase::Wal, ChildBase::Packed] {
        let tmp = TempDir::new();
        let dir = &tmp.0;
        Graph::new().save(dir).unwrap();
        let mut graph = Graph::open(dir).unwrap();
        commit(
            &mut graph,
            &[TxnOp::Insert {
                slot: Some(name(1)),
                triple: triple(0),
            }],
        );
        if base == ChildBase::Packed {
            graph.compact().unwrap();
        }
        let child = &mut graph.named[0].1;
        commit(
            child,
            &[TxnOp::Insert {
                slot: None,
                triple: triple(1),
            }],
        );
        let before = state(&graph);
        graph.close().unwrap();

        let child_dir = dir.join(NAMED_SUBDIR).join("0");
        assert_eq!(read_marker(&child_dir).unwrap().unwrap().base, base);
        let redo = std::fs::read(TxnJournal::path(dir)).unwrap();
        assert!(redo.is_empty());
        for path in [Wal::path(&child_dir), TxnJournal::path(&child_dir)] {
            let contents = std::fs::read(&path).unwrap();
            let mode = |bits| {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(bits)).unwrap();
            };
            mode(0o400);
            let cut = path.clone();
            fault::deny_when(move |step, p| step == "replay-log-open-write" && p == cut);
            assert_eq!(state(&Graph::open_read_only(dir).unwrap()), before);
            let result = Graph::open(dir);
            assert_eq!(
                fault::disarm(),
                1,
                "writable replay must open {path:?} for writing"
            );
            assert!(matches!(result, Err(e) if e.kind() == PermissionDenied), "{path:?}");
            if std::fs::OpenOptions::new().write(true).open(&path).is_err() {
                assert!(matches!(Graph::open(dir), Err(e) if e.kind() == PermissionDenied));
            }
            assert_eq!(std::fs::read(&path).unwrap(), contents);
            assert_eq!(std::fs::read(TxnJournal::path(dir)).unwrap(), redo);
            mode(0o600);
        }
        assert_eq!(state(&Graph::open(dir).unwrap()), before);
    }
}

#[cfg(unix)]
#[test]
fn missing_compact_child_logs_require_a_writable_directory() {
    use std::io::ErrorKind::PermissionDenied;
    use std::os::unix::fs::PermissionsExt;

    for base in [ChildBase::Wal, ChildBase::Packed] {
        let tmp = TempDir::new();
        let dir = &tmp.0;
        Graph::new().save(dir).unwrap();
        let mut graph = Graph::open(dir).unwrap();
        if base == ChildBase::Wal {
            commit(&mut graph, &[TxnOp::Create(name(1))]);
        } else {
            commit(
                &mut graph,
                &[TxnOp::Insert {
                    slot: Some(name(1)),
                    triple: triple(0),
                }],
            );
            graph.compact().unwrap();
        }
        let before = state(&graph);
        graph.close().unwrap();

        let child_dir = dir.join(NAMED_SUBDIR).join("0");
        assert_eq!(read_marker(&child_dir).unwrap().unwrap().base, base);
        let logs = [Wal::path(&child_dir), TxnJournal::path(&child_dir)];
        assert!(logs.iter().all(|path| !path.exists()));
        assert_eq!(state(&Graph::open(dir).unwrap()), before);
        assert!(logs.iter().all(|path| !path.exists()));

        for (absent, present) in [(&logs[0], &logs[1]), (&logs[1], &logs[0])] {
            std::fs::File::create(present).unwrap();
            let mode = |bits| {
                std::fs::set_permissions(&child_dir, std::fs::Permissions::from_mode(bits))
                    .unwrap();
            };
            mode(0o500);
            assert_eq!(state(&Graph::open_read_only(dir).unwrap()), before);
            let real_denial = match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(absent)
            {
                Ok(file) => {
                    drop(file);
                    std::fs::remove_file(absent).unwrap();
                    false
                }
                Err(e) if e.kind() == PermissionDenied => true,
                Err(e) => panic!("unexpected error probing {absent:?}: {e}"),
            };
            let path = absent.clone();
            fault::deny_when(move |step, p| step == "replay-log-create-probe" && p == path);
            let injected = Graph::open(dir);
            let fired = fault::disarm();
            let actual = real_denial.then(|| Graph::open(dir));
            mode(0o700);
            assert!(
                matches!(injected, Err(e) if e.kind() == PermissionDenied),
                "{base:?}: {absent:?}"
            );
            assert_eq!(fired, 1);
            if let Some(actual) = actual {
                assert!(matches!(actual, Err(e) if e.kind() == PermissionDenied));
            }
            assert!(!absent.exists());
            assert!(std::fs::read(present).unwrap().is_empty());
            assert!(std::fs::read(TxnJournal::path(dir)).unwrap().is_empty());
            std::fs::remove_file(present).unwrap();
        }

        let mut graph = Graph::open(dir).unwrap();
        assert!(logs.iter().all(|path| !path.exists()));
        commit(
            &mut graph,
            &[TxnOp::Insert {
                slot: Some(name(1)),
                triple: triple(1),
            }],
        );
        graph.close().unwrap();
        let mut after = before;
        after
            .get_mut(&name(1).to_string())
            .unwrap()
            .insert(triple(1).map(|term| term.to_string()).join(" "));
        assert_eq!(state(&Graph::open(dir).unwrap()), after);
    }
}

#[test]
fn clean_full_image_compacts_eligible_descendants() {
    let tmp = TempDir::new();
    let mut source = Graph::new();
    let root_triples: Vec<_> = (0..64).map(triple).collect();
    source.apply_delta_mem(&root_triples, &[]);
    let index = source.ensure_named(&name(1)).unwrap();
    let child = &mut source.named[index].1;
    let large = [
        name(10),
        name(100),
        oxrdf::Literal::new_simple_literal("x".repeat(10_000)).into(),
    ];
    child.apply_delta_mem(&[large], &[]);
    let index = child.ensure_named(&name(2)).unwrap();
    child.named[index].1.apply_delta_mem(&[triple(0)], &[]);
    source.save_compressed(&tmp.0).unwrap();

    let full = tmp.0.join(NAMED_SUBDIR).join("0");
    let nested = full.join(NAMED_SUBDIR).join("0");
    for dir in [&tmp.0, &full] {
        let manifest = std::fs::read(dir.join(NAMED_MANIFEST)).unwrap();
        assert_eq!(manifest[4..8], 2u32.to_le_bytes());
    }
    assert!(full.join("dict-meta.bin").is_file() && nested.join("dict-meta.bin").is_file());
    let original_perms: Vec<_> = [&tmp.0, &full]
        .into_iter()
        .flat_map(|dir| (0..6).map(move |i| dir.join(format!("perm{i}.bin"))))
        .map(|path| {
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                bytes.is_empty()
                    || bytes.starts_with(&compress::FILE_MAGIC)
                    || bytes.starts_with(&compress::FILE_MAGIC_V2)
            );
            (path, bytes)
        })
        .collect();
    let mut graph = Graph::open(&tmp.0).unwrap();
    assert!(!graph.tree_has_overlay() && !graph.tree_has_sparse_slots());
    let original_id = graph.named[0].1.named[0].1.id_of(&name(10)).unwrap();
    graph.decompress_indexes();
    graph.compact().unwrap();
    assert!(full.join("dict-meta.bin").is_file());
    assert_eq!(read_marker(&nested).unwrap().unwrap().base, ChildBase::Packed);
    assert!(!nested.join("dict-meta.bin").exists());
    for (path, before) in original_perms {
        assert!(std::fs::read(&path).unwrap() == before, "{path:?} was re-encoded");
    }

    graph.close().unwrap();
    let mut reopened = Graph::open(&tmp.0).unwrap();
    let child = &reopened.named[0].1;
    assert_eq!(state(&reopened), state(&source));
    assert_eq!(state(child), state(&source.named[0].1));
    assert_eq!(child.named[0].1.id_of(&name(10)), Some(original_id));
    fault::fail_when(|step, _| step == "create");
    reopened.compact().unwrap();
    assert_eq!(fault::disarm(), 0, "a second clean compaction should skip the swap");
}

#[test]
fn compaction_keeps_small_children_packed_with_stable_ids() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    commit(&mut graph, &resolve(&mut model, &[(0, 4, 2), (0, 4, 1), (0, 2, 3)]));
    // Keep an unused dictionary entry, a non-IRI object and a nested graph.
    let index = graph.named_graph_index(&name(4)).unwrap();
    let child = &mut graph.named[index].1;
    child.apply_delta(&[], &[triple(2)]).unwrap();
    let other = [name(11), name(102), Term::Literal(oxrdf::Literal::from(42))];
    child.apply_delta(std::slice::from_ref(&other), &[]).unwrap();
    child.ensure_named(&name(8)).unwrap();
    let dict_before: Vec<_> = (1..=child.dict.len() as Id).map(|id| child.dict.term(id)).collect();
    let before = state(&graph);

    graph.compact().unwrap();
    let named_dir = tmp.0.join(NAMED_SUBDIR);
    for slot in 0..4 {
        let path = named_dir.join(slot.to_string());
        assert_eq!(read_marker(&path).unwrap().unwrap().base, ChildBase::Packed);
        assert!(!path.join("dict-meta.bin").exists() && !path.join("wal.log").exists());
    }
    graph.compact().unwrap(); // A clean compaction should not create empty child logs.
    assert!(!named_dir.join("3/wal.log").exists());
    graph.close().unwrap();

    let readonly = Graph::open_read_only(&tmp.0).unwrap();
    assert_eq!(state(&readonly), before);
    drop(readonly);
    let mut graph = Graph::open(&tmp.0).unwrap();
    assert_eq!(state(&graph), before);
    let index = graph.named_graph_index(&name(4)).unwrap();
    let child = &mut graph.named[index].1;
    assert_eq!(dict_before, (1..=child.dict.len() as Id).map(|id| child.dict.term(id)).collect::<Vec<_>>());
    assert!(child.named_graph_index(&name(8)).is_some());
    commit(child, &[TxnOp::Insert { slot: None, triple: triple(4) }]);
    let after = state(&graph);
    graph.close().unwrap();
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), after);
}

#[test]
fn compaction_falls_back_for_large_children_and_fresh_saves_use_full_bases() {
    let tmp = TempDir::new();
    let (mut graph, _) = seed(&tmp.0);
    let large = [
        name(10),
        name(100),
        Term::Literal(oxrdf::Literal::new_simple_literal("large".repeat(2048))),
    ];
    graph.named[0].1.apply_delta(&[large], &[]).unwrap();
    graph.compact().unwrap();
    let named_dir = tmp.0.join(NAMED_SUBDIR);
    assert_eq!(read_marker(&named_dir.join("0")).unwrap().unwrap().base, ChildBase::Full);
    assert_eq!(read_marker(&named_dir.join("1")).unwrap().unwrap().base, ChildBase::Packed);
    let backup = TempDir::new();
    graph.save(&backup.0).unwrap();
    let copy_dir = backup.0.join(NAMED_SUBDIR);
    assert_eq!(read_marker(&copy_dir.join("1")).unwrap().unwrap().base, ChildBase::Full);
    assert_eq!(state(&Graph::open(&backup.0).unwrap()), state(&graph));
}

#[cfg(any(unix, windows))]
#[test]
fn append_does_not_change_a_hard_linked_manifest() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    commit(&mut graph, &resolve(&mut model, &[(0, 4, 1)]));
    graph.clear_txn().unwrap();
    let path = tmp.0.join(NAMED_MANIFEST);
    let copy = tmp.0.join("checkpoint-copy");
    let previous = std::fs::read(&path).unwrap();
    std::fs::hard_link(&path, &copy).unwrap();
    commit(&mut graph, &resolve(&mut model, &[(5, 4, 2)]));
    graph.close().unwrap();
    assert_eq!(std::fs::read(copy).unwrap(), previous);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn switching_between_parent_and_child_journals_preserves_order() {
    let tmp = TempDir::new();
    let (mut graph, _) = seed(&tmp.0);
    commit(
        &mut graph,
        &[TxnOp::Insert {
            slot: Some(name(1)),
            triple: triple(1),
        }],
    );
    commit(
        &mut graph.named[0].1,
        &[TxnOp::Delete {
            slot: None,
            triple: triple(1),
        }],
    );
    assert_eq!(TxnJournal::path(&tmp.0).metadata().unwrap().len(), 0);
    let snapshot = state(&graph);
    graph.poison_txn();
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), snapshot);
}

#[test]
fn base_rewrites_refuse_an_unmaterialized_frame() {
    let tmp = TempDir::new();
    let (mut graph, _) = seed(&tmp.0);
    graph
        .commit_txn_ops(&[TxnOp::Insert {
            slot: None,
            triple: triple(1),
        }])
        .unwrap();
    assert!(graph.compact().is_err());
    assert!(graph.vacuum().is_err());
    let copy = TempDir::new();
    assert!(graph.save(&copy.0).is_err());
    assert!(graph.restore_in_place(Graph::new()).is_err());
    assert!(
        !graph.is_frozen(),
        "a caller can still finish materializing the frame"
    );
    graph.poison_txn();
    drop(graph);
    let reopened = Graph::open(&tmp.0).unwrap();
    assert_eq!(reopened.len(), 2);
}

#[test]
fn refused_compaction_preserves_logs_through_drop() {
    let tmp = TempDir::new();
    let (mut graph, _) = seed(&tmp.0);
    commit(
        &mut graph,
        &[TxnOp::Insert {
            slot: None,
            triple: triple(1),
        }],
    );
    let expected = state(&graph);
    let journal = TxnJournal::path(&tmp.0);
    let retained = std::fs::read(&journal).unwrap();
    let staging = staging_path(&tmp.0, "compact-new");
    std::fs::create_dir(&staging).unwrap();
    std::fs::write(staging.join("foreign"), b"preserve").unwrap();
    assert!(graph.compact().is_err());
    assert!(!graph.is_frozen());
    assert_eq!(std::fs::read(&journal).unwrap(), retained);
    drop(graph);
    assert_eq!(std::fs::read(&journal).unwrap(), retained);
    std::fs::remove_dir_all(staging).unwrap();
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected);
}

#[test]
fn close_preserves_an_unmaterialized_frame() {
    let tmp = TempDir::new();
    let (mut graph, _) = seed(&tmp.0);
    graph
        .commit_txn_ops(&[TxnOp::Insert {
            slot: None,
            triple: triple(1),
        }])
        .unwrap();
    assert!(graph.close().is_err());
    assert_eq!(Graph::open(&tmp.0).unwrap().len(), 2);
}

#[test]
fn failed_journal_sync_preserves_whole_frames_by_fresh_publication() {
    let tmp = TempDir::new();
    let (mut graph, _) = seed(&tmp.0);
    crash::start(&tmp.0);
    commit(
        &mut graph,
        &[TxnOp::Insert {
            slot: None,
            triple: triple(1),
        }],
    );
    commit(
        &mut graph,
        &[TxnOp::Delete {
            slot: None,
            triple: triple(1),
        }],
    );
    let expected = state(&graph);
    let journal = TxnJournal::path(&tmp.0);
    let retained = std::fs::read(&journal).unwrap();
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let original = std::fs::File::open(&journal).unwrap();
    let cloned = original.try_clone().unwrap();
    let observed = events.clone();
    let failed = journal.clone();
    fault::fail_every(move |step, path| {
        observed
            .borrow_mut()
            .push((step.to_owned(), path.to_path_buf()));
        step == "sync-data" && path == failed
    });
    assert!(graph.clear_txn().is_err());
    assert_eq!(fault::disarm(), 1);
    assert!(graph.is_frozen());
    assert_eq!(std::fs::read(&journal).unwrap(), retained);
    assert_eq!(original.metadata().unwrap().len(), 0);
    assert_eq!(cloned.metadata().unwrap().len(), 0);
    assert_eq!(crash::synced_len(&journal), Some(retained.len()));
    let events = events.borrow();
    let synced = events
        .iter()
        .position(|(step, path)| step == "file-synced" && *path == journal)
        .unwrap();
    let renamed = events
        .iter()
        .position(|(step, path)| step == "rename" && *path == tmp.0.join("txn.log.tmp"))
        .unwrap();
    assert!(
        synced < renamed,
        "the full copy must be synced before publication"
    );
    #[cfg(not(windows))]
    assert!(events[renamed + 1..]
        .iter()
        .any(|(step, path)| step == "dir-synced" && *path == tmp.0));
    drop(graph);
    crash::crash(&tmp.0, 0);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected);
}

#[test]
fn replay_checkpoints_a_valid_empty_frame() {
    let tmp = TempDir::new();
    Graph::new().save(&tmp.0).unwrap();
    let mut frame = Vec::new();
    frame.extend_from_slice(&TxnJournal::TXN_MAGIC.to_le_bytes());
    frame.extend_from_slice(&0u32.to_le_bytes());
    frame.extend_from_slice(&0u32.to_le_bytes());
    frame.extend_from_slice(&Wal::checksum(&frame).to_le_bytes());
    frame.extend_from_slice(&Wal::COMMIT_MARKER.to_le_bytes());
    std::fs::write(TxnJournal::path(&tmp.0), frame).unwrap();
    let graph = Graph::open(&tmp.0).unwrap();
    assert_eq!(graph.len(), 0);
    assert_eq!(TxnJournal::path(&tmp.0).metadata().unwrap().len(), 0);
}

#[test]
fn queued_updates_share_one_sync_and_keep_wals_in_memory_until_commit() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    commit(
        &mut graph,
        &[TxnOp::Insert {
            slot: None,
            triple: triple(1),
        }],
    );
    graph.clear_txn().unwrap();
    model.get_mut(&0).unwrap().insert(1);
    crash::start(&tmp.0);
    let before: Vec<_> = (0..4)
        .map(|i| {
            let dir = if i == 0 {
                tmp.0.clone()
            } else {
                tmp.0.join(NAMED_SUBDIR).join((i - 1).to_string())
            };
            let path = Wal::path(&dir);
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect();
    graph.begin_group().unwrap();
    assert!(graph.begin_group().is_err());
    for i in 2..10 {
        let ops = resolve(&mut model, &[(0, 0, i), (0, 1, i), (0, 2, i)]);
        commit(&mut graph, &ops);
        assert_eq!(crash::syncs(), 0);
        assert_eq!(
            std::fs::metadata(TxnJournal::path(&tmp.0)).unwrap().len(),
            0
        );
        for (path, bytes) in &before {
            assert_eq!(
                &std::fs::read(path).unwrap(),
                bytes,
                "WAL escaped before journal sync"
            );
        }
    }
    graph.commit_group().unwrap();
    assert_eq!(crash::syncs(), 1);
    println!("sync-count: 8 queued multi-slot writes, 1 journal sync");
    crash::stop();
    graph.clear_txn().unwrap();
    graph.poison_txn();
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn failed_group_sync_freezes_without_writing_any_wal_bytes() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    let ops = resolve(&mut model, &[(0, 0, 1), (0, 1, 1)]);
    commit(&mut graph, &ops);
    graph.begin_group().unwrap();
    commit(
        &mut graph,
        &[TxnOp::Insert {
            slot: None,
            triple: triple(2),
        }],
    );
    let wal = Wal::path(&tmp.0);
    let before = std::fs::read(&wal).unwrap();
    let journal = TxnJournal::path(&tmp.0);
    fault::fail_every(move |step, path| step == "sync-data" && path == journal);
    assert!(graph.commit_group().is_err());
    assert!(graph.is_frozen());
    assert_eq!(std::fs::read(wal).unwrap(), before);
    assert!(graph.begin_group().is_err());
    assert!(graph.commit_group().is_err());
    assert!(graph.apply_delta(&[triple(3)], &[]).is_err());
    assert!(graph.clear_txn().is_err());
    drop(graph);
    assert_eq!(fault::disarm(), 1, "a failed sync must never be retried");
    // A complete failed-sync frame may survive; it is never materialized partially.
    model.get_mut(&0).unwrap().insert(2);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn crash_groups_recover_only_journaled_updates(
        groups in prop::collection::vec(prop::collection::vec(
            prop::collection::vec((0u8..6, 0u8..5, 0u8..6), 1..5), 1..8), 2..10),
        commit_last in any::<bool>(), persist in any::<u64>(),
    ) {
        let tmp = TempDir::new();
        let (mut graph, mut model) = seed(&tmp.0);
        crash::start(&tmp.0);
        for (i, frames) in groups.iter().enumerate() {
            graph.begin_group().unwrap();
            let mut next = model.clone();
            for actions in frames {
                let ops = resolve(&mut next, actions);
                commit(&mut graph, &ops);
            }
            if i + 1 < groups.len() || commit_last {
                graph.commit_group().unwrap();
                model = next;
            }
        }
        graph.poison_txn();
        drop(graph);
        crash::crash(&tmp.0, persist);
        prop_assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
    }
}

#[test]
fn group_wal_append_failure_recovers_the_entire_synced_group() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    graph.begin_group().unwrap();
    for i in 1..4 {
        let ops = resolve(&mut model, &[(0, 0, i), (0, 1, i), (5, 2, i)]);
        commit(&mut graph, &ops);
    }
    fault::fail_when(|step, _| step == "wal-appended");
    assert!(graph.commit_group().is_err());
    fault::disarm();
    assert!(graph.is_frozen());
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn default_replacement_cannot_discard_an_active_group() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    graph.begin_group().unwrap();
    let ops = resolve(&mut model, &[(0, 0, 1), (0, 1, 1)]);
    commit(&mut graph, &ops);
    assert!(graph.replace_default(Graph::new()).is_err());
    assert!(graph
        .rebuild_default(|_, _| panic!("rebuild entered an active group"))
        .is_err());
    assert_eq!(state(&graph), expected(&model));
    graph.commit_group().unwrap();
    graph.poison_txn();
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn torn_group_journal_keeps_only_complete_frames_and_never_writes_wals() {
    let _lock = io_fault::lock();
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    let before: Vec<_> = (0..4)
        .map(|i| {
            let dir = if i == 0 {
                tmp.0.clone()
            } else {
                tmp.0.join(NAMED_SUBDIR).join((i - 1).to_string())
            };
            let path = Wal::path(&dir);
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect();
    graph.begin_group().unwrap();
    for i in 1..3 {
        let ops = resolve(&mut model, &[(0, 0, i), (0, 1, i), (5, 2, i)]);
        commit(&mut graph, &ops);
    }
    let complete = model.clone();
    let ops = resolve(&mut model, &[(0, 0, 3), (0, 1, 3), (5, 2, 3)]);
    commit(&mut graph, &ops);
    io_fault::JOURNAL_DROP_TAIL.with(|tail| tail.set(1));
    assert!(graph.commit_group().is_err());
    assert!(graph.is_frozen());
    for (path, bytes) in before {
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
    assert!(graph.commit_group().is_err());
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&complete));
}

#[test]
fn grouped_first_entry_sync_failure_stays_pending_and_is_never_retried() {
    for step in ["log-file-synced", "log-opened"] {
        let tmp = TempDir::new();
        let (mut graph, mut model) = seed(&tmp.0);
        graph.begin_group().unwrap();
        let ops = resolve(&mut model, &[(0, 0, 1), (0, 1, 1)]);
        commit(&mut graph, &ops);
        let journal = TxnJournal::path(&tmp.0);
        fault::fail_every(move |event, path| event == step && path == journal);
        assert!(graph.commit_group().is_err());
        assert!(graph
            .txn
            .as_ref()
            .unwrap()
            .needs_entry_sync
            .load(std::sync::atomic::Ordering::Acquire));
        assert!(graph.is_frozen());
        assert!(graph.commit_group().is_err());
        drop(graph);
        assert_eq!(fault::disarm(), 1);
        assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
    }
}

#[test]
fn successful_groups_share_the_completed_entry_barrier() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    let entries = std::rc::Rc::new(std::cell::RefCell::new(BTreeMap::new()));
    let observed = entries.clone();
    fault::observe(move |step, path| {
        if step == "log-file-synced" {
            *observed.borrow_mut().entry(path.to_path_buf()).or_insert(0) += 1;
        }
    });
    for i in 1..3 {
        graph.begin_group().unwrap();
        let ops = resolve(&mut model, &[(0, 0, i), (0, 1, i)]);
        commit(&mut graph, &ops);
        graph.commit_group().unwrap();
        assert!(!graph
            .txn
            .as_ref()
            .unwrap()
            .needs_entry_sync
            .load(std::sync::atomic::Ordering::Acquire));
        graph.clear_txn().unwrap();
        assert!(!graph
            .wal
            .log()
            .unwrap()
            .needs_entry_sync
            .load(std::sync::atomic::Ordering::Acquire));
    }
    // Immediate appends share the barriers completed by groups and their checkpoints.
    let ops = resolve(&mut model, &[(0, 0, 3), (0, 1, 3)]);
    commit(&mut graph, &ops);
    graph.clear_txn().unwrap();
    graph.apply_delta(&[triple(4)], &[]).unwrap();
    model.get_mut(&0).unwrap().insert(4);
    let entries = entries.borrow();
    assert_eq!(entries.len(), 3);
    assert!(entries.values().all(|count| *count == 1));
    fault::disarm();
    graph.close().unwrap();
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn pending_frame_excludes_unrelated_writes_but_allows_its_ordered_prefix() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    let ops = resolve(&mut model, &[(0, 1, 1), (3, 2, 0), (4, 4, 0), (0, 0, 2)]);
    graph.commit_txn_ops(&ops).unwrap();
    let journal = TxnJournal::path(&tmp.0);
    let frame = std::fs::read(&journal).unwrap();
    let before = state(&graph);
    assert!(graph.apply_delta(&[triple(2)], &[]).is_err());
    assert!(graph.apply_delta_to_named(1, &[triple(1)], &[]).is_err());
    assert!(graph
        .apply_delta_to_named(0, &[triple(1), triple(2)], &[])
        .is_err());
    assert!(graph.ensure_named(&name(4)).is_err());
    assert!(graph.drop_named_durable(&name(1)).is_err());
    assert!(graph.drop_all_named_durable().is_err());
    assert!(graph.clear_named_durable(&name(3)).is_err());
    assert!(graph
        .apply_delta_nquads("<urn:a> <urn:p> <urn:b> <urn:g> .", "")
        .is_err());
    assert!(graph
        .commit_txn_ops_checked(&ops)
        .is_err_and(|(written, _)| !written));
    assert!(graph.commit_txn(&[]).is_err());
    assert!(graph.named[0].1.finish_txn().is_err());
    assert!(graph.named[1].1.clear_txn().is_err());
    assert!(graph
        .rebuild_default(|_, _| panic!("entered rebuild"))
        .is_err());
    assert_eq!(state(&graph), before);
    assert_eq!(std::fs::read(&journal).unwrap(), frame);

    graph.apply_delta_to_named(0, &[triple(1)], &[]).unwrap();
    graph.drop_named_durable(&name(2)).unwrap();
    graph.ensure_named(&name(4)).unwrap();
    graph.finish_txn().unwrap();
    assert_eq!(state(&graph), expected(&model));
    graph.apply_delta(&[], &[triple(2)]).unwrap();
    model.get_mut(&0).unwrap().remove(&2);
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn nested_journal_excludes_ancestors_and_survivors_after_rewrites() {
    let tmp = TempDir::new();
    let (mut root, _) = seed(&tmp.0);
    let child = &mut root.named[0].1;
    child
        .apply_delta_nquads("<urn:a> <urn:p> <urn:b> <urn:g> .", "")
        .unwrap();
    child.compact().unwrap();
    child.vacuum().unwrap();
    root.drop_named_durable(&name(2)).unwrap();
    let grandchild = &mut root.named[0].1.named[0].1;
    grandchild.commit_txn(&[(true, None, triple(9))]).unwrap();
    let journal = TxnJournal::path(&grandchild.persist_dir().unwrap());
    let frame = std::fs::read(&journal).unwrap();
    assert!(root.apply_delta(&[triple(1)], &[]).is_err());
    assert!(root.apply_delta_to_named(1, &[triple(2)], &[]).is_err());
    assert!(root.drop_named_durable(&name(1)).is_err());
    assert!(root.compact().is_err());
    assert!(root.vacuum().is_err());
    assert!(root.clear_txn().is_err());
    assert!(root.commit_txn(&[(true, None, triple(1))]).is_err());
    let other = TempDir::new();
    let (dest, _) = seed(&other.0);
    let original = state(&dest);
    drop(dest);
    assert!(Graph::restore_into_durable(&other.0, root).is_err());
    assert_eq!(state(&Graph::open(&other.0).unwrap()), original);
    assert!(Graph::restore_into_durable(&tmp.0, Graph::new()).is_err());
    assert_eq!(std::fs::read(&journal).unwrap(), frame);
    for _ in 0..2 {
        let root = Graph::open(&tmp.0).unwrap();
        assert_eq!(root.named[0].1.named[0].1.len(), 2);
        assert_eq!(root.named[1].1.len(), 1);
    }
}

#[test]
fn only_the_group_owner_can_append_or_release_the_barrier() {
    let tmp = TempDir::new();
    let (mut root, mut model) = seed(&tmp.0);
    root.begin_group().unwrap();
    let child = &mut root.named[0].1;
    assert!(child
        .tree
        .check_group_owner(child.txn.as_ref().unwrap())
        .is_err());
    assert!(child
        .commit_txn_checked(&[(true, None, triple(9))])
        .is_err_and(|(written, _)| !written));
    assert!(child.commit_group().is_err());
    let before = state(&root);
    let ops = resolve(&mut model, &[(0, 1, 2), (3, 2, 0)]);
    root.commit_txn_ops_owned_checked(ops).unwrap();
    assert!(root.clear_txn().is_err());
    assert_eq!(state(&root), before);
    assert!(root.commit_group().is_err());
    root.finish_txn().unwrap();
    assert!(root.named[1].1.commit_group().is_err());
    root.commit_group().unwrap();
    drop(root);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn failed_graph_removal_keeps_the_frame_and_freezes_every_survivor() {
    let tmp = TempDir::new();
    let (mut root, mut model) = seed(&tmp.0);
    let ops = resolve(&mut model, &[(0, 0, 2), (3, 2, 0), (4, 4, 0), (0, 1, 3)]);
    root.commit_txn_ops_owned_checked(ops).unwrap();
    let journal = TxnJournal::path(&tmp.0);
    let frame = std::fs::read(&journal).unwrap();
    let obstruction = tmp.0.join(format!("{NAMED_MANIFEST}.tmp"));
    std::fs::create_dir(&obstruction).unwrap();
    assert!(root.finish_txn().is_err());
    std::fs::remove_dir(obstruction).unwrap();
    assert!(root.is_frozen());
    assert!(root.clear_txn().is_err());
    assert!(root.apply_delta_to_named(0, &[triple(4)], &[]).is_err());
    for (_, child) in &mut root.named {
        assert!(child.is_frozen());
        assert!(child.compact().is_err());
        assert!(child.vacuum().is_err());
        assert!(child.apply_delta(&[triple(4)], &[]).is_err());
    }
    let other = TempDir::new();
    assert!(Graph::restore_into_durable(&other.0, root).is_err());
    assert_eq!(std::fs::read(&journal).unwrap(), frame);
    for _ in 0..2 {
        assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
    }
}

#[test]
fn pending_frames_cannot_seed_or_save_a_partial_image() {
    let tmp = TempDir::new();
    let (seed, mut model) = seed(&tmp.0);
    drop(seed);
    let mut root = backing::with_threshold(0, || Graph::open(&tmp.0)).unwrap();
    let snapshot = root.fork();
    let before = expected(&model);
    let ops = resolve(&mut model, &[(0, 0, 2), (3, 1, 0)]);
    root.commit_txn_ops_owned_checked(ops).unwrap();
    root.apply_delta(&[triple(2)], &[]).unwrap();
    let other = TempDir::new();
    let dest = other.0.join("copy");
    assert!(root.save(&tmp.0).is_err());
    assert!(root.save_compressed(&tmp.0).is_err());
    assert!(root.save(&dest).is_err());
    assert!(root.save_compressed(&dest).is_err());
    assert!(!dest.exists());
    assert!(Graph::open_or_create(&dest, &root).is_err());
    assert!(!dest.join("perm0.bin").exists());
    root.finish_txn().unwrap();
    root.compact().unwrap();
    assert_eq!(state(&snapshot), before);
    drop(snapshot);
    drop(root);
    let reader = Graph::open_read_only(&tmp.0).unwrap();
    assert_eq!(state(&reader), expected(&model));
    reader.close().unwrap();
}

#[test]
fn rebuilt_memory_default_cannot_commit_for_durable_children() {
    let tmp = TempDir::new();
    let (mut root, model) = seed(&tmp.0);
    root.rebuild_default(|_, _| ()).unwrap();
    assert!(root.persist_dir().is_none());
    assert!(root.is_directory_backed());
    assert!(root
        .commit_txn_checked(&[(true, slot(1), triple(1))])
        .is_err_and(|(written, _)| !written));
    root.named[0]
        .1
        .commit_txn(&[(true, None, triple(2))])
        .unwrap();
    assert!(root.apply_delta(&[triple(3)], &[]).is_err());
    assert!(root.apply_delta_to_named(1, &[triple(4)], &[]).is_err());
    assert_eq!(state(&root), expected(&model));
    root.named[0].1.finish_txn().unwrap();
    drop(root);
    assert_eq!(Graph::open(&tmp.0).unwrap().named[0].1.len(), 2);
}

#[test]
fn retained_layout_frames_preserve_order_on_both_sides_of_publication() {
    for duplicate in [false, true] {
        for published in [false, true] {
            let tmp = TempDir::new();
            let mut seed = Graph::new();
            for i in 0..=u8::from(duplicate) {
                let mut child = Graph::new();
                child.apply_delta(&[triple(i)], &[]).unwrap();
                seed.add_named(name(1), child).unwrap();
            }
            seed.save(&tmp.0).unwrap();
            let mut graph = Graph::open(&tmp.0).unwrap();
            if duplicate {
                // Exercise the append path as well as full manifest replacement.
                commit(&mut graph, &[TxnOp::Create(name(9)), TxnOp::Drop(name(9))]);
                graph.clear_txn().unwrap();
            }
            // A preceding data-only frame must not be reapplied to a survivor.
            commit(
                &mut graph,
                &[TxnOp::Insert {
                    slot: slot(1),
                    triple: triple(7),
                }],
            );
            commit(&mut graph, &[TxnOp::Drop(name(1))]);
            commit(
                &mut graph,
                &[TxnOp::Insert {
                    slot: slot(1),
                    triple: triple(2),
                }],
            );
            if !duplicate {
                commit(&mut graph, &[TxnOp::Create(name(2))]);
            }
            let check = |graph: &Graph| {
                let inventory: Vec<_> = graph
                    .named()
                    .iter()
                    .map(|(n, child)| {
                        let mut rows: Vec<_> = child
                            .iter_ids()
                            .map(|ids| ids.map(|id| child.dict().term(id).to_string()))
                            .collect();
                        rows.sort();
                        (n.clone(), rows)
                    })
                    .collect();
                let rows = if duplicate { vec![1, 2] } else { vec![2] };
                let expected = rows
                    .into_iter()
                    .map(|i| triple(i).map(|t| t.to_string()))
                    .collect();
                let mut ordered = vec![(name(1), expected)];
                if !duplicate {
                    ordered.push((name(2), vec![]));
                }
                assert_eq!(inventory, ordered);
            };
            check(&graph);
            let path = TxnJournal::path(&tmp.0);
            let retained = std::fs::read(&path).unwrap();
            assert!(!retained.is_empty());
            if published {
                graph.clear_txn().unwrap();
                std::fs::write(&path, &retained).unwrap();
            }
            graph.poison_txn();
            drop(graph);
            check(&Graph::open_read_only(&tmp.0).unwrap());
            assert_eq!(std::fs::read(&path).unwrap(), retained);
            check(&Graph::open(&tmp.0).unwrap());
            assert!(std::fs::read(&path).unwrap().is_empty());
            check(&Graph::open(&tmp.0).unwrap());
        }
    }
}

#[test]
fn journal_reuses_its_last_unpublished_slot_and_refuses_exhaustion_before_commit() {
    let tmp = TempDir::new();
    let mut seed = Graph::new();
    seed.add_named(name(1), Graph::new()).unwrap();
    seed.save(&tmp.0).unwrap();
    let last = u32::MAX - 1;
    write_named_manifest(&tmp.0, &[(0, name(1))], last).unwrap();
    let mut graph = Graph::open(&tmp.0).unwrap();
    let replace = [
        TxnOp::Drop(name(1)),
        TxnOp::Insert {
            slot: slot(1),
            triple: triple(2),
        },
    ];
    // An occupied, undeclared slot cannot be claimed by this transaction.
    let path = tmp.0.join(NAMED_SUBDIR).join(last.to_string());
    std::fs::create_dir(&path).unwrap();
    let (written, _) = graph.commit_txn_ops_checked(&replace).unwrap_err();
    assert!(!written && path.is_dir() && !graph.is_frozen());
    assert!(std::fs::read(TxnJournal::path(&tmp.0)).unwrap().is_empty());
    std::fs::remove_dir(&path).unwrap();
    commit(&mut graph, &replace);
    assert!(path.is_dir());
    let expected = expected(&Model::from([
        (0, BTreeSet::new()),
        (1, BTreeSet::from([2])),
    ]));
    assert_eq!(state(&graph), expected);
    graph.poison_txn();
    drop(graph);
    assert_eq!(state(&Graph::open_read_only(&tmp.0).unwrap()), expected);
    // Interrupt recovery after it has reclaimed and populated the reservation.
    let wal = Wal::path(&path);
    fault::fail_when(move |step, p| step == "sync-data" && p == wal);
    assert!(Graph::open(&tmp.0).is_err());
    assert_eq!(fault::disarm(), 1);
    assert_eq!(state(&Graph::open_read_only(&tmp.0).unwrap()), expected);
    let mut recovered = Graph::open(&tmp.0).unwrap();
    assert_eq!(state(&recovered), expected);
    let manifest = read_named_manifest(&tmp.0).unwrap().unwrap();
    assert_eq!(manifest.entries, [(last, name(1))]);
    assert_eq!(manifest.next_slot, u32::MAX);
    let (written, error) = recovered.commit_txn_ops_checked(&replace).unwrap_err();
    assert!(!written && error.contains("slot"), "{error}");
    assert!(std::fs::read(TxnJournal::path(&tmp.0)).unwrap().is_empty());
    assert_eq!(state(&recovered), expected);
    assert!(!recovered.is_frozen());
}

#[test]
fn saving_over_uncheckpointed_wal_data_preserves_the_destination() {
    for compressed in [false, true] {
        for named in [false, true] {
            let tmp = TempDir::new();
            let (mut graph, _) = seed(&tmp.0);
            commit(
                &mut graph,
                &[TxnOp::Insert {
                    slot: named.then(|| name(1)),
                    triple: triple(1),
                }],
            );
            let original = state(&graph);
            graph.close().unwrap();
            let dir = if named {
                tmp.0.join("named/0")
            } else {
                tmp.0.clone()
            };
            let wal = std::fs::read(Wal::path(&dir)).unwrap();
            assert!(!wal.is_empty());
            assert!(std::fs::read(TxnJournal::path(&tmp.0)).unwrap().is_empty());
            let mut replacement = Graph::new();
            replacement.apply_delta(&[triple(3)], &[]).unwrap();
            let result = if compressed {
                replacement.save_compressed(&tmp.0)
            } else {
                replacement.save(&tmp.0)
            };
            assert!(result.unwrap_err().to_string().contains("wal.log"));
            assert!(Graph::build_external(&b""[..], "nt", &tmp.0, 1)
                .unwrap_err()
                .contains("wal.log"));
            assert_eq!(std::fs::read(Wal::path(&dir)).unwrap(), wal);
            assert_eq!(state(&Graph::open(&tmp.0).unwrap()), original);
            let expected = state(&replacement);
            let restored = Graph::restore_into_durable(&tmp.0, replacement).unwrap();
            assert_eq!(state(&restored), expected);
        }
    }
}
