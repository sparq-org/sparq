//! Behavioral checks for named-graph layout recovery.

use super::*;
use std::path::Path;

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}
fn tempdir() -> std::io::Result<TempDir> {
    let path = std::env::temp_dir().join(format!("sparq-layout-{}", random_id()));
    std::fs::create_dir(&path)?;
    Ok(TempDir(std::fs::canonicalize(path)?))
}

fn name(s: &str) -> Term {
    Term::NamedNode(NamedNode::new(format!("http://example/{s}")).unwrap())
}

fn triple() -> [Term; 3] {
    [name("s"), name("p"), name("o")]
}

fn assert_triples(graph: &Graph, expected: &[[Term; 3]]) {
    let scan = graph.store.scan(&[None, None, None]);
    let actual: std::collections::HashSet<_> = scan
        .rows
        .iter()
        .map(|row| scan.to_spo(row).map(|id| graph.dict.term(id).clone()))
        .collect();
    assert_eq!(actual, expected.iter().cloned().collect());
}

fn store(path: &Path, count: usize) -> Graph {
    let mut seed = Graph::new();
    for i in 0..count {
        seed.ensure_named(&name(&format!("g{i}"))).unwrap();
    }
    seed.save(path).unwrap();
    Graph::open(path).unwrap()
}

#[test]
fn incomplete_required_order_is_refused_at_open() {
    use store::Perm;

    let tmp = tempdir().unwrap();
    let graph = Graph::load_str(
        "<urn:a> <urn:p> 2 ; <urn:q> 10 . <urn:b> <urn:p> 1 ; <urn:q> 20 .",
        "ttl",
    )
    .unwrap();
    for perm in [Perm::Spo, Perm::Pos, Perm::Osp] {
        let dir = tmp.path().join(format!("{perm:?}"));
        graph.save(&dir).unwrap();
        let file = dir.join(format!("perm{}.bin", perm as usize));
        let mut rows = std::fs::read(&file).unwrap();
        let short = rows.len() - 12;
        rows.push(0);
        for bytes in [&rows[..short], &rows[..]] {
            std::fs::write(&file, bytes).unwrap();
            let err = Graph::open(&dir).err().expect("accepted an invalid base order");
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        }
    }
}

fn raw_rows(rows: Vec<[Id; 3]>) -> Vec<u8> {
    rows.into_iter().flatten().flat_map(Id::to_le_bytes).collect()
}

// Older full readers use every slot directly. Check what they will read
// without going through the new reader's choice of fallback permutation.
fn assert_optional_orders(dir: &Path, triples: &[[Id; 3]], compressed: bool) {
    use store::{Perm, BUILT};

    for perm in [Perm::Sop, Perm::Pso, Perm::Ops] {
        let bytes = std::fs::read(dir.join(format!("perm{}.bin", perm as usize))).unwrap();
        if !BUILT.contains(&perm) {
            assert!(bytes.is_empty(), "{perm:?}");
            continue;
        }
        let mut expected: Vec<_> = triples.iter().map(|t| perm.order().map(|i| t[i])).collect();
        expected.sort_unstable();
        if compressed {
            let data =
                compress::CompressedPerm::from_backing(backing::Backing::Owned(bytes)).unwrap();
            assert_eq!(data.decode_all(), expected, "{perm:?}");
        } else {
            assert_eq!(bytes, raw_rows(expected), "{perm:?}");
        }
    }
}

#[test]
fn replacement_publishes_only_complete_built_orders() {
    use store::{Perm, BUILT};

    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("source");
    let graph = Graph::load_str(
        "@prefix ex: <http://example/> . ex:s ex:p ex:o . ex:other ex:p ex:o .",
        "ttl",
    )
    .unwrap();
    graph.save(&dir).unwrap();
    // Cross the index sets in both directions. Give a compact build all six
    // populated slots, and a full build the three empty optional slots.
    let optional = [Perm::Sop, Perm::Pso, Perm::Ops];
    for perm in optional {
        let mut rows = Vec::new();
        if !BUILT.contains(&perm) {
            rows.extend(graph.iter_ids().map(|t| perm.order().map(|i| t[i])));
            rows.sort_unstable();
        }
        std::fs::write(dir.join(format!("perm{}.bin", perm as usize)), raw_rows(rows)).unwrap();
    }
    let mut writer = Graph::open(&dir).unwrap();
    let new = [name("new"), name("p"), name("o")];
    writer.apply_delta(std::slice::from_ref(&new), &[triple()]).unwrap();
    let expected: Vec<_> = writer.iter_ids().collect();
    let saved = tmp.path().join("saved");
    writer.save(&saved).unwrap();
    writer.compact().unwrap();
    drop(writer);
    for image in [dir, saved] {
        assert_optional_orders(&image, &expected, false);
        let reopened = Graph::open(&image).unwrap();
        assert_triples(&reopened, &[new.clone(), [name("other"), name("p"), name("o")]]);
    }
}

fn remove_index_marker(dir: &Path) {
    let stats = dir.join("predstats.bin");
    let bytes = std::fs::read(&stats).unwrap();
    std::fs::write(&stats, bytes.strip_suffix(b"SPQPERM1").unwrap()).unwrap();
}

#[test]
fn full_rewrite_restores_legacy_orders_for_older_readers() {
    let tmp = tempdir().unwrap();
    let source = Graph::load_str(
        "@prefix ex: <http://example/> .
        ex:s ex:p ex:o ; ex:q ex:o . ex:other ex:p ex:o, ex:z .",
        "ttl",
    )
    .unwrap();
    let original: Vec<_> = source.iter_ids().collect();
    let dir = tmp.path().join("legacy");
    source.save_compressed(&dir).unwrap();
    remove_index_marker(&dir);
    let mut graph = Graph::open(&dir).unwrap();
    let raw = tmp.path().join("raw");
    graph.save(&raw).unwrap();
    assert_optional_orders(&raw, &original, false);

    graph
        .apply_delta(&[[name("new"), name("p"), name("o")]], &[triple()])
        .unwrap();
    let updated: Vec<_> = graph.iter_ids().collect();
    assert_ne!(original, updated);
    let compressed = tmp.path().join("compressed");
    graph.save_compressed(&compressed).unwrap();
    assert_optional_orders(&compressed, &updated, true);
    graph.compact().unwrap();
    drop(graph);
    assert_optional_orders(&dir, &updated, false);
}

#[test]
fn clean_migration_does_not_promote_legacy_indexes() {
    use store::Perm;

    let tmp = tempdir().unwrap();
    // A legacy compact update could replace a triple or empty the whole
    // base while leaving these old optional files behind.
    let stale = Graph::load_str("<urn:a> <urn:p> 1, <urn:a> .", "ttl").unwrap();
    let old = tmp.path().join("old");
    stale.save_compressed(&old).unwrap();
    for ttl in ["<urn:a> <urn:p> 1, 2 .", ""] {
        let mut source = Graph::load_str(ttl, "ttl").unwrap();
        let expected: Vec<_> = source.iter_ids().collect();
        let dir = tmp.path().join(format!("source-{}", expected.len()));
        source.ensure_named(&name("child")).unwrap();
        source.save_compressed(&dir).unwrap();
        remove_index_marker(&dir);
        for perm in [Perm::Sop, Perm::Pso, Perm::Ops] {
            let file = format!("perm{}.bin", perm as usize);
            std::fs::copy(old.join(&file), dir.join(file)).unwrap();
        }
        let mut graph = Graph::open(&dir).unwrap();
        if let Some(&[_, predicate, _]) = expected.first() {
            assert_eq!(
                graph
                    .store()
                    .scan_order(&[None, Some(predicate), None], Some(0)),
                Perm::Pos
            );
        }
        // Packing the small child migrates the root's unchanged base.
        graph.compact().unwrap();
        drop(graph);
        assert!(std::fs::read(dir.join("predstats.bin"))
            .unwrap()
            .ends_with(b"SPQPERM1"));
        assert_optional_orders(&dir, &expected, !expected.is_empty());
        assert_eq!(Graph::open(&dir).unwrap().len(), expected.len());
    }
}

type SyncEvents = Vec<(String, std::path::PathBuf)>;

struct SyncTrace(std::rc::Rc<std::cell::RefCell<SyncEvents>>);

impl SyncTrace {
    fn start() -> Self {
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let trace = std::rc::Rc::clone(&events);
        fault::observe(move |step, path| {
            trace
                .borrow_mut()
                .push((step.to_string(), path.to_path_buf()));
        });
        Self(events)
    }

    fn take(&self) -> SyncEvents {
        std::mem::take(&mut *self.0.borrow_mut())
    }
}

impl Drop for SyncTrace {
    fn drop(&mut self) {
        fault::disarm();
    }
}

fn assert_entry_synced(events: &[(String, std::path::PathBuf)], dir: &Path, log: &str) {
    let path = dir.join(log);
    let positions = |step: &str| {
        events
            .iter()
            .enumerate()
            .filter(|(_, (s, p))| s == step && *p == path)
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
    };
    let synced = positions("log-file-synced");
    let ready = positions("log-opened");
    assert_eq!(
        synced.len(),
        1,
        "sync {path:?} before acknowledging its first append"
    );
    assert_eq!(ready.len(), 1);
    assert!(synced[0] < ready[0]);
    #[cfg(unix)]
    assert!(events[synced[0] + 1..ready[0]]
        .iter()
        .any(|(step, p)| step == "dir-synced" && p == dir));
}

#[test]
fn log_entries_are_synced_before_first_append_returns() {
    for replacement in ["fresh", "existing", "compact", "restore"] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let mut root = store(&path, 1);
        root.apply_delta(&[triple()], &[]).unwrap();
        root.apply_delta_to_named(0, &[triple()], &[]).unwrap();
        let trace = SyncTrace::start();
        match replacement {
            "compact" => root.compact().unwrap(),
            "restore" => {
                let mut fresh = Graph::new();
                fresh.ensure_named(&name("g0")).unwrap();
                fresh.apply_delta(&[triple()], &[]).unwrap();
                fresh.apply_delta_to_named(0, &[triple()], &[]).unwrap();
                root.restore_in_place(fresh).unwrap();
            }
            _ => {
                root.compact().unwrap();
                drop(root);
                for slot in [path.clone(), path.join("named/0")] {
                    for log in ["wal.log", "txn.log"] {
                        let log = slot.join(log);
                        if replacement == "fresh" {
                            if let Err(e) = std::fs::remove_file(log) {
                                assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
                            }
                        } else {
                            // Packed children open their logs lazily. Exercise
                            // reopening when empty log entries already exist too.
                            std::fs::write(log, []).unwrap();
                        }
                    }
                }
                root = Graph::open(&path).unwrap();
            }
        }
        assert!(!trace
            .take()
            .iter()
            .any(|(step, _)| step.starts_with("log-")));
        let update = [name("after-open"), name("p"), name("o")];
        let later = [name("after-first-append"), name("p"), name("o")];
        for child in [false, true] {
            let slot = if child {
                path.join("named/0")
            } else {
                path.clone()
            };
            let graph = if child {
                &mut root.named[0].1
            } else {
                &mut root
            };
            // Empty writes and truncation must leave the first real append's sync pending.
            graph.commit_txn(&[]).unwrap();
            graph.apply_delta(&[], &[]).unwrap();
            graph.clear_txn().unwrap();
            graph.wal.log_mut().unwrap().truncate().unwrap();
            trace.take();
            graph.commit_txn(&[(true, None, update.clone())]).unwrap();
            assert_entry_synced(&trace.take(), &slot, "txn.log");
            graph
                .apply_delta(std::slice::from_ref(&update), &[])
                .unwrap();
            assert!(!trace.take().iter().any(|(step, _)|
                matches!(step.as_str(), "sync-data" | "log-file-synced" | "dir-synced")),
                "journal-covered WAL writes defer sync");
            graph.clear_txn().unwrap();
            assert_entry_synced(&trace.take(), &slot, "wal.log");
            graph.commit_txn(&[(true, None, later.clone())]).unwrap();
            graph
                .apply_delta(std::slice::from_ref(&later), &[])
                .unwrap();
            graph.clear_txn().unwrap();
            assert!(!trace
                .take()
                .iter()
                .any(|(step, _)| step.starts_with("log-")));
        }
        drop(root);
        for _ in 0..2 {
            let reopened = Graph::open(&path).unwrap();
            assert_triples(&reopened, &[triple(), update.clone(), later.clone()]);
            assert_triples(
                reopened.named_graph(&name("g0")).unwrap(),
                &[triple(), update.clone(), later.clone()],
            );
        }
    }
}

#[test]
fn interrupted_replacement_log_append_keeps_acknowledged_data() {
    for slot in ["", "named/0"] {
        for log in ["wal.log", "txn.log"] {
            for step in ["log-file-synced", "log-opened"] {
                let tmp = tempdir().unwrap();
                let path = tmp.path().join("store");
                let mut root = store(&path, 1);
                root.apply_delta(&[triple()], &[]).unwrap();
                root.apply_delta_to_named(0, &[triple()], &[]).unwrap();
                root.compact().unwrap();
                let failed = path.join(slot).join(log);
                let target = failed.clone();
                let graph = if slot.is_empty() {
                    &mut root
                } else {
                    &mut root.named[0].1
                };
                let update = [name("unacknowledged"), name("p"), name("o")];
                fault::crash_at(move |s, p| s == step && p == target);
                let result = if log == "wal.log" {
                    graph.apply_delta(std::slice::from_ref(&update), &[])
                } else {
                    graph.commit_txn(&[(true, None, update.clone())])
                };
                let hits = fault::disarm();
                assert!(
                    result.is_err(),
                    "first append must not be acknowledged after a sync error"
                );
                assert!(hits > 0, "log sync crash point was not reached");
                let pending = if log == "wal.log" {
                    graph.wal.log().unwrap().needs_entry_sync
                        .load(std::sync::atomic::Ordering::Acquire)
                } else {
                    assert!(graph.txn.as_ref().unwrap().poisoned());
                    graph.txn.as_ref().unwrap().needs_entry_sync
                        .load(std::sync::atomic::Ordering::Acquire)
                };
                assert!(pending, "a failed entry sync must remain pending");
                assert!(graph.apply_delta(&[triple()], &[]).is_err());
                drop(root);
                // Only model entry loss before the parent sync; afterwards its frame survives.
                if step == "log-file-synced" {
                    std::fs::remove_file(failed).unwrap();
                }
                let expected = |target| {
                    if step == "log-opened" && slot == target {
                        vec![triple(), update.clone()]
                    } else {
                        vec![triple()]
                    }
                };
                for _ in 0..2 {
                    let reopened = Graph::open(&path).unwrap();
                    assert_triples(&reopened, &expected(""));
                    assert_triples(
                        reopened.named_graph(&name("g0")).unwrap(),
                        &expected("named/0"),
                    );
                }
            }
        }
    }
}

#[test]
fn opening_a_clean_named_tree_issues_no_log_or_directory_syncs() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut seed = Graph::new();
    for i in 0..32 {
        let child = seed.ensure_named(&name(&format!("g{i}"))).unwrap();
        seed.named[child].1.ensure_named(&name("nested")).unwrap();
    }
    seed.save(&path).unwrap();
    for _ in 0..2 {
        let trace = SyncTrace::start();
        let root = Graph::open(&path).unwrap();
        assert_eq!(root.named.len(), 32);
        let events = trace.take();
        let syncs = events
            .iter()
            .filter(|(step, _)| {
                matches!(
                    step.as_str(),
                    "log-file-synced"
                        | "dir-synced"
                        | "file-synced"
                        | "journal-truncated"
                        | "wal-truncate"
                )
            })
            .count();
        assert_eq!(syncs, 0, "a clean open must not sync: {events:?}");
        drop(root);
    }
}

#[test]
fn recovery_syncs_redo_wal_entries_before_retiring_the_journal() {
    for interrupted in [None, Some(""), Some("named/0")] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let mut root = store(&path, 1);
        root.commit_txn(&[(true, None, triple()), (true, Some(name("g0")), triple())])
            .unwrap();
        drop(root);
        if let Some(slot) = interrupted {
            let target = path.join(slot).join("wal.log");
            let lost = target.clone();
            fault::crash_at(move |step, p| step == "log-file-synced" && p == target);
            assert!(Graph::open(&path).is_err());
            assert!(fault::disarm() > 0);
            assert!(std::fs::metadata(path.join("txn.log")).unwrap().len() > 0);
            std::fs::remove_file(lost).unwrap();
        }
        let trace = SyncTrace::start();
        let root = Graph::open(&path).unwrap();
        let events = trace.take();
        let retired = events
            .iter()
            .position(|(s, p)| s == "journal-truncated" && *p == path)
            .unwrap();
        for slot in [path.clone(), path.join("named/0")] {
            assert_entry_synced(&events[..retired], &slot, "wal.log");
        }
        assert_triples(&root, &[triple()]);
        assert_triples(&root.named[0].1, &[triple()]);
        drop(root);
        let reopened = Graph::open(&path).unwrap();
        assert_triples(&reopened, &[triple()]);
        assert_triples(&reopened.named[0].1, &[triple()]);
    }
}

#[cfg(unix)]
#[test]
fn saved_bases_are_synced_before_publication_and_journal_retirement() {
    for recovery in [false, true] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let mut root = store(&path, 0);
        root.commit_txn(&[(true, Some(name("g0")), triple())])
            .unwrap();
        let trace = SyncTrace::start();
        if recovery {
            drop(root);
            root = Graph::open(&path).unwrap();
        } else {
            let i = root.ensure_named(&name("g0")).unwrap();
            root.apply_delta_to_named(i, &[triple()], &[]).unwrap();
            root.clear_txn().unwrap();
        }
        let events = trace.take();
        let manifest = events
            .iter()
            .position(|(step, p)| step == "rename" && *p == path.join("named.bin.tmp"))
            .unwrap();
        let retired = events
            .iter()
            .rposition(|(step, p)| step == "journal-truncated" && *p == path)
            .unwrap();
        let child = path.join("named/0");
        let child_sync = events[..manifest]
            .iter()
            .rposition(|(step, p)| step == "dir-synced" && *p == child)
            .unwrap();
        for file in std::fs::read_dir(&child).unwrap() {
            let file = file.unwrap().path();
            if file.is_file()
                && !matches!(
                    file.file_name().unwrap().to_str(),
                    Some("wal.log" | "txn.log")
                )
            {
                assert!(
                    events[..child_sync]
                        .iter()
                        .any(|(step, p)| step == "file-synced" && *p == file),
                    "sync {file:?} before publication"
                );
            }
        }
        let named_sync = events[child_sync + 1..manifest]
            .iter()
            .position(|(step, p)| step == "dir-synced" && *p == path.join("named"))
            .unwrap()
            + child_sync
            + 1;
        assert!(events[named_sync + 1..manifest]
            .iter()
            .any(|(step, p)| step == "dir-synced" && *p == path));
        assert!(manifest < retired);
        drop(root);
        for _ in 0..2 {
            let reopened = Graph::open(&path).unwrap();
            assert_triples(reopened.named_graph(&name("g0")).unwrap(), &[triple()]);
        }
    }
}

#[cfg(unix)]
#[test]
fn compact_syncs_recursive_bases_before_retiring_the_old_tree() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut seed = Graph::new();
    let child = seed.ensure_named(&name("g0")).unwrap();
    seed.named[child].1.ensure_named(&name("nested")).unwrap();
    seed.save(&path).unwrap();
    let mut root = Graph::open(&path).unwrap();
    root.apply_delta(&[triple()], &[]).unwrap();
    root.apply_delta_to_named(0, &[triple()], &[]).unwrap();
    root.named[0]
        .1
        .apply_delta_to_named(0, &[triple()], &[])
        .unwrap();
    let trace = SyncTrace::start();
    root.compact().unwrap();
    let events = trace.take();
    let staging = staging_path(&path, "compact-new");
    let publish = events
        .iter()
        .position(|(step, p)| step == "rename" && *p == path)
        .unwrap();
    for relative in ["", "named/0", "named/0/named/0"] {
        let live = path.join(relative);
        let saved = staging.join(relative);
        let synced = events[..publish]
            .iter()
            .rposition(|(step, p)| step == "dir-synced" && *p == saved)
            .unwrap();
        for file in std::fs::read_dir(live).unwrap() {
            let file = file.unwrap();
            if file.file_type().unwrap().is_file()
                && !matches!(
                    file.file_name().to_str(),
                    Some("wal.log" | "txn.log" | dir_lock::INSIDE_LOCK)
                )
            {
                assert!(
                    events[..synced].iter().any(
                        |(step, p)| step == "file-synced" && *p == saved.join(file.file_name())
                    ),
                    "sync {:?} before the swap",
                    file.path()
                );
            }
        }
    }
    let swapped = events
        .iter()
        .position(|(step, p)| step == "rename" && *p == staging)
        .unwrap();
    let retire = events
        .iter()
        .position(|(step, p)| {
            step == "remove-entry" && p.starts_with(staging_path(&path, "compact-old"))
        })
        .unwrap();
    assert!(events[swapped + 1..retire]
        .iter()
        .any(|(step, p)| step == "dir-synced" && p == tmp.path()));
    drop(root);
    for _ in 0..2 {
        let reopened = Graph::open(&path).unwrap();
        assert_triples(&reopened, &[triple()]);
        assert_triples(&reopened.named[0].1, &[triple()]);
        assert_triples(&reopened.named[0].1.named[0].1, &[triple()]);
    }
}

#[test]
fn interrupted_named_deletions_reopen_the_complete_old_or_new_set() {
    for count in [1, 3] {
        for removed in 0..=count {
            for published in [false, true] {
                let tmp = tempdir().unwrap();
                let path = tmp.path().join("store");
                let mut root = store(&path, count);
                root.apply_delta(&[triple()], &[]).unwrap();
                for i in 0..count {
                    let t = [name(&format!("ack{i}")), name("p"), name("o")];
                    root.apply_delta_to_named(i, &[t], &[]).unwrap();
                }
                let survivors: Vec<_> = (0..count)
                    .filter(|&i| removed != count && removed != i)
                    .flat_map(|i| {
                        std::fs::read_dir(path.join("named").join(i.to_string()))
                            .unwrap()
                            .map(|entry| entry.unwrap().path())
                    })
                    .filter(|path| path.is_file())
                    .map(|path| {
                        let bytes = std::fs::read(&path).unwrap();
                        (path, bytes)
                    })
                    .collect();
                let target = if published {
                    path.join("named")
                } else {
                    path.join("named.bin.tmp")
                };
                fault::crash_at(move |step, p| {
                    if published {
                        step == "remove-tree" && p.starts_with(&target)
                    } else {
                        step == "rename" && p == target
                    }
                });
                let result = if removed == count {
                    root.drop_all_named_durable()
                } else {
                    root.drop_named_durable(&name(&format!("g{removed}")))
                        .map(|_| ())
                };
                let hits = fault::disarm();
                assert!(result.is_err());
                assert!(hits > 0);
                drop(root);
                for (file, bytes) in survivors {
                    assert_eq!(
                        std::fs::read(&file).unwrap(),
                        bytes,
                        "survivor {file:?} was rewritten"
                    );
                }
                for _ in 0..2 {
                    let reopened = Graph::open(&path).unwrap();
                    assert_triples(&reopened, &[triple()]);
                    let remaining = if !published {
                        count
                    } else if removed == count {
                        0
                    } else {
                        count - 1
                    };
                    assert_eq!(reopened.named.len(), remaining);
                    for i in 0..count {
                        let graph = reopened.named_graph(&name(&format!("g{i}")));
                        if published && (removed == count || removed == i) {
                            assert!(graph.is_none());
                        } else {
                            let graph = graph.unwrap();
                            assert_triples(
                                graph,
                                &[[name(&format!("ack{i}")), name("p"), name("o")]],
                            );
                            assert_eq!(
                                graph.wal.dir().unwrap(),
                                path.join("named").join(i.to_string())
                            );
                        }
                    }
                }
                let mut reopened = Graph::open(&path).unwrap();
                let fresh = reopened.ensure_named(&name("fresh")).unwrap();
                assert!(
                    reopened.named[fresh].1.is_empty(),
                    "orphan logs must not enter a new graph"
                );
                reopened
                    .apply_delta_to_named(fresh, &[triple()], &[])
                    .unwrap();
                drop(reopened);
                let reopened = Graph::open(&path).unwrap();
                let fresh = reopened.named_graph(&name("fresh")).unwrap();
                assert_triples(fresh, &[triple()]);
            }
        }
    }
}

#[cfg(windows)]
#[test]
fn directory_sync_is_a_noop_on_windows() {
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("file");
    std::fs::write(&file, b"unchanged").unwrap();
    for path in [tmp.path(), &file, &tmp.path().join("missing")] {
        fsync_dir(path).unwrap();
    }
    assert_eq!(std::fs::read(file).unwrap(), b"unchanged");
}

#[test]
fn compact_reclaims_sparse_slots_without_any_overlay() {
    fn level(graph: &mut Graph, nested: bool) -> &mut Graph {
        if nested {
            &mut graph.named[0].1
        } else {
            graph
        }
    }
    for nested in [false, true] {
        for trailing in [false, true] {
            for default_base in [false, true] {
                let tmp = tempdir().unwrap();
                let path = tmp.path().join("store");
                let layer_path = if nested {
                    path.join("named/0")
                } else {
                    path.clone()
                };
                let mut seed = Graph::new();
                if nested {
                    seed.ensure_named(&name("outer")).unwrap();
                }
                let layer = level(&mut seed, nested);
                if default_base {
                    layer.apply_delta(&[triple()], &[]).unwrap();
                }
                for i in 0..8 {
                    let n = name(&format!("g{i}"));
                    let slot = layer.ensure_named(&n).unwrap();
                    layer
                        .apply_delta_to_named(slot, &[[n, name("p"), name("o")]], &[])
                        .unwrap();
                }
                seed.save(&path).unwrap();
                let mut root = Graph::open(&path).unwrap();
                let keep = if trailing { 1 } else { 2 };
                for i in 1..8 - (keep - 1) {
                    level(&mut root, nested)
                        .drop_named_durable(&name(&format!("g{i}")))
                        .unwrap();
                }
                drop(root);
                let mut root = Graph::open(&path).unwrap();
                assert!(
                    !root.tree_has_overlay(),
                    "the complete tree has clean bases"
                );
                assert_eq!(level(&mut root, nested).next_slot, 8);
                let trace = SyncTrace::start();
                root.compact().unwrap();
                assert!(trace
                    .take()
                    .iter()
                    .any(|(step, p)| step == "rename" && *p == path));
                root.compact().unwrap();
                assert!(
                    !trace.take().iter().any(|(step, _)| step == "rename"),
                    "the second compact must not swap the base"
                );
                let manifest = read_named_manifest(&layer_path).unwrap().unwrap();
                assert_eq!(
                    manifest.next_slot as usize, keep,
                    "compaction must reclaim the allocation cursor"
                );
                assert_eq!(
                    manifest
                        .entries
                        .iter()
                        .map(|(slot, _)| *slot)
                        .collect::<Vec<_>>(),
                    (0..keep as u32).collect::<Vec<_>>()
                );
                assert_eq!(
                    std::fs::read_dir(layer_path.join("named")).unwrap().count(),
                    keep
                );
                drop(root);
                for _ in 0..2 {
                    let mut reopened = Graph::open(&path).unwrap();
                    trace.take();
                    reopened.compact().unwrap();
                    assert!(
                        !trace.take().iter().any(|(step, _)| step == "rename"),
                        "compaction must stay settled after reopening"
                    );
                    let layer = level(&mut reopened, nested);
                    assert_eq!(layer.len(), usize::from(default_base));
                    assert_eq!(layer.named.len(), keep);
                    for (n, sub) in &layer.named {
                        assert_triples(sub, &[[n.clone(), name("p"), name("o")]]);
                    }
                }
                let mut root = Graph::open(&path).unwrap();
                let layer = level(&mut root, nested);
                let next = layer.ensure_named(&name("after-compact")).unwrap();
                assert_eq!(
                    layer.named[next].1.wal.dir().unwrap(),
                    layer_path.join("named").join(keep.to_string())
                );
                assert!(layer.named[next].1.is_empty());
                drop(root);
                let mut root = Graph::open(&path).unwrap();
                assert!(level(&mut root, nested)
                    .named_graph(&name("after-compact"))
                    .unwrap()
                    .is_empty());
            }
        }
    }
}

#[test]
fn durability_barrier_preserves_open_mapped_files_and_logs() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    Graph::load_dataset(
        "<http://example/s> <http://example/p> <http://example/o> .\n\
         <http://example/s> <http://example/p> <http://example/o> <http://example/g0> .",
        "nquads",
    )
    .unwrap()
    .save(&path)
    .unwrap();
    let root = Graph::open(&path).unwrap();
    let child = path.join("named/0");
    let files = [
        path.join("dict-terms.bin"),
        path.join("wal.log"),
        child.join("dict-terms.bin"),
        child.join("wal.log"),
    ];
    let before = files.each_ref().map(|file| std::fs::read(file).unwrap());
    durability_barrier(&path, &[&child]).unwrap();
    for (file, bytes) in files.iter().zip(before) {
        assert_eq!(std::fs::read(file).unwrap(), bytes, "{}", file.display());
    }
    assert_eq!(root.len(), 1);
    assert_eq!(root.named_graph(&name("g0")).unwrap().len(), 1);

    let missing = path.join("missing.bin");
    assert_eq!(
        fsync_file(&missing).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    assert!(!missing.exists());
}

#[test]
fn detached_child_survives_sibling_create_and_drop() {
    for create in [false, true] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let mut root = store(&path, 2);
        let (n, mut child) = root.pop_named().unwrap();
        if create {
            root.ensure_named(&name("new")).unwrap();
        } else {
            root.drop_named_durable(&name("g0")).unwrap();
        }
        child.apply_delta(&[triple()], &[]).unwrap();
        drop(child);
        drop(root);
        let reopened = Graph::open(&path).unwrap();
        assert_eq!(reopened.named_graph(&n).unwrap().len(), 1);
    }
}

#[test]
fn stale_child_drop_changes_only_the_attached_set() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut root = store(&path, 4);
    let (_, stale) = root.remove_named_at(1);
    root.drop_named_durable(&name("g0")).unwrap();
    root.apply_delta(&[triple()], &[]).unwrap();
    root.compact().unwrap();
    // The rewrite assigns g3 to slot 1, which the detached handle previously held.
    root.push_named(name("old"), stale);
    assert!(root.drop_named_durable(&name("old")).unwrap());
    let i = root.ensure_named(&name("g3")).unwrap();
    root.apply_delta_to_named(i, &[triple()], &[]).unwrap();
    drop(root);
    let reopened = Graph::open(&path).unwrap();
    assert_eq!(reopened.named_graph(&name("g3")).unwrap().len(), 1);
    assert_eq!(reopened.named_graph(&name("g2")).unwrap().len(), 0);
    assert!(path.join("named/0").is_dir());
    assert!(path.join("named/1").is_dir());
}

#[test]
fn stale_child_refuses_manifest_republication() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut root = store(&path, 2);
    let (n, stale) = root.pop_named().unwrap();
    root.apply_delta(&[triple()], &[]).unwrap();
    root.compact().unwrap();
    root.push_named(n, stale);
    assert!(root.ensure_named(&name("new")).is_err());
    assert_eq!(
        read_named_manifest(&path).unwrap().unwrap().entries.len(),
        1
    );
}

#[test]
fn duplicate_check_includes_the_dropped_child() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut root = store(&path, 2);
    let mut alias =
        Graph::open_dir(&path.join("named/1"), root.lock.clone(), true, Role::Child).unwrap();
    alias.tree = root.tree.clone();
    alias.generation = root.generation;
    root.push_named(name("g1"), alias);
    assert!(root.drop_named_durable(&name("g1")).is_err());
    assert!(path.join("named/1").is_dir());
    assert_eq!(
        read_named_manifest(&path).unwrap().unwrap().entries.len(),
        2
    );
}

#[test]
fn invalid_declared_layout_leaves_all_slots_intact() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    drop(store(&path, 2));
    let mut manifest = read_named_manifest(&path).unwrap().unwrap();
    manifest.entries[1].0 = 3;
    write_named_manifest(&path, &manifest.entries, 4).unwrap();
    let before = std::fs::read(path.join("named/1/dict-meta.bin")).unwrap();
    let err = Graph::open(&path).err().expect("invalid layout");
    let missing = path.join("named").join("3").display().to_string();
    assert!(err.to_string().contains(missing.as_str()), "{err}");
    assert_eq!(
        std::fs::read(path.join("named/1/dict-meta.bin")).unwrap(),
        before
    );
    assert!(path.join("named/0").is_dir());
}

#[test]
fn declared_slots_require_real_child_directories_before_cleanup() {
    for file in [false, true] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        drop(store(&path, 2));
        let slot = path.join("named/1");
        if file {
            std::fs::remove_dir_all(&slot).unwrap();
            std::fs::write(&slot, b"preserve").unwrap();
        } else {
            write_store_marker(&slot, Role::Root).unwrap();
        }
        let orphan = path.join("named/9");
        std::fs::create_dir(&orphan).unwrap();
        std::fs::write(orphan.join("preserve"), b"preserve").unwrap();
        assert!(Graph::open(&path).is_err());
        assert_eq!(std::fs::read(orphan.join("preserve")).unwrap(), b"preserve");
        assert!(path.join("named/0").is_dir());
    }
}

#[cfg(unix)]
#[test]
fn linked_named_container_is_refused_before_open_or_drop_all() {
    use std::os::unix::fs::symlink;
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut root = store(&path, 1);
    let elsewhere = tmp.path().join("children");
    std::fs::rename(path.join("named"), &elsewhere).unwrap();
    symlink(&elsewhere, path.join("named")).unwrap();
    let before = std::fs::read(path.join(NAMED_MANIFEST)).unwrap();
    assert!(root.drop_all_named_durable().is_err());
    assert_eq!(std::fs::read(path.join(NAMED_MANIFEST)).unwrap(), before);
    drop(root);
    assert!(Graph::open(&path).is_err());
    assert!(elsewhere.join("0").is_dir());
}

#[test]
fn unremovable_undeclared_slot_does_not_fail_open() {
    const CHILD_STORE: &str = "SPARQ_TEST_UNREMOVABLE_SLOT_STORE";
    if let Some(path) = std::env::var_os(CHILD_STORE) {
        let path = std::path::PathBuf::from(path);
        let failed = path.join("named/9");
        fault::fail_when(move |step, p| step == "remove-tree" && p == failed);
        let opened = Graph::open(&path);
        assert_eq!(fault::disarm(), 1);
        assert_eq!(opened.unwrap().named().len(), 1);
        assert!(path.join("named/9").is_dir());
        return;
    }
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    drop(store(&path, 1));
    std::fs::create_dir(path.join("named/9")).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "layout_tests::unremovable_undeclared_slot_does_not_fail_open",
            "--nocapture",
        ])
        .env(CHILD_STORE, &path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let warning = String::from_utf8(output.stderr).unwrap();
    assert!(warning.contains("warning:"), "{warning}");
    assert!(
        warning.contains(&path.join("named/9").display().to_string()),
        "{warning}"
    );
    assert!(path.join("named/9").is_dir());
}

#[test]
fn second_open_cannot_sweep_an_inflight_slot() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut root = store(&path, 1);
    let slot = root.claim_named_slot(&path.join("named")).unwrap();
    let inflight = path.join("named").join(slot.to_string());
    std::fs::write(inflight.join("pending"), b"pending").unwrap();
    for readonly in [false, true] {
        let err = if readonly {
            Graph::open_read_only(&path)
        } else {
            Graph::open(&path)
        }
        .err()
        .expect("store held");
        assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
        assert_eq!(std::fs::read(inflight.join("pending")).unwrap(), b"pending");
    }
    drop(root);
    let reader = Graph::open_read_only(&path).unwrap();
    assert!(inflight.is_dir());
    drop(reader);
    drop(Graph::open(&path).unwrap());
    assert!(!inflight.exists());
}

#[test]
fn slot_reservation_skips_existing_and_freezes_on_other_errors() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut root = store(&path, 1);
    std::fs::create_dir(path.join("named/1")).unwrap();
    let i = root.ensure_named(&name("fresh")).unwrap();
    assert_eq!(root.named[i].1.named_slot_in(&path.join("named")), Some(2));
    let failed = path.join("named/3");
    fault::fail_when(move |step, p| step == "reserve-slot" && p == failed);
    assert!(root.ensure_named(&name("failed")).is_err());
    assert_eq!(fault::disarm(), 1);
    assert!(root.is_frozen());
    assert!(root.apply_delta(&[triple()], &[]).is_err());
}

#[test]
fn last_child_drop_records_the_container() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut root = store(&path, 2);
    let (_, mut detached) = root.pop_named().unwrap();
    // Exercise cleanup of a previously undeclared child under the emptying container.
    write_named_manifest(&path, &[(0, name("g0"))], 2).unwrap();
    root.drop_named_durable(&name("g0")).unwrap();
    assert!(detached.apply_delta(&[triple()], &[]).is_err());
}

#[test]
fn duplicate_and_drop_all_work_counts_are_linear() {
    fn cost(count: usize) -> (usize, usize) {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let mut root = store(&path, count);
        layout_cost::reset();
        root.ensure_named(&name("fresh")).unwrap();
        assert_eq!(layout_cost::counts().0, count);
        layout_cost::reset();
        root.drop_named_durable(&name("fresh")).unwrap();
        let probes = layout_cost::counts().0;
        assert_eq!(probes, count + 1);
        layout_cost::reset();
        root.drop_all_named_durable().unwrap();
        (probes, layout_cost::counts().1)
    }
    let small = cost(8);
    let large = cost(16);
    assert_eq!(large.0 - 1, 2 * (small.0 - 1));
    assert_eq!(small.1, 1);
    assert_eq!(large.1, 1);
}

#[test]
fn aggregate_replay_reservation_errors_preserve_both_logs() {
    for journal in [false, true] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let mut root = store(&path, 0);
        for _ in 0..2 {
            if journal {
                root.commit_txn(&[(true, None, triple())]).unwrap();
            } else {
                root.apply_delta(&[triple()], &[]).unwrap();
            }
        }
        drop(root);
        let log = path.join(if journal { "txn.log" } else { "wal.log" });
        let before = std::fs::read(&log).unwrap();
        let mut seen = 0;
        fault::fail_when(move |step, _| {
            if step != "reserve-output" {
                return false;
            }
            seen += 1;
            seen == 2
        });
        assert!(Graph::open(&path).is_err());
        assert_eq!(fault::disarm(), 1);
        assert_eq!(std::fs::read(&log).unwrap(), before);
    }
}

#[test]
fn root_cache_sync_errors_refuse_saves_builds_and_publication() {
    const NT: &[u8] = b"<http://example/s> <http://example/p> \"7\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";
    for file in [NUMERIC_CACHE_FILE, TEMPORAL_CACHE_FILE, "predstats.bin"] {
        for operation in ["save", "save-compressed", "build", "build-quads", "create"] {
            let tmp = tempdir().unwrap();
            let path = tmp.path().join("store");
            let _serial = io_fault::lock();
            if operation == "create" {
                let mut root = store(&path, 1);
                let before = std::fs::read(path.join(NAMED_MANIFEST)).unwrap();
                let _fault = io_fault::fail_sync_for(&path.join(file));
                assert!(root.ensure_named(&name("fresh")).is_err(), "{file}");
                assert_eq!(std::fs::read(path.join(NAMED_MANIFEST)).unwrap(), before);
                assert!(root.is_frozen());
            } else {
                let _fault = io_fault::fail_sync_for(&path.join(file));
                let graph = Graph::load_dataset(std::str::from_utf8(NT).unwrap(), "nt").unwrap();
                let result = match operation {
                    "save" => graph.save(&path).map_err(|e| e.to_string()),
                    "save-compressed" => graph.save_compressed(&path).map_err(|e| e.to_string()),
                    "build" => Graph::build_external_opts(NT, "ntriples", &path, 2, false),
                    "build-quads" => Graph::build_external_quads(NT, "nquads", &path, 2),
                    _ => unreachable!(),
                };
                assert!(result.is_err(), "{operation}: {file}");
                assert!(result.unwrap_err().contains("injected fsync fault"));
                assert!(!path.join(NAMED_MANIFEST).exists());
            }
        }
    }
}

#[test]
fn replay_output_capacity_overflow_is_an_error() {
    let mut out = Vec::<TxnOp>::new();
    assert!(reserve_replay_output(&mut out, usize::MAX, Path::new("txn.log")).is_err());
    assert!(out.is_empty());
}

#[test]
fn wal_truncation_error_freezes_root_and_children() {
    for (children, child) in [(0, false), (1, false), (1, true)] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let mut root = store(&path, children);
        // Migrate any full child first so the next compaction only truncates logs.
        root.compact().unwrap();
        let target = if child {
            path.join("named/0")
        } else {
            path.clone()
        };
        std::fs::write(target.join("wal.log"), []).unwrap();
        fault::fail_when(move |step, p| step == "wal-truncate" && p == target);
        assert!(root.compact().is_err());
        assert_eq!(fault::disarm(), 1);
        assert!(root.is_frozen());
        assert!(root.apply_delta(&[triple()], &[]).is_err());
        if children > 0 {
            assert!(root.apply_delta_to_named(0, &[triple()], &[]).is_err());
        }
        drop(root);
        let reopened = Graph::open(&path).unwrap();
        assert_eq!(reopened.len(), 0);
        assert_eq!(reopened.named().len(), children);
        if children > 0 {
            assert_eq!(reopened.named_graph(&name("g0")).unwrap().len(), 0);
        }
    }
}

#[test]
fn journal_clear_error_refuses_writes_across_the_tree() {
    for child in [false, true] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let mut root = store(&path, 2);
        root.apply_delta(&[triple()], &[]).unwrap();
        let target = if child {
            &mut root.named[0].1
        } else {
            &mut root
        };
        target.commit_txn(&[(true, None, triple())]).unwrap();
        let log = target.wal.dir().unwrap().join("txn.log");
        let before = std::fs::read(&log).unwrap();
        let failing = log.clone();
        fault::fail_when(move |step, path| step == "sync-data" && path == failing);
        assert!(target.clear_txn().is_err());
        assert_eq!(fault::disarm(), 1);
        assert_eq!(std::fs::read(&log).unwrap(), before);
        assert!(root.is_frozen());
        assert!(root.apply_delta(&[triple()], &[]).is_err());
        for index in 0..2 {
            assert!(root.apply_delta_to_named(index, &[triple()], &[]).is_err());
        }
        assert!(root.commit_txn(&[(true, None, triple())]).is_err());
        drop(root);
        let reopened = Graph::open(&path).unwrap();
        assert_eq!(reopened.len(), 1);
        assert_eq!(
            reopened.named_graph(&name("g0")).unwrap().len(),
            usize::from(child)
        );
    }
}

#[test]
fn wal_append_error_refuses_writes_across_the_tree() {
    for (journal, child) in [(false, false), (false, true), (true, false), (true, true)] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let _serial = io_fault::lock();
        let mut root = store(&path, 2);
        root.apply_delta(&[triple()], &[]).unwrap();
        root.apply_delta_to_named(0, &[triple()], &[]).unwrap();
        let unacknowledged = [name("unacknowledged"), name("p"), name("o")];
        let point = if journal {
            &io_fault::JOURNAL_DROP_TAIL
        } else {
            &io_fault::WAL_DROP_TAIL
        };
        io_fault::arm(point, 1);
        let target = if child {
            &mut root.named[1].1
        } else {
            &mut root
        };
        let failed = if journal {
            target.commit_txn(&[(true, None, unacknowledged.clone())])
        } else {
            target.apply_delta(std::slice::from_ref(&unacknowledged), &[])
        };
        assert!(failed.is_err());
        assert!(root.is_frozen());
        assert!(root
            .apply_delta(std::slice::from_ref(&unacknowledged), &[])
            .is_err());
        for index in 0..2 {
            assert!(root
                .apply_delta_to_named(index, std::slice::from_ref(&unacknowledged), &[])
                .is_err());
        }
        assert!(root.commit_txn(&[(true, None, unacknowledged)]).is_err());
        drop(root);
        let reopened = Graph::open(&path).unwrap();
        assert_eq!(reopened.len(), 1);
        assert!(reopened.id_of(&name("unacknowledged")).is_none());
        assert_eq!(reopened.named_graph(&name("g0")).unwrap().len(), 1);
        assert_eq!(reopened.named_graph(&name("g1")).unwrap().len(), 0);
    }
}

#[test]
fn slot_records_are_retained_until_a_tree_swap() {
    for count in [8, 16] {
        let tree = TreeState::detached();
        layout_cost::reset();
        for i in 0..count {
            tree.record_replacement(&Path::new("store/named").join(i.to_string()));
        }
        assert_eq!(layout_cost::counts().1, count);
        assert_eq!(
            layout_cost::counts().2,
            0,
            "slot records must not scan the log"
        );
        assert_eq!(tree.layout.lock().unwrap().replaced.len(), count);
        tree.record_tree_replacement(Path::new("store"));
        assert_eq!(layout_cost::counts().2, count + 1);
        assert_eq!(tree.layout.lock().unwrap().replaced.len(), 1);
    }
}

#[test]
fn invalid_layout_preserves_recorded_child_staging_before_recovery() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    drop(store(&path, 2));
    let child = path.join("named/0");
    let staging = staging_path(&child, "compact-old");
    let id = read_marker(&child).unwrap().unwrap().id.unwrap();
    std::fs::rename(&child, &staging).unwrap();
    mark_staging(&staging, "compact-old", &id).unwrap();
    let mut manifest = read_named_manifest(&path).unwrap().unwrap();
    manifest.entries[1].0 = 3;
    write_named_manifest(&path, &manifest.entries, 4).unwrap();
    let before = std::fs::read(staging.join("dict-meta.bin")).unwrap();
    let err = Graph::open(&path).err().expect("invalid declared layout");
    let missing = path.join("named").join("3").display().to_string();
    assert!(err.to_string().contains(missing.as_str()), "{err}");
    assert!(!child.exists());
    assert_eq!(
        std::fs::read(staging.join("dict-meta.bin")).unwrap(),
        before
    );
    assert!(staging.join(STAGING_MARKER).is_file());
    assert!(path.join("named/1").is_dir());
}

#[test]
fn nested_layout_validation_precedes_slot_cleanup() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut root = store(&path, 2);
    root.named[1].1.ensure_named(&name("nested")).unwrap();
    drop(root);
    let child = path.join("named/1");
    write_named_manifest(&child, &[(4, name("nested"))], 5).unwrap();
    let orphan = path.join("named/9");
    std::fs::create_dir(&orphan).unwrap();
    std::fs::write(orphan.join("preserve"), b"preserve").unwrap();
    let sibling_orphan = path.join("named/0/named/9");
    std::fs::create_dir_all(&sibling_orphan).unwrap();
    std::fs::write(sibling_orphan.join("preserve"), b"preserve").unwrap();
    assert!(Graph::open(&path).is_err());
    assert_eq!(std::fs::read(orphan.join("preserve")).unwrap(), b"preserve");
    assert_eq!(
        std::fs::read(sibling_orphan.join("preserve")).unwrap(),
        b"preserve"
    );
    assert!(child.join("named/0").is_dir());
}

#[test]
fn undeclared_root_store_is_preserved_during_cleanup() {
    for legacy in [false, true] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        drop(store(&path, 1));
        let outside = tmp.path().join("other");
        Graph::load_dataset(
            "<http://example/s> <http://example/p> <http://example/o> .",
            "ntriples",
        )
        .unwrap()
        .save(&outside)
        .unwrap();
        if legacy {
            std::fs::remove_file(outside.join(STORE_MARKER)).unwrap();
        }
        let orphan = path.join("named/9");
        std::fs::rename(&outside, &orphan).unwrap();
        let before = std::fs::read(orphan.join("dict-meta.bin")).unwrap();
        let mut opened = Graph::open(&path).unwrap();
        assert_eq!(std::fs::read(orphan.join("dict-meta.bin")).unwrap(), before);
        assert!(opened.drop_all_named_durable().is_err());
        assert_eq!(std::fs::read(orphan.join("dict-meta.bin")).unwrap(), before);
    }
}

fn assert_drop_refuses_undeclared_store(legacy: bool) {
    fn image_files(path: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in std::fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                for (relative, bytes) in image_files(&entry.path()) {
                    files.insert(
                        std::path::PathBuf::from(entry.file_name()).join(relative),
                        bytes,
                    );
                }
            } else {
                files.insert(
                    entry.file_name().into(),
                    std::fs::read(entry.path()).unwrap(),
                );
            }
        }
        files
    }

    for all in [false, true] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let base = [name("base"), name("p"), name("o")];
        let mut seed = Graph::new();
        seed.apply_delta(std::slice::from_ref(&base), &[]).unwrap();
        let graph = name("declared");
        let slot = seed.ensure_named(&graph).unwrap();
        seed.apply_delta_to_named(slot, &[triple()], &[]).unwrap();
        seed.save(&path).unwrap();

        let outside = tmp.path().join("other");
        seed.save(&outside).unwrap();
        if legacy {
            std::fs::remove_file(outside.join(STORE_MARKER)).unwrap();
        }
        let residue = path.join("named/9");
        std::fs::rename(&outside, &residue).unwrap();
        let before = image_files(&residue);
        let manifest = std::fs::read(path.join(NAMED_MANIFEST)).unwrap();
        let mut root = Graph::open(&path).unwrap();
        assert_eq!(root.named.len(), 1);
        assert_eq!(
            read_named_manifest(&path).unwrap().unwrap().entries,
            vec![(0, graph.clone())]
        );
        assert_eq!(image_files(&residue), before);
        let err = if all {
            root.drop_all_named_durable().unwrap_err()
        } else {
            root.drop_named_durable(&graph).unwrap_err()
        };
        assert!(err.contains(&residue.display().to_string()), "{err}");
        for kind in ["drop-new", "drop-old"] {
            assert!(!staging_path(&path.join("named"), kind).exists());
        }
        assert_eq!(std::fs::read(path.join(NAMED_MANIFEST)).unwrap(), manifest);
        assert_eq!(image_files(&residue), before);
        drop(root);

        let mut reopened = Graph::open(&path).unwrap();
        assert_eq!(reopened.named.len(), 1);
        let triples = |g: &Graph| {
            g.iter_ids()
                .map(|spo| spo.map(|id| g.dict.term(id)))
                .collect::<Vec<_>>()
        };
        assert_eq!(triples(&reopened), vec![base.clone()]);
        assert_eq!(
            triples(reopened.named_graph(&graph).unwrap()),
            vec![triple()]
        );
        // Log idempotent inserts to confirm both graphs reopened writable.
        reopened.apply_delta(&[base], &[]).unwrap();
        reopened.apply_delta_to_named(0, &[triple()], &[]).unwrap();
        assert_eq!(image_files(&residue), before);
    }
}

#[test]
fn drop_refuses_undeclared_root_store_before_publication() {
    assert_drop_refuses_undeclared_store(false);
}

#[test]
fn drop_refuses_undeclared_unmarked_store_before_publication() {
    assert_drop_refuses_undeclared_store(true);
}

#[test]
fn drops_accept_removable_residue_and_legacy_declared_slots() {
    for all in [false, true] {
        for residue in [false, true] {
            let tmp = tempdir().unwrap();
            let path = tmp.path().join("store");
            drop(store(&path, 1));
            let child = path.join("named/0");
            std::fs::remove_file(child.join(STORE_MARKER)).unwrap();
            let mut root = Graph::open(&path).unwrap();
            assert_eq!(read_store_marker(&child).unwrap(), Some(Role::Child));
            if residue {
                let orphan = path.join("named/9");
                std::fs::create_dir(&orphan).unwrap();
                std::fs::write(orphan.join("discard"), b"discard").unwrap();
            }
            if all {
                root.drop_all_named_durable().unwrap();
            } else {
                assert!(root.drop_named_durable(&name("g0")).unwrap());
            }
            assert!(!path.join("named").exists());
            drop(root);
            assert!(Graph::open(&path).unwrap().named.is_empty());
        }
    }
}

#[test]
fn single_drop_keeps_unremovable_residue_when_the_container_survives() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut root = store(&path, 2);
    let outside = tmp.path().join("other");
    Graph::new().save(&outside).unwrap();
    let residue = path.join("named/9");
    std::fs::rename(&outside, &residue).unwrap();
    let marker = std::fs::read(residue.join(STORE_MARKER)).unwrap();
    assert!(root.drop_named_durable(&name("g0")).unwrap());
    assert_eq!(root.named.len(), 1);
    assert_eq!(std::fs::read(residue.join(STORE_MARKER)).unwrap(), marker);
    assert!(!path.join("named/0").exists());
    drop(root);
    let reopened = Graph::open(&path).unwrap();
    assert_eq!(reopened.named.len(), 1);
    assert!(reopened.named_graph(&name("g1")).is_some());
    assert_eq!(std::fs::read(residue.join(STORE_MARKER)).unwrap(), marker);
}

#[test]
fn journal_upgrade_preserves_existing_temporary_file_links() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    drop(store(&path, 0));
    let meta = path.join("dict-meta.bin");
    let mut bytes = std::fs::read(&meta).unwrap();
    bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
    std::fs::write(&meta, bytes).unwrap();
    let preserved = tmp.path().join("preserved.bin");
    std::fs::write(&preserved, b"preserve").unwrap();
    std::fs::hard_link(&preserved, path.join("dict-meta.bin.tmp")).unwrap();
    let mut root = Graph::open(&path).unwrap();
    root.commit_txn_ops(&[TxnOp::Create(name("fresh"))])
        .unwrap();
    assert_eq!(std::fs::read(&preserved).unwrap(), b"preserve");
    drop(root);
    assert!(Graph::open(&path)
        .unwrap()
        .named_graph(&name("fresh"))
        .is_some());
}

#[test]
fn journal_upgrade_publication_error_prevents_frame_append() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    drop(store(&path, 0));
    let meta = path.join("dict-meta.bin");
    let mut before = std::fs::read(&meta).unwrap();
    before[4..8].copy_from_slice(&1u32.to_le_bytes());
    std::fs::write(&meta, &before).unwrap();
    let mut root = Graph::open(&path).unwrap();
    let temporary = path.join("dict-meta.bin.tmp");
    fault::fail_when(move |step, p| step == "rename" && p == temporary);
    assert!(root
        .commit_txn_ops(&[TxnOp::Create(name("fresh"))])
        .is_err());
    assert_eq!(fault::disarm(), 1);
    assert!(root.is_frozen());
    assert_eq!(std::fs::read(&meta).unwrap(), before);
    assert!(std::fs::read(path.join("txn.log")).unwrap().is_empty());
    drop(root);
    assert!(Graph::open(&path).unwrap().named().is_empty());
}

#[test]
fn nested_layout_validation_precedes_retained_container_cleanup() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut root = store(&path, 1);
    root.named[0].1.ensure_named(&name("nested")).unwrap();
    let named = path.join("named");
    let old = staging_path(&named, "drop-old");
    root.named[0]
        .1
        .save_unlocked(&old.join("0"), Role::Child)
        .unwrap();
    drop(root);
    let id = read_marker(&path).unwrap().unwrap().id.unwrap();
    mark_staging(&old, "drop-old", &id).unwrap();
    write_named_manifest(&named.join("0"), &[(4, name("nested"))], 5).unwrap();
    let retained = old.join("0/named/0/dict-meta.bin");
    let before = std::fs::read(&retained).unwrap();
    assert!(Graph::open(&path).is_err());
    assert_eq!(std::fs::read(&retained).unwrap(), before);
    assert!(old.join(STAGING_MARKER).is_file());
}

#[test]
fn declared_nested_swaps_remain_recoverable_during_container_recovery() {
    for (has_new, has_old, record_new, record_old) in [
        (true, true, true, false),
        (true, true, false, true),
        (false, true, false, true),
        (true, false, true, false),
    ] {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("store");
        let mut root = store(&path, 1);
        let child = &mut root.named[0].1;
        child.ensure_named(&name("nested")).unwrap();
        child.apply_delta_to_named(0, &[triple()], &[]).unwrap();
        let leaf = path.join("named/0/named/0");
        let new = staging_path(&leaf, "compact-new");
        let old = staging_path(&leaf, "compact-old");
        let id = read_marker(&leaf).unwrap().unwrap().id.unwrap();
        if has_new {
            child.named[0].1.save_unlocked(&new, Role::Child).unwrap();
            write_marker(&new, Role::Child, &id).unwrap();
            if record_new {
                mark_staging(&new, "compact-new", &id).unwrap();
            }
        }
        drop(root);
        if has_old {
            std::fs::rename(&leaf, &old).unwrap();
            if record_old {
                mark_staging(&old, "compact-old", &id).unwrap();
            }
        } else {
            std::fs::remove_dir_all(&leaf).unwrap();
        }
        let residue = staging_path(&path.join("named"), "drop-new");
        std::fs::create_dir(&residue).unwrap();
        let root_id = read_marker(&path).unwrap().unwrap().id.unwrap();
        mark_staging(&residue, "drop-new", &root_id).unwrap();
        assert!(Graph::open_read_only(&path).is_err());
        for _ in 0..2 {
            let reopened = Graph::open(&path).unwrap();
            let child = reopened.named_graph(&name("g0")).unwrap();
            assert_eq!(child.named_graph(&name("nested")).unwrap().len(), 1);
        }
        assert!(!old.exists());
        assert!(!new.exists());
        assert!(!residue.exists());
    }
}

#[test]
fn undeclared_slot_with_a_held_lock_is_preserved_until_released() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    drop(store(&path, 1));
    let orphan = path.join("named/9");
    std::fs::create_dir(&orphan).unwrap();
    write_store_marker(&orphan, Role::Child).unwrap();
    let lock = std::fs::File::create(orphan.join("descendant.lock")).unwrap();
    fs4::FileExt::try_lock(&lock).unwrap();
    drop(Graph::open(&path).unwrap());
    assert!(orphan.join("descendant.lock").exists());
    drop(lock);
    drop(Graph::open(&path).unwrap());
    assert!(!orphan.exists());
}

#[cfg(unix)]
#[test]
fn unsupported_directory_sync_is_an_error() {
    let tmp = tempdir().unwrap();
    fsync_dir(tmp.path()).unwrap();
    fsync_dir(&tmp.path().join("absent")).unwrap();
    let file = tmp.path().join("file");
    std::fs::write(&file, b"sync fixture").unwrap();
    let blocked = file.join("child");
    let expected = std::fs::File::open(&blocked).unwrap_err().kind();
    assert_ne!(expected, std::io::ErrorKind::NotFound);
    assert_eq!(fsync_dir(&blocked).unwrap_err().kind(), expected);
    assert_eq!(
        fsync_dir(Path::new("/dev/null")).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
}

#[test]
fn journal_size_policy_checkpoints_after_materialization() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("store");
    let mut graph = store(&path, 0);
    let small = triple();
    graph.commit_txn(&[(true, None, small.clone())]).unwrap();
    graph.apply_delta(&[small], &[]).unwrap();
    graph.finish_txn().unwrap();
    let journal = TxnJournal::path(&path);
    let retained = std::fs::read(&journal).unwrap();
    assert!(!retained.is_empty());
    graph.tree.checkpoint_if_due().unwrap();
    assert_eq!(std::fs::read(&journal).unwrap(), retained);

    let near = [
        name("near-limit"), name("p"),
        Literal::new_simple_literal("x".repeat(127 * 1024)).into(),
    ];
    graph.commit_txn(&[(true, None, near.clone())]).unwrap();
    graph.apply_delta(&[near], &[]).unwrap();
    graph.finish_txn().unwrap();
    assert!(journal.metadata().unwrap().len() > 127 * 1024);
    assert!(journal.metadata().unwrap().len() < 128 * 1024);

    let triple = [
        name("large"), name("p"), Literal::new_simple_literal("x".repeat(1024)).into(),
    ];
    graph.commit_txn(&[(true, None, triple.clone())]).unwrap();
    graph.apply_delta(&[triple], &[]).unwrap();
    assert!(journal.metadata().unwrap().len() > 128 * 1024);
    graph.finish_txn().unwrap();
    assert_eq!(journal.metadata().unwrap().len(), 0);
    drop(graph);
    assert_eq!(Graph::open(&path).unwrap().len(), 3);
}
