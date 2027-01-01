//! Opening a store leaves its named-graph slots closed until each is first used.
//! `tests/deferred_slot_pool.rs` checks that opening one never waits for the Rayon pool.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}
fn tempdir() -> TempDir {
    let path = std::env::temp_dir().join(format!("sparq-lazy-slots-{}", random_id()));
    std::fs::create_dir(&path).unwrap();
    TempDir(std::fs::canonicalize(path).unwrap())
}

fn iri(s: &str) -> Term {
    Term::NamedNode(NamedNode::new(format!("http://example.org/{s}")).unwrap())
}
fn graph_name(i: usize) -> Term {
    iri(&format!("resource/{i}"))
}
fn triple(i: usize, v: usize) -> [Term; 3] {
    [graph_name(i), iri("p"), iri(&format!("value/{v}"))]
}

type Model = BTreeMap<usize, BTreeSet<usize>>;

/// One journaled update inserting `v` into graph `i`, materialized as a writer does.
fn write(graph: &mut Graph, i: usize, v: usize) {
    let name = graph_name(i);
    graph
        .commit_txn_ops(&[
            TxnOp::Create(name.clone()),
            TxnOp::Insert {
                slot: Some(name.clone()),
                triple: triple(i, v),
            },
        ])
        .unwrap();
    let at = graph.ensure_named(&name).unwrap();
    graph
        .apply_delta_to_named(at, &[triple(i, v)], &[])
        .unwrap();
    graph.finish_txn().unwrap();
}

/// A store with `count` WAL-only named graphs written through journal groups.
fn create(dir: &Path, count: usize) -> (Graph, Model) {
    let mut graph = Graph::open_or_create(dir, &Graph::new()).unwrap();
    let mut model = Model::new();
    let all: Vec<usize> = (0..count).collect();
    for chunk in all.chunks(64) {
        graph.begin_group().unwrap();
        for &i in chunk {
            write(&mut graph, i, 0);
            model.entry(i).or_default().insert(0);
        }
        graph.commit_group().unwrap();
    }
    (graph, model)
}

fn contents(graph: &Graph) -> BTreeSet<String> {
    graph
        .iter_ids()
        .map(|ids| ids.map(|id| graph.dict.term(id).to_string()).join(" "))
        .collect()
}
fn expected(i: usize, values: &BTreeSet<usize>) -> BTreeSet<String> {
    values
        .iter()
        .map(|&v| triple(i, v).map(|t| t.to_string()).join(" "))
        .collect()
}

/// Reads every named graph back and compares it with the model.
fn assert_matches(graph: &Graph, model: &Model) {
    assert_eq!(graph.named().len(), model.len());
    for (i, values) in model {
        let sub = graph.named_graph(&graph_name(*i)).expect("declared graph");
        assert_eq!(contents(sub), expected(*i, values), "graph {i}");
    }
}

fn opened(graph: &Graph) -> usize {
    graph.named().iter().filter(|(_, g)| g.is_open()).count()
}

/// Per-slot directory work done by `f` on this thread.
fn visits<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = named_slot::slot_visits::get();
    let out = f();
    (out, named_slot::slot_visits::get() - before)
}

#[test]
fn open_work_does_not_grow_with_the_number_of_named_graphs() {
    let mut first_reads = Vec::new();
    for count in [4, 64, 512] {
        let tmp = tempdir();
        let (graph, _) = create(&tmp.0, count);
        drop(graph);
        let (graph, at_open) = visits(|| Graph::open(&tmp.0).unwrap());
        assert_eq!(at_open, 0, "{count} named graphs: open visits no slot");
        assert_eq!(graph.named().len(), count);
        assert_eq!(opened(&graph), 0);
        // Names resolve without opening a slot.
        let (at, lookups) = visits(|| graph.named_graph_index(&graph_name(count - 1)));
        assert_eq!((at, lookups), (Some(count - 1), 0));
        let (sub, first_read) = visits(|| contents(graph.named_graph(&graph_name(1)).unwrap()));
        assert_eq!(sub, expected(1, &BTreeSet::from([0])));
        assert_eq!(opened(&graph), 1, "reading one graph opens only its slot");
        first_reads.push(first_read);
        drop(graph);
        let (graph, at_open) = visits(|| Graph::open_read_only(&tmp.0).unwrap());
        assert_eq!(
            at_open, 0,
            "{count} named graphs: read-only open visits no slot"
        );
        assert_eq!(opened(&graph), 0);
    }
    assert!(first_reads[0] > 0, "the counter observes a slot open");
    assert!(
        first_reads.iter().all(|&n| n == first_reads[0]),
        "opening one slot costs the same however many slots exist: {first_reads:?}"
    );
}

/// A store lists every named graph it holds, so one that nothing reads has to stay small.
#[test]
fn a_closed_named_graph_takes_little_memory() {
    let listed = std::mem::size_of::<(Term, NamedGraph)>();
    let pending = std::mem::size_of::<named_slot::PendingSlot>();
    assert!(
        (listed + pending) * 4 < std::mem::size_of::<Graph>(),
        "{listed} bytes in the list and {pending} beside it"
    );

    let tmp = tempdir();
    drop(create(&tmp.0, 8));
    let mut graph = Graph::open(&tmp.0).unwrap();
    let dirs: Vec<_> = graph
        .named()
        .iter()
        .map(|(_, sub)| &sub.pending().unwrap().named_dir)
        .collect();
    assert!(
        dirs.iter().all(|dir| std::sync::Arc::ptr_eq(dir, dirs[0])),
        "the closed graphs of a store share the path of their directory"
    );
    let named_dir = tmp.0.join("named");
    assert_eq!(graph.named()[3].1.slot_in(&named_dir), Some(3));
    assert_eq!(graph.named()[3].1.slot_in(&tmp.0), None, "another store");
    graph.detach("a reason to freeze");
    let whys: Vec<_> = graph
        .named()
        .iter()
        .map(|(_, sub)| sub.pending().unwrap().frozen.as_ref().unwrap())
        .collect();
    assert!(whys.iter().all(|why| std::sync::Arc::ptr_eq(why, whys[0])));
}

/// Wrapping loaded graphs must not keep the allocation that held them unwrapped.
#[test]
fn a_loaded_dataset_keeps_no_room_for_the_graphs_it_moved() {
    let graphs: Vec<_> = (0..64).map(|i| (graph_name(i), Graph::new())).collect();
    let named = wrap_named(graphs);
    assert_eq!(named.len(), 64);
    assert!(named.capacity() < 128, "room for {} graphs", named.capacity());
}

#[test]
fn a_reopen_after_a_crash_serves_every_lazily_opened_graph() {
    for persist in [1_u64, 7, 42] {
        let tmp = tempdir();
        let (mut graph, mut model) = create(&tmp.0, 96);
        drop(graph);
        // Write to a few slots of a lazily opened store, then crash without a clean shutdown:
        // the in-process checkpoint on drop is skipped and unsynced log tails are cut.
        graph = Graph::open(&tmp.0).unwrap();
        crash::start(&tmp.0);
        for round in 1..4 {
            graph.begin_group().unwrap();
            for i in [3, 50, 95] {
                write(&mut graph, i, round);
                model.get_mut(&i).unwrap().insert(round);
            }
            graph.commit_group().unwrap();
        }
        assert_eq!(opened(&graph), 3);
        graph.poison_txn();
        drop(graph);
        crash::crash(&tmp.0, persist);

        let (graph, at_open) = visits(|| Graph::open(&tmp.0).unwrap());
        assert!(
            at_open <= 2 * 3,
            "open visits at most the slots its journal names, not all 96: {at_open}"
        );
        assert_matches(&graph, &model);
        assert_eq!(opened(&graph), 96);
        drop(graph);
        assert_matches(&Graph::open_read_only(&tmp.0).unwrap(), &model);
    }
}

#[test]
fn a_journal_frame_left_unmaterialized_reopens_only_its_slots() {
    let tmp = tempdir();
    let (graph, mut model) = create(&tmp.0, 64);
    drop(graph);
    let mut graph = Graph::open(&tmp.0).unwrap();
    // Commit a frame for an existing and a new graph, then stop before materializing it.
    let ops = [
        TxnOp::Insert {
            slot: Some(graph_name(10)),
            triple: triple(10, 1),
        },
        TxnOp::Create(graph_name(64)),
        TxnOp::Insert {
            slot: Some(graph_name(64)),
            triple: triple(64, 1),
        },
    ];
    graph.commit_txn_ops(&ops).unwrap();
    graph.poison_txn();
    drop(graph);
    model.get_mut(&10).unwrap().insert(1);
    model.insert(64, BTreeSet::from([1]));

    let (graph, at_open) = visits(|| Graph::open(&tmp.0).unwrap());
    // The redo opens the one existing slot it names; the new slot is created, not opened.
    assert_eq!(at_open, 2, "only graph 10's slot is opened by the redo");
    assert_eq!(opened(&graph), 2);
    assert_matches(&graph, &model);
    drop(graph);
    assert_matches(&Graph::open(&tmp.0).unwrap(), &model);
}

#[test]
fn whole_tree_operations_open_every_slot_first() {
    let tmp = tempdir();
    let (graph, model) = create(&tmp.0, 32);
    drop(graph);
    let mut graph = Graph::open(&tmp.0).unwrap();
    graph.compact().unwrap();
    assert_matches(&graph, &model);
    drop(graph);
    let graph = Graph::open(&tmp.0).unwrap();
    assert_eq!(opened(&graph), 0);
    let other = tempdir();
    let copy = other.0.join("copy");
    graph.save(&copy).unwrap();
    assert_matches(&graph.fork(), &model);
    drop(graph);
    assert_matches(&Graph::open(&copy).unwrap(), &model);
}

#[test]
fn concurrent_first_reads_open_a_slot_once() {
    let tmp = tempdir();
    let (graph, model) = create(&tmp.0, 8);
    drop(graph);
    let (_, one_slot) = visits(|| Graph::open_with_slots(&tmp.0).unwrap().named().len());
    let graph = Graph::open(&tmp.0).unwrap();
    let total: usize = std::thread::scope(|scope| {
        let readers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    visits(|| {
                        for (i, values) in &model {
                            let sub = graph.named_graph(&graph_name(*i)).unwrap();
                            assert_eq!(contents(sub), expected(*i, values));
                        }
                    })
                    .1
                })
            })
            .collect();
        readers.into_iter().map(|r| r.join().unwrap()).sum()
    });
    assert_eq!(opened(&graph), 8);
    assert_eq!(total, one_slot, "each slot opened by exactly one reader");
    drop(graph);
    // Each slot replayed once: its log is intact and the store reopens to the same state.
    assert_matches(&Graph::open(&tmp.0).unwrap(), &model);
}

/// Makes slot `i` of the store in `dir` unopenable; dropping the guard repairs it.
struct Damaged {
    slot: PathBuf,
    aside: PathBuf,
}
impl Damaged {
    fn new(dir: &Path, i: usize) -> Self {
        let slot = dir.join(NAMED_SUBDIR).join(i.to_string());
        let aside = dir.join(format!("aside-{i}"));
        std::fs::rename(&slot, &aside).unwrap();
        Self { slot, aside }
    }
}
impl Drop for Damaged {
    fn drop(&mut self) {
        std::fs::rename(&self.aside, &self.slot).unwrap();
    }
}

fn insert(i: usize, v: usize) -> TxnOp {
    TxnOp::Insert {
        slot: Some(graph_name(i)),
        triple: triple(i, v),
    }
}

#[test]
fn a_damaged_slot_fails_alone_and_keeps_the_store_writable() {
    let tmp = tempdir();
    let (graph, mut model) = create(&tmp.0, 4);
    drop(graph);
    let damaged = tmp.0.join(NAMED_SUBDIR).join("2");
    write_store_marker(&damaged, Role::Root).unwrap();
    let mut graph = Graph::open(&tmp.0).unwrap();
    for _ in 0..2 {
        let err = graph.named()[2].1.try_graph().err().expect("damaged slot");
        assert!(
            err.to_string().contains("not a named graph directory"),
            "{err}"
        );
        assert!(err.to_string().contains(&damaged.display().to_string()));
    }
    assert!(graph.try_named_graph(&graph_name(2)).is_err());
    assert!(graph.try_named_graph(&graph_name(99)).unwrap().is_none());
    assert!(graph.open_all_named().is_err());
    assert!(graph.try_fork().is_err());
    assert!(!graph.is_frozen());
    // Every other graph is still read and written.
    write(&mut graph, 1, 7);
    model.get_mut(&1).unwrap().insert(7);
    graph.apply_delta(&[triple(9, 9)], &[]).unwrap();
    // A write that needs the slot is refused before any of it is logged or applied.
    let at = graph.named_graph_index(&graph_name(2)).unwrap();
    assert!(graph
        .apply_delta_to_named(at, &[triple(2, 9)], &[])
        .is_err());
    let journal = std::fs::read(TxnJournal::path(&tmp.0)).unwrap();
    let (maybe_written, err) = graph
        .commit_txn_ops_checked(&[insert(0, 8), insert(2, 8)])
        .expect_err("a frame for the damaged slot");
    assert!(!maybe_written, "{err}");
    assert_eq!(std::fs::read(TxnJournal::path(&tmp.0)).unwrap(), journal);
    let quad = |i: usize| {
        let [s, p, o] = triple(i, 8);
        format!("{s} {p} {o} {} .\n", graph_name(i))
    };
    assert!(graph.apply_delta_nquads(&(quad(0) + &quad(2)), "").is_err());
    assert!(graph.compact().is_err() && graph.vacuum().is_err());
    assert!(!graph.is_frozen());
    write(&mut graph, 3, 7);
    model.get_mut(&3).unwrap().insert(7);
    let copy = tmp.0.with_extension("copy");
    assert!(graph.save(&copy).is_err());
    assert!(!copy.join("dict-meta.bin").exists());
    std::fs::remove_dir_all(&copy).ok();
    drop(graph);
    write_marker(
        &damaged,
        Role::Child,
        &read_marker(&damaged).unwrap().unwrap().id.unwrap(),
    )
    .unwrap();
}

/// Slot work done so far by each thread of `pool`.
#[cfg(feature = "parallel")]
fn visits_in(pool: &rayon::ThreadPool) -> Vec<usize> {
    pool.broadcast(|_| named_slot::slot_visits::get())
}

#[cfg(feature = "parallel")]
type Rewrite = fn(&mut Graph) -> Result<(), String>;
#[cfg(feature = "parallel")]
const REWRITES: [(&str, Rewrite); 2] = [("compact", Graph::compact), ("vacuum", Graph::vacuum)];

#[test]
#[cfg(feature = "parallel")]
fn a_rewrite_of_the_store_opens_its_slots_on_several_threads() {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    for (what, rewrite) in REWRITES {
        let tmp = tempdir();
        let (graph, model) = create(&tmp.0, 64);
        drop(graph);
        // One thread can be done before the other has woken up: then try again.
        let shared = (0..100).any(|_| {
            let mut graph = Graph::open(&tmp.0).unwrap();
            let before = visits_in(&pool);
            pool.install(|| rewrite(&mut graph)).unwrap();
            let after = visits_in(&pool);
            assert_matches(&graph, &model);
            before.iter().zip(&after).all(|(before, after)| after > before)
        });
        assert!(shared, "{what}: one thread opened every slot");
    }
}

#[test]
#[cfg(feature = "parallel")]
fn a_rewrite_of_the_store_reports_the_first_slot_that_cannot_open() {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
    for (what, rewrite) in REWRITES {
        let tmp = tempdir();
        let (graph, mut model) = create(&tmp.0, 64);
        drop(graph);
        let damaged: Vec<_> = (5..64).map(|slot| Damaged::new(&tmp.0, slot)).collect();
        let first = tmp.0.join(NAMED_SUBDIR).join("5");
        let first = format!("the named graph in {} could not", first.display());
        for _ in 0..20 {
            let mut graph = Graph::open(&tmp.0).unwrap();
            let err = pool.install(|| rewrite(&mut graph)).unwrap_err();
            assert!(err.starts_with(&first), "{what}: {err}");
            // Nothing was changed, and the store goes on.
            assert!(!graph.is_frozen(), "{what}");
            write(&mut graph, 1, 7);
            model.get_mut(&1).unwrap().insert(7);
        }
        let mut graph = Graph::open(&tmp.0).unwrap();
        pool.install(|| rewrite(&mut graph)).unwrap_err();
        drop(damaged);
        pool.install(|| rewrite(&mut graph)).unwrap();
        assert_matches(&graph, &model);
        drop(graph);
        assert_matches(&Graph::open(&tmp.0).unwrap(), &model);
    }
}

#[test]
fn a_slot_that_failed_to_open_is_tried_again() {
    let tmp = tempdir();
    let (graph, mut model) = create(&tmp.0, 4);
    drop(graph);
    let mut graph = Graph::open(&tmp.0).unwrap();
    let damaged = Damaged::new(&tmp.0, 2);
    let err = graph.named()[2].1.try_graph().err().expect("missing slot");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| graph.snapshot()));
    assert!(panicked.is_err(), "a snapshot has no error to return");
    write(&mut graph, 0, 1);
    model.get_mut(&0).unwrap().insert(1);
    drop(damaged);
    graph.open_all_named().unwrap();
    assert_matches(&graph.snapshot(), &model);
    write(&mut graph, 2, 1);
    model.get_mut(&2).unwrap().insert(1);
    drop(graph);
    assert_matches(&Graph::open(&tmp.0).unwrap(), &model);
}

#[test]
fn a_slot_that_cannot_take_a_committed_frame_freezes_the_store_until_a_reopen() {
    let tmp = tempdir();
    let (graph, mut model) = create(&tmp.0, 4);
    drop(graph);
    let mut graph = Graph::open(&tmp.0).unwrap();
    graph.commit_txn_ops(&[insert(0, 1)]).unwrap();
    let damaged = Damaged::new(&tmp.0, 2);
    // Applying a frame may not fail part-way: memory would no longer match the journal.
    assert!(graph.apply_delta_to_named(2, &[triple(2, 1)], &[]).is_err());
    assert!(graph.is_frozen());
    assert!(graph.finish_txn().is_err() || graph.apply_delta(&[triple(9, 9)], &[]).is_err());
    drop(graph);
    drop(damaged);
    model.get_mut(&0).unwrap().insert(1);
    let mut graph = Graph::open(&tmp.0).unwrap();
    assert_matches(&graph, &model);
    write(&mut graph, 2, 1);
    model.get_mut(&2).unwrap().insert(1);
    // An open whose journal names a slot it cannot open fails, and keeps the journal.
    graph.commit_txn_ops(&[insert(1, 1)]).unwrap();
    model.get_mut(&1).unwrap().insert(1);
    graph.poison_txn();
    drop(graph);
    let damaged = Damaged::new(&tmp.0, 1);
    assert!(Graph::open(&tmp.0).is_err());
    drop(damaged);
    assert_matches(&Graph::open(&tmp.0).unwrap(), &model);
}

/// A name can have several slots. A drop removes the first, so the frame's next operation on
/// that name reaches the second: it has to open before the frame is written.
#[test]
fn a_frame_opens_every_slot_of_a_repeated_name_before_it_is_written() {
    let tmp = tempdir();
    let mut seed = Graph::new();
    for value in [1, 2] {
        let mut child = Graph::new();
        child.apply_delta(&[triple(0, value)], &[]).unwrap();
        seed.add_named(graph_name(0), child).unwrap();
    }
    seed.save(&tmp.0).unwrap();
    let damaged = Damaged::new(&tmp.0, 1);
    let mut graph = Graph::open(&tmp.0).unwrap();
    for ops in [
        vec![TxnOp::Drop(graph_name(0)), TxnOp::Drop(graph_name(0))],
        vec![TxnOp::Drop(graph_name(0)), insert(0, 3)],
    ] {
        let (written, _) = graph.commit_txn_ops_checked(&ops).unwrap_err();
        assert!(!written && !graph.is_frozen());
    }
    assert_eq!(graph.named().len(), 2);
    // Without a drop only the first slot is written, so the damaged one is not in the way.
    graph.commit_txn_ops_checked(&[insert(0, 4)]).unwrap();
    drop(graph);
    drop(damaged);
    assert_eq!(Graph::open(&tmp.0).unwrap().named().len(), 2);
}

#[test]
fn a_restore_marks_the_unopened_slots_of_an_older_store() {
    let tmp = tempdir();
    let (graph, _) = create(&tmp.0, 3);
    drop(graph);
    // Full bases without markers, as saved before markers existed.
    let old = tempdir();
    let dir = old.0.join("store");
    Graph::open(&tmp.0).unwrap().save(&dir).unwrap();
    for i in 0..3 {
        std::fs::remove_file(
            dir.join(NAMED_SUBDIR)
                .join(i.to_string())
                .join(STORE_MARKER),
        )
        .unwrap();
    }
    // One of them cannot be opened. It is being replaced, so that does not stop the restore.
    let damaged = dir.join(NAMED_SUBDIR).join("1").join("dict-meta.bin");
    std::fs::write(damaged, b"").unwrap();
    let mut graph = Graph::open(&dir).unwrap();
    assert!(graph.named()[1].1.try_graph().is_err());
    let mut fresh = Graph::new();
    fresh.apply_delta(&[triple(7, 7)], &[]).unwrap();
    graph.restore_in_place(fresh).unwrap();
    assert_eq!((graph.len(), graph.named().len()), (1, 0));
    graph.apply_delta(&[triple(8, 8)], &[]).unwrap();
    drop(graph);
    assert_eq!(Graph::open(&dir).unwrap().len(), 2);
}

/// A named graph's own journal, or its interrupted swap, waits on disk while the root commits
/// and keeps frames of its own; it is recovered by the first access, whenever that comes.
#[test]
fn a_slots_own_recovery_waits_for_its_first_access() {
    for swap in [false, true] {
        for touch_before_crash in [false, true] {
            let tmp = tempdir();
            let (graph, mut model) = create(&tmp.0, 4);
            drop(graph);
            let mut graph = Graph::open(&tmp.0).unwrap();
            let slot = tmp.0.join(NAMED_SUBDIR).join("2");
            let child = graph.named_mut(2).unwrap();
            if swap {
                child.apply_delta(&[triple(2, 1)], &[]).unwrap();
                let staged = staging_path(&slot, "compact-new");
                fault::crash_at(move |step, p| step == "rename" && p == staged);
                assert!(child.compact().is_err());
                fault::disarm();
                assert!(!slot.exists(), "the swap stopped between its renames");
            } else {
                child
                    .commit_txn_ops(&[TxnOp::Insert {
                        slot: None,
                        triple: triple(2, 1),
                    }])
                    .unwrap();
                child.poison_txn();
            }
            drop(graph);
            model.get_mut(&2).unwrap().insert(1);

            // The slot stays unopened while the root commits, materializes and keeps a frame.
            let mut graph = Graph::open(&tmp.0).unwrap();
            write(&mut graph, 0, 1);
            model.get_mut(&0).unwrap().insert(1);
            assert!(graph.named()[2].1.opened().is_none());
            assert_eq!(slot.exists(), !swap);
            if touch_before_crash {
                // A write recovers the slot first, and is applied on top of what it recovers.
                write(&mut graph, 2, 2);
                model.get_mut(&2).unwrap().insert(2);
                assert!(slot.exists());
            }
            graph.commit_txn_ops(&[insert(3, 1)]).unwrap();
            model.get_mut(&3).unwrap().insert(1);
            graph.poison_txn();
            drop(graph);

            let graph = Graph::open(&tmp.0).unwrap();
            assert_matches(&graph, &model);
            drop(graph);
            assert_matches(&Graph::open(&tmp.0).unwrap(), &model);
        }
    }
}
