use super::*;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

// An ordered, independent model of the original Vec operations, including duplicate names.
type Model = Vec<(Term, Vec<[Term; 3]>)>;

fn name(i: u8) -> Term {
    match i % 3 {
        0 => NamedNode::new(format!("urn:nidx:{}", i / 3))
            .unwrap()
            .into(),
        1 => oxrdf::BlankNode::new(format!("nidx{}", i / 3))
            .unwrap()
            .into(),
        _ => Literal::new_simple_literal(format!("nidx{}", i / 3)).into(),
    }
}

fn payload(i: u8) -> Vec<[Term; 3]> {
    vec![[
        name(0),
        name(3),
        Literal::new_simple_literal(i.to_string()).into(),
    ]]
}

fn subgraph(i: u8) -> Graph {
    let mut graph = Graph::new();
    graph.apply_delta(&payload(i), &[]).unwrap();
    graph
}

fn assert_state(graph: &Graph, expected: &Model) {
    let actual: Model = graph
        .named()
        .iter()
        .map(|(n, sub)| {
            (
                n.clone(),
                sub.iter_ids()
                    .map(|ids| ids.map(|id| sub.dict().term(id)))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        &actual, expected,
        "membership, payload and Vec iteration order"
    );
    for n in (0..16)
        .map(name)
        .chain(expected.iter().map(|(n, _)| n.clone()))
    {
        let oracle = graph
            .named()
            .iter()
            .position(|(candidate, _)| *candidate == n);
        assert_eq!(
            graph.named_graph_index(&n),
            oracle,
            "indexed position for {n}"
        );
        assert_eq!(
            graph.named_graph(&n).map(|sub| sub as *const Graph),
            oracle.map(|i| &*graph.named()[i].1 as *const Graph),
            "first exact graph for {n}"
        );
    }
    for prefix in ["urn:", "nidx", "absent"] {
        let mut actual = Vec::new();
        graph.for_named_graphs_with_prefix(prefix, |n, _| actual.push(n.clone()));
        let mut oracle: Vec<_> = expected
            .iter()
            .filter(|(n, _)| Graph::graph_name_str(n).starts_with(prefix))
            .map(|(n, _)| n.clone())
            .collect();
        actual.sort_by_key(ToString::to_string);
        oracle.sort_by_key(ToString::to_string);
        assert_eq!(
            actual, oracle,
            "prefix index remains independent and current"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: if cfg!(miri) { 4 } else { 24 }, rng_seed: RngSeed::Fixed(0x71887370), .. ProptestConfig::default()
    })]
    #[test]
    fn named_index_matches_vec_operations(actions in prop::collection::vec((0u8..16, 0u8..12, any::<u8>()), 80..120)) {
        let mut graph = Graph::new();
        let mut model = Model::new();
        for (kind, i, value) in actions {
            let n = name(i);
            match kind {
                0 => { graph.add_named(n.clone(), subgraph(value)).unwrap(); model.push((n, payload(value))); }
                1 => {
                    let position = model.iter().position(|(m, _)| *m == n).unwrap_or_else(|| {
                        model.push((n.clone(), vec![])); model.len() - 1
                    });
                    assert_eq!(graph.ensure_named(&n).unwrap(), position);
                }
                2 => {
                    graph.set_named(n.clone(), subgraph(value)).unwrap();
                    match model.iter_mut().find(|(m, _)| *m == n) {
                        Some((_, triples)) => *triples = payload(value),
                        None => model.push((n, payload(value))),
                    }
                }
                3 | 4 => {
                    if kind == 3 { graph.remove_named(&n).unwrap(); }
                    else { graph.drop_named_durable(&n).unwrap(); }
                    if let Some(i) = model.iter().position(|(m, _)| *m == n) { model.remove(i); }
                }
                5 => {
                    graph.retain_named(|m, _| *m != n).unwrap();
                    model.retain(|(m, _)| *m != n);
                }
                6 => {
                    let members = graph.take_named().unwrap();
                    assert_state(&graph, &vec![]);
                    graph.extend_named(members).unwrap();
                }
                7 => { graph.drop_all_named_durable().unwrap(); model.clear(); }
                8 => {
                    graph.clear_named_durable(&n).unwrap();
                    if let Some((_, triples)) = model.iter_mut().find(|(m, _)| *m == n) { triples.clear(); }
                }
                9 => { graph = graph.fork(); }
                10 => {
                    let names = [name(11), n.clone(), n];
                    graph = graph.fork_scoped(&names);
                    model.retain(|(m, _)| names.contains(m));
                }
                11 => { graph = std::sync::Arc::new(graph.snapshot()).clone().fork(); }
                12 => { graph = graph.into_compressed(); }
                13 => { graph.replace_default(Graph::new()).unwrap(); }
                14 => { graph.rebuild_default(|_, _| ()).unwrap(); }
                _ => { graph.vacuum().unwrap(); }
            }
            assert_state(&graph, &model);
        }
    }
}

#[test]
fn removal_preserves_duplicate_order_and_term_identity() {
    let text = "urn:nidx:shared";
    let iri: Term = NamedNode::new(text).unwrap().into();
    let blank: Term = oxrdf::BlankNode::new_unchecked(text).into();
    let literal: Term = Literal::new_simple_literal(text).into();
    let mut graph = Graph::new();
    let mut model: Model = [
        iri.clone(),
        blank,
        iri.clone(),
        literal,
        iri.clone(),
        name(15),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, n)| (n, payload(i as u8)))
    .collect();
    for (i, (n, _)) in model.iter().enumerate() {
        graph.add_named(n.clone(), subgraph(i as u8)).unwrap();
    }
    assert_state(&graph, &model);
    // The first exact member wins; selecting it still includes every duplicate in Vec order.
    let assert_selected = |graph: &Graph, model: &Model| {
        let selected = graph.fork_scoped(&[iri.clone(), iri.clone()]);
        let expected = model.iter().filter(|(n, _)| *n == iri).cloned().collect();
        assert_state(&selected, &expected);
    };
    assert_selected(&graph, &model);
    // Exercise removal of a non-first duplicate, promotion of the first duplicate,
    // a distinct term with the same text, the tail, and the final member of a name.
    for i in [2, 0, 0, 5, 0, 0] {
        let removed = graph.remove_named_at(i);
        let expected = model.remove(i);
        assert_eq!(removed.0, expected.0);
        assert_state(&graph, &model);
        assert_selected(&graph, &model);
        let next: Term = NamedNode::new(format!("urn:nidx:append:{}", model.len()))
            .unwrap()
            .into();
        graph.add_named(next.clone(), subgraph(9)).unwrap();
        model.push((next, payload(9)));
        assert_state(&graph, &model);
        assert_selected(&graph, &model);
    }
    while !model.is_empty() {
        let n = model[0].0.clone();
        graph.remove_named(&n).unwrap().unwrap();
        model.remove(0);
        assert_state(&graph, &model);
    }
    graph.ensure_named(&iri).unwrap();
    assert_state(&graph, &vec![(iri, vec![])]);
}

#[test]
fn exact_lookup_work_is_bounded() {
    use named_index::COMPARISONS;
    // A scan of 256 names already exceeds every bound below.
    let counts: &[usize] = if cfg!(miri) { &[256] } else { &[256, 4096, 16384] };
    for &count in counts {
        let mut graph = Graph::new();
        for i in 0..count {
            graph
                .add_named(
                    NamedNode::new(format!("urn:graph:{i}")).unwrap().into(),
                    Graph::new(),
                )
                .unwrap();
        }
        let n = graph.named()[count - 1].0.clone();
        COMPARISONS.with(|c| c.set(0));
        assert!(graph.named_graph(&n).is_some());
        assert!(
            (1..=64).contains(&COMPARISONS.with(|c| c.get())),
            "exact lookup must not scan named graphs"
        );
        COMPARISONS.with(|c| c.set(0));
        assert_eq!(graph.ensure_named(&n).unwrap(), count - 1);
        assert!(
            (1..=64).contains(&COMPARISONS.with(|c| c.get())),
            "ensure must use exact lookup"
        );
        COMPARISONS.with(|c| c.set(0));
        let scoped = graph.fork_scoped(&[n.clone(), n]);
        assert_eq!(scoped.named().len(), 1);
        assert!(
            (2..=128).contains(&COMPARISONS.with(|c| c.get())),
            "scoped selection must not scan named graphs"
        );
        COMPARISONS.with(|c| c.set(0));
        assert!(graph
            .named_graph(&NamedNode::new("urn:missing").unwrap().into())
            .is_none());
        assert!(
            COMPARISONS.with(|c| c.get()) <= 64,
            "missing lookup must not scan named graphs"
        );
        let before = graph.heap_bytes();
        assert_eq!(
            before - Graph::new().heap_bytes(),
            graph.named_index.heap_bytes(),
            "account for the exact index allocation"
        );
        assert!(before > Graph::new().heap_bytes());
    }
}

/// `count` empty graphs. Of ten in a row, the last, the third last and the fifth last have the
/// same name.
fn many(count: usize) -> Graph {
    let mut graph = Graph::new();
    for i in 0..count {
        let copy = matches!(i % 10, 7 | 9);
        let i = if copy { i - i % 10 + 5 } else { i };
        let name = NamedNode::new(format!("urn:graph:{i}")).unwrap();
        graph.add_named(name.into(), Graph::new()).unwrap();
    }
    graph
}

#[test]
fn removals_in_any_order_keep_every_position() {
    let count = if cfg!(miri) { 24 } else { 240 };
    // From the front, from the end, and from places in between.
    let orders: [fn(usize, usize) -> usize; 3] = [
        |_, _| 0,
        |left, _| left - 1,
        |left, step| step * 7919 % left,
    ];
    for order in orders {
        let mut graph = many(count);
        for step in 0..count {
            // Now and then a new graph, so that old and new entries stand side by side.
            if step % 5 == 0 {
                let name = NamedNode::new(format!("urn:new:{step}")).unwrap();
                graph.add_named(name.into(), Graph::new()).unwrap();
            }
            graph.remove_named_at(order(graph.named().len(), step));
            let named = graph.named();
            for (i, (name, _)) in named.iter().enumerate() {
                let all: Vec<_> = (0..named.len()).filter(|&j| named[j].0 == *name).collect();
                let found = graph.named_index.positions(named, name).unwrap();
                assert_eq!(found.first, all[0], "graph {i} after step {step}");
                assert!(found.duplicates().eq(all[1..].iter().copied()));
            }
        }
    }
}

#[test]
fn removal_work_does_not_grow_with_the_store() {
    use named_index::VISITED;
    let counts: &[usize] = if cfg!(miri) { &[256] } else { &[256, 4096] };
    for &count in counts {
        let mut graph = many(count);
        VISITED.set(0);
        for removed in 1..count {
            graph.remove_named_at((removed * 7919) % graph.named().len());
            // Its own entry, one with a similar hash now and then, and a share of the numbering
            // that comes after as many removals as there are graphs.
            let visited = VISITED.get();
            assert!(
                visited <= 4 * removed,
                "{visited} entries for {removed} removals"
            );
        }
    }
}

#[test]
fn a_store_that_lives_long_does_not_collect_removed_graphs() {
    let mut graph = many(5);
    let new = graph.named_index.heap_bytes();
    graph.remove_named_at(0);
    let one = graph.named_index.heap_bytes();
    assert!(one > new, "the size has the removed graphs");

    // Leave room for hashbrown to reuse deleted buckets in place. An initially
    // full table can grow once at a platform-dependent step during churn, even
    // when the number of stored names stays fixed. Keep the original 16 names.
    let mut graph = many(40);
    for i in (16..40).rev() {
        graph.remove_named_at(i);
    }
    let already_removed = graph.named_index.removed_count();
    let mut most = 0;
    for step in 0..if cfg!(miri) { 64 } else { 2000 } {
        graph.remove_named_at(step % 16);
        let name = NamedNode::new(format!("urn:new:{step}")).unwrap();
        graph.add_named(name.into(), Graph::new()).unwrap();
        // Renumber on every sixteenth removal. Check the history on every
        // step as well as the existing bound on total allocated bytes.
        assert_eq!(graph.named_index.removed_count(), (already_removed + step + 1) % 16);
        let bytes = graph.named_index.heap_bytes();
        most = if step < 32 { bytes.max(most) } else { most };
        assert!(bytes <= most, "{bytes} bytes after {step} steps");
    }
}

#[test]
fn a_named_graph_is_small_to_move() {
    // Removing a graph from the list moves all that come after it.
    let words = std::mem::size_of::<NamedGraph>() / std::mem::size_of::<usize>();
    assert!(words <= 4, "{words} words");
    assert!(std::mem::size_of::<Graph>() > 8 * std::mem::size_of::<NamedGraph>());
}

#[cfg(feature = "mmap")]
mod durable {
    use super::*;

    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    fn disk_name(i: u8) -> Term {
        NamedNode::new(format!("urn:disk:{i}")).unwrap().into()
    }

    #[test]
    fn a_journal_frame_looks_only_into_the_graphs_that_it_changes() {
        let mut looks = Vec::new();
        for count in [32, 128] {
            let dir = std::env::temp_dir().join(format!("sparq-nidx-{}", random_id()));
            let tmp = TempDir(dir);
            let mut graph = Graph::new();
            for i in 0..count {
                graph.add_named(disk_name(i), subgraph(i)).unwrap();
            }
            graph.save(&tmp.0).unwrap();
            let mut graph = Graph::open(&tmp.0).unwrap();
            graph.open_all_named().unwrap();
            let triple = payload(count / 2).remove(0);
            let (created, slot) = (disk_name(255), Some(disk_name(count / 2)));
            for ops in [
                vec![TxnOp::Create(created.clone())],
                vec![TxnOp::Delete { slot, triple }],
                vec![TxnOp::Drop(created), TxnOp::Drop(disk_name(1))],
            ] {
                named_slot::LOOKS.set(0);
                graph.commit_txn_ops(&ops).unwrap();
                for op in ops {
                    graph.redo_txn_op(op).unwrap();
                }
                graph.finish_txn().unwrap();
                looks.push(named_slot::LOOKS.get());
            }
            assert_eq!(graph.named().len(), usize::from(count) - 1);
            assert_eq!(graph.named_graph(&disk_name(count / 2)).unwrap().len(), 0);
            // A frozen graph refuses its own removal, and not that of another one.
            let i = graph.named_graph_index(&disk_name(2)).unwrap();
            graph.named[i].1.freeze_for_test("test");
            let drops = [3, 2].map(|i| TxnOp::Drop(disk_name(i)));
            graph.commit_txn_ops(&drops).unwrap();
            let [other, own] = drops.map(|op| graph.redo_txn_op(op));
            assert!(other.is_ok() && own.unwrap_err().contains("test"));
        }
        assert_eq!(looks[..3], looks[3..], "the same work in both stores");
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 8, rng_seed: RngSeed::Fixed(0x73707188), .. ProptestConfig::default()
        })]
        #[test]
        fn named_index_survives_save_replay_and_rewrites(actions in prop::collection::vec((0u8..9, 0u8..6), 20..40)) {
            // Canonical, as store paths are compared with the opened directory (Windows short names).
            let tmp = TempDir(std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("sparq-nidx-{}", random_id())));
            Graph::new().save(&tmp.0).unwrap();
            let mut graph = Graph::open(&tmp.0).unwrap();
            let mut model = Model::new();
            for (kind, i) in actions {
                let n = disk_name(i);
                match kind {
                    0 | 1 => {
                        let op = if kind == 0 { TxnOp::Create(n.clone()) } else { TxnOp::Drop(n.clone()) };
                        graph.commit_txn_ops(&[op]).unwrap();
                        if kind == 0 {
                            if !model.iter().any(|(m, _)| *m == n) { model.push((n.clone(), vec![])); }
                        } else { model.retain(|(m, _)| *m != n); }
                        drop(graph); // Leave a committed, unmaterialized journal for replay.
                        let reader = Graph::open_read_only(&tmp.0).unwrap();
                        assert_state(&reader, &model);
                        drop(reader);
                        graph = Graph::open(&tmp.0).unwrap();
                    }
                    2 | 3 => {
                        let old_slots: Vec<_> = graph.named.iter().map(|(n, sub)|
                            (n.clone(), sub.named_slot_in(&tmp.0.join(NAMED_SUBDIR)).unwrap())).collect();
                        if kind == 2 {
                            graph.ensure_named(&n).unwrap();
                            if !model.iter().any(|(m, _)| *m == n) { model.push((n.clone(), vec![])); }
                        } else {
                            graph.drop_named_durable(&n).unwrap(); model.retain(|(m, _)| *m != n);
                        }
                        for (n, slot) in old_slots {
                            if let Some(sub) = graph.named_graph(&n) {
                                assert_eq!(sub.named_slot_in(&tmp.0.join(NAMED_SUBDIR)), Some(slot), "survivors keep declared slot ids");
                            }
                        }
                    }
                    4 => { graph.compact().unwrap(); }
                    5 => { graph.vacuum().unwrap(); }
                    6 => {
                        let i = graph.ensure_named(&n).unwrap();
                        graph.apply_delta_to_named(i, &payload(7), &[]).unwrap();
                        match model.iter_mut().find(|(m, _)| *m == n) {
                            Some((_, triples)) => *triples = payload(7),
                            None => model.push((n.clone(), payload(7))),
                        }
                        drop(graph);
                        graph = Graph::open(&tmp.0).unwrap(); // Per-slot WAL replay.
                    }
                    7 => {
                        graph.clear_named_durable(&n).unwrap();
                        if let Some((_, triples)) = model.iter_mut().find(|(m, _)| *m == n) { triples.clear(); }
                    }
                    _ => {
                        let copy = tmp.0.with_extension("copy");
                        graph.save(&copy).unwrap();
                        let opened = Graph::open(&copy).unwrap();
                        assert_state(&opened, &model);
                        drop(opened);
                        std::fs::remove_dir_all(copy).unwrap();
                    }
                }
                assert_state(&graph, &model);
                assert_state(&std::sync::Arc::new(graph.snapshot()).clone(), &model);
                let selected = graph.fork_scoped(&[n.clone(), n.clone()]);
                let expected = model.iter().filter(|(m, _)| *m == n).cloned().collect();
                assert_state(&selected, &expected);
            }
            drop(graph);
        }
    }
}
