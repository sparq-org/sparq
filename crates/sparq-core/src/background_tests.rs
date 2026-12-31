//! A compaction next to updates ([`Graph::begin_compaction`]) loses none of them, whatever they
//! are and wherever a crash ends it.

use super::journal_tests::{commit, name, state, triple, TempDir};
use super::*;
use std::collections::BTreeSet;
use std::path::Path;

fn insert(graph: u8, value: u8) -> TxnOp {
    TxnOp::Insert { slot: (graph != 0).then(|| name(graph)), triple: triple(value) }
}

fn delete(graph: u8, value: u8) -> TxnOp {
    TxnOp::Delete { slot: (graph != 0).then(|| name(graph)), triple: triple(value) }
}

/// A store at `dir` with the triple 0 in the bases of the default graph and of the graphs 1 to
/// 3, and the triples 1 and 2 in the logs of all but the graph 3.
fn store(dir: &Path) -> Graph {
    let mut graph = Graph::new();
    for i in 0..=3 {
        graph.redo_txn_op(insert(i, 0)).unwrap();
    }
    graph.save(dir).unwrap();
    let mut graph = Graph::open(dir).unwrap();
    for value in 1..=2 {
        commit(&mut graph, &[insert(0, value), insert(1, value), insert(2, value)]);
    }
    graph.close().unwrap();
    Graph::open(dir).unwrap()
}

fn log(dir: &Path) -> u64 {
    std::fs::metadata(dir.join("wal.log")).map_or(0, |log| log.len())
}

/// Whether nothing but the store and its lock files is left in `parent`.
fn is_tidy(parent: &Path) -> bool {
    std::fs::read_dir(parent).unwrap().all(|entry| {
        let name = entry.unwrap().file_name().into_string().unwrap();
        name == "store" || name.ends_with(".lock")
    })
}

/// What is done to each graph while the new base is written.
fn updates(graph: &mut Graph) {
    commit(graph, &[insert(0, 7), delete(0, 0), delete(0, 1), insert(1, 7), delete(1, 0)]);
    // A graph goes, one comes, one is made anew, and one is made and stays empty.
    commit(graph, &[TxnOp::Drop(name(2)), insert(4, 7), TxnOp::Drop(name(3)), insert(3, 8)]);
    commit(graph, &[TxnOp::Create(name(5)), insert(6, 1), TxnOp::Drop(name(6))]);
    graph.apply_delta(&[triple(9)], &[triple(7)]).unwrap();
}

#[test]
fn a_store_takes_updates_while_it_is_compacted() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir);
    let compaction = graph.begin_compaction().unwrap().unwrap();
    updates(&mut graph);
    let mut expected = state(&graph);
    let written = std::thread::spawn(move || compaction.write()).join().unwrap().unwrap();
    commit(&mut graph, &[insert(0, 20)]);
    expected.get_mut("").unwrap().insert(triple(20).map(|t| t.to_string()).join(" "));
    assert_eq!(state(&graph), expected);
    let before = log(&dir);
    graph.finish_compaction(written).unwrap();
    assert_eq!(state(&graph), expected);
    // Its log holds what came after the start and nothing older.
    assert!(log(&dir) > 0 && log(&dir) < before);
    assert_eq!(graph.store.overlay_len(), 4);
    // It takes updates as before, and can be compacted again.
    commit(&mut graph, &[insert(0, 21), insert(4, 21)]);
    let expected = state(&graph);
    graph.tree.removal.wait();
    assert!(is_tidy(&tmp.0));
    drop(graph);
    let mut graph = Graph::open(&dir).unwrap();
    assert_eq!(state(&graph), expected);
    let written = graph.begin_compaction().unwrap().unwrap().write().unwrap();
    graph.finish_compaction(written).unwrap();
    assert_eq!((log(&dir), graph.pending_delta_len()), (0, 0));
    drop(graph);
    assert_eq!(state(&Graph::open(&dir).unwrap()), expected);
}

#[test]
fn random_updates_during_compactions_are_kept() {
    let mut random = {
        // xorshift64: fixed seed, so a failure repeats.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        move |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below) as u8
        }
    };
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir);
    let mut renumbered = 0;
    for round in 0..30u8 {
        // Each round has values of its own, and those of the round before last go.
        let first = |round: u8| round * 6;
        let old = first(round.saturating_sub(2));
        let gone: Vec<_> = (0..=5)
            .flat_map(|g| (old..first(round.saturating_sub(1))).map(move |v| delete(g, v)))
            .collect();
        commit(&mut graph, &gone);
        let mut change = |graph: &mut Graph| {
            for _ in 0..random(4) {
                let ops: Vec<_> = (0..=random(6))
                    .map(|_| match (random(9), random(5), random(6)) {
                        (0, g, _) => TxnOp::Drop(name(g + 1)),
                        (1, g, _) => TxnOp::Create(name(g + 1)),
                        (2..=4, g, value) => delete(g, first(round) + value),
                        (_, g, value) => insert(g, first(round) + value),
                    })
                    .collect();
                commit(graph, &ops);
            }
        };
        change(&mut graph);
        let started = graph.begin_compaction().unwrap();
        change(&mut graph);
        let expected = state(&graph);
        if let Some(mut compaction) = started {
            if round % 2 == 0 {
                compaction = compaction.without_unused_terms().unwrap();
            }
            let terms = graph.stored_terms();
            graph.finish_compaction(compaction.write().unwrap()).unwrap();
            renumbered += u8::from(graph.stored_terms() < terms);
        }
        assert_eq!(state(&graph), expected, "round {round}");
        if round % 3 == 0 {
            drop(graph);
            graph = Graph::open(&dir).unwrap();
            assert_eq!(state(&graph), expected, "round {round}, opened again");
        }
    }
    assert!(renumbered > 5, "{renumbered}");
}

/// The dictionary of a store whose values change grows with every value, also over compactions,
/// until one leaves out what no triple uses.
#[test]
fn a_compaction_can_leave_unused_terms_out() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir);
    graph.open_all_named_mut().unwrap(); // to count their terms
    let compacted = |graph: &mut Graph, meanwhile: &dyn Fn(&mut Graph)| {
        let compaction = graph
            .begin_compaction()
            .unwrap()
            .unwrap()
            .without_unused_terms()
            .unwrap();
        meanwhile(graph);
        let expected = state(graph);
        graph
            .finish_compaction(compaction.write().unwrap())
            .unwrap();
        assert_eq!(state(graph), expected);
    };
    // Each graph has its triples, and two terms that all of them share.
    let terms = |graph: &Graph| (graph.stored_terms(), graph.unused_terms());
    assert_eq!(terms(&graph), (5 + 5 + 5 + 3, 0));
    for value in 3..20 {
        commit(
            &mut graph,
            &[
                insert(0, value),
                delete(0, value - 1),
                insert(1, value),
                delete(1, value - 1),
            ],
        );
        if value == 4 {
            // Less than half of the terms are unused: they stay, and so do the ids.
            compacted(&mut graph, &|_| ());
            assert_eq!(terms(&graph), (7 + 7 + 5 + 3, 4));
        }
    }
    assert_eq!(terms(&graph), (22 + 22 + 5 + 3, 34));
    let other = |graph: &mut Graph| {
        // A value comes back, one that is kept goes, and a graph is made anew.
        commit(
            graph,
            &[
                insert(0, 3),
                delete(0, 0),
                TxnOp::Drop(name(1)),
                insert(1, 7),
                insert(2, 30),
            ],
        );
    };
    compacted(&mut graph, &other);
    // All were left out. The log then brought 3, 7 and 30, and took the last use of four others.
    assert_eq!(terms(&graph), (6 + 6 + 6 + 3, 4));
    let expected = state(&graph);
    drop(graph);
    let graph = Graph::open(&dir).unwrap();
    assert_eq!(state(&graph), expected); // This opens the named graphs.
    assert_eq!(terms(&graph), (21, 4));
}

/// The process dies at each step in turn, and the power fails with it: what was not synced of a
/// log is lost or kept.
#[test]
fn a_crash_at_any_step_keeps_every_committed_update() {
    let tmp = TempDir::new();
    let base = tmp.0.join("base");
    drop(store(&base));
    let expected = {
        let dir = tmp.0.join("expected");
        tests::copy_tree(&base, &dir).unwrap();
        let mut graph = Graph::open(&dir).unwrap();
        updates(&mut graph);
        state(&graph)
    };
    let mut seen = BTreeSet::new();
    for step in 0usize.. {
        let mut completed = false;
        for tails in 1..=3 {
            let root = tmp.0.join("root");
            std::fs::remove_dir_all(&root).ok();
            std::fs::create_dir(&root).unwrap();
            let dir = root.join("store");
            tests::copy_tree(&base, &dir).unwrap();
            let mut graph = Graph::open(&dir).unwrap();
            crash::start(&root);
            let compaction = graph.begin_compaction().unwrap().unwrap();
            updates(&mut graph);
            let mut left = step;
            let last = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
            let at = last.clone();
            fault::crash_at(move |step, _| {
                *at.borrow_mut() = step.to_owned();
                let stop = left == 0;
                left = left.saturating_sub(1);
                stop
            });
            let ended = compaction.write().and_then(|written| graph.finish_compaction(written));
            completed = fault::disarm() == 0;
            assert!(!completed || ended.is_ok(), "{ended:?}");
            graph.poison_txn(); // a clean shutdown would sync the rest
            drop(graph);
            crash::crash(&root, tails);
            seen.insert(last.take());
            let graph = Graph::open(&dir).unwrap();
            assert_eq!(state(&graph), expected, "step {step}, tails {tails}");
            drop(graph);
            assert!(is_tidy(&root), "step {step}, tails {tails}");
        }
        if completed {
            break;
        }
    }
    assert!(seen.contains("rename"), "{seen:?}");
}

/// A failure of one step, such as a full disk, before the swap.
#[test]
fn a_base_that_cannot_be_written_leaves_the_store_as_it_was() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir);
    let compaction = graph.begin_compaction().unwrap().unwrap();
    updates(&mut graph);
    let expected = state(&graph);
    fault::fail_when(|step, path| step == "rename" && path.to_string_lossy().contains("compact-new"));
    assert!(compaction.write().is_err());
    fault::disarm();
    assert!(is_tidy(&tmp.0));
    // Nor does a dropped one keep the store from the next.
    drop(graph.begin_compaction().unwrap().unwrap());
    drop(graph.begin_compaction().unwrap().unwrap().write().unwrap());
    commit(&mut graph, &[insert(0, 30)]);
    commit(&mut graph, &[delete(0, 30)]);
    assert_eq!(state(&graph), expected);
    graph.compact().unwrap();
    assert_eq!(state(&graph), expected);
    drop(graph);
    assert_eq!(state(&Graph::open(&dir).unwrap()), expected);
}

#[test]
fn nothing_else_rewrites_the_store_until_the_compaction_ends() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir);
    let expected = state(&graph);
    let compaction = graph.begin_compaction().unwrap().unwrap();
    for _ in 0..2 {
        assert!(graph.begin_compaction().is_err());
        assert!(graph.compact().is_err());
        assert!(graph.vacuum().is_err());
        assert!(graph.restore_in_place(Graph::new()).is_err());
        graph.check_writable().unwrap();
    }
    let written = compaction.write().unwrap();
    let size = written.size().unwrap();
    assert!(size.logs == 0 && size.base > 100, "{size:?}");
    assert!(graph.compact().is_err());
    // The new base belongs to this store alone.
    let other = tmp.0.join("other");
    let mut other = store(&other);
    let error = other.finish_compaction(written).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert!(!tmp.0.join("store.compact-new").exists());
    assert_eq!(state(&graph), expected);
    graph.compact().unwrap();
    assert_eq!(state(&graph), expected);
    // One graph of a store can be compacted on its own meanwhile.
    commit(&mut graph, &[insert(1, 9)]);
    commit(&mut graph, &[insert(2, 9)]);
    let compaction = graph.begin_compaction().unwrap().unwrap();
    commit(&mut graph, &[insert(1, 10)]);
    assert_eq!(graph.compact_named_slot(0), Ok(true));
    let expected = state(&graph);
    graph.finish_compaction(compaction.write().unwrap()).unwrap();
    assert_eq!(state(&graph), expected);
}

#[test]
fn a_store_without_pending_changes_only_empties_its_logs() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir);
    graph.compact().unwrap();
    commit(&mut graph, &[insert(0, 9), insert(1, 9)]);
    commit(&mut graph, &[delete(0, 9), delete(1, 9)]);
    let expected = state(&graph);
    graph.close().unwrap();
    let mut graph = Graph::open(&dir).unwrap();
    assert!(log(&dir) > 0);
    fault::observe(|step, path| assert_ne!(step, "rename", "swapped {}", path.display()));
    assert!(graph.begin_compaction().unwrap().is_none());
    fault::disarm();
    assert_eq!((log(&dir), state(&graph)), (0, expected));
    for mut other in [Graph::new(), graph.fork(), Graph::open_read_only(&store_copy(&tmp, &dir)).unwrap()] {
        assert!(other.begin_compaction().is_err());
    }
}

fn store_copy(tmp: &TempDir, dir: &Path) -> std::path::PathBuf {
    let copy = tmp.0.join("copy");
    tests::copy_tree(dir, &copy).unwrap();
    copy
}

#[test]
fn the_size_of_a_store_counts_the_logs_of_all_graphs() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let mut graph = store(&dir);
    let size = StoreSize::of(&dir).unwrap();
    let logs: Vec<_> = std::iter::once(dir.clone())
        .chain((1..=3).filter_map(|name| graph.named_graph(&self::name(name)).unwrap().persist_dir()))
        .map(|dir| log(&dir))
        .collect();
    assert_eq!(logs.iter().map(|&log| log > 0).collect::<Vec<_>>(), [true, true, true, false]);
    assert_eq!(size.logs, logs.iter().sum::<u64>());
    assert!(size.free.is_some());
    assert_eq!(size.needed(), size.base + 2 * size.logs);

    graph.compact().unwrap();
    let compacted = StoreSize::of(&dir).unwrap();
    assert_eq!(compacted.logs, 0);
    std::fs::write(dir.join("more"), [0; 300]).unwrap();
    assert_eq!(StoreSize::of(&dir).unwrap().base, compacted.base + 300);
    assert!(StoreSize::of(&tmp.0.join("none")).is_err());

    let failed = |kind: std::io::ErrorKind| background::unless_gone::<()>(Err(kind.into()));
    assert!(matches!(failed(std::io::ErrorKind::NotFound), Ok(None)));
    assert!(failed(std::io::ErrorKind::PermissionDenied).is_err());
}
