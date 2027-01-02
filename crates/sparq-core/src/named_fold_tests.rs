//! [`Graph::compact_named_slot`] rewrites one graph's directory, survives a crash at every step
//! of it, and costs the same however many graphs the store holds.

use super::journal_tests::{commit, name, state, triple, TempDir};
use super::swap_tests::{Barrier, SYNCS_DIRS};
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn insert(graph: u8, value: u8) -> TxnOp {
    TxnOp::Insert {
        slot: (graph != 0).then(|| name(graph)),
        triple: triple(value),
    }
}

/// A store at `dir` with the graphs 1 to `count` in the slots 0 to `count - 1`, each holding
/// the triple 0 in its base, and the triples 1 and 2 in the logs of the default graph and of
/// the graphs 1 and 2. No slot is open.
fn store(dir: &Path, count: u8) -> Graph {
    let mut graph = Graph::new();
    for i in 0..=count {
        graph.redo_txn_op(insert(i, 0)).unwrap();
    }
    graph.save(dir).unwrap();
    let mut graph = Graph::open(dir).unwrap();
    graph.compact().unwrap(); // packs the bases, as a store in use has them
    for value in 1..=2 {
        commit(
            &mut graph,
            &[insert(0, value), insert(1, value), insert(2, value)],
        );
    }
    graph.close().unwrap();
    Graph::open(dir).unwrap()
}

fn log(dir: &Path, slot: u32) -> u64 {
    std::fs::metadata(dir.join(format!("named/{slot}/wal.log"))).map_or(0, |log| log.len())
}

/// Every file and directory below `dir`, with its contents and, on Unix, its identity.
fn files(dir: &Path) -> BTreeMap<PathBuf, (u64, Vec<u8>)> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        #[cfg(unix)]
        let id = std::os::unix::fs::MetadataExt::ino(&std::fs::symlink_metadata(&path).unwrap());
        #[cfg(not(unix))]
        let id = 0;
        if path.is_dir() {
            found.extend(files(&path));
            found.insert(path, (id, Vec::new()));
        } else {
            // A lock file is held, and on Windows cannot be read.
            let lock = path.extension().is_some_and(|e| e == "lock");
            let bytes = if lock {
                Vec::new()
            } else {
                std::fs::read(&path).unwrap()
            };
            found.insert(path, (id, bytes));
        }
    }
    found
}

fn unopened(graph: &Graph) -> usize {
    graph.named.iter().filter(|(_, g)| !g.is_open()).count()
}

#[test]
fn a_fold_rewrites_one_graph_and_leaves_the_others_alone() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let expected = state(&store(&dir, 6));
    let mut graph = Graph::open(&dir).unwrap();
    assert!(log(&dir, 0) > 0 && log(&dir, 1) > 0);
    let before = files(&dir);
    let slot = dir.join("named/0");

    assert_eq!(graph.compact_named_slot(0), Ok(true));
    assert_eq!(log(&dir, 0), 0);
    assert_eq!(unopened(&graph), 5, "another graph was opened");
    let after = files(&dir);
    // Only on Unix does `files` tell a new directory from the old one.
    #[cfg(unix)]
    assert_ne!(
        before[&slot], after[&slot],
        "the graph's directory was not replaced"
    );
    let elsewhere = |files: &BTreeMap<PathBuf, (u64, Vec<u8>)>| {
        let mut files = files.clone();
        files.retain(|path, _| !path.starts_with(&slot));
        files
    };
    let (before, after) = (elsewhere(&before), elsewhere(&after));
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "something was left behind"
    );
    assert!(before == after, "another graph's files changed");

    assert_eq!(state(&graph), expected);
    // The folded graph and the others go on logging.
    commit(&mut graph, &[insert(1, 3), insert(2, 3)]);
    assert!(log(&dir, 0) > 0);
    let expected = state(&graph);
    drop(graph);
    assert_eq!(state(&Graph::open(&dir).unwrap()), expected);
}

#[test]
fn a_slot_without_a_graph_or_without_a_log_is_not_folded() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir, 6);
    // Leaves gaps in the slot order.
    for dropped in [1, 4] {
        graph.drop_named_durable(&name(dropped)).unwrap();
    }
    graph.close().unwrap();
    let mut graph = Graph::open(&dir).unwrap();
    let before = files(&dir);
    fault::observe(|step, path| assert_ne!(step, "rename", "swapped {}", path.display()));
    for none in [0, 3, 6, u32::MAX] {
        assert_eq!(graph.compact_named_slot(none), Ok(false), "slot {none}");
    }
    assert_eq!(unopened(&graph), 4, "looking for a slot opened one");
    // Graph 3, in slot 2, has nothing in its log.
    assert_eq!(graph.compact_named_slot(2), Ok(false));
    fault::disarm();
    assert!(before == files(&dir));
    // Each slot after a gap is still found.
    let expected = {
        commit(
            &mut graph,
            &[insert(2, 3), insert(3, 3), insert(5, 3), insert(6, 3)],
        );
        state(&graph)
    };
    for slot in [1, 2, 4, 5] {
        assert!(log(&dir, slot) > 0);
        assert_eq!(graph.compact_named_slot(slot), Ok(true));
        assert_eq!(log(&dir, slot), 0);
        assert_eq!(graph.compact_named_slot(slot), Ok(false), "folded twice");
    }
    assert_eq!(state(&graph), expected);
    drop(graph);
    assert_eq!(state(&Graph::open(&dir).unwrap()), expected);
    assert_eq!(Graph::new().compact_named_slot(0), Ok(false), "in memory");
}

/// Updates that take each other back leave a log with nothing pending in memory.
#[test]
fn a_log_that_changes_nothing_is_emptied_too() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir, 3);
    let undo = TxnOp::Delete {
        slot: Some(name(3)),
        triple: triple(5),
    };
    commit(&mut graph, &[insert(3, 5)]);
    commit(&mut graph, &[undo]);
    let expected = state(&graph);
    assert!(log(&dir, 2) > 0);
    assert_eq!(graph.compact_named_slot(2), Ok(true));
    assert_eq!(log(&dir, 2), 0);
    drop(graph);
    assert_eq!(state(&Graph::open(&dir).unwrap()), expected);
}

/// A graph whose directory was made by a transaction that is still in the journal only.
fn with_pending_transaction(graph: &mut Graph) {
    commit(
        graph,
        &[
            insert(0, 7),
            insert(1, 7),
            insert(3, 7),
            insert(9, 7),
            TxnOp::Drop(name(2)),
        ],
    );
}

/// The process dies at each step in turn, and the power fails with it: what was not synced of a
/// log is lost or kept. The transaction before the fold was only synced to the journal.
#[test]
fn a_crash_at_any_step_of_a_fold_keeps_every_committed_update() {
    let tmp = TempDir::new();
    let base = tmp.0.join("base");
    drop(store(&base, 3));
    let expected = {
        let dir = tmp.0.join("expected");
        tests::copy_tree(&base, &dir).unwrap();
        let mut graph = Graph::open(&dir).unwrap();
        with_pending_transaction(&mut graph);
        state(&graph)
    };
    // An older graph, and the one the pending transaction made.
    for slot in [0, 3] {
        let mut seen = BTreeSet::new();
        for step in 0usize.. {
            let mut completed = false;
            for tails in 1..=3 {
                let dir = tmp.0.join("store");
                std::fs::remove_dir_all(&dir).ok();
                tests::copy_tree(&base, &dir).unwrap();
                let mut graph = Graph::open(&dir).unwrap();
                crash::start(&dir);
                with_pending_transaction(&mut graph);
                assert!(std::fs::metadata(dir.join("txn.log")).unwrap().len() > 0);
                let mut left = step;
                let last = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
                let at = last.clone();
                fault::crash_at(move |step, _| {
                    *at.borrow_mut() = step.to_owned();
                    let stop = left == 0;
                    left = left.saturating_sub(1);
                    stop
                });
                let folded = graph.compact_named_slot(slot);
                completed = fault::disarm() == 0;
                assert!(!completed || folded == Ok(true), "{folded:?}");
                graph.poison_txn(); // a clean shutdown would sync the rest
                drop(graph);
                crash::crash(&dir, tails);
                seen.insert(last.take());
                let graph = Graph::open(&dir).unwrap();
                assert_eq!(
                    state(&graph),
                    expected,
                    "slot {slot}, step {step}, tails {tails}"
                );
                drop(graph);
                let left: Vec<_> = std::fs::read_dir(dir.join("named"))
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .filter(|path| {
                        path.is_dir()
                            && parse_slot_name(&path.file_name().unwrap().to_string_lossy())
                                .is_none()
                    })
                    .collect();
                assert!(left.is_empty(), "left {left:?}");
            }
            if completed {
                break;
            }
        }
        for step in [
            "journal-truncated",
            "create",
            "file-synced",
            "rename",
            "mark",
            "clear",
        ] {
            assert!(seen.contains(step), "never stopped at {step}: {seen:?}");
        }
    }
}

/// One step fails and the rest run: the store has every update, in memory and on disk, and
/// takes more unless the failure froze it.
#[test]
fn a_failure_at_any_step_of_a_fold_loses_nothing() {
    let tmp = TempDir::new();
    let base = tmp.0.join("base");
    drop(store(&base, 3));
    let (mut refused, mut frozen) = (0, 0);
    for step in 0usize.. {
        let dir = tmp.0.join("store");
        std::fs::remove_dir_all(&dir).ok();
        tests::copy_tree(&base, &dir).unwrap();
        let mut graph = Graph::open(&dir).unwrap();
        with_pending_transaction(&mut graph);
        let expected = state(&graph);
        let mut left = step;
        fault::fail_when(move |_, _| {
            let stop = left == 0;
            left = left.saturating_sub(1);
            stop
        });
        let folded = graph.compact_named_slot(0);
        let completed = fault::disarm() == 0;
        assert_eq!(state(&graph), expected, "step {step}");
        if graph.is_frozen() {
            frozen += 1;
            assert!(folded.is_err(), "step {step}");
            assert!(graph.apply_delta(&[triple(8)], &[]).is_err());
        } else {
            refused += usize::from(folded.is_err());
            commit(&mut graph, &[insert(1, 8), insert(3, 8)]);
            // The next attempt succeeds, or finds that the first one did.
            graph.compact_named_slot(0).unwrap();
            assert_eq!(log(&dir, 0), 0);
        }
        let expected = state(&graph);
        drop(graph);
        assert_eq!(state(&Graph::open(&dir).unwrap()), expected, "step {step}");
        if completed {
            break;
        }
    }
    assert!(
        refused > 0 && frozen > 0,
        "{refused} refused, {frozen} frozen"
    );
}

/// A fold whose new base cannot be written gives the space back and leaves the store writable.
#[test]
fn a_fold_that_cannot_be_staged_changes_nothing() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir, 3);
    let expected = state(&graph);
    let before = files(&dir);
    let new = staging_path(&dir.join("named/0"), "compact-new");
    let staged = new.clone();
    fault::fail_when(move |step, path| step == "file-synced" && path.starts_with(&staged));
    assert!(graph.compact_named_slot(0).is_err());
    assert_eq!(fault::disarm(), 1);
    assert!(!graph.is_frozen() && !new.exists());
    let mut after = files(&dir);
    after.retain(|path, _| path.extension().is_none_or(|e| e != "lock"));
    let mut before = before;
    before.retain(|path, _| path.extension().is_none_or(|e| e != "lock"));
    assert!(before == after);
    assert_eq!(state(&graph), expected);
    assert_eq!(graph.compact_named_slot(0), Ok(true));
}

/// A swap that can neither finish nor go back, or that panics, freezes the whole store: a write
/// or a drop would save it without the graph.
#[test]
fn a_fold_that_cannot_be_undone_freezes_the_store() {
    for panics in [false, true] {
        let tmp = TempDir::new();
        let dir = tmp.0.join("store");
        let expected = state(&store(&dir, 3));
        let mut graph = Graph::open(&dir).unwrap();
        let slot = dir.join("named/0");
        if panics {
            fault::panic_at(move |step, path| step == "rename" && path == slot);
        } else {
            let old = staging_path(&slot, "compact-old");
            fault::fail_every(move |step, path| step == "mark" && path == old);
        }
        let folded =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| graph.compact_named_slot(0)));
        assert!(fault::disarm() > 0);
        assert_eq!(folded.is_err(), panics);
        assert!(folded.is_err() || folded.is_ok_and(|folded| folded.is_err()));
        assert!(graph.is_frozen());
        assert!(graph.apply_delta(&[triple(8)], &[]).is_err());
        assert!(graph.apply_delta_to_named(1, &[triple(8)], &[]).is_err());
        assert!(graph.drop_named_durable(&name(2)).is_err());
        for slot in 0..3 {
            assert!(graph.compact_named_slot(slot).is_err());
        }
        // A graph opened from now on is read, without a change to its files.
        let before = files(&dir.join("named/1"));
        assert!(!graph.named[1].1.is_directory_backed());
        assert!(graph.named[1].1.try_graph().unwrap().len() == 3);
        assert!(before == files(&dir.join("named/1")));
        drop(graph);
        assert_eq!(state(&Graph::open(&dir).unwrap()), expected);
    }
}

#[test]
fn a_store_that_refuses_writes_is_not_folded() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let expected = state(&store(&dir, 3));
    let refused = |graph: &mut Graph, why: &str| {
        let before = files(&dir);
        let error = graph.compact_named_slot(0).unwrap_err();
        assert!(error.contains(why), "{error}");
        assert!(before == files(&dir), "{why}: the store changed");
    };
    let mut graph = Graph::open(&dir).unwrap();
    graph.poison_txn();
    refused(&mut graph, "keeps a failed commit");
    drop(graph);
    refused(&mut Graph::open_read_only(&dir).unwrap(), "read-only");
    let mut graph = Graph::open(&dir).unwrap();
    graph.freeze_for_test("for this test");
    refused(&mut graph, "for this test");
    drop(graph);
    let mut graph = Graph::open(&dir).unwrap();
    graph.wal = WriteState::Poisoned;
    refused(&mut graph, "lost its write-ahead log");
    drop(graph);
    // A handle opened before its directory was replaced.
    let mut graph = Graph::open(&dir).unwrap();
    graph.tree.record_replacement(&dir);
    refused(&mut graph, "stale");
    drop(graph);
    let mut graph = Graph::open(&dir).unwrap();
    graph.begin_group().unwrap();
    refused(&mut graph, "commit the group");
    assert!(!graph.is_frozen());
    graph.commit_group().unwrap();
    assert_eq!(graph.compact_named_slot(0), Ok(true));
    drop(graph);
    assert_eq!(state(&Graph::open(&dir).unwrap()), expected);
}

/// The first of a store's folds and a later one, with every sync, every slot looked at and
/// every record of an earlier swap they visit.
fn fold_costs(count: u8) -> Vec<(usize, usize, usize)> {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir, count);
    let folds = (0..2).map(|slot| {
        let visits = named_slot::slot_visits::get();
        layout_cost::reset();
        crash::start(&dir);
        fault::observe(|step, _| assert_ne!(step, "filesystem-synced"));
        assert_eq!(graph.compact_named_slot(slot), Ok(true));
        fault::disarm();
        let syncs = crash::syncs();
        crash::stop();
        (
            syncs,
            named_slot::slot_visits::get() - visits,
            layout_cost::counts().2,
        )
    });
    folds.collect()
}

#[test]
fn a_fold_costs_the_same_however_many_graphs_there_are() {
    // The filesystem's own barrier would wait for what others write to it.
    let _barrier = Barrier::force(true);
    let few = fold_costs(2);
    assert_eq!(few, fold_costs(60));
    assert_eq!(few[0], few[1], "a fold costs more after another one");
    let (syncs, visits, records) = few[0];
    assert!(syncs > 0 && visits > 0);
    assert_eq!(records, 0);
}

/// Everything in the new base is synced before the first rename, and the directory that names
/// it after each.
#[test]
fn a_folded_base_is_durable_before_it_is_put_in_place() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir, 3);
    let named = dir.join("named");
    let (slot, new) = (
        named.join("0"),
        staging_path(&named.join("0"), "compact-new"),
    );
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = seen.clone();
    let (live, staged) = (slot.clone(), new.clone());
    fault::observe(move |step, path| {
        let mut seen = log.borrow_mut();
        if step == "rename" && path == live {
            for (path, _) in files(&staged) {
                let step = if path.is_dir() {
                    "dir-synced"
                } else {
                    "file-synced"
                };
                // The staging record was synced when the directory was made.
                if path.ends_with(STAGING_MARKER) || (path.is_dir() && !SYNCS_DIRS) {
                    continue;
                }
                assert!(
                    seen.contains(&(step.to_owned(), path.clone())),
                    "{} was not synced",
                    path.display()
                );
            }
            assert!(!SYNCS_DIRS || seen.contains(&("dir-synced".to_owned(), staged.clone())));
        }
        seen.push((step.to_owned(), path.to_owned()));
    });
    assert_eq!(graph.compact_named_slot(0), Ok(true));
    fault::disarm();
    let seen = seen.borrow();
    for from in [&slot, &new] {
        let renamed = seen
            .iter()
            .position(|(step, path)| step == "rename" && path == from)
            .unwrap();
        let synced = seen[renamed..]
            .iter()
            .any(|(step, path)| step == "dir-synced" && *path == named);
        assert!(
            synced || !SYNCS_DIRS,
            "the rename of {} was not synced",
            from.display()
        );
    }
}

/// Only the root's directory needs the lock beside it to be swapped. A graph that a pending
/// transaction made is not taken for a root.
#[test]
fn a_graph_is_folded_where_the_whole_store_cannot_be_swapped() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    drop(store(&dir, 3));
    let top = dir.ancestors().last().unwrap();
    let location = dir_lock::LockLocation::beside(top).unwrap();
    let lock = dir_lock::DirLock::acquire_outside(location, top, false, true).unwrap();
    assert!(!lock.holds_outside());
    let mut graph = Graph::open_dir(&dir, Some(Arc::new(lock)), true, Role::Root).unwrap();
    graph.share_tree();
    with_pending_transaction(&mut graph);
    let expected = state(&graph);
    assert_eq!(graph.compact_named_slot(3), Ok(true), "the new graph");
    assert_eq!(graph.compact_named_slot(0), Ok(true));
    assert!(graph.compact().is_err());
    drop(graph);
    assert_eq!(state(&Graph::open(&dir).unwrap()), expected);
}

/// A view made before a fold keeps reading the files the fold replaced.
#[cfg(unix)]
#[test]
fn a_fork_reads_on_through_a_fold() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir, 3);
    let expected = state(&graph);
    let fork = graph.fork();
    assert_eq!(graph.compact_named_slot(0), Ok(true));
    commit(&mut graph, &[insert(1, 9)]);
    assert_eq!(state(&fork), expected);
    assert_ne!(state(&graph), expected);
}
