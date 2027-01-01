//! Storage steps that a store takes or leaves out, seen one by one.

use super::journal_tests::{commit, name, state, triple, TempDir};
use super::*;

/// A store with the named graphs 1 and 2.
fn store() -> (TempDir, Graph) {
    let tmp = TempDir::new();
    let mut graph = Graph::new();
    for i in [1, 2] {
        graph.redo_txn_op(TxnOp::Insert { slot: Some(name(i)), triple: triple(i) }).unwrap();
    }
    graph.save(&tmp.0).unwrap();
    let graph = Graph::open(&tmp.0).unwrap();
    (tmp, graph)
}

/// The steps that `run` takes below `dir`.
fn steps_below(dir: &std::path::Path, run: impl FnOnce()) -> Vec<(String, std::path::PathBuf)> {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (steps, dir) = (std::rc::Rc::clone(&seen), dir.to_path_buf());
    fault::observe(move |step, path| {
        if path.starts_with(&dir) {
            steps.borrow_mut().push((step.to_owned(), path.to_path_buf()));
        }
    });
    run();
    fault::disarm();
    seen.take()
}

#[test]
fn what_is_in_the_way_of_a_new_manifest_decides_whether_a_layout_change_starts() {
    for op in [TxnOp::Create(name(9)), TxnOp::Drop(name(1))] {
        let (tmp, mut graph) = store();
        let temporary = tmp.0.join(format!("{NAMED_MANIFEST}.tmp"));
        std::fs::create_dir(&temporary).unwrap();
        graph.commit_txn_ops(std::slice::from_ref(&op)).unwrap();
        let refused = graph.redo_txn_op(op.clone()).unwrap_err();
        assert!(refused.to_string().contains("is a directory"), "{refused}");
        graph.poison_txn();
        drop(graph);
        std::fs::remove_dir(&temporary).unwrap();
        let recovered = Graph::open(&tmp.0).unwrap();
        assert_eq!(recovered.named().len(), if matches!(op, TxnOp::Drop(_)) { 1 } else { 3 });

        // The file that an interrupted publication leaves is written over.
        let (tmp, mut graph) = store();
        std::fs::write(tmp.0.join(format!("{NAMED_MANIFEST}.tmp")), "half a manifest").unwrap();
        commit(&mut graph, &[op]);
        let after = state(&graph);
        graph.close().unwrap();
        assert_eq!(state(&Graph::open(&tmp.0).unwrap()), after);
    }
}

#[test]
fn a_graph_dropped_before_the_checkpoint_is_only_removed_by_it() {
    let (tmp, mut graph) = store();
    commit(&mut graph, &[TxnOp::Insert { slot: Some(name(3)), triple: triple(3) }]);
    let slot = tmp.0.join("named/2");
    assert!(slot.is_dir());
    commit(&mut graph, &[TxnOp::Drop(name(3))]);
    let steps = steps_below(&slot, || graph.clear_txn().unwrap());
    assert!(!slot.exists());
    let marked = |path: &std::path::Path| path.file_name().is_some_and(|f| f.to_string_lossy().starts_with(STORE_MARKER));
    assert!(!steps.iter().any(|(_, path)| marked(path)), "a base for a graph that is gone: {steps:?}");
    graph.close().unwrap();
}

/// The numbers of removed graphs stay used: a log of one must never be read as another's.
#[test]
fn a_manifest_counts_a_slot_that_came_and_went_between_two_checkpoints() {
    let (tmp, mut graph) = store();
    let slots = || {
        let manifest = read_named_manifest(&tmp.0).unwrap().unwrap();
        (manifest.next_slot, manifest.entries.len())
    };
    assert_eq!(slots(), (2, 2));
    // The first checkpoint after a save writes the manifest anew, later ones append to it.
    for next in [3, 4] {
        commit(&mut graph, &[TxnOp::Create(name(9))]);
        commit(&mut graph, &[TxnOp::Drop(name(9))]);
        graph.clear_txn().unwrap();
        assert_eq!(slots(), (next, 2));
    }
    graph.close().unwrap();
}

#[test]
fn the_size_of_an_entry_is_what_a_frame_spends_on_it() {
    let names = [name(1), oxrdf::BlankNode::new("a-blank-one").unwrap().into()];
    let frame = |changes: &named_append::Changes| changes.frame().unwrap().len() as u64;
    let empty = frame(&named_append::Changes::default());
    for name in names {
        let added = named_append::Changes { added: vec![(7, name.clone())], ..Default::default() };
        // One byte more says that the entry is an addition.
        assert_eq!(frame(&added) - empty, named_append::entry_bytes(&name) + 1);
    }
}

#[cfg(unix)]
#[test]
fn a_checkpoint_never_follows_a_link_in_place_of_the_manifest() {
    let (tmp, mut graph) = store();
    commit(&mut graph, &[TxnOp::Create(name(9))]);
    let (path, target) = (tmp.0.join(NAMED_MANIFEST), tmp.0.join("elsewhere"));
    std::fs::rename(&path, &target).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let before = std::fs::read(&target).unwrap();
    let refused = graph.clear_txn().unwrap_err();
    assert!(refused.to_string().contains("not a regular manifest file"), "{refused}");
    assert_eq!(std::fs::read(&target).unwrap(), before);
}

/// Only a manifest that may not be written is replaced. Any other error stops the checkpoint.
#[test]
fn a_manifest_that_fails_to_open_is_left_alone() {
    let (tmp, mut graph) = store();
    commit(&mut graph, &[TxnOp::Create(name(3))]);
    graph.clear_txn().unwrap(); // later changes are appended to this manifest
    commit(&mut graph, &[TxnOp::Create(name(4))]);
    let after = state(&graph);
    let path = tmp.0.join(NAMED_MANIFEST);
    let before = std::fs::read(&path).unwrap();
    fault::fail_when(|step, _| step == "manifest-open-write");
    let failed = graph.clear_txn().unwrap_err();
    assert_eq!(fault::disarm(), 1);
    assert!(failed.to_string().contains("injected failure"), "{failed}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    drop(graph);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), after);
}

/// A store that stopped while it appended to its manifest, and what it held.
fn stopped_append(graphs: &[u8]) -> (TempDir, std::collections::BTreeMap<String, std::collections::BTreeSet<String>>) {
    let (tmp, mut graph) = store();
    commit(&mut graph, &[TxnOp::Drop(name(1)), TxnOp::Drop(name(2))]);
    for &i in graphs {
        commit(&mut graph, &[TxnOp::Create(name(i))]);
    }
    graph.clear_txn().unwrap(); // later changes are appended to this manifest
    commit(&mut graph, &[TxnOp::Create(name(9))]);
    let path = tmp.0.join(NAMED_MANIFEST);
    fault::fail_when(move |step, p| step == "sync-data" && p == path);
    assert!(graph.clear_txn().is_err());
    assert_eq!(fault::disarm(), 1);
    let held = state(&graph);
    (tmp, held)
}

#[test]
fn an_append_to_a_manifest_without_graphs_is_recovered() {
    let (tmp, held) = stopped_append(&[]);
    assert_eq!(held.len(), 2, "the default graph and one more");
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), held);
    assert!(!tmp.0.join(named_append::APPEND_RECORD).exists());
    // A crash may bring back the emptied record. It says that nothing was being appended.
    std::fs::write(tmp.0.join(named_append::APPEND_RECORD), []).unwrap();
    assert_eq!(state(&Graph::open_read_only(&tmp.0).unwrap()), held);
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), held);
}

/// The record says which bytes of the manifest may be cut off, so all of it has to be right.
#[test]
fn a_damaged_append_record_stops_the_opening() {
    let (tmp, held) = stopped_append(&[3]);
    let (record, manifest) = (tmp.0.join(named_append::APPEND_RECORD), tmp.0.join(NAMED_MANIFEST));
    let (good, listed) = (std::fs::read(&record).unwrap(), std::fs::read(&manifest).unwrap());
    assert_eq!(good.len(), 52);
    let number = |at: usize| u64::from_le_bytes(good[at..at + 8].try_into().unwrap());
    let (stable, end) = (number(4), number(12));
    assert!(16 < stable && stable < end && end == listed.len() as u64);

    let sealed = |at: usize, new: &[u8]| {
        let mut bytes = good.clone();
        bytes[at..at + new.len()].copy_from_slice(new);
        let sum = Wal::checksum(&bytes[..44]);
        bytes[44..].copy_from_slice(&sum.to_le_bytes());
        bytes
    };
    let longer = [&good[..], &[0]].concat();
    let mut unsealed = good.clone();
    unsealed[4] ^= 1;
    let damaged = [
        ("cut short", good[..51].to_vec()),
        ("too long", longer),
        ("another kind of file", sealed(0, b"NMA2")),
        ("a wrong checksum", unsealed),
        ("a boundary inside the header", sealed(4, &8u64.to_le_bytes())),
        ("a boundary past the manifest", sealed(4, &(end + 1).to_le_bytes())),
        ("nothing appended", sealed(12, &stable.to_le_bytes())),
        ("less appended than is there", sealed(12, &(end - 1).to_le_bytes())),
        ("a journal outside the store", sealed(20, &1u64.to_le_bytes())),
        ("another journal's length", sealed(28, &1u64.to_le_bytes())),
        ("another journal's checksum", sealed(36, &1u64.to_le_bytes())),
    ];
    for (what, bytes) in damaged {
        std::fs::write(&record, &bytes).unwrap();
        for open in [Graph::open_read_only, Graph::open] {
            let refused = open(&tmp.0).err().unwrap_or_else(|| panic!("{what}: opened"));
            assert_eq!(refused.kind(), std::io::ErrorKind::InvalidData, "{what}: {refused}");
        }
        assert_eq!(std::fs::read(&record).unwrap(), bytes, "{what}");
        assert_eq!(std::fs::read(&manifest).unwrap(), listed, "{what}");
    }

    std::fs::write(&record, &good).unwrap();
    std::fs::write(&manifest, &listed[..stable as usize - 1]).unwrap();
    assert!(Graph::open(&tmp.0).is_err(), "bytes before the boundary are missing");
    std::fs::write(&manifest, &listed).unwrap();
    assert_eq!(state(&Graph::open(&tmp.0).unwrap()), held);
}

#[test]
fn an_appended_change_has_to_fit_the_slots_before_it() {
    let read = |changes: named_append::Changes| {
        let entries = vec![(0, name(1)), (1, name(2))];
        let tail = changes.frame().unwrap();
        named_append::read_tail(std::path::Path::new("manifest"), &tail, entries, 2)
    };
    let add = |slots: &[u32]| {
        let added = slots.iter().map(|&slot| (slot, name(9))).collect();
        read(named_append::Changes { added, ..Default::default() })
    };
    let drop = |slots: &[u32]| read(named_append::Changes { dropped: slots.to_vec(), ..Default::default() });
    let kept = |manifest: std::io::Result<NamedManifest>| {
        let manifest = manifest.unwrap();
        (manifest.entries.iter().map(|(slot, _)| *slot).collect::<Vec<_>>(), manifest.next_slot)
    };
    assert_eq!(kept(add(&[2, 5])), (vec![0, 1, 2, 5], 6));
    assert_eq!(kept(add(&[u32::MAX - 1])), (vec![0, 1, u32::MAX - 1], u32::MAX));
    assert_eq!(kept(drop(&[0])), (vec![1], 2));
    // A number in use, one given out before, a repeated one, and the one that is never given out.
    for wrong in [add(&[1]), add(&[3, 2]), add(&[2, 2]), add(&[u32::MAX]), drop(&[2]), drop(&[0, 0])] {
        assert_eq!(wrong.err().unwrap().kind(), std::io::ErrorKind::InvalidData);
    }
}

#[test]
fn a_group_with_an_unfinished_update_or_a_failure_is_not_committed() {
    let add = |i| [TxnOp::Insert { slot: None, triple: triple(i) }];
    for failed in [false, true] {
        let (tmp, mut graph) = store();
        let logs = || {
            [TxnJournal::path(&tmp.0), Wal::path(&tmp.0)].map(|p| std::fs::read(p).unwrap_or_default())
        };
        let before = logs();
        graph.begin_group().unwrap();
        commit(&mut graph, &add(3));
        if failed {
            graph.poison_txn();
        } else {
            graph.commit_txn_ops(&add(4)).unwrap();
        }
        assert!(graph.commit_group().is_err());
        assert!(graph.is_frozen());
        assert_eq!(logs(), before);
    }
}
