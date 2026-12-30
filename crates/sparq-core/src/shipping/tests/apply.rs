use super::*;
use crate::{Literal, NamedNode};
use oxrdf::{BlankNode, Triple};
use proptest::prelude::*;
use std::collections::{BTreeSet, VecDeque};

/// Serialise the entire dataset, including the metadata, and separately
/// preserve empty graph names which have no N-Quads representation.
#[derive(Debug, PartialEq, Eq)]
struct Dataset {
    quads: Vec<String>,
    empty: BTreeSet<String>,
}

fn dataset(g: &Graph) -> Dataset {
    let mut quads = Vec::new();
    let mut empty = BTreeSet::new();
    let mut append = |graph: &Graph, suffix: &str| {
        for row in graph.iter_ids() {
            let [s, p, o] = row.map(|id| graph.dict().term(id));
            quads.push(format!("{s} {p} {o}{suffix} ."));
        }
    };
    append(g, "");
    for (name, graph) in g.named() {
        if graph.is_empty() {
            empty.insert(name.to_string());
        }
        append(graph, &format!(" {name}"));
    }
    quads.sort_unstable();
    Dataset { quads, empty }
}

fn rich_triple(value: u8) -> [Term; 3] {
    let blank = BlankNode::new(format!("node{value}")).unwrap();
    let object = match value % 4 {
        0 => Literal::new_language_tagged_literal(format!("é {value}\n"), "fr")
            .unwrap()
            .into(),
        1 => Term::BlankNode(blank.clone()),
        2 => Term::Triple(Box::new(Triple::new(
            blank.clone(),
            NamedNode::new("urn:p").unwrap(),
            Literal::new_simple_literal("nested"),
        ))),
        _ => Literal::new_typed_literal(value.to_string(), oxrdf::vocab::xsd::INTEGER).into(),
    };
    [blank.into(), name(91), object]
}

// The writer materializes via the public update methods, independently of
// the single-record redo path exercised by the replica.
fn update(graph: &mut Graph, kind: u8, target: u8, value: u8) {
    let slot = match target {
        0 => None,
        1 => Some(BlankNode::new("blankGraph").unwrap().into()),
        n => Some(name(n)),
    };
    let triple = rich_triple(value);
    match (kind, slot) {
        (0, Some(n)) => {
            graph.commit_txn_ops(&[TxnOp::Create(n.clone())]).unwrap();
            graph.ensure_named(&n).unwrap();
        }
        (1, Some(n)) => {
            graph.commit_txn_ops(&[TxnOp::Drop(n.clone())]).unwrap();
            graph.drop_named_durable(&n).unwrap();
        }
        (2, slot) => {
            let target = slot
                .as_ref()
                .map_or(Some(&*graph), |n| graph.named_graph(n));
            let ops = target
                .map(|g| {
                    g.iter_ids()
                        .map(|row| TxnOp::Delete {
                            slot: slot.clone(),
                            triple: row.map(|id| g.dict().term(id)),
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            graph.commit_txn_ops(&ops).unwrap();
            if !ops.is_empty() {
                if let Some(n) = slot {
                    graph.clear_named_durable(&n).unwrap();
                } else {
                    graph.clear_default_durable().unwrap();
                }
            }
        }
        (3, Some(n)) => {
            graph
                .commit_txn_ops(&[
                    TxnOp::Drop(n.clone()),
                    TxnOp::Create(n.clone()),
                    TxnOp::Insert {
                        slot: Some(n.clone()),
                        triple: triple.clone(),
                    },
                ])
                .unwrap();
            graph.drop_named_durable(&n).unwrap();
            let i = graph.ensure_named(&n).unwrap();
            graph.apply_delta_to_named(i, &[triple], &[]).unwrap();
        }
        (kind, slot) => {
            let add = kind != 4;
            graph
                .commit_txn(&[(add, slot.clone(), triple.clone())])
                .unwrap();
            let (ins, del) = if add {
                (vec![triple], vec![])
            } else {
                (vec![], vec![triple])
            };
            if let Some(n) = slot {
                let index = if add {
                    Some(graph.ensure_named(&n).unwrap())
                } else {
                    graph.named_graph_index(&n)
                };
                if let Some(i) = index {
                    graph.apply_delta_to_named(i, &ins, &del).unwrap();
                }
            } else {
                graph.apply_delta(&ins, &del).unwrap();
            }
        }
    }
    graph.finish_txn().unwrap();
}

fn random_history(actions: Vec<(u8, u8, u8, u8)>, maintenance: bool) {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let mut r = replica(&tmp, &g);
    let mut oracle = VecDeque::new();
    let mut cursor = at(&r);
    let prefix = [
        (0, 3, 0, 1),
        (5, 0, 0, 2),
        (5, 1, 1, 3),
        (5, 1, 2, 4),
        (5, 2, 3, 5),
        (4, 1, 1, 6),
        (2, 2, 0, 7),
        (1, 1, 0, 8),
        (3, 2, 2, 9),
        (2, 0, 0, 10),
    ];
    let actions = prefix.into_iter().chain(actions).collect::<Vec<_>>();
    let mut batched = false;
    for (step, &(kind, slot, value, control)) in actions.iter().enumerate() {
        let old = at(&g);
        update(&mut g, kind, slot, value);
        if old != at(&g) {
            assert_eq!(at(&g).seq, old.seq + 1);
            oracle.push_back((at(&g), dataset(&g)));
        }
        if maintenance {
            match control % 11 {
                1 => g.compact().unwrap(),
                2 => g.clear_txn().unwrap(),
                3 => {
                    let before = at(&g);
                    drop(g);
                    g = writer(&tmp);
                    assert_eq!(at(&g).seq, before.seq + 1);
                    oracle.push_back((at(&g), dataset(&g)));
                }
                4 => r.compact().unwrap(),
                5 => r.clear_txn().unwrap(),
                6 => {
                    drop(r);
                    r = Graph::open_replica(&tmp.0.join("replica")).unwrap();
                    assert_eq!(at(&r), cursor);
                }
                _ => {}
            }
        }
        if maintenance && step + 1 != actions.len() && control % 3 != 0 {
            continue;
        }
        while !oracle.is_empty() {
            let take = if maintenance {
                1 + (control as usize % 5)
            } else {
                1
            };
            let n = oracle.len().min(take);
            batched |= n > 1;
            let bytes = read(&g, cursor);
            let mut rest = &bytes[..];
            for _ in 0..n {
                format::take_entry(&mut rest).unwrap();
            }
            let batch = &bytes[..bytes.len() - rest.len()];
            let (expected, final_state) = oracle.drain(..n).next_back().unwrap();
            cursor = r.apply_shipped(batch).unwrap();
            assert_eq!(cursor, expected);
            assert_eq!(at(&r), expected);
            assert_eq!(dataset(&r), final_state);
        }
        assert_eq!(dataset(&r), dataset(&g));
    }
    assert_eq!(batched, maintenance);
    assert_eq!(at(&g), at(&r));
    assert_eq!(dataset(&g), dataset(&r));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn random_histories_match_after_every_entry(
        actions in prop::collection::vec((0u8..8, 0u8..5, 0u8..9, any::<u8>()), 16..40)
    ) {
        random_history(actions, false);
    }

    #[test]
    fn random_batches_match_across_independent_maintenance(
        actions in prop::collection::vec((0u8..8, 0u8..5, 0u8..9, any::<u8>()), 16..40)
    ) {
        random_history(actions, true);
    }
}

#[test]
fn first_and_later_invalid_entries_leave_the_replica_untouched() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let mut r = replica(&tmp, &g);
    let start = at(&r);
    let mut next = |n| {
        let before = at(&g);
        commit(&mut g, &[insert(n)]);
        read(&g, before)
    };
    let a = next(1);
    let b = next(2);
    let c = next(3);
    let other = TempDir::new();
    let mut unrelated = writer(&other);
    let foreign = at(&unrelated);
    commit(&mut unrelated, &[insert(7)]);
    let foreign_a = read(&unrelated, foreign);
    let p = at(&unrelated);
    commit(&mut unrelated, &[insert(8)]);
    let foreign_b = read(&unrelated, p);
    let unchanged = dataset(&r);
    let bytes = disk(&tmp.0.join("replica"));
    let bad = |r: &mut Graph, entries: &[u8]| {
        assert!(
            r.apply_shipped(entries).is_err(),
            "accepted {} bytes",
            entries.len()
        );
        assert!(!r.is_frozen() && !r.tree.grouping() && !r.tree.materializing());
        assert_eq!(at(r), start);
        assert_eq!(dataset(r), unchanged);
    };
    for batch in [
        vec![],
        b.clone(),
        foreign_a,
        [&a[..], &a].concat(),
        [&a[..], &c].concat(),
        [&a[..], &c, &b].concat(),
        [&a[..], &foreign_b].concat(),
        [&b[..], &a].concat(),
        [&a[..], &[1, 2, 3]].concat(),
    ] {
        bad(&mut r, &batch);
    }
    for cut in 1..b.len() {
        bad(&mut r, &[&a[..], &b[..cut]].concat());
    }
    for i in 0..b.len() {
        let mut corrupt = b.clone();
        corrupt[i] ^= 1;
        bad(&mut r, &[&a[..], &corrupt].concat());
    }
    // Even a valid outer checksum cannot bless an invalid inner frame,
    // an unknown version, multiple frames, or a wrong sequence number.
    let frame = &a[12..a.len() - 8];
    let mut unknown = frame.to_vec();
    unknown[3] = b'3';
    let mut damaged = frame.to_vec();
    damaged[18] ^= 1;
    for malformed in [
        unknown,
        damaged,
        [frame, frame].concat(),
        frame[1..].to_vec(),
    ] {
        bad(&mut r, &format::encode(2, &malformed).unwrap());
    }
    bad(&mut r, &format::encode(3, frame).unwrap());
    assert_eq!(disk(&tmp.0.join("replica")), bytes);
    assert_eq!(r.apply_shipped(&[&a[..], &b, &c].concat()).unwrap(), at(&g));
    assert_eq!(dataset(&r), dataset(&g));
    assert!(r.apply_shipped(&c).is_err());
    assert_eq!(dataset(&r), dataset(&g));
    assert!(g.apply_shipped(&a).is_err());
    assert!(Graph::new().apply_shipped(&a).is_err());
}

#[test]
fn checksummed_position_and_history_edits_are_rejected() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let mut r = replica(&tmp, &g);
    let p = at(&r);
    commit(&mut g, &[insert(1)]);
    let bytes = read(&g, p);
    let (_, decoded) = format::take_entry(&mut bytes.as_slice()).unwrap();
    let mut jump = decoded.ops.clone();
    if let TxnOp::Insert { triple, .. } = &mut jump[2] {
        triple[2] = Literal::new_simple_literal(format!("{:032x}.3", p.timeline)).into();
    }
    let extra = [
        vec![TxnOp::Drop(position::graph_name())],
        decoded.ops.clone(),
    ]
    .concat();
    let repeated = [decoded.ops.clone(), decoded.ops[1..].to_owned()].concat();
    let mut invalid = vec![(3, jump), (2, extra), (2, repeated), (2, vec![insert(5)])];
    drop(g);
    let mut g = writer(&tmp);
    let branch = read(&g, decoded.after);
    let (_, fork) = format::take_entry(&mut branch.as_slice()).unwrap();
    let mut wrong_parent = fork.ops.clone();
    if let TxnOp::Insert { triple, .. } = wrong_parent.last_mut().unwrap() {
        triple[2] = Literal::new_simple_literal(format!("{:032x} {p}", fork.after.timeline)).into();
    }
    invalid.push((3, wrong_parent));
    let mut premature = fork.ops;
    let TxnOp::Insert { slot, triple } = premature.last().unwrap().clone() else {
        unreachable!()
    };
    premature.insert(2, TxnOp::Delete { slot, triple });
    invalid.push((3, premature));
    let before = dataset(&r);
    for (i, (seq, ops)) in invalid.into_iter().enumerate() {
        let raw = g.txn.as_mut().unwrap().frame(&ops).unwrap();
        let mut batch = if i >= 4 { bytes.clone() } else { vec![] };
        batch.extend_from_slice(&format::encode(seq, &raw).unwrap());
        assert!(r.apply_shipped(&batch).is_err(), "bad batch {i}");
        assert_eq!(dataset(&r), before);
        assert_eq!(at(&r), p);
    }
}

#[test]
fn every_apply_fault_recovers_a_matching_writer_prefix() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    update(&mut g, 5, 3, 2);
    let seed = tmp.0.join("replica");
    let initial = replica(&tmp, &g);
    let start = at(&initial);
    let mut oracle = vec![(start, dataset(&g))];
    drop(initial);
    update(&mut g, 3, 3, 1);
    oracle.push((at(&g), dataset(&g)));
    drop(g);
    let mut g = writer(&tmp);
    oracle.push((at(&g), dataset(&g)));
    let mut large = triple(1);
    large[2] = Literal::new_simple_literal("x".repeat(132_000)).into();
    commit(
        &mut g,
        &[
            TxnOp::Create(name(6)),
            TxnOp::Insert {
                slot: None,
                triple: large,
            },
            TxnOp::Insert {
                slot: Some(name(5)),
                triple: rich_triple(2),
            },
        ],
    );
    oracle.push((at(&g), dataset(&g)));
    let batch = read(&g, start);
    let fresh = |n: usize| {
        let path = tmp.0.join(format!("replica-{n}"));
        copy_tree(&seed, &path);
        let r = Graph::open_replica(&path).unwrap();
        (path, r)
    };
    let (_, mut probe) = fresh(0);
    let events = steps(|| assert_eq!(probe.apply_shipped(&batch).unwrap(), at(&g)));
    for required in ["reserve-slot", "sync-data", "journal-truncated"] {
        assert!(
            events.iter().any(|(step, _)| step == required),
            "{required}"
        );
    }
    for (i, event) in events.iter().enumerate() {
        let (path, mut r) = fresh(i + 1);
        crash::start(&path);
        crash_at(i);
        let _ = r.apply_shipped(&batch);
        assert!(fault::disarm() > 0, "missed step {i} {event:?}");
        r.poison_txn();
        drop(r);
        crash::crash(&path, i as u64 + 17);
        let mut reopened =
            Graph::open_replica(&path).unwrap_or_else(|e| panic!("step {i} {event:?}: {e}"));
        let cursor = at(&reopened);
        let (_, expected) = oracle
            .iter()
            .find(|(p, _)| *p == cursor)
            .expect("known writer position");
        assert_eq!(&dataset(&reopened), expected, "step {i} {event:?}");
        let remaining = read(&g, cursor);
        if !remaining.is_empty() {
            assert_eq!(reopened.apply_shipped(&remaining).unwrap(), at(&g));
        }
        assert_eq!(dataset(&reopened), dataset(&g));
    }
}

#[test]
fn torn_replica_group_resumes_at_its_first_whole_frame() {
    let _serial = io_fault::lock();
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let mut r = replica(&tmp, &g);
    let start = at(&r);
    commit(&mut g, &[TxnOp::Create(name(7)), insert(1)]);
    let prefix = (at(&g), dataset(&g));
    commit(&mut g, &[TxnOp::Drop(name(7)), insert(2)]);
    io_fault::arm(&io_fault::JOURNAL_DROP_TAIL, 7);
    assert!(r.apply_shipped(&read(&g, start)).is_err());
    assert!(r.is_frozen());
    drop(r);
    let mut r = Graph::open_replica(&tmp.0.join("replica")).unwrap();
    assert_eq!((at(&r), dataset(&r)), prefix);
    r.apply_shipped(&read(&g, prefix.0)).unwrap();
    assert_eq!(dataset(&r), dataset(&g));
}

#[test]
fn bootstrap_marker_precedes_every_file_and_survives_every_fault() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    update(&mut g, 5, 3, 2);
    let image = tmp.0.join("image");
    g.save_shipping_image(&image).unwrap();
    let original = disk(&image);
    let probe_dir = tmp.0.join("probe/index");
    let events = steps(|| {
        let r = Graph::bootstrap_replica(&image, &probe_dir).unwrap();
        assert_eq!(at(&r), at(&g));
    });
    let marked = events
        .iter()
        .position(|(s, _)| s == "replica-marked")
        .unwrap();
    assert!(events[..marked]
        .iter()
        .all(|(_, path)| !path.starts_with(&probe_dir) || path == &probe_dir));
    for (i, event) in events.iter().enumerate() {
        let dir = tmp.0.join(format!("copy-{i}/index"));
        crash_at(i);
        let attempt = Graph::bootstrap_replica(&image, &dir);
        assert!(fault::disarm() > 0, "missed step {i} {event:?}");
        drop(attempt);
        if !dir.exists() {
            assert!(i < marked, "destination missing at step {i} {event:?}");
            continue;
        }
        assert_eq!(marker(&dir), "root-replica", "step {i} {event:?}");
        if i == marked {
            let files: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(files, [STORE_MARKER]);
        }
        // The legacy marker parser accepts only its exact kind tokens.
        let text = fs::read_to_string(dir.join(STORE_MARKER)).unwrap();
        let kind = text.split_whitespace().next().unwrap();
        assert!(!matches!(
            kind,
            "root" | "child" | "child-wal" | "child-packed"
        ));
        assert!(Graph::open(&dir).is_err());
        assert!(Graph::open_or_create(&dir, &Graph::new()).is_err());
        assert!(Graph::open_writer(&dir, ShipConfig::default()).is_err());
        assert!(Graph::open_without_shipping(&dir).is_err());
        assert!(Graph::new().save(&dir).is_err());
        assert!(Graph::restore_into_durable(&dir, Graph::new()).is_err());
        assert_eq!(marker(&dir), "root-replica");
        if let Ok(r) = Graph::open_replica(&dir) {
            assert_eq!(dataset(&r), dataset(&g));
        }
    }
    assert_eq!(disk(&image), original);
}
