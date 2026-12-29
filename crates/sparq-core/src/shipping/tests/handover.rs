//! A planned change of the writer. The marker alone decides who may continue.

use super::*;

/// A closed writer directory under `index` and a closed replica at the same position.
fn pair() -> (TempDir, Position) {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let mut r = replica(&tmp, &g);
    let start = at(&r);
    commit(
        &mut g,
        &[
            insert(1),
            TxnOp::Insert {
                slot: Some(name(2)),
                triple: triple(3),
            },
        ],
    );
    let end = r.apply_shipped(&read(&g, start)).unwrap();
    assert_eq!(end, at(&g));
    // Keep the log and the index apart from the replica, as on two machines.
    fs::create_dir(tmp.0.join("b")).unwrap();
    drop((g, r));
    fs::rename(tmp.0.join("replica"), tmp.0.join("b/index")).unwrap();
    // Reopening a writer adds a commit, which the replica needs too.
    let g = writer(&tmp);
    let mut r = Graph::open_replica(&tmp.0.join("b/index")).unwrap();
    let end = r.apply_shipped(&read(&g, end)).unwrap();
    (tmp, end)
}

fn open(data: &Path) -> Graph {
    Graph::open_writer(&data.join("index"), ShipConfig::default()).unwrap()
}

fn follow(data: &Path) -> Graph {
    Graph::open_replica(&data.join("index")).unwrap()
}

/// What clients stored, without the position.
fn data(g: &Graph) -> impl PartialEq + std::fmt::Debug {
    let mut state = state(g);
    state.remove(&position::graph_name().to_string()).expect("position");
    state
}

#[test]
fn history_continues_over_two_handovers() {
    let (tmp, moved) = pair();
    let (a, b) = (tmp.0.clone(), tmp.0.join("b"));
    copy_tree(&b, &tmp.0.join("c"));
    let behind = follow(&tmp.0.join("c"));
    // The same commits on a writer that never moves.
    let still = TempDir::new();
    let mut unmoved = writer(&still);
    commit(
        &mut unmoved,
        &[
            insert(1),
            TxnOp::Insert {
                slot: Some(name(2)),
                triple: triple(3),
            },
        ],
    );

    fs::remove_dir_all(a.join("image")).unwrap();
    // `pair` closed the writer, so opening it moves the position once more.
    let mut from = open(&a);
    let mut to = follow(&b);
    let mut seen = vec![moved];
    for (round, (old, new)) in [(&a, &b), (&b, &a)].into_iter().enumerate() {
        let end = at(&from);
        if at(&to) != end {
            let last = at(&to);
            to.apply_shipped(&read(&from, last)).unwrap();
        }
        assert_eq!(at(&to), end);
        assert!(from.hand_over_writer(end).unwrap());
        drop(from);
        to.promote_replica(end).unwrap();
        assert_eq!(marker(&old.join("index")), "root-replica");
        assert_eq!(marker(&new.join("index")), "root-writer");

        from = open(new);
        assert_eq!(at(&from).seq, end.seq + 1);
        assert_ne!(at(&from).timeline, end.timeline);
        let update = [
            TxnOp::Drop(name(2)),
            insert(10 + round as u8),
            TxnOp::Insert {
                slot: Some(name(20 + round as u8)),
                triple: triple(4),
            },
        ];
        commit(&mut from, &update);
        commit(&mut unmoved, &update);
        seen.push(end);

        // The old writer's directory follows. The new writer has no older entries, so a
        // replica that was behind at the first handover cannot.
        to = follow(old);
        assert_eq!(at(&to), end);
        assert_eq!(to.apply_shipped(&read(&from, end)).unwrap(), at(&from));
        if round == 0 {
            assert!(matches!(
                from.ship_reader().unwrap().read_after(at(&behind), usize::MAX),
                Err(ReadError::Gone)
            ));
        }
    }
    for (g, what) in [(&from, "writer"), (&to, "replica")] {
        assert_eq!(data(g), data(&unmoved), "{what}");
        let history = g.shipping_history().unwrap();
        for position in &seen {
            assert_eq!(history.classify(*position), Inclusion::Included, "{what}");
        }
    }
}

#[test]
fn a_writer_hands_over_only_its_published_position_and_then_stops() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let first = at(&g);
    commit(&mut g, &[insert(1)]);
    let end = at(&g);
    let bytes = disk(&tmp.0);
    for other in [
        first,
        Position {
            seq: end.seq + 1,
            ..end
        },
        Position {
            timeline: end.timeline ^ 1,
            ..end
        },
    ] {
        assert!(!g.hand_over_writer(other).unwrap());
    }
    assert_eq!(disk(&tmp.0), bytes);

    // Not in the middle of a transaction or a group.
    g.commit_txn_ops(&[insert(2)]).unwrap();
    assert!(g.hand_over_writer(end).is_err());
    g.redo_txn_op(insert(2)).unwrap();
    g.finish_txn().unwrap();
    assert!(!g.hand_over_writer(end).unwrap());
    g.begin_group().unwrap();
    assert!(g.hand_over_writer(at(&g)).is_err());
    g.commit_group().unwrap();
    assert_eq!(marker(&tmp.0.join("index")), "root-writer");

    let end = at(&g);
    let mut r = replica(&tmp, &g);
    assert!(g.hand_over_writer(end).unwrap());
    assert_eq!(marker(&tmp.0.join("index")), "root-replica");
    // Reads and the feed go on until the process ends. Commits do not.
    assert_eq!(at(&g), end);
    assert!(read(&g, end).is_empty());
    assert_eq!(g.len(), 2);
    let refused = g.commit_txn_ops_checked(&[insert(3)]).unwrap_err();
    assert_eq!(refused, (false, "this writer was handed over".to_owned()));
    assert!(g.hand_over_writer(end).is_err());
    assert!(!g.is_frozen());
    assert_eq!(at(&g), end);
    // Maintenance keeps the new role.
    g.compact().unwrap();
    assert_eq!(marker(&tmp.0.join("index")), "root-replica");
    assert!(g.commit_txn_ops(&[insert(3)]).is_err());
    drop(g);
    assert!(Graph::open_writer(&tmp.0.join("index"), ShipConfig::default()).is_err());
    assert_eq!(at(&follow(&tmp.0)), end);

    assert!(r.hand_over_writer(end).is_err());
    assert!(Graph::new().hand_over_writer(end).is_err());
}

#[test]
fn only_a_replica_at_the_position_is_promoted() {
    let (tmp, end) = pair();
    let b = tmp.0.join("b");
    for other in [
        Position {
            seq: end.seq - 1,
            ..end
        },
        Position {
            seq: end.seq + 1,
            ..end
        },
        Position {
            timeline: end.timeline ^ 1,
            ..end
        },
    ] {
        assert!(follow(&b).promote_replica(other).is_err());
        assert_eq!(marker(&b.join("index")), "root-replica");
    }
    let g = open(&tmp.0);
    let position = at(&g);
    assert!(g.promote_replica(position).is_err());
    assert_eq!(marker(&tmp.0.join("index")), "root-writer");
    let image = Graph::open_read_only(&tmp.0.join("image")).unwrap();
    let position = at(&image);
    assert!(image.promote_replica(position).is_err());
    assert!(Graph::new().promote_replica(end).is_err());
    // A writer keeps its log beside a directory named `index`, so nothing else becomes one.
    copy_tree(&b.join("index"), &tmp.0.join("copy"));
    let other = Graph::open_replica(&tmp.0.join("copy")).unwrap();
    assert!(other.promote_replica(end).is_err());
    assert_eq!(marker(&tmp.0.join("copy")), "root-replica");
    follow(&b).promote_replica(end).unwrap();
    assert!(Graph::open_replica(&b.join("index")).is_err());
}

/// The role on disk is always one of the two, and a directory of that role opens at `end`.
fn check_role(data: &Path, end: Position, before: &str, context: &str) -> bool {
    let index = data.join("index");
    let role = marker(&index);
    let writer = role == "root-writer";
    assert!(writer || role == "root-replica", "{context}");
    let g = if writer {
        assert!(Graph::open_replica(&index).is_err(), "{context}");
        open(data)
    } else {
        assert!(
            Graph::open_writer(&index, ShipConfig::default()).is_err(),
            "{context}"
        );
        follow(data)
    };
    assert_eq!(
        g.shipping_history().unwrap().classify(end),
        Inclusion::Included,
        "{context}"
    );
    assert_eq!(at(&g).seq, end.seq + u64::from(writer), "{context}");
    assert_eq!((g.len(), g.named().len()), (1, 2), "{context}");
    role != before
}

#[test]
fn a_crash_at_any_step_leaves_one_role() {
    let (source, end) = pair();
    let b = source.0.join("b");
    // Without a checkpoint of its own, so that the handover has one to do.
    let begin = |data: &Path, replica: bool| {
        if replica {
            return (follow(data), end);
        }
        let mut g = open(data);
        commit(&mut g, &[TxnOp::Delete { slot: None, triple: triple(8) }]);
        let at = at(&g);
        (g, at)
    };
    for replica in [false, true] {
        let from = if replica { &b } else { &source.0 };
        let run = |(mut g, end): (Graph, Position)| {
            if replica {
                return g.promote_replica(end).map(|()| None);
            }
            g.hand_over_writer(end).map(|done| {
                assert!(done);
                Some(g)
            })
        };
        let probe = TempDir::new();
        copy_tree(&from.join("index"), &probe.0.join("index"));
        let started = begin(&probe.0, replica);
        let events = steps(|| drop(run(started).unwrap()));
        let step = if replica { "promote" } else { "handover" };
        let checkpointed = format!("{step}-checkpointed");
        assert!(events.iter().any(|(s, _)| *s == checkpointed));
        let before = if replica { "root-replica" } else { "root-writer" };
        let mut changed = Vec::new();
        for (i, event) in events.iter().enumerate() {
            let tmp = TempDir::new();
            copy_tree(&from.join("index"), &tmp.0.join("index"));
            let started = begin(&tmp.0, replica);
            let end = started.1;
            crash::start(&tmp.0);
            crash_at(i);
            if let Ok(Some(mut g)) = run(started) {
                g.poison_txn();
            }
            assert!(fault::disarm() > 0, "missed step {i} {event:?}");
            crash::crash(&tmp.0, i as u64);
            changed.push(check_role(&tmp.0, end, before, &format!("step {i} {event:?}")));
        }
        // Once the new marker is in place, it stays.
        assert!(!changed[0], "{changed:?}");
        assert!(changed.is_sorted(), "{changed:?} {events:?}");
    }
}

#[test]
fn a_failed_marker_leaves_a_writer_that_goes_on_or_a_frozen_handle() {
    for after_rename in [false, true] {
        let tmp = TempDir::new();
        let mut g = writer(&tmp);
        commit(&mut g, &[insert(1)]);
        let end = at(&g);
        let index = tmp.0.join("index");
        let (dir, mut renamed) = (index.clone(), false);
        fault::fail_when(move |step, path| {
            if step == "rename" && path == dir.join("sparq-store.tmp") {
                renamed = true;
                return !after_rename;
            }
            after_rename && renamed
        });
        g.hand_over_writer(end).unwrap_err();
        assert!(fault::disarm() > 0, "after rename {after_rename}");
        assert_eq!(g.is_frozen(), after_rename);
        if after_rename {
            assert!(g.commit_txn_ops(&[insert(2)]).is_err());
            drop(g);
            assert_eq!(marker(&index), "root-replica");
            assert_eq!(at(&follow(&tmp.0)), end);
        } else {
            commit(&mut g, &[insert(2)]);
            let end = at(&g);
            assert!(g.hand_over_writer(end).unwrap());
        }
    }
}
