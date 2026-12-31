//! Retained-journal durability and independent per-file crash prefixes.

use super::*;
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) struct TempDir(pub(super) PathBuf);
impl TempDir {
    pub(super) fn new() -> Self {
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
pub(super) fn name(i: u8) -> Term {
    NamedNode::new(format!("http://example/g{i}"))
        .unwrap()
        .into()
}
pub(super) fn triple(i: u8) -> [Term; 3] {
    [name(i + 10), name(100), name(101)]
}
fn slot(i: u8) -> Option<Term> {
    (i != 0).then(|| name(i))
}
type Model = BTreeMap<u8, BTreeSet<u8>>;
thread_local! {
    /// Whether [`seed`] leaves the named graphs unopened, as a store's open does.
    static LAZY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// Runs each test again on a store whose named graphs open on first use.
macro_rules! also_with_unopened_slots {
    ($($test:ident),* $(,)?) => {
        mod with_unopened_slots {
            $(#[test]
            fn $test() {
                super::LAZY.set(true);
                super::$test();
            })*
        }
    };
}
fn seed(dir: &Path) -> (Graph, Model) {
    let mut graph = Graph::new();
    let mut model = Model::new();
    for i in 0..4 {
        let op = TxnOp::Insert {
            slot: slot(i),
            triple: triple(0),
        };
        graph.redo_txn_op(op).unwrap();
        model.insert(i, BTreeSet::from([0]));
    }
    graph.save(dir).unwrap();
    let graph = if LAZY.get() {
        Graph::open(dir)
    } else {
        Graph::open_with_slots(dir)
    };
    (graph.unwrap(), model)
}
/// A log's bytes. An unopened slot may not have one yet, which reads as empty.
fn wal_bytes(path: &Path) -> Vec<u8> {
    match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => panic!("{}: {e}", path.display()),
    }
}
pub(super) fn state(graph: &Graph) -> BTreeMap<String, BTreeSet<String>> {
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
pub(super) fn commit(graph: &mut Graph, ops: &[TxnOp]) {
    graph.commit_txn_ops(ops).unwrap();
    for op in ops {
        graph.redo_txn_op(op.clone()).unwrap();
    }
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
                let count = if mode == 1 { cut % (ops.len() + 1) } else { ops.len() };
                for op in &ops[..count] { graph.redo_txn_op(op.clone()).unwrap(); }
                if mode >= 2 {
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
    // frame remains. Recovery must discard the ahead WAL when replaying DROP,
    // then reconstruct the new incarnation from the following CREATE/INSERT.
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
    let unrelated = TxnJournal::new(&tmp.0, true)
        .frame(&[TxnOp::Insert { slot: Some(name(6)), triple: triple(2) }])
        .unwrap();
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
            let result = Graph::open_with_slots(dir);
            assert_eq!(
                fault::disarm(),
                1,
                "writable replay must open {path:?} for writing"
            );
            assert!(matches!(result, Err(e) if e.kind() == PermissionDenied), "{path:?}");
            if std::fs::OpenOptions::new().write(true).open(&path).is_err() {
                assert!(
                    matches!(Graph::open_with_slots(dir), Err(e) if e.kind() == PermissionDenied)
                );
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
            let injected = Graph::open_with_slots(dir);
            let fired = fault::disarm();
            let actual = real_denial.then(|| Graph::open_with_slots(dir));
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
            let bytes = wal_bytes(&path);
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
            assert_eq!(&wal_bytes(path), bytes, "WAL escaped before journal sync");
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
            let bytes = wal_bytes(&path);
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
        assert_eq!(wal_bytes(&path), bytes);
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

also_with_unopened_slots! {
    crash_prefixes_recover_whole_updates,
    one_sync_per_materialized_update,
    direct_writes_sync_without_a_journal_frame,
    checkpoint_triggers_and_direct_write_ordering,
    checkpoint_sync_failures_freeze_without_retry_and_recover,
    replay_drop_create_over_a_later_slot_wal,
    checkpoints_append_layout_changes_and_reopen_wal_only_slots,
    replay_recovers_before_during_and_after_manifest_append,
    older_manifest_damage_is_rejected_even_with_redo,
    manifest_append_repair_requires_the_recorded_redo_range,
    compaction_keeps_small_children_packed_with_stable_ids,
    compaction_falls_back_for_large_children_and_fresh_saves_use_full_bases,
    append_does_not_change_a_hard_linked_manifest,
    switching_between_parent_and_child_journals_preserves_order,
    base_rewrites_refuse_an_unmaterialized_frame,
    refused_compaction_preserves_logs_through_drop,
    close_preserves_an_unmaterialized_frame,
    failed_journal_sync_preserves_whole_frames_by_fresh_publication,
    queued_updates_share_one_sync_and_keep_wals_in_memory_until_commit,
    failed_group_sync_freezes_without_writing_any_wal_bytes,
    crash_groups_recover_only_journaled_updates,
    group_wal_append_failure_recovers_the_entire_synced_group,
    default_replacement_cannot_discard_an_active_group,
    torn_group_journal_keeps_only_complete_frames_and_never_writes_wals,
    grouped_first_entry_sync_failure_stays_pending_and_is_never_retried,
    successful_groups_share_the_completed_entry_barrier,
    an_unfinished_frame_refuses_the_next_commit,
    frames_that_create_graphs_stop_short_of_the_last_slot,
    replacing_a_closed_store_drops_its_old_wal,
}

/// Every named graph with its triples, in no particular order.
fn inventory(graph: &Graph) -> Vec<(String, Vec<String>)> {
    let rows = |g: &Graph| {
        let mut rows: Vec<_> = g
            .iter_ids()
            .map(|ids| ids.map(|id| g.dict.term(id).to_string()).join(" "))
            .collect();
        rows.sort();
        rows
    };
    let mut all: Vec<_> = graph
        .named()
        .iter()
        .map(|(name, child)| (name.to_string(), rows(child)))
        .collect();
    all.push((String::new(), rows(graph)));
    all.sort();
    all
}

/// A store in `dir` for the frames below.
fn multi_operation_store(dir: &Path) {
    let mut seed = Graph::new();
    for (name_id, value) in [(1, 0), (2, 0), (3, 0)] {
        let mut child = Graph::new();
        child.apply_delta(&[triple(value)], &[]).unwrap();
        seed.add_named(name(name_id), child).unwrap();
    }
    seed.save(dir).unwrap();
}

/// A frame that is still in the journal when the request below commits.
fn earlier_frame() -> [TxnOp; 2] {
    [1, 4].map(|i| TxnOp::Insert { slot: slot(i), triple: triple(1) })
}

/// A request that empties a graph, replaces another, removes and creates others,
/// and ends with writes to graphs its earlier operations created.
fn multi_operation_request() -> Vec<TxnOp> {
    let insert = |i, value| TxnOp::Insert { slot: slot(i), triple: triple(value) };
    vec![
        insert(0, 2),
        TxnOp::Delete { slot: slot(2), triple: triple(0) },
        TxnOp::Drop(name(1)),
        TxnOp::Create(name(1)),
        TxnOp::Drop(name(3)),
        TxnOp::Create(name(5)),
        insert(6, 1),
        TxnOp::Drop(name(6)),
        insert(1, 7),
        insert(4, 7),
    ]
}

/// Stops the process at every storage step of a multi-operation request and its checkpoint,
/// losing or keeping the unsynced log tails, and then at every step of a recovery.
#[test]
fn multi_operation_request_is_atomic_at_every_storage_step() {
    struct Outcome {
        committed: bool,
        recovered: Vec<(String, Vec<String>)>,
        // Whether the request, and the recovery stopped after it, ran without a stop.
        ran: (bool, bool),
    }
    fn stop_after(mut steps: usize) {
        fault::crash_at(move |_, _| {
            let stop = steps == 0;
            steps = steps.saturating_sub(1);
            stop
        });
    }
    fn stopped(base: &Path, step: usize, recovery: Option<usize>, tails: u64) -> Outcome {
        let label = format!("step {step}, recovery {recovery:?}, tails {tails}");
        let tmp = TempDir::new();
        let dir = tmp.0.join("store");
        tests::copy_tree(base, &dir).unwrap();
        let mut graph = Graph::open(&dir).unwrap();
        commit(&mut graph, &earlier_frame());
        let request = multi_operation_request();
        crash::start(&dir);
        stop_after(step);
        let committed = graph.commit_txn_ops(&request).is_ok();
        if committed {
            let _ = (|| {
                for op in request {
                    graph.redo_txn_op(op)?;
                }
                graph.finish_txn()?;
                graph.clear_txn()
            })();
        }
        let completed = fault::disarm() == 0;
        graph.poison_txn();
        drop(graph);
        crash::crash(&dir, tails);
        let mut recovered = true;
        if let Some(steps) = recovery {
            crash::start(&dir);
            stop_after(steps);
            if let Ok(mut graph) = Graph::open(&dir) {
                graph.poison_txn();
            }
            recovered = fault::disarm() == 0;
            crash::crash(&dir, tails);
        }
        // An interrupted removal needs a writable open first. Otherwise both opens agree.
        let reader = Graph::open_read_only(&dir).ok().map(|g| inventory(&g));
        let state = inventory(&Graph::open(&dir).unwrap());
        assert!(reader.is_none_or(|r| r == state), "read-only open: {label}");
        if recovery.is_some() {
            assert_eq!(inventory(&Graph::open(&dir).unwrap()), state, "second open: {label}");
        }
        Outcome { committed, recovered: state, ran: (completed, recovered) }
    }

    let tmp = TempDir::new();
    let base = tmp.0.join("base");
    multi_operation_store(&base);
    let before = {
        let dir = tmp.0.join("before");
        tests::copy_tree(&base, &dir).unwrap();
        let mut graph = Graph::open(&dir).unwrap();
        commit(&mut graph, &earlier_frame());
        inventory(&graph)
    };
    let after = stopped(&base, usize::MAX, None, 1).recovered;
    let rows = |i: u8, values: &[u8]| {
        let rows = values.iter().map(|v| triple(*v).map(|t| t.to_string()).join(" "));
        (slot(i).map_or(String::new(), |n| n.to_string()), rows.collect::<Vec<_>>())
    };
    let expected = [
        rows(0, &[2]),
        rows(1, &[7]),
        rows(2, &[]),
        rows(4, &[1, 7]),
        rows(5, &[]),
    ];
    assert_eq!(after, expected);
    assert_ne!(before, after);

    let check = |outcome: &Outcome, label: &str| {
        if outcome.committed {
            assert_eq!(outcome.recovered, after, "acknowledged: {label}");
        } else {
            let whole = outcome.recovered == before || outcome.recovered == after;
            assert!(whole, "partial, {label}: {:?}", outcome.recovered);
        }
    };
    let mut committed_from = None;
    // Whether the unsynced frame was lost and kept, across the tail patterns.
    let mut unsynced = (false, false);
    let mut step = 0;
    loop {
        let mut done = false;
        for tails in 1..=6 {
            let outcome = stopped(&base, step, None, tails);
            check(&outcome, &format!("step {step}, tails {tails}"));
            if outcome.committed {
                committed_from.get_or_insert(step);
            } else {
                unsynced.0 |= outcome.recovered == before;
                unsynced.1 |= outcome.recovered == after;
            }
            done = outcome.ran.0;
            // Only an unsynced frame needs the further patterns.
            if outcome.committed && tails == 2 {
                break;
            }
        }
        if done {
            break;
        }
        step += 1;
    }
    assert_eq!(unsynced, (true, true), "the tail patterns lose and keep the frame");
    // Recover from the frame alone, from a partial checkpoint, and from a complete one
    // whose journal is still there.
    let first = committed_from.expect("the request commits");
    assert!(first > 0 && first + 2 < step, "{first} of {step}");
    for step in [first, (first + step) / 2, step - 1] {
        for stop in 0.. {
            let outcome = stopped(&base, step, Some(stop), 2);
            check(&outcome, &format!("step {step}, recovery stop {stop}"));
            if outcome.ran.1 {
                break;
            }
        }
    }
}

#[test]
fn an_unfinished_frame_refuses_the_next_commit() {
    let tmp = TempDir::new();
    let (mut graph, mut model) = seed(&tmp.0);
    let ops = resolve(&mut model, &[(0, 1, 1), (3, 2, 0), (4, 4, 0)]);
    graph.commit_txn_ops(&ops).unwrap();
    let journal = std::fs::read(TxnJournal::path(&tmp.0)).unwrap();
    assert!(graph.check_writable().is_err());
    assert!(graph.named[2].1.check_writable().is_err());
    for ops in [&ops[..], &[]] {
        assert!(!graph.commit_txn_ops_checked(ops).unwrap_err().0);
    }
    assert_eq!(std::fs::read(TxnJournal::path(&tmp.0)).unwrap(), journal);
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn frames_that_create_graphs_stop_short_of_the_last_slot() {
    let tmp = TempDir::new();
    let (graph, mut model) = seed(&tmp.0);
    graph.close().unwrap();
    let entries = read_named_manifest(&tmp.0).unwrap().unwrap().entries;
    write_named_manifest(&tmp.0, &entries, u32::MAX - SLOT_HEADROOM).unwrap();
    let mut graph = Graph::open(&tmp.0).unwrap();
    let before = state(&graph);
    let insert = |i| TxnOp::Insert { slot: slot(i), triple: triple(3) };
    for ops in [
        vec![insert(0), TxnOp::Create(name(5))],
        vec![insert(0), insert(5)],
        vec![TxnOp::Drop(name(1)), insert(1)],
    ] {
        let (written, message) = graph.commit_txn_ops_checked(&ops).unwrap_err();
        assert!(!written && message.contains("slot"), "{message}");
    }
    assert_eq!(state(&graph), before);
    assert_eq!(TxnJournal::path(&tmp.0).metadata().unwrap().len(), 0);
    // A frame that allocates nothing still commits.
    commit(&mut graph, &resolve(&mut model, &[(0, 1, 3), (3, 2, 0)]));
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
}

#[test]
fn replacing_a_closed_store_drops_its_old_wal() {
    type Write = fn(&Graph, &Path);
    let writes: [Write; 3] = [
        |g, dir| g.save(dir).unwrap(),
        |g, dir| g.save_compressed(dir).unwrap(),
        |_, dir| {
            let text = triple(9).map(|t| t.to_string()).join(" ") + " .\n";
            Graph::build_external(text.as_bytes(), "nt", dir, 16).unwrap();
        },
    ];
    for write in writes {
        let tmp = TempDir::new();
        let (mut graph, mut model) = seed(&tmp.0);
        commit(&mut graph, &resolve(&mut model, &[(0, 0, 1), (0, 1, 1)]));
        graph.close().unwrap();
        assert_ne!(Wal::path(&tmp.0).metadata().unwrap().len(), 0);
        let mut replacement = Graph::new();
        replacement.apply_delta(&[triple(9)], &[]).unwrap();
        write(&replacement, &tmp.0);
        let reopened = Graph::open(&tmp.0).unwrap();
        assert_eq!(state(&reopened)[""], state(&replacement)[""]);
    }
}

#[test]
fn unshipped_store_bytes() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("index");
    let mut seed = Graph::new();
    seed.apply_delta(&[triple(0)], &[]).unwrap();
    let mut graph = Graph::open_or_create(&dir, &seed).unwrap();
    commit(
        &mut graph,
        &[TxnOp::Insert {
            slot: None,
            triple: triple(1),
        }],
    );
    graph.begin_group().unwrap();
    commit(
        &mut graph,
        &[TxnOp::Delete {
            slot: None,
            triple: triple(0),
        }],
    );
    graph.commit_group().unwrap();
    // Captured before log shipping. Compare the actual files, including both journal
    // paths, without re-encoding the expected records through the code under test.
    let expected = [
        (
            "dict-hash.bin",
            "ceee1b3d82c1bbd26b82d045c16b59e9d2af4fa251a324ed",
        ),
        ("dict-hid.bin", "030000000100000002000000"),
        (
            "dict-meta.bin",
            concat!(
                "444d56310200000000000080010000000f000000687474703a2f2f6578616d706c652f0000000003",
                "00000000000000",
            ),
        ),
        (
            "dict-offs.bin",
            "00000000000000000c000000000000001900000000000000",
        ),
        (
            "dict-terms.bin",
            "0000000000030000006731300000000000040000006731303000000000000400000067313031",
        ),
        (
            "numerics-v3.bin",
            "5350514e554d3361000000000000f87f000000000000f87f000000000000f87f",
        ),
        ("perm0.bin", "010000000200000003000000"),
        ("perm1.bin", "010000000300000002000000"),
        ("perm2.bin", "020000000100000003000000"),
        ("perm3.bin", "020000000300000001000000"),
        ("perm4.bin", "030000000100000002000000"),
        ("perm5.bin", "030000000200000001000000"),
        ("predstats.bin", "0000000000000000"),
        (
            "temporals-v4.bin",
            "000000000000f87f000000000000f87f000000000000f87f000000",
        ),
        (
            "txn.log",
            concat!(
                "5754583201000000490000000002430000003c687474703a2f2f6578616d706c652f6731313e203c",
                "687474703a2f2f6578616d706c652f673130303e203c687474703a2f2f6578616d706c652f673130",
                "313e202e0aa8fd591ba4242e92444f4e455754583201000000490000000102430000003c68747470",
                "3a2f2f6578616d706c652f6731303e203c687474703a2f2f6578616d706c652f673130303e203c68",
                "7474703a2f2f6578616d706c652f673130313e202e0ad0810386305e4cf2444f4e45",
            ),
        ),
        (
            "wal.log",
            concat!(
                "57424131010000004800000000430000003c687474703a2f2f6578616d706c652f6731313e203c68",
                "7474703a2f2f6578616d706c652f673130303e203c687474703a2f2f6578616d706c652f67313031",
                "3e202e0a21b9ab32016d296c444f4e4557424131010000004800000001430000003c687474703a2f",
                "2f6578616d706c652f6731303e203c687474703a2f2f6578616d706c652f673130303e203c687474",
                "703a2f2f6578616d706c652f673130313e202e0a437599b13c9e2c6d444f4e45",
            ),
        ),
    ];
    for (file, expected) in expected {
        let actual = std::fs::read(dir.join(file)).unwrap();
        if cfg!(feature = "compact-index")
            && matches!(file, "perm1.bin" | "perm2.bin" | "perm5.bin")
        {
            assert!(actual.is_empty(), "{file}");
        } else {
            assert_eq!(hex::encode(&actual), expected, "{file}");
        }
    }
    assert!(!tmp.0.join("ship").exists());
}

#[cfg(not(feature = "log-shipping"))]
#[test]
fn mmap_only_refuses_shipping_markers() {
    for marker in ["root-writer", "root-replica", "root-image"] {
        let tmp = TempDir::new();
        let dir = tmp.0.join("index");
        let seed = Graph::new();
        seed.save(&dir).unwrap();
        let bytes = format!("{marker} 0123456789abcdef0123456789abcdef\n");
        std::fs::write(dir.join(STORE_MARKER), &bytes).unwrap();
        assert!(Graph::open(&dir).is_err());
        assert!(Graph::open_or_create(&dir, &seed).is_err());
        assert!(Graph::open_read_only(&dir).is_err());
        assert!(seed.save(&dir).is_err());
        assert!(seed.save_compressed(&dir).is_err());
        assert!(Graph::restore_into_durable(&dir, Graph::new()).is_err());
        assert!(lock_to_build(&dir).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join(STORE_MARKER)).unwrap(),
            bytes
        );
        assert!(!dir.join("txn.log").exists());
    }
}

#[cfg(feature = "log-shipping")]
#[test]
fn shipping_guards_follow_the_journal_and_directory_role() {
    let tmp = TempDir::new();
    let index = tmp.0.join("index");
    let image = tmp.0.join("image");
    let reserved: Term = NamedNode::new("urn:x-sparq:position").unwrap().into();
    let plain = Graph::open_or_create(&index, &Graph::new()).unwrap();
    plain.require_frame(Some(&reserved)).unwrap();
    plain.refuse_unframed_replacement().unwrap();
    plain.refuse_replica_restore().unwrap();
    drop(plain);

    let mut writer = Graph::open_writer(&index, shipping::ShipConfig::default()).unwrap();
    assert!(writer.require_frame(None).is_err());
    assert!(writer.refuse_unframed_replacement().is_err());
    writer.refuse_replica_restore().unwrap();
    writer.commit_txn_ops(&[TxnOp::Create(name(1))]).unwrap();
    writer.require_frame(Some(&name(1))).unwrap();
    assert!(writer.require_frame(Some(&reserved)).is_err());
    assert!(writer.refuse_unframed_replacement().is_err());
    writer.ensure_named(&name(1)).unwrap();
    writer.finish_txn().unwrap();
    assert!(writer.require_frame(Some(&name(1))).is_err());
    writer.save_shipping_image(&image).unwrap();
    let replica = Graph::bootstrap_replica(&image, &tmp.0.join("copy")).unwrap();
    assert!(replica.refuse_replica_restore().is_err());
    assert!(replica.refuse_unframed_replacement().is_err());
    assert!(replica.require_frame(None).is_err());
}

#[test]
fn a_failed_store_opens_again_in_place_while_a_fork_is_read() {
    // The frame is torn, whole but not synced, and synced but not materialized.
    for (failure, written, unsettled) in
        [("torn", false, false), ("unsynced", true, true), ("unfinished", true, false)]
    {
        let tmp = TempDir::new();
        let (mut graph, mut model) = seed(&tmp.0);
        let before = state(&graph);
        let served = graph.fork();
        let mut next = model.clone();
        let ops = resolve(&mut next, &[(0, 0, 1), (5, 2, 3), (4, 4, 0), (3, 1, 0)]);
        match failure {
            "torn" => io_fault::JOURNAL_DROP_TAIL.with(|tail| tail.set(1)),
            "unsynced" => {
                let journal = TxnJournal::path(&tmp.0);
                fault::fail_when(move |step, path| step == "sync-data" && path == journal);
            }
            _ => {}
        }
        let committed = graph.commit_txn_ops_checked(&ops).map_err(|(written, _)| written);
        assert_eq!(committed, if failure == "unfinished" { Ok(()) } else { Err(written) }, "{failure}");
        fault::disarm();
        graph.poison_txn();
        assert_eq!(graph.has_unsettled_txn(), unsettled, "{failure}");
        if written {
            model = next;
        }

        fault::fail_every(|step, _| step == "replay-log-open-write");
        assert!(graph.reopen_in_place(&tmp.0).is_err(), "{failure}");
        assert_ne!(fault::disarm(), 0);
        assert!(graph.is_frozen() && graph.commit_txn_ops(&ops).is_err());
        assert_eq!(Graph::open(&tmp.0).err().unwrap().kind(), std::io::ErrorKind::WouldBlock);

        graph.reopen_in_place(&tmp.0).unwrap();
        assert!(!graph.has_unsettled_txn());
        assert_eq!(state(&graph), expected(&model), "{failure}");
        assert_eq!(state(&served), before);
        commit(&mut graph, &resolve(&mut model, &[(0, 0, 4), (0, 2, 4)]));
        graph.reopen_in_place(&tmp.0).unwrap();
        assert_eq!(state(&graph), expected(&model), "{failure}");
        drop((graph, served));
        assert_eq!(state(&Graph::open(&tmp.0).unwrap()), expected(&model));
    }
}

#[test]
fn only_the_graph_that_holds_a_directory_opens_it_again() {
    let tmp = TempDir::new();
    let (dir, other) = (tmp.0.join("index"), tmp.0.join("other"));
    for dir in [&dir, &other] {
        std::fs::create_dir(dir).unwrap();
        drop(seed(dir));
    }
    let refused = |graph: &mut Graph, dir: &Path| {
        let before = state(graph);
        let error = graph.reopen_in_place(dir).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{error}");
        assert_eq!(state(graph), before);
    };
    let mut graph = Graph::open_with_slots(&dir).unwrap();
    refused(&mut Graph::new(), &dir);
    refused(&mut graph.fork(), &dir);
    refused(&mut graph, &other);
    refused(&mut graph.named[0].1, &dir);
    refused(&mut Graph::frozen_placeholder(graph.lock.clone(), String::new()), &other);
    let mut shared = Graph::open_read_only(&other).unwrap();
    refused(&mut shared, &other);
    shared.freeze_for_test("");
    refused(&mut shared, &other);
    let mut child = std::mem::replace(&mut graph.named[0].1, NamedGraph::new(Graph::new()));
    graph.reopen_in_place(&dir).unwrap();
    assert!(child.apply_delta(&[triple(7)], &[]).is_err(), "an old handle must not write");
    #[cfg(feature = "log-shipping")]
    {
        drop((graph, child));
        let config = shipping::ShipConfig::default();
        refused(&mut Graph::open_writer(&dir, config).unwrap(), &dir);
    }
}
