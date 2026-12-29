use super::*;

fn ship(tmp: &TempDir, first: u64) -> PathBuf {
    tmp.0.join(format!("ship/{first:020}.seg"))
}

fn one_entry_segments() -> ShipConfig {
    ShipConfig {
        segment_bytes: 1,
        max_bytes: 1 << 20,
    }
}

fn assert_resume(g: &Graph, r: &mut Graph) {
    let prior = at(r);
    let entries = read(g, prior);
    let mut bytes = &entries[..];
    let mut cursor = prior;
    while !bytes.is_empty() {
        let (_, frame) = format::take_entry(&mut bytes).unwrap();
        assert_eq!(frame.before, cursor);
        assert_eq!(frame.after.seq, cursor.seq + 1);
        cursor = frame.after;
    }
    assert_eq!(cursor, at(g));
    if !entries.is_empty() {
        assert_eq!(r.apply_shipped(&entries).unwrap(), cursor);
    }
    assert_eq!(state(r), state(g));
    assert!(read(g, cursor).is_empty());
}

#[test]
fn shipping_borrows_journal_durability_until_checkpoint() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    commit(&mut g, &[insert(1)]);
    g.clear_txn().unwrap();
    let segment = ship(&tmp, 2);
    let stable = fs::read(&segment).unwrap().len();
    crash::start(&tmp.0);
    commit(&mut g, &[insert(2)]);
    assert_eq!(crash::syncs(), 1);
    g.begin_group().unwrap();
    commit(&mut g, &[insert(3)]);
    commit(&mut g, &[insert(4)]);
    assert_eq!(crash::syncs(), 1);
    g.commit_group().unwrap();
    assert_eq!(crash::syncs(), 2);
    assert_eq!(crash::synced_len(&segment), Some(stable));
    let log = tmp.0.join("index/txn.log");
    let durable = fs::read(&log).unwrap();
    assert_eq!(crash::synced_len(&log), Some(durable.len()));
    let bytes = fs::read(&segment).unwrap();
    let mut entries = &bytes[stable..];
    let mut frames = vec![];
    while !entries.is_empty() {
        let (entry, _) = format::take_entry(&mut entries).unwrap();
        frames.extend_from_slice(&entry[12..entry.len() - 8]);
    }
    assert_eq!(frames, durable);
    let events = steps(|| g.clear_txn().unwrap());
    let synced = events
        .iter()
        .position(|(step, path)| step == "sync-data" && path == &segment)
        .unwrap();
    let truncated = events
        .iter()
        .position(|(step, _)| step == "journal-truncated")
        .unwrap();
    assert!(synced < truncated);
    assert_eq!(crash::synced_len(&segment), Some(bytes.len()));
    assert_eq!(crash::synced_len(&log), Some(0));
}

#[test]
fn every_torn_ship_byte_recovers_the_original_frame() {
    let original = TempDir::new();
    let mut g = writer(&original);
    let before = at(&g);
    commit(&mut g, &[insert(1)]);
    let committed = at(&g);
    let expected = read(&g, before);
    g.poison_txn();
    drop(g);
    let segment = fs::read(ship(&original, 2)).unwrap();
    for cut in 0..=segment.len() {
        let tmp = TempDir::new();
        copy_tree(&original.0, &tmp.0);
        fs::write(ship(&tmp, 2), &segment[..cut]).unwrap();
        let reopened = writer(&tmp);
        assert_eq!(reopened.len(), 1, "cut at {cut}");
        assert_eq!(at(&reopened).seq, 3);
        let reader = reopened.ship_reader().unwrap();
        assert_eq!(
            reader.read_after(before, 1).unwrap(),
            expected,
            "cut at {cut}"
        );
        let opening = read(&reopened, committed);
        let (_, frame) = format::take_entry(&mut opening.as_slice()).unwrap();
        assert_eq!(frame.before, committed);
        assert_eq!(frame.after, at(&reopened));
    }
}

#[test]
fn journal_tail_repairs_a_partly_shipped_group() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let first = at(&g);
    commit(&mut g, &[insert(1)]);
    let mut r = replica(&tmp, &g);
    let retained = read(&g, first);
    let p = at(&g);
    g.begin_group().unwrap();
    for i in 2..=4 {
        commit(&mut g, &[insert(i)]);
    }
    g.commit_group().unwrap();
    let expected = read(&g, p);
    let mut rest = &expected[..];
    let (first_entry, _) = format::take_entry(&mut rest).unwrap();
    let end = 32 + retained.len() + first_entry.len() + 3;
    g.poison_txn();
    drop(g);
    fs::OpenOptions::new()
        .write(true)
        .open(ship(&tmp, 2))
        .unwrap()
        .set_len(end as u64)
        .unwrap();
    let reopened = writer(&tmp);
    assert_eq!(at(&reopened).seq, 6);
    assert_eq!(
        reopened
            .ship_reader()
            .unwrap()
            .read_after(p, expected.len())
            .unwrap(),
        expected
    );
    assert_eq!(
        reopened
            .ship_reader()
            .unwrap()
            .read_after(first, retained.len())
            .unwrap(),
        retained
    );
    assert_resume(&reopened, &mut r);
}

#[test]
fn interrupted_restart_ships_the_opening_from_an_empty_log() {
    let tmp = TempDir::new();
    let g = writer(&tmp);
    let mut r = replica(&tmp, &g);
    drop(g);
    crash::start(&tmp.0);
    fault::crash_at(|step, _| step == "ship-write");
    assert!(Graph::open_writer(&tmp.0.join("index"), ShipConfig::default()).is_err());
    assert!(fault::disarm() > 0);
    crash::crash(&tmp.0, 0);
    assert!(fs::read(ship(&tmp, 2)).unwrap().is_empty());
    let g = writer(&tmp);
    assert_eq!(at(&g).seq, 3);
    assert_eq!(g.ship_reader().unwrap().head().unwrap().oldest, at(&r));
    assert_resume(&g, &mut r);
}

#[test]
fn a_closed_segment_hole_discards_the_intact_suffix() {
    for damage in ["missing", "header", "checksum", "empty", "gap", "branch"] {
        let tmp = TempDir::new();
        let dir = tmp.0.join("index");
        let mut g = Graph::open_writer(&dir, one_entry_segments()).unwrap();
        let first = at(&g);
        for i in 1..=4 {
            commit(&mut g, &[insert(i)]);
        }
        let mut r = replica(&tmp, &g);
        let last = at(&r);
        drop(g);
        let path = ship(&tmp, 3);
        let mut bytes = fs::read(&path).unwrap();
        match damage {
            "missing" => fs::remove_file(path).unwrap(),
            "empty" => fs::write(path, &bytes[..32]).unwrap(),
            "branch" => {
                // The segment names and sequences join, but the next frame
                // names a different timeline as its predecessor.
                let other = TempDir::new();
                let mut foreign = writer(&other);
                commit(&mut foreign, &[insert(1)]);
                drop(foreign);
                fs::copy(ship(&other, 2), ship(&tmp, 2)).unwrap();
            }
            "gap" => {
                // Correct segment name and header, valid checksums, wrong first sequence.
                let later = fs::read(ship(&tmp, 4)).unwrap();
                bytes.truncate(32);
                bytes.extend_from_slice(&later[32..]);
                fs::write(path, bytes).unwrap();
            }
            _ => {
                let at = if damage == "header" {
                    31
                } else {
                    bytes.len() - 1
                };
                bytes[at] ^= 1;
                fs::write(path, bytes).unwrap();
            }
        }
        assert!(ship(&tmp, 4).exists());
        let g = Graph::open_writer(&dir, one_entry_segments()).unwrap();
        let reader = g.ship_reader().unwrap();
        assert_eq!(reader.head().unwrap().oldest, last, "{damage}");
        assert!(matches!(reader.read_after(first, 1), Err(ReadError::Gone)));
        assert_eq!(fs::read_dir(tmp.0.join("ship")).unwrap().count(), 1);
        assert!(ship(&tmp, 6).is_file());
        assert_resume(&g, &mut r);
    }
}

#[test]
fn size_cap_rotates_and_expires_only_closed_segments() {
    let tmp = TempDir::new();
    let config = ShipConfig {
        segment_bytes: 1,
        max_bytes: 1,
    };
    let mut g = Graph::open_writer(&tmp.0.join("index"), config).unwrap();
    let start = at(&g);
    commit(&mut g, &[insert(1)]);
    let second = at(&g);
    commit(&mut g, &[insert(2)]);
    let reader = g.ship_reader().unwrap();
    assert_eq!(reader.head().unwrap().oldest, second);
    assert!(matches!(reader.read_after(start, 1), Err(ReadError::Gone)));
    assert!(matches!(
        reader.read_after(
            Position {
                timeline: start.timeline ^ 1,
                ..start
            },
            1
        ),
        Err(ReadError::NotOnHistory)
    ));
    assert!(matches!(
        reader.read_after(Position { seq: 4, ..start }, 1),
        Err(ReadError::NotYet)
    ));
    assert!(!ship(&tmp, 2).exists());
    assert_eq!(
        &fs::read(ship(&tmp, 3)).unwrap()[32..],
        &reader.read_after(second, 1).unwrap()
    );
    let third = at(&g);
    drop(g);
    let g = Graph::open_writer(&tmp.0.join("index"), config).unwrap();
    assert_eq!(g.ship_reader().unwrap().head().unwrap().oldest, third);
    assert!(!read(&g, third).is_empty());
}

fn commit_and_checkpoint(g: &mut Graph, grouped: bool) -> Result<(), String> {
    let ops = [
        TxnOp::Create(name(9)),
        TxnOp::Insert {
            slot: Some(name(9)),
            triple: triple(5),
        },
        insert(5),
    ];
    if grouped {
        g.begin_group()?;
    }
    g.commit_txn_ops(&ops)?;
    for op in ops {
        g.redo_txn_op(op)?;
    }
    if grouped {
        g.finish_txn()?;
        g.commit_group()?;
    }
    g.clear_txn()
}

#[test]
fn every_ship_barrier_crash_leaves_a_resumable_prefix() {
    for grouped in [false, true] {
        let probe = TempDir::new();
        let mut g = writer(&probe);
        let events = steps(|| commit_and_checkpoint(&mut g, grouped).unwrap());
        for required in [
            "ship-create",
            "ship-header",
            "ship-write",
            "ship-written",
            "ship-publish",
            "journal-truncated",
        ] {
            assert!(
                events.iter().any(|(step, _)| step == required),
                "{required}"
            );
        }
        for (i, event) in events.iter().enumerate() {
            let tmp = TempDir::new();
            let mut g = writer(&tmp);
            let mut r = replica(&tmp, &g);
            crash::start(&tmp.0);
            crash_at(i);
            let _ = commit_and_checkpoint(&mut g, grouped);
            assert!(fault::disarm() > 0, "missed step {i} {event:?}");
            g.poison_txn();
            drop(g);
            crash::crash(&tmp.0, (i + 1) as u64);
            let reopened = Graph::open_writer(&tmp.0.join("index"), ShipConfig::default())
                .unwrap_or_else(|e| {
                    panic!(
                        "grouped {grouped}, step {i} {event:?}: {e} files: {:?}",
                        disk(&tmp.0.join("index")).keys()
                    )
                });
            let committed = reopened.len() == 1;
            assert_eq!(
                at(&reopened).seq,
                if committed { 3 } else { 2 },
                "step {i} {event:?}"
            );
            assert_eq!(
                reopened.named_graph(&name(9)).map(Graph::len),
                committed.then_some(1)
            );
            assert_resume(&reopened, &mut r);
        }
    }
}

#[test]
fn failed_ship_write_or_sync_poison_and_retry() {
    let _serial = io_fault::lock();
    for grouped in [false, true] {
        for fail_sync in [false, true] {
            let tmp = TempDir::new();
            let mut g = writer(&tmp);
            commit(&mut g, &[insert(1)]);
            let mut r = replica(&tmp, &g);
            let prior = at(&g);
            let reader = g.ship_reader().unwrap();
            if grouped {
                g.begin_group().unwrap();
            }
            stage(&mut g, &[insert(2)]);
            if fail_sync {
                let _failure = io_fault::fail_sync_for(&ship(&tmp, 2));
                if grouped {
                    g.finish_txn().unwrap();
                    g.commit_group().unwrap();
                }
                assert!(g.clear_txn().is_err());
            } else {
                io_fault::arm(&io_fault::SHIP_DROP_TAIL, 5);
                if grouped {
                    g.finish_txn().unwrap();
                    assert!(g.commit_group().is_err());
                } else {
                    assert!(g.finish_txn().is_err());
                }
            }
            assert!(g.is_frozen());
            assert!(g.shipping_history().is_err());
            assert!(g.named_graph(&position::graph_name()).unwrap().is_frozen());
            if !grouped || !fail_sync {
                assert_eq!(reader.head().unwrap().history.position(), prior);
                assert!(reader.read_after(prior, usize::MAX).unwrap().is_empty());
            }
            let bytes = disk(&tmp.0);
            assert!(matches!(
                g.commit_txn_ops_checked(&[insert(2)]),
                Err((false, _))
            ));
            assert!(g.compact().is_err());
            assert!(g.clear_txn().is_err());
            assert_eq!(disk(&tmp.0), bytes);
            assert!(!fs::read(tmp.0.join("index/txn.log")).unwrap().is_empty());
            drop(g);
            let mut recovered = writer(&tmp);
            assert_eq!(at(&recovered).seq, prior.seq + 2);
            assert_eq!(recovered.len(), 2);
            commit(&mut recovered, &[insert(2)]);
            assert_eq!(recovered.len(), 2);
            assert_eq!(at(&recovered).seq, prior.seq + 3);
            assert_resume(&recovered, &mut r);
        }
    }
}

#[test]
fn stalled_and_failed_checkpoint_never_exposes_unpublished_bytes() {
    use std::sync::mpsc;
    for fail in [false, true] {
        let tmp = TempDir::new();
        let mut g = writer(&tmp);
        let start = at(&g);
        commit(&mut g, &[insert(1)]);
        g.clear_txn().unwrap();
        let reader = g.ship_reader().unwrap();
        let published = reader.head().unwrap();
        let previous = published.history.position();
        let expected = read(&g, start);
        let wal = tmp.0.join("index/wal.log");
        let (stalled, wait) = mpsc::channel();
        let (resume, go) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            stage(&mut g, &[insert(2)]);
            fault::fail_when(move |step, path| {
                if step == "sync-data" && path == wal {
                    stalled.send(()).unwrap();
                    go.recv().unwrap();
                    return fail;
                }
                false
            });
            let result = g.clear_txn();
            fault::disarm();
            (g, result)
        });
        wait.recv().unwrap();
        // The file contains two valid entries. A read starting before the
        // previous head must still return exactly the first one.
        let on_disk = fs::read(ship(&tmp, 2)).unwrap().len() - 32;
        let during = reader.head();
        let batch = reader.read_after(start, on_disk);
        let beyond = reader.read_after(previous, usize::MAX);
        resume.send(()).unwrap();
        let (g, result) = handle.join().unwrap();
        assert!(on_disk > expected.len());
        assert_eq!(during.unwrap(), published);
        let batch = batch.unwrap();
        assert_eq!(
            batch.len(),
            expected.len(),
            "feed passed the published offset"
        );
        assert_eq!(batch, expected);
        assert!(beyond.unwrap().is_empty());
        if fail {
            assert!(result.is_err() && g.is_frozen());
            assert_eq!(reader.head().unwrap(), published);
            assert_eq!(reader.read_after(start, usize::MAX).unwrap(), expected);
            assert!(reader.read_after(previous, usize::MAX).unwrap().is_empty());
        } else {
            result.unwrap();
            assert_eq!(at(&g).seq, previous.seq + 1);
            assert!(!reader.read_after(previous, usize::MAX).unwrap().is_empty());
        }
    }
}

#[test]
fn repair_failure_retains_the_journal_until_the_next_open() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let mut r = replica(&tmp, &g);
    commit(&mut g, &[insert(1)]);
    g.poison_txn();
    drop(g);
    fs::remove_file(ship(&tmp, 2)).unwrap();
    let path = tmp.0.join("index/txn.log");
    let journal = fs::read(&path).unwrap();
    assert!(!journal.is_empty());
    fault::fail_when(|step, path| {
        step == "sync-data" && path.extension().is_some_and(|e| e == "seg")
    });
    assert!(Graph::open_writer(&tmp.0.join("index"), ShipConfig::default()).is_err());
    assert_eq!(fault::disarm(), 1);
    assert_eq!(fs::read(path).unwrap(), journal);
    let g = writer(&tmp);
    assert_resume(&g, &mut r);
}

#[test]
fn position_checkpoint_reclaims_literals_without_opening_other_slots() {
    let tmp = TempDir::new();
    let mut seed = Graph::new();
    seed.ensure_named(&name(7)).unwrap();
    seed.save(&tmp.0.join("index")).unwrap();
    let mut g = writer(&tmp);
    let pos = position::graph_name();
    let wal = Wal::path(&g.named_graph(&pos).unwrap().persist_dir().unwrap());
    let initial = g.named_graph(&pos).unwrap().dict().len();
    g.begin_group().unwrap();
    for _ in 0..100 {
        commit(&mut g, &[insert(0)]);
    }
    g.commit_group().unwrap();
    let grown = g.named_graph(&pos).unwrap().dict().len();
    assert_eq!(grown, initial + 100);
    assert!(fs::metadata(&wal).unwrap().len() > 0);
    g.begin_group().unwrap();
    for _ in 0..4000 {
        commit(&mut g, &[insert(0)]);
    }
    g.commit_group().unwrap();
    assert_eq!(at(&g).seq, 4101);
    assert_eq!(g.named_graph(&pos).unwrap().dict().len(), initial);
    assert_eq!(fs::metadata(wal).unwrap().len(), 0);
    assert!(!g.named()[0].1.is_open());
    let end = at(&g);
    drop(g);
    let reopened = writer(&tmp);
    assert_eq!(at(&reopened).seq, end.seq + 1);
    assert_eq!(
        reopened.shipping_history().unwrap().classify(end),
        Inclusion::Included
    );
    assert!(!reopened.named()[0].1.is_open());
}

#[test]
fn failed_decode_preserves_history_and_recovery_bytes() {
    for from_journal in [false, true] {
        let tmp = TempDir::new();
        let mut g = writer(&tmp);
        let mut r = replica(&tmp, &g);
        commit(&mut g, &[insert(2)]);
        if from_journal {
            g.poison_txn();
        }
        drop(g);
        if from_journal {
            fs::remove_file(ship(&tmp, 2)).unwrap();
        }
        let index = tmp.0.join("index");
        let path = index.join("txn.log");
        let journal = fs::read(&path).unwrap();
        assert_eq!(journal.is_empty(), !from_journal);
        let segments = disk(&tmp.0.join("ship"));
        fault::fail_when(|event, path| {
            event == "reserve-output" && path == Path::new("ship frame")
        });
        let result = Graph::open_writer(&index, ShipConfig::default());
        assert_eq!(fault::disarm(), 1);
        assert!(result.is_err());
        assert_eq!(disk(&tmp.0.join("ship")), segments);
        assert_eq!(fs::read(path).unwrap(), journal);
        let g = writer(&tmp);
        assert_resume(&g, &mut r);
    }
}

#[test]
fn activation_refuses_unrelated_files_and_shared_segments() {
    let tmp = TempDir::new();
    let index = tmp.0.join("index");
    let log = tmp.0.join("ship");
    let plain = Graph::new();
    plain.save(&index).unwrap();
    let config = ShipConfig::default();
    for config in [
        ShipConfig {
            segment_bytes: 0,
            ..config
        },
        ShipConfig {
            max_bytes: 0,
            ..config
        },
    ] {
        assert!(Graph::open_writer(&index, config).is_err());
        assert!(!log.exists());
    }
    assert!(Graph::open_writer(&tmp.0.join("another"), config).is_err());
    assert!(!tmp.0.join("another").exists());

    fs::create_dir(&log).unwrap();
    let shared = tmp.0.join("user-data");
    fs::write(&shared, b"untouched").unwrap();
    for path in [log.join("extra"), log.join("3.seg"), ship(&tmp, 3)] {
        fs::hard_link(&shared, &path).unwrap();
        assert!(Graph::open_writer(&index, config).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"untouched");
        assert_eq!(marker(&index), "root");
        fs::remove_file(&path).unwrap();
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&shared, ship(&tmp, 2)).unwrap();
        assert!(Graph::open_writer(&index, config).is_err());
        assert!(ship(&tmp, 2).is_symlink());
        fs::remove_file(ship(&tmp, 2)).unwrap();
    }
    assert_eq!(fs::read(&shared).unwrap(), b"untouched");
    assert_eq!(at(&writer(&tmp)).seq, 1);
}

#[test]
fn reader_returns_only_whole_entries_or_an_error() {
    use std::error::Error;
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let first = at(&g);
    let reader = g.ship_reader().unwrap();
    commit(&mut g, &[insert(1)]);
    let second = at(&g);
    let a = read(&g, first);
    commit(&mut g, &[insert(2)]);
    g.clear_txn().unwrap();
    let b = read(&g, second);
    let all = read(&g, first);
    assert_eq!(all, [&a[..], &b].concat());
    for budget in [0, 1, a.len(), a.len() + 1, all.len() - 1] {
        assert_eq!(reader.read_after(first, budget).unwrap(), a);
    }
    assert_eq!(reader.read_after(first, all.len()).unwrap(), all);
    let path = ship(&tmp, 2);
    let original = fs::read(&path).unwrap();
    let mut bad_checksum = original.clone();
    *bad_checksum.last_mut().unwrap() ^= 1;
    let mut bad_header = original.clone();
    bad_header[0] ^= 1;
    assert_eq!(a.len(), b.len());
    for damaged in [
        original[..original.len() - 1].to_owned(),
        bad_header,
        bad_checksum,
        [&original[..32], &a, &a].concat(),
    ] {
        fs::write(&path, damaged).unwrap();
        let error = reader.read_after(first, usize::MAX).unwrap_err();
        assert!(matches!(error, ReadError::Io(_)));
        assert_eq!(error.to_string(), error.source().unwrap().to_string());
    }
    fs::write(&path, original).unwrap();
    drop(g);
    assert!(matches!(
        reader.read_after(first, 1),
        Err(ReadError::Closed)
    ));
    assert!(reader.head().unwrap_err().source().is_none());
}

#[test]
fn interrupted_repair_can_itself_be_repaired() {
    let seed = TempDir::new();
    let mut g = writer(&seed);
    commit(&mut g, &[insert(1)]);
    let r = replica(&seed, &g);
    let start = at(&r);
    g.begin_group().unwrap();
    for i in 2..=4 {
        commit(&mut g, &[insert(i)]);
    }
    g.commit_group().unwrap();
    let expected = read(&g, start);
    let end = at(&g);
    let path = ship(&seed, 2);
    let len = fs::metadata(&path).unwrap().len();
    g.poison_txn();
    drop((g, r));
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(len - 5)
        .unwrap();
    let probe = TempDir::new();
    copy_tree(&seed.0, &probe.0);
    let events = steps(|| {
        let mut g = writer(&probe);
        g.poison_txn();
    });
    for required in [
        "ship-cut",
        "ship-repair",
        "journal-truncated",
        "ship-publish",
    ] {
        assert!(
            events.iter().any(|(step, _)| step == required),
            "{required}"
        );
    }
    for (i, event) in events.iter().enumerate() {
        let tmp = TempDir::new();
        copy_tree(&seed.0, &tmp.0);
        crash::start(&tmp.0);
        crash_at(i);
        let attempt = Graph::open_writer(&tmp.0.join("index"), ShipConfig::default());
        assert!(fault::disarm() > 0, "missed {i} {event:?}");
        if let Ok(mut g) = attempt {
            g.poison_txn();
        }
        crash::crash(&tmp.0, (i + 1) as u64);
        let g = writer(&tmp);
        let mut r = Graph::open_replica(&tmp.0.join("replica")).unwrap();
        assert_eq!(g.len(), 4);
        assert_eq!(
            g.shipping_history().unwrap().classify(end),
            Inclusion::Included
        );
        assert!(read(&g, start).starts_with(&expected), "at {i} {event:?}");
        assert_resume(&g, &mut r);
    }
}

#[test]
fn failed_checkpoint_probe_freezes_an_unpublished_append() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let mut r = replica(&tmp, &g);
    let start = at(&g);
    let reader = g.ship_reader().unwrap();
    stage(&mut g, &[insert(1)]);
    let journal = tmp.0.join("index/txn.log");
    let aside = tmp.0.join("retained");
    fs::rename(&journal, &aside).unwrap();
    assert!(g.finish_txn().is_err());
    fs::rename(&aside, &journal).unwrap();
    assert!(g.is_frozen());
    assert!(g.commit_txn_ops(&[insert(2)]).is_err());
    assert_eq!(reader.head().unwrap().history.position(), start);
    assert!(reader.read_after(start, usize::MAX).unwrap().is_empty());
    drop(g);
    let g = writer(&tmp);
    assert_resume(&g, &mut r);
    assert_eq!(g.len(), 1);
}

fn fill_segment(g: &mut Graph, count: usize) {
    g.begin_group().unwrap();
    for _ in 0..count {
        commit(g, &[insert(1)]);
    }
    g.commit_group().unwrap();
}

fn decoded_frames(run: impl FnOnce()) -> usize {
    // The journal decoder reserves its output exactly once per valid frame.
    steps(run)
        .iter()
        .filter(|(event, path)| event == "reserve-output" && path == Path::new("ship frame"))
        .count()
}

#[test]
fn restart_decodes_only_segment_endpoints() {
    for count in [1, 3, 1024] {
        let tmp = TempDir::new();
        let mut g = writer(&tmp);
        fill_segment(&mut g, count);
        drop(g);
        let decodes = decoded_frames(|| {
            let g = writer(&tmp);
            assert_eq!(at(&g).seq, count as u64 + 2);
        });
        assert_eq!(decodes, count.min(2), "entries = {count}");
    }
}

#[test]
fn tail_read_is_bounded_before_and_after_restart() {
    use crate::shipping::log::INDEX_STEP;
    use crate::shipping::reader::BYTES_READ;

    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let first = at(&g);
    fill_segment(&mut g, 1024);
    let path = ship(&tmp, 2);
    let offset = fs::metadata(&path).unwrap().len();
    assert!(offset > 3 * INDEX_STEP);
    let before = at(&g);
    commit(&mut g, &[insert(2)]);
    let bytes = fs::read(&path).unwrap();
    let expected = &bytes[offset as usize..];
    let check = |g: &Graph| {
        let reader = g.ship_reader().unwrap();
        BYTES_READ.set(0);
        let decodes = decoded_frames(|| {
            assert_eq!(reader.read_after(before, 1).unwrap(), expected);
        });
        assert_eq!(decodes, 0);
        assert!(BYTES_READ.get() >= expected.len());
        assert!(BYTES_READ.get() <= INDEX_STEP as usize + expected.len());

        // A tiny budget at the start must not read the rest of the segment.
        BYTES_READ.set(0);
        let one = reader.read_after(first, 0).unwrap();
        assert_eq!(BYTES_READ.get(), format::HEADER + one.len());
    };
    check(&g);
    drop(g);
    check(&writer(&tmp));
}

#[test]
fn journal_and_position_redo_run_without_the_writer_mutex() {
    use std::cell::Cell;
    use std::rc::Rc;

    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    let journal = tmp.0.join("index/txn.log");
    let slot = g.named_graph(&position::graph_name()).unwrap();
    let wal = Wal::path(&slot.persist_dir().unwrap());
    let tree = g.tree.clone();
    let seen = Rc::new(Cell::new((false, false)));
    let observed = seen.clone();
    fault::observe(move |event, path| {
        let commit = event == "sync-data" && path == journal;
        let redo = event == "wal-appended" && path == wal;
        if commit || redo {
            let lock = tree.shipping.get().unwrap().writer.as_ref().unwrap();
            assert!(
                lock.try_lock().is_ok(),
                "{event} while holding writer mutex"
            );
            let (a, b) = observed.get();
            observed.set((a || commit, b || redo));
        }
    });
    commit(&mut g, &[insert(1)]);
    fault::disarm();
    assert_eq!(seen.get(), (true, true));
}

#[test]
fn restart_cuts_at_a_damaged_interior_envelope() {
    for damage in [
        "length",
        "checksum",
        "sequence",
        "first frame",
        "last frame",
        "first record",
        "last record",
    ] {
        let tmp = TempDir::new();
        let mut g = writer(&tmp);
        let start = at(&g);
        fill_segment(&mut g, 5);
        let head = at(&g);
        drop(g);
        let path = ship(&tmp, 2);
        let mut bytes = fs::read(&path).unwrap();
        let mut rest = &bytes[format::HEADER..];
        let skip = match damage {
            "first frame" | "first record" => 0,
            "last frame" | "last record" => 4,
            _ => 2,
        };
        for _ in 0..skip {
            format::take_entry(&mut rest).unwrap();
        }
        let offset = bytes.len() - rest.len();
        let len = format::entry_len(rest).unwrap();
        let entry = &mut bytes[offset..offset + len];
        match damage {
            "length" => entry[8..12].copy_from_slice(&u32::MAX.to_le_bytes()),
            "checksum" => entry[len - 1] ^= 1,
            other => {
                if other == "sequence" {
                    entry[..8].copy_from_slice(&3u64.to_le_bytes());
                } else if other.ends_with("record") {
                    // A sound frame around a record that this build cannot read.
                    let frame = &mut entry[format::PREFIX..len - 8];
                    let body_end = frame.len() - 12;
                    frame[12] = 9;
                    let sum = Wal::checksum(&frame[..body_end]);
                    frame[body_end..body_end + 8].copy_from_slice(&sum.to_le_bytes());
                } else {
                    // A sound envelope around a frame that this build cannot read.
                    entry[format::PREFIX..format::PREFIX + 4].copy_from_slice(b"WTX9");
                }
                let sum = Wal::checksum(&entry[..len - 8]);
                entry[len - 8..].copy_from_slice(&sum.to_le_bytes());
            }
        }
        fs::write(path, bytes).unwrap();
        // With no journal tail the intact suffix cannot bridge the hole.
        let g = writer(&tmp);
        let reader = g.ship_reader().unwrap();
        assert_eq!(reader.head().unwrap().oldest, head, "{damage}");
        assert!(matches!(reader.read_after(start, 1), Err(ReadError::Gone)));
    }
}
