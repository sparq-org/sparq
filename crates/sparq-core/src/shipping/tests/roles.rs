use super::*;

#[test]
fn position_is_in_the_exact_committed_frame() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let initial = at(&g);
    assert_eq!(initial.seq, 1);
    assert_eq!(
        g.shipping_history()
            .unwrap()
            .classify(Position { seq: 0, ..initial }),
        Inclusion::NotOnHistory
    );
    let slot = g.named_graph(&position::graph_name()).unwrap();
    assert!(slot.shipping_history().is_err());
    assert!(slot.ship_reader().is_none());
    assert!(read(&g, initial).is_empty());
    assert_eq!(fs::read_dir(tmp.0.join("ship")).unwrap().count(), 0);
    stage(&mut g, &[insert(1)]);
    let journal = tmp.0.join("index/txn.log");
    let frame = fs::read(&journal).unwrap();
    assert_eq!(&frame[..4], b"WTX2");
    assert_eq!(&frame[frame.len() - 4..], b"DONE");
    let (ops, len) = TxnJournal::scan(&journal, &frame).unwrap();
    assert_eq!(frame.len(), len);
    assert_eq!(ops.len(), 3);
    assert_eq!(ops[0], insert(1));
    let next = Position { seq: 2, ..initial };
    for (op, expected, remove) in [(&ops[1], initial, true), (&ops[2], next, false)] {
        let (name, triple) = match op {
            TxnOp::Delete {
                slot: Some(name),
                triple,
            } if remove => (name, triple),
            TxnOp::Insert {
                slot: Some(name),
                triple,
            } if !remove => (name, triple),
            _ => panic!("wrong position operation {op:?}"),
        };
        assert_eq!(name.to_string(), "<urn:x-sparq:position>");
        assert_eq!(triple[0], *name);
        assert_eq!(triple[1].to_string(), "<urn:x-sparq:position#at>");
        assert_eq!(
            triple[2].to_string(),
            format!("\"{:032x}.{}\"", expected.timeline, expected.seq)
        );
    }
    assert_eq!(at(&g), initial);
    assert_eq!(History::load(&g).unwrap().position(), initial);
    g.finish_txn().unwrap();
    assert_eq!(at(&g), next);
    assert_eq!(History::load(&g).unwrap().position(), next);
    let entry = read(&g, initial);
    assert_eq!(&entry[12..entry.len() - 8], frame);
    assert_eq!(&entry[..8], 2u64.to_le_bytes());
    assert_eq!(&entry[8..12], (frame.len() as u32).to_le_bytes());
    assert_eq!(
        &entry[entry.len() - 8..],
        Wal::checksum(&entry[..entry.len() - 8]).to_le_bytes()
    );
    let segment = fs::read(tmp.0.join("ship/00000000000000000002.seg")).unwrap();
    assert_eq!(&segment[..8], b"SPQSHIP1");
    assert_eq!(&segment[8..16], [0; 8]);
    assert_eq!(&segment[16..24], 2u64.to_le_bytes());
    assert_eq!(
        &segment[24..32],
        Wal::checksum(&segment[..24]).to_le_bytes()
    );
    assert_eq!(&segment[32..], entry);
}

#[test]
fn mixed_group_only_nonempty_accepted_frames_advance() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let initial = at(&g);
    let mut r = replica(&tmp, &g);
    let reserved = Term::from(crate::NamedNode::new("urn:x-sparq:position").unwrap());
    g.begin_group().unwrap();
    commit(&mut g, &[]);
    let bad = Term::from(crate::Literal::new_simple_literal("invalid"));
    for op in [
        TxnOp::Create(bad.clone()),
        TxnOp::Insert {
            slot: None,
            triple: [bad, name(1), name(2)],
        },
        TxnOp::Drop(reserved.clone()),
        TxnOp::Create(reserved.clone()),
        TxnOp::Insert {
            slot: Some(reserved.clone()),
            triple: triple(3),
        },
        TxnOp::Delete {
            slot: Some(reserved.clone()),
            triple: triple(4),
        },
    ] {
        let (written, _) = g.commit_txn_ops_checked(&[insert(5), op]).unwrap_err();
        assert!(!written);
    }
    commit(&mut g, &[insert(1)]);
    commit(&mut g, &[]);
    stage(&mut g, &[insert(1)]);
    assert!(matches!(
        g.commit_txn_ops_checked(&[insert(6)]),
        Err((false, _))
    ));
    assert!(g
        .apply_delta_nquads(
            "<urn:s> <urn:p> <urn:o> .\n<urn:s> <urn:p> <urn:o> <urn:x-sparq:position> .",
            ""
        )
        .is_err());
    assert!(g.drop_all_named_durable().is_err());
    assert!(g.clear_named_durable(&reserved).is_err());
    assert!(g.drop_named_durable(&reserved).is_err());
    assert!(g.ensure_named(&reserved).is_err());
    let i = g.named_graph_index(&reserved).unwrap();
    assert!(g.apply_delta_to_named(i, &[triple(5)], &[]).is_err());
    g.finish_txn().unwrap();
    assert_eq!(g.len(), 1);
    assert_eq!(at(&g), initial);
    assert!(read(&g, initial).is_empty());
    g.commit_group().unwrap();
    let end = at(&g);
    assert_eq!(end.seq, 3);
    let entries = read(&g, initial);
    assert_eq!(r.apply_shipped(&entries).unwrap(), end);
    assert_eq!(state(&r), state(&g));
    commit(&mut g, &[]);
    assert_eq!(at(&g), end);
    stage(&mut g, &[insert(2)]);
    g.clear_txn().unwrap();
    assert_eq!(at(&g).seq, 4);
    assert_eq!(r.apply_shipped(&read(&g, end)).unwrap(), at(&g));
    assert_eq!(state(&r), state(&g));
}

#[test]
fn unframed_writes_change_nothing() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    commit(
        &mut g,
        &[
            insert(0),
            TxnOp::Insert {
                slot: Some(name(3)),
                triple: triple(4),
            },
        ],
    );
    let mut r = replica(&tmp, &g);
    for graph in [&mut g, &mut r] {
        let before = state(graph);
        let bytes = disk(&tmp.0);
        let pos = at(graph);
        let i = graph.named_graph_index(&name(3)).unwrap();
        assert!(graph.apply_delta(&[triple(1)], &[]).is_err());
        assert!(graph.apply_delta_to_named(i, &[], &[triple(4)]).is_err());
        assert!(graph
            .apply_delta_nquads("<urn:a> <urn:b> <urn:c> <urn:d> .", "")
            .is_err());
        assert!(graph.ensure_named(&name(4)).is_err());
        assert!(graph.drop_named_durable(&name(3)).is_err());
        assert!(graph.clear_named_durable(&name(3)).is_err());
        assert!(graph.clear_default_durable().is_err());
        assert!(graph.drop_all_named_durable().is_err());
        assert!(graph
            .rebuild_default(|_, _| panic!("must refuse before rebuilding"))
            .is_err());
        assert!(graph.replace_default(Graph::new()).is_err());
        assert_eq!(disk(&tmp.0), bytes);
        assert_eq!(state(graph), before);
        assert_eq!(at(graph), pos);
        graph.compact().unwrap();
        graph.vacuum().unwrap();
        assert_eq!(at(graph), pos);
        assert_eq!(state(graph), before);
    }
    assert!(r.commit_txn_ops(&[insert(7)]).is_err());
    assert!(r.restore_in_place(Graph::new()).is_err());
    let p = at(&r);
    commit(&mut g, &[TxnOp::Drop(name(3)), insert(6)]);
    r.apply_shipped(&read(&g, p)).unwrap();
    assert_eq!(state(&g), state(&r));
}

#[test]
fn unrelated_named_slots_stay_lazy() {
    let tmp = TempDir::new();
    let mut seed = Graph::new();
    for i in 0..8 {
        seed.ensure_named(&name(i)).unwrap();
    }
    seed.save(&tmp.0.join("index")).unwrap();
    let mut g = writer(&tmp);
    commit(&mut g, &[insert(0)]);
    let r = replica(&tmp, &g);
    drop(r);
    drop(g);
    let mut g = writer(&tmp);
    let mut r = Graph::open_replica(&tmp.0.join("replica")).unwrap();
    commit(&mut g, &[insert(2)]);
    let p = at(&r);
    r.apply_shipped(&read(&g, p)).unwrap();
    for graph in [&g, &r] {
        assert_eq!(graph.named().len(), 9);
        for (name, slot) in graph.named() {
            assert_eq!(slot.is_open(), name.to_string() == "<urn:x-sparq:position>");
        }
    }
    let untouched = g.named_graph_index(&name(6)).unwrap();
    assert!(g
        .apply_delta_to_named(untouched, &[triple(1)], &[])
        .is_err());
    assert!(!g.named()[untouched].1.is_open());
}

#[test]
fn directory_role_matrix() {
    let tmp = TempDir::new();
    let index = tmp.0.join("index");
    let plain = tmp.0.join("plain");
    let image = tmp.0.join("image");
    let replica_dir = tmp.0.join("replica");
    Graph::new().save(&plain).unwrap();
    let mut g = writer(&tmp);
    commit(&mut g, &[insert(1)]);
    let position = at(&g);
    let r = replica(&tmp, &g);
    drop((r, g));
    for (source, role) in [
        (&plain, "root"),
        (&index, "root-writer"),
        (&image, "root-image"),
        (&replica_dir, "root-replica"),
    ] {
        let ordinary = role == "root";
        let writable = ordinary || role == "root-writer";
        let copy = |purpose: &str| {
            let dest = tmp.0.join(role).join(purpose).join("index");
            copy_tree(source, &dest);
            dest
        };
        assert_eq!(marker(source), role);
        let mut read_only = Graph::open_read_only(source).unwrap();
        assert!(read_only.compact().is_err());
        assert!(read_only.vacuum().is_err());
        assert!(read_only.restore_in_place(Graph::new()).is_err());
        if ordinary {
            assert!(read_only.shipping_history().is_err());
        } else {
            assert_eq!(at(&read_only), position);
        }
        drop(read_only);
        assert_eq!(Graph::open(source).is_ok(), ordinary);
        assert_eq!(
            Graph::open_or_create(source, &Graph::new()).is_ok(),
            ordinary
        );
        assert_eq!(Graph::open_replica(source).is_ok(), role == "root-replica");
        assert_eq!(
            Graph::bootstrap_replica(source, &tmp.0.join(role).join("boot")).is_ok(),
            role == "root-image"
        );
        let marked = copy("mark");
        let positioned = matches!(role, "root-writer" | "root-replica");
        assert_eq!(Graph::mark_shipping_image(&marked).is_ok(), positioned);
        if positioned {
            assert_eq!(marker(&marked), "root-image");
            let boot = tmp.0.join(role).join("from-copy");
            let copied = Graph::bootstrap_replica(&marked, &boot).unwrap();
            assert_eq!(at(&copied), position);
        }
        let shared = copy("shared");
        let writer = Graph::open_shared_writer(
            &shared,
            ShipConfig::default(),
            1,
            Box::new(|_| Ok(())),
        );
        assert_eq!(writer.is_ok(), role == "root-replica");
        drop(writer);
        assert_eq!(marker(&shared), role);
        let activated = copy("writer");
        assert_eq!(
            Graph::open_writer(&activated, ShipConfig::default()).is_ok(),
            writable
        );
        let disabled = copy("off");
        assert_eq!(Graph::open_without_shipping(&disabled).is_ok(), writable);
        assert_eq!(marker(&disabled), if writable { "root" } else { role });
        for method in ["save", "compressed", "restore", "build"] {
            let dest = copy(method);
            let fresh = Graph::new();
            let result = match method {
                "save" => fresh.save(&dest),
                "compressed" => fresh.save_compressed(&dest),
                "build" => Graph::build_external(b"".as_slice(), "ntriples", &dest, 16)
                    .map_err(io::Error::other),
                _ => Graph::restore_into_durable(&dest, fresh).map(drop),
            };
            assert_eq!(result.is_ok(), writable, "{role} {method}: {result:?}");
            assert_eq!(marker(&dest), if writable { "root" } else { role });
            if writable {
                let replaced = Graph::open(&dest).unwrap();
                assert!(replaced.is_empty() && replaced.named().is_empty());
            }
        }
        if role != "root-image" {
            let path = copy("compact");
            let mut opened = match role {
                "root" => Graph::open(&path).unwrap(),
                "root-writer" => Graph::open_writer(&path, ShipConfig::default()).unwrap(),
                _ => Graph::open_replica(&path).unwrap(),
            };
            let before = state(&opened);
            opened.compact().unwrap();
            assert_eq!(marker(&path), role);
            opened.vacuum().unwrap();
            assert_eq!(marker(&path), role);
            assert_eq!(state(&opened), before);
        }
        assert_eq!(marker(source), role);
    }
}

fn assert_unrelated(g: &Graph, old: Position) {
    assert_eq!(
        g.shipping_history().unwrap().classify(old),
        Inclusion::NotOnHistory
    );
    assert!(matches!(
        g.ship_reader().unwrap().read_after(old, usize::MAX),
        Err(ReadError::NotOnHistory)
    ));
}

#[test]
fn shipping_gap_and_restores_cut_history() {
    for mode in ["off", "restore", "retire-keys", "offline"] {
        let tmp = TempDir::new();
        let dir = tmp.0.join("index");
        let mut g = writer(&tmp);
        commit(&mut g, &[insert(0)]);
        let old = at(&g);
        let feed = g.ship_reader().unwrap();
        let image = tmp.0.join("backup");
        g.save_shipping_image(&image).unwrap();
        if mode == "off" {
            drop(g);
            let mut plain = Graph::open_without_shipping(&dir).unwrap();
            assert_eq!(marker(&dir), "root");
            plain.apply_delta(&[triple(2)], &[]).unwrap();
        } else {
            let mut fresh = Graph::open_read_only(&image).unwrap().try_fork().unwrap();
            if mode == "retire-keys" {
                // The core sees an encrypted restore as a fork with changed key records.
                let keys = fresh
                    .ensure_named(&crate::NamedNode::new("urn:test:keys").unwrap().into())
                    .unwrap();
                fresh.apply_delta_to_named(keys, &[triple(4)], &[]).unwrap();
            }
            if mode == "offline" {
                drop(g);
                g = Graph::restore_into_durable(&dir, fresh).unwrap();
            } else {
                let restored = g.restore_in_place(fresh);
                assert_eq!(marker(&dir), "root", "{mode} replacement kept its role");
                restored.unwrap();
            }
            assert_eq!(marker(&dir), "root");
            assert!(g.ship_reader().is_none());
            assert!(g.shipping_history().is_err());
            g.apply_delta(&[triple(2)], &[]).unwrap();
            drop(g);
        }
        assert!(matches!(feed.head(), Err(ReadError::Closed)));
        let reopened = writer(&tmp);
        assert_eq!(at(&reopened).seq, 1);
        assert_unrelated(&reopened, old);
        assert_eq!(reopened.len(), 2);
        assert!(read(&reopened, at(&reopened)).is_empty());
        assert_eq!(fs::read_dir(tmp.0.join("ship")).unwrap().count(), 0);
    }
}

#[test]
fn writer_marker_follows_opening_commit_at_every_crash_step() {
    let source = TempDir::new();
    let mut original = writer(&source);
    commit(&mut original, &[insert(0)]);
    let old = at(&original);
    drop(original);
    let mut plain = Graph::open_without_shipping(&source.0.join("index")).unwrap();
    plain.apply_delta(&[triple(2)], &[]).unwrap();
    drop(plain);
    let probe = TempDir::new();
    copy_tree(&source.0, &probe.0);
    let observed = steps(|| drop(writer(&probe)));
    let committed = observed
        .iter()
        .position(|(step, _)| step == "ship-initial-committed")
        .unwrap();
    let marked = observed
        .iter()
        .position(|(step, path)| step == "rename" && path == &probe.0.join("index/sparq-store.tmp"))
        .unwrap();
    assert!(committed < marked);
    for (i, event) in observed.iter().enumerate() {
        let tmp = TempDir::new();
        copy_tree(&source.0, &tmp.0);
        let index = tmp.0.join("index");
        crash::start(&tmp.0);
        crash_at(i);
        let attempt = Graph::open_writer(&index, ShipConfig::default());
        let fired = fault::disarm();
        assert!(fired > 0, "missed step {i} {:?}", event);
        if let Ok(mut graph) = attempt {
            graph.poison_txn();
        }
        crash::crash(&tmp.0, i as u64);
        let role = marker(&index);
        if i <= marked {
            assert_eq!(role, "root", "crash at {:?}", event);
        }
        if role == "root-writer" {
            let recovered = Graph::open_read_only(&index).unwrap();
            assert_ne!(at(&recovered).timeline, old.timeline);
            assert_eq!(at(&recovered).seq, 1);
        }
        let reopened = writer(&tmp);
        assert_eq!(reopened.len(), 2);
        assert_unrelated(&reopened, old);
    }
}

#[test]
fn rollback_and_two_writers_diverge_at_the_parent_cutoff() {
    let original = TempDir::new();
    let mut a = writer(&original);
    commit(&mut a, &[insert(1)]);
    let fork = at(&a);
    a.clear_txn().unwrap();
    let restored = TempDir::new();
    copy_tree(&original.0, &restored.0);
    commit(&mut a, &[insert(2)]);
    let ahead = at(&a);
    drop(a);
    let other = TempDir::new();
    copy_tree(&restored.0, &other.0);
    let mut b = writer(&restored);
    let mut c = writer(&other);
    assert_unrelated(&b, ahead);
    assert_unrelated(&c, ahead);
    for g in [&mut b, &mut c] {
        assert_eq!(at(g).seq, ahead.seq);
        assert_eq!(
            g.shipping_history().unwrap().classify(fork),
            Inclusion::Included
        );
        assert!(!read(g, fork).is_empty());
        assert_eq!(
            g.shipping_history()
                .unwrap()
                .classify(Position { seq: 100, ..at(g) }),
            Inclusion::NotYet
        );
    }
    commit(&mut b, &[insert(4)]);
    commit(&mut c, &[insert(5)]);
    assert_eq!(at(&b).seq, at(&c).seq);
    assert_unrelated(&b, at(&c));
    assert_unrelated(&c, at(&b));
    assert_unrelated(&b, ahead);
}

#[test]
fn history_is_bounded_and_survives_reopen() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let first = at(&g);
    let mut r = replica(&tmp, &g);
    let mut previous = first;
    for _ in 0..66 {
        drop(g);
        g = writer(&tmp);
        let history = g.shipping_history().unwrap();
        assert_eq!(history, History::load(&g).unwrap());
        assert_eq!(history.classify(previous), Inclusion::Included);
        assert_eq!(r.apply_shipped(&read(&g, previous)).unwrap(), at(&g));
        assert_eq!(r.shipping_history().unwrap(), history);
        assert_eq!(at(&g).seq, previous.seq + 1);
        previous = at(&g);
    }
    assert_eq!(g.named_graph(&position::graph_name()).unwrap().len(), 65);
    assert_unrelated(&g, first);
    assert_eq!(first.to_string().parse::<Position>().unwrap(), first);
    for value in [
        "",
        "a.1",
        "00000000000000000000000000000000.0",
        "00000000000000000000000000000000.01",
    ] {
        assert!(value.parse::<Position>().is_err());
    }
}

#[test]
fn failed_content_replacement_keeps_the_writer_and_its_wal() {
    for method in ["save", "build", "restore"] {
        let tmp = TempDir::new();
        let dir = tmp.0.join("index");
        let mut g = writer(&tmp);
        commit(&mut g, &[insert(2)]);
        let old = at(&g);
        drop(g);
        let original = disk(&dir);
        assert!(!original[Path::new("wal.log")].is_empty());
        if method == "build" {
            assert!(Graph::build_external(b"broken".as_slice(), "ntriples", &dir, 16).is_err());
        } else {
            fault::fail_when(|event, path| event == "rename" && path.ends_with("sparq-store.tmp"));
            let result = if method == "save" {
                Graph::new().save(&dir)
            } else {
                Graph::restore_into_durable(&dir, Graph::new()).map(drop)
            };
            assert!(result.is_err());
            assert_eq!(fault::disarm(), 1);
        }
        assert_eq!(disk(&dir), original, "{method}");
        let mut g = writer(&tmp);
        assert_eq!(g.len(), 1);
        assert_eq!(
            g.shipping_history().unwrap().classify(old),
            Inclusion::Included
        );
        commit(&mut g, &[insert(3)]);
        assert_eq!(at(&g).seq, old.seq + 2);
    }
}

#[test]
fn refused_lazy_slot_does_not_consume_a_position() {
    let tmp = TempDir::new();
    let mut seed = Graph::new();
    seed.ensure_named(&name(7)).unwrap();
    seed.save(&tmp.0.join("index")).unwrap();
    let mut g = writer(&tmp);
    let start = at(&g);
    let before = disk(&tmp.0);
    fault::fail_when(|event, _| event == "open-slot");
    let result = g.commit_txn_ops_checked(&[insert(0), TxnOp::Drop(name(7))]);
    assert_eq!(fault::disarm(), 1);
    assert!(matches!(result, Err((false, _))));
    assert_eq!(disk(&tmp.0), before);
    assert_eq!(at(&g), start);
    assert!(g.is_empty());
    commit(&mut g, &[insert(1)]);
    assert_eq!(at(&g).seq, 2);
    assert_eq!(g.len(), 1);
    assert_eq!(g.named().len(), 2);
}

#[test]
fn failed_swap_follows_the_surviving_marker() {
    for finish in [false, true] {
        let tmp = TempDir::new();
        let mut g = writer(&tmp);
        let mut r = replica(&tmp, &g);
        commit(&mut g, &[insert(1)]);
        let before = at(&g);
        let feed = g.ship_reader().unwrap();
        let index = tmp.0.join("index");
        let new = crate::staging_path(&index, "compact-new");
        let live = index.clone();
        let mut moved = false;
        fault::fail_when(move |event, path| {
            if event == "rename" && path == new {
                moved = true;
                // A failed second rename rolls back. Failing the new writable
                // open leaves the replacement at its final path.
                return !finish;
            }
            moved && event == "replay-log-open-write" && path.starts_with(&live)
        });
        let result = g.restore_in_place(Graph::new());
        assert_eq!(fault::disarm(), 1);
        assert!(result.is_err());
        assert!(!g.is_frozen());
        if finish {
            assert_eq!(marker(&index), "root");
            assert!(matches!(feed.head(), Err(ReadError::Closed)));
            assert!(g.shipping_history().is_err());
            assert!(g.is_empty());
            g.apply_delta(&[triple(3)], &[]).unwrap();
        } else {
            assert_eq!(marker(&index), "root-writer");
            assert_eq!(feed.head().unwrap().history.position(), before);
            assert_eq!(at(&g), before);
            commit(&mut g, &[insert(2)]);
            r.apply_shipped(&feed.read_after(at(&r), usize::MAX).unwrap())
                .unwrap();
            assert_eq!(state(&r), state(&g));
        }
    }
}

#[test]
fn images_require_a_new_destination_and_a_checkpointed_source() {
    let tmp = TempDir::new();
    let image = tmp.0.join("image");
    assert!(Graph::new().save_shipping_image(&image).is_err());
    assert!(!image.exists());
    let mut g = writer(&tmp);
    let mut r = replica(&tmp, &g);
    let index = tmp.0.join("index");
    let copy = tmp.0.join("copy");
    commit(&mut g, &[insert(3)]);
    copy_tree(&index, &copy);
    assert!(Graph::mark_shipping_image(&copy).is_err());
    assert_eq!(marker(&copy), "root-writer");
    let live = tmp.0.join("replica");
    let original = disk(&image);
    let seeded = disk(&live);
    for dest in [&image, &live, &index, &copy] {
        assert!(g.save_shipping_image(dest).is_err());
        assert!(Graph::bootstrap_replica(&image, dest).is_err());
    }
    assert_eq!(disk(&image), original);
    assert_eq!(disk(&live), seeded);
    r.apply_shipped(&read(&g, at(&r))).unwrap();
    assert_eq!(state(&r), state(&g));
}

#[test]
fn damaged_position_graph_never_starts_a_new_history() {
    use crate::{Literal, NamedNode};
    let first = "11111111111111111111111111111111";
    let other = "22222222222222222222222222222222";
    let field = |key: &str, value: String| {
        [
            position::graph_name(),
            NamedNode::new(format!("urn:x-sparq:position#{key}"))
                .unwrap()
                .into(),
            Literal::new_simple_literal(value).into(),
        ]
    };
    let current = field("at", format!("{first}.3"));
    let root = field("branch", first.to_string());
    let mut cases = vec![
        vec![root.clone()],
        vec![current.clone()],
        vec![current.clone(), root.clone(), triple(1)],
        vec![
            current.clone(),
            root.clone(),
            field("at", format!("{first}.4")),
        ],
        vec![
            current.clone(),
            root.clone(),
            field("branch", format!("{first} {other}.1")),
        ],
        vec![
            current.clone(),
            root.clone(),
            field("branch", other.to_string()),
        ],
        vec![
            current.clone(),
            field("branch", format!("{first} {first}.1")),
        ],
        vec![
            current.clone(),
            field("branch", format!("{first} {other}.3")),
        ],
    ];
    cases.push((0..66).map(triple).collect());
    for (n, statements) in cases.into_iter().enumerate() {
        let tmp = TempDir::new();
        let index = tmp.0.join("index");
        let mut graph = Graph::new();
        let id = graph.ensure_named(&position::graph_name()).unwrap();
        graph.apply_delta_to_named(id, &statements, &[]).unwrap();
        graph.save(&index).unwrap();
        crate::write_store_marker(&index, Role::Writer).unwrap();
        assert!(
            Graph::open_writer(&index, ShipConfig::default()).is_err(),
            "case {n}"
        );
        assert_eq!(marker(&index), "root-writer");
        assert!(!tmp.0.join("ship").exists());
        assert!(Graph::mark_shipping_image(&index).is_err());
        assert_eq!(marker(&index), "root-writer");
    }
}
