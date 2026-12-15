//! Opening a store leaves its named-graph slots closed until each is first used.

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

#[test]
fn a_damaged_slot_fails_on_access_and_stops_durable_writes() {
    let tmp = tempdir();
    let (graph, _) = create(&tmp.0, 4);
    drop(graph);
    let damaged = tmp.0.join(NAMED_SUBDIR).join("2");
    write_store_marker(&damaged, Role::Root).unwrap();
    let mut graph = Graph::open(&tmp.0).unwrap();
    assert_eq!(graph.named_graph(&graph_name(0)).unwrap().len(), 1);
    let err = graph.named()[2].1.try_graph().err().expect("damaged slot");
    assert!(
        err.to_string().contains("not a named graph directory"),
        "{err}"
    );
    assert!(graph.apply_delta(&[triple(9, 9)], &[]).is_err());
    let at = graph.named_graph_index(&graph_name(2)).unwrap();
    assert!(graph
        .apply_delta_to_named(at, &[triple(2, 9)], &[])
        .is_err());
    drop(graph);
    assert!(Graph::open(&tmp.0).unwrap().named()[2]
        .1
        .try_graph()
        .is_err());
}
