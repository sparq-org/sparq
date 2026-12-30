//! A writer that commits to a log of several hosts before its own journal.

use super::*;

/// The shared log: segments in order, each with the epoch and number in its header.
#[derive(Clone, Default)]
struct Shared {
    segments: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Shared {
    fn commit_to(&self) -> CommitTo {
        let segments = self.segments.clone();
        Box::new(move |segment| {
            segments.lock().unwrap().push(segment.to_vec());
            Ok(())
        })
    }

    fn len(&self) -> usize {
        self.segments.lock().unwrap().len()
    }

    /// Epoch and first number of each segment.
    fn headers(&self) -> Vec<(u64, u64)> {
        let segments = self.segments.lock().unwrap();
        let read =
            |s: &[u8], from: usize| u64::from_le_bytes(s[from..from + 8].try_into().unwrap());
        let header = |s: &Vec<u8>| {
            let (epoch, first) = (read(s, 8), read(s, 16));
            assert_eq!(s[..format::HEADER], format::header(epoch, first));
            (epoch, first)
        };
        segments.iter().map(header).collect()
    }

    /// Bring a replica to the end of the log.
    fn catch_up(&self, replica: &mut Graph) -> Position {
        for segment in self.segments.lock().unwrap().iter() {
            let first = u64::from_le_bytes(segment[16..24].try_into().unwrap());
            let here = at(replica);
            if first > here.seq {
                assert_eq!(first, here.seq + 1, "a gap in the log");
                replica.apply_shipped(&segment[format::HEADER..]).unwrap();
            } else {
                // Nothing here may stop in the middle of a segment that was stored later.
                assert!(replica.shipping_history().unwrap().classify(here) == Inclusion::Included);
            }
        }
        at(replica)
    }
}

/// `<data>/index` and `<data>/b/index`: two replicas at the same position.
fn replicas() -> TempDir {
    let tmp = TempDir::new();
    let source = TempDir::new();
    let mut g = writer(&source);
    commit(&mut g, &[insert(1)]);
    let image = source.0.join("image");
    g.save_shipping_image(&image).unwrap();
    fs::create_dir(tmp.0.join("b")).unwrap();
    for data in [tmp.0.clone(), tmp.0.join("b")] {
        drop(Graph::bootstrap_replica(&image, &data.join("index")).unwrap());
    }
    tmp
}

fn follow(data: &Path) -> Graph {
    Graph::open_replica(&data.join("index")).unwrap()
}

fn try_open(data: &Path, epoch: u64, commit: CommitTo) -> io::Result<Graph> {
    Graph::open_shared_writer(&data.join("index"), ShipConfig::default(), epoch, commit)
}

fn open(data: &Path, epoch: u64, log: &Shared) -> Graph {
    try_open(data, epoch, log.commit_to()).unwrap()
}

fn in_named(slot: u8, i: u8) -> TxnOp {
    TxnOp::Insert {
        slot: Some(name(slot)),
        triple: triple(i),
    }
}

#[test]
fn the_log_goes_on_through_several_writers() {
    let tmp = replicas();
    let (a, b) = (tmp.0.clone(), tmp.0.join("b"));
    let log = Shared::default();
    let start = at(&follow(&a));

    let mut g = open(&a, 7, &log);
    assert_eq!(at(&g).seq, start.seq + 1);
    assert_eq!(at(&g).epoch(), 7);
    commit(&mut g, &[insert(2), in_named(5, 3)]);
    // A group is one segment, however many commits it has.
    g.begin_group().unwrap();
    for i in 10..13 {
        stage(&mut g, &[insert(i)]);
        g.finish_txn().unwrap();
    }
    assert_eq!(log.len(), 2);
    g.commit_group().unwrap();
    let seq = start.seq;
    assert_eq!(log.headers(), [(7, seq + 1), (7, seq + 2), (7, seq + 3)]);
    // An empty group stores nothing.
    g.begin_group().unwrap();
    g.commit_group().unwrap();
    assert_eq!(log.len(), 3);
    // Maintenance changes neither the role nor where commits go.
    g.compact().unwrap();
    commit(&mut g, &[TxnOp::Drop(name(5))]);
    assert_eq!(log.headers()[3], (7, seq + 6));
    let first = at(&g);
    let expected = state(&g);
    drop(g);
    assert_eq!(marker(&a.join("index")), "root-replica");

    // The other host takes over at the end of the log, with a higher epoch.
    let mut r = follow(&b);
    assert_eq!(log.catch_up(&mut r), first);
    assert_eq!(state(&r), expected);
    drop(r);
    let mut g = open(&b, 9, &log);
    assert_eq!((at(&g).epoch(), at(&g).seq), (9, first.seq + 1));
    commit(&mut g, &[insert(20)]);
    assert_eq!(log.headers()[4..], [(9, seq + 7), (9, seq + 8)]);

    // The first host follows, and then writes again.
    let mut r = follow(&a);
    assert_eq!(log.catch_up(&mut r), at(&g));
    assert_eq!(state(&r), state(&g));
    drop((r, g));
    let g = open(&a, 10, &log);
    let history = g.shipping_history().unwrap();
    assert_eq!(history.classify(start), Inclusion::Included);
    assert_eq!(history.classify(first), Inclusion::Included);
}

#[test]
fn the_disk_changes_only_after_the_shared_log() {
    let tmp = replicas();
    let data = tmp.0.clone();
    let before = Arc::new(Mutex::new(disk(&data)));
    let (seen, dir) = (before.clone(), data.clone());
    let calls = Arc::new(Mutex::new(0));
    let counted = calls.clone();
    // The writer opens files that hold nothing yet, so compare what they hold.
    let filled = |disk: BTreeMap<PathBuf, Vec<u8>>| -> BTreeMap<_, _> {
        disk.into_iter()
            .filter(|(_, bytes)| !bytes.is_empty())
            .collect()
    };
    let gate: CommitTo = Box::new(move |_| {
        *counted.lock().unwrap() += 1;
        assert_eq!(filled(disk(&dir)), filled(seen.lock().unwrap().clone()));
        Ok(())
    });
    let mut g = try_open(&data, 1, gate).unwrap();
    let mark = || *before.lock().unwrap() = disk(&data);
    mark();
    commit(&mut g, &[insert(2), in_named(5, 3)]);
    mark();
    g.begin_group().unwrap();
    for i in 10..13 {
        stage(&mut g, &[insert(i), in_named(i, 3)]);
        g.finish_txn().unwrap();
    }
    g.commit_group().unwrap();
    assert_eq!(*calls.lock().unwrap(), 3);
}

#[test]
fn a_refused_commit_freezes_the_writer_and_leaves_no_trace() {
    // Whether the segment was stored before the error, and whether a group is refused.
    for (stored, group) in [(false, false), (true, false), (false, true), (true, true)] {
        let what = format!("stored {stored}, group {group}");
        let tmp = replicas();
        let log = Shared::default();
        let refuse = Arc::new(Mutex::new(false));
        let (mut store, refused) = (log.commit_to(), refuse.clone());
        let mut g = try_open(
            &tmp.0,
            1,
            Box::new(move |segment| {
                let refuse = *refused.lock().unwrap();
                if stored || !refuse {
                    store(segment)?;
                }
                match refuse {
                    true => Err(io::Error::other("no answer")),
                    false => Ok(()),
                }
            }),
        )
        .unwrap();
        commit(&mut g, &[insert(2)]);
        let (end, len) = (at(&g), log.len());
        *refuse.lock().unwrap() = true;
        if group {
            g.begin_group().unwrap();
            stage(&mut g, &[insert(3)]);
            g.finish_txn().unwrap();
            let e = g.commit_group().unwrap_err();
            assert!(e.contains("no answer"), "{what}: {e}");
        } else {
            let (_, e) = g.commit_txn_ops_checked(&[insert(3)]).unwrap_err();
            assert!(e.contains("no answer"), "{what}: {e}");
        }
        // Not even a later commit that would be accepted.
        *refuse.lock().unwrap() = false;
        assert!(g.is_frozen(), "{what}");
        assert!(g.commit_txn_ops(&[insert(4)]).is_err(), "{what}");
        assert!(g.shipping_history().is_err(), "{what}");
        assert_eq!(log.len(), len + usize::from(stored), "{what}");
        drop(g);

        let mut r = follow(&tmp.0);
        assert_eq!((at(&r), r.len()), (end, 2), "{what}");
        let seq = log.catch_up(&mut r).seq;
        assert_eq!(seq, end.seq + u64::from(stored), "{what}");
        assert_eq!(r.len(), 2 + usize::from(stored), "{what}");
        drop(r);
        let mut g = open(&tmp.0, 2, &log);
        commit(&mut g, &[insert(4)]);
        assert_eq!(at(&g).seq, seq + 2, "{what}");
    }
}

#[test]
fn a_crash_at_any_step_leaves_a_beginning_of_the_log() {
    let source = replicas();
    let run = |data: &Path, log: &Shared| -> Option<()> {
        let mut g = try_open(data, 3, log.commit_to()).ok()?;
        let result = (|| {
            for ops in [vec![insert(2), in_named(5, 3)], vec![TxnOp::Drop(name(5))]] {
                g.commit_txn_ops(&ops).ok()?;
                for op in ops {
                    g.redo_txn_op(op).ok()?;
                }
                g.finish_txn().ok()?;
            }
            g.begin_group().ok()?;
            for i in 10..12 {
                g.commit_txn_ops(&[insert(i)]).ok()?;
                g.redo_txn_op(insert(i)).ok()?;
                g.finish_txn().ok()?;
            }
            g.commit_group().ok()?;
            g.compact().ok()?;
            g.commit_txn_ops(&[insert(20)]).ok()?;
            g.redo_txn_op(insert(20)).ok()?;
            g.clear_txn().ok()
        })();
        if result.is_none() {
            g.poison_txn();
        }
        result
    };
    let probe = TempDir::new();
    copy_tree(&source.0.join("index"), &probe.0.join("index"));
    let events = steps(|| run(&probe.0, &Shared::default()).unwrap());
    let commits = events.iter().filter(|(s, _)| s == "shared-commit").count();
    assert_eq!(commits, 5);
    let mut behind = 0;
    for (i, event) in events.iter().enumerate() {
        let what = format!("step {i} {event:?}");
        let tmp = TempDir::new();
        copy_tree(&source.0.join("index"), &tmp.0.join("index"));
        copy_tree(&source.0.join("b"), &tmp.0.join("b"));
        let log = Shared::default();
        crash::start(&tmp.0);
        crash_at(i);
        run(&tmp.0, &log);
        assert!(fault::disarm() > 0, "missed {what}");
        crash::crash(&tmp.0, i as u64);

        let mut other = follow(&tmp.0.join("b"));
        let end = log.catch_up(&mut other);
        let mut r = follow(&tmp.0);
        let here = at(&r);
        let known = other.shipping_history().unwrap().classify(here);
        assert_eq!(known, Inclusion::Included, "{what}: more than the log has");
        behind += usize::from(here != end);
        if here != end {
            // A crash can cut a group, so go on inside its segment as well.
            for segment in log.segments.lock().unwrap().iter() {
                let mut rest = &segment[format::HEADER..];
                while !rest.is_empty() {
                    let entry = rest;
                    let seq = u64::from_le_bytes(entry[..8].try_into().unwrap());
                    format::take_entry(&mut rest).unwrap();
                    if seq > at(&r).seq {
                        r.apply_shipped(&entry[..entry.len() - rest.len()]).unwrap();
                    }
                }
            }
        }
        assert_eq!(at(&r), end, "{what}");
        assert_eq!(state(&r), state(&other), "{what}");
        drop(r);
        let mut g = open(&tmp.0, 4, &log);
        commit(&mut g, &[insert(30)]);
        assert_eq!(log.catch_up(&mut other), at(&g), "{what}");
        assert_eq!(state(&g), state(&other), "{what}");
    }
    assert!(behind > 0);
}

#[test]
fn only_a_replica_at_its_place_becomes_a_shared_writer() {
    let tmp = replicas();
    let log = Shared::default();
    let refused = |data: &Path, epoch| try_open(data, epoch, log.commit_to()).err().unwrap();
    assert!(refused(&tmp.0, 0).to_string().contains("epoch 0"));
    let mut g = open(&tmp.0, 5, &log);
    // It takes commits of its own, and none that were shipped.
    let segment = log.segments.lock().unwrap()[0].clone();
    assert!(g.apply_shipped(&segment[format::HEADER..]).is_err());
    let image = tmp.0.join("image");
    g.save_shipping_image(&image).unwrap();
    assert!(g.advance_replica(&image).is_err());
    assert!(g.commit_txn_ops(&[]).is_ok());
    commit(&mut g, &[insert(2)]);
    let end = at(&g);
    drop(g);
    assert_eq!(log.len(), 2);
    assert!(refused(&tmp.0, 5).to_string().contains("epoch 5"));

    // Without the shared log it is a replica to everyone, also right after a stop.
    let index = tmp.0.join("index");
    assert!(Graph::open_writer(&index, ShipConfig::default()).is_err());
    assert!(Graph::open(&index).is_err());
    assert_eq!(at(&follow(&tmp.0)), end);

    // A writer with its own history, an image and an ordinary store are refused.
    let other = TempDir::new();
    drop(writer(&other));
    assert!(try_open(&other.0, 6, log.commit_to()).is_err());
    copy_tree(&image, &other.0.join("c/index"));
    assert!(try_open(&other.0.join("c"), 6, log.commit_to()).is_err());
    Graph::new().save(&other.0.join("d/index")).unwrap();
    assert!(try_open(&other.0.join("d"), 6, log.commit_to()).is_err());
    copy_tree(&index, &other.0.join("e/other"));
    let commit = log.commit_to();
    let e = Graph::open_shared_writer(&other.0.join("e/other"), ShipConfig::default(), 6, commit);
    assert!(e.is_err());
    assert_eq!(log.len(), 2);
}

#[test]
fn images_of_a_shared_writer_start_and_advance_replicas() {
    let tmp = replicas();
    let log = Shared::default();
    let mut g = open(&tmp.0, 1, &log);
    commit(&mut g, &[insert(2), in_named(5, 3)]);
    let image = tmp.0.join("image");
    g.save_shipping_image(&image).unwrap();
    let mut old = follow(&tmp.0.join("b"));
    assert_eq!(old.advance_replica(&image).unwrap(), at(&g));
    assert_eq!(state(&old), state(&g));

    // A copy of the directory, as an online snapshot makes it, is marked afterwards.
    g.clear_txn().unwrap();
    let copy = tmp.0.join("copy");
    copy_tree(&tmp.0.join("index"), &copy);
    Graph::mark_shipping_image(&copy).unwrap();
    assert_eq!(marker(&copy), "root-image");
    let mut new = Graph::bootstrap_replica(&copy, &tmp.0.join("new")).unwrap();
    commit(&mut g, &[insert(9)]);
    assert_eq!(log.catch_up(&mut new), at(&g));
    assert_eq!(state(&new), state(&g));
}

/// The writer without a shared log keeps the bytes of its log.
#[test]
fn an_unshared_log_has_epoch_zero() {
    let tmp = TempDir::new();
    let mut g = writer(&tmp);
    commit(&mut g, &[insert(1)]);
    let mut segments = 0;
    for entry in fs::read_dir(tmp.0.join("ship")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "seg") {
            assert_eq!(fs::read(path).unwrap()[8..16], [0; 8]);
            segments += 1;
        }
    }
    assert_eq!(segments, 1);
}
