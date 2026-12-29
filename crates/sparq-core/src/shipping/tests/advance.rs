//! A replica that is too far behind for the log goes on from a newer image, in place.

use super::*;

/// A writer, a replica of its first state, and an image of a later one. The writer restarts
/// in between, so the image is on another timeline than the replica.
fn behind(tmp: &TempDir) -> (Graph, Graph, PathBuf) {
    let mut g = writer(tmp);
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
    let mut r = replica(tmp, &g);
    let start = at(&r);
    // The replica has entries of its own journal, not only what the first image gave it.
    commit(&mut g, &[insert(4)]);
    r.apply_shipped(&read(&g, start)).unwrap();
    drop(g);
    let mut g = writer(tmp);
    commit(
        &mut g,
        &[
            TxnOp::Drop(name(2)),
            insert(5),
            TxnOp::Insert {
                slot: Some(name(6)),
                triple: triple(7),
            },
        ],
    );
    let image = tmp.0.join("later");
    g.save_shipping_image(&image).unwrap();
    (g, r, image)
}

#[test]
fn a_replica_goes_on_from_a_newer_image() {
    let tmp = TempDir::new();
    let (mut g, mut r, image) = behind(&tmp);
    let index = tmp.0.join("replica");
    let before = at(&r);
    let source = disk(&image);
    let end = r.advance_replica(&image).unwrap();
    assert_eq!((end, at(&r)), (at(&g), end));
    assert_eq!(state(&r), state(&g));
    assert_eq!(
        r.shipping_history().unwrap().classify(before),
        Inclusion::Included
    );
    assert_eq!(marker(&index), "root-replica");
    assert_eq!(disk(&image), source, "the image changed");
    // Still a replica: the log applies, and nothing else does.
    assert!(r.apply_delta(&[triple(9)], &[]).is_err());
    assert!(Graph::open_replica(&index).is_err(), "the lock was given up");
    commit(&mut g, &[insert(8), TxnOp::Drop(name(6))]);
    assert_eq!(r.apply_shipped(&read(&g, end)).unwrap(), at(&g));
    assert_eq!(state(&r), state(&g));
    // The same position again is allowed. An operator can take the image just now.
    let same = tmp.0.join("same");
    g.save_shipping_image(&same).unwrap();
    assert_eq!(r.advance_replica(&same).unwrap(), at(&g));
    r.compact().unwrap();
    drop(r);
    let r = Graph::open_replica(&index).unwrap();
    assert_eq!((at(&r), state(&r)), (at(&g), state(&g)));
}

#[test]
fn an_image_without_the_replicas_commits_changes_nothing() {
    let tmp = TempDir::new();
    let (mut g, mut r, later) = behind(&tmp);
    let index = tmp.0.join("replica");
    r.advance_replica(&later).unwrap();
    commit(&mut g, &[insert(8)]);
    r.apply_shipped(&read(&g, at(&r))).unwrap();

    // A writer that never knew this store.
    let elsewhere = TempDir::new();
    let mut fork = writer(&elsewhere);
    for i in 0..20 {
        commit(&mut fork, &[insert(i)]);
    }
    let unrelated = elsewhere.0.join("unrelated");
    fork.save_shipping_image(&unrelated).unwrap();
    let plain = elsewhere.0.join("plain");
    Graph::new().save(&plain).unwrap();

    let was = (at(&r), state(&r));
    let bytes = disk(&index);
    let live = tmp.0.join("index");
    for (what, dir) in [
        ("behind", &later),
        ("first image", &tmp.0.join("image")),
        ("unrelated", &unrelated),
        ("ordinary store", &plain),
        ("the writer itself", &live),
        ("missing", &tmp.0.join("missing")),
    ] {
        assert!(r.advance_replica(dir).is_err(), "{what}");
        assert!(!r.is_frozen(), "{what}");
        assert_eq!((at(&r), state(&r)), was, "{what}");
        assert_eq!(disk(&index), bytes, "{what}");
    }
    let newest = tmp.0.join("newest");
    commit(&mut g, &[insert(9)]);
    g.save_shipping_image(&newest).unwrap();
    assert!(g.advance_replica(&newest).is_err(), "a writer is not a replica");
    assert_eq!(marker(&live), "root-writer");
    assert_eq!(r.apply_shipped(&read(&g, was.0)).unwrap(), at(&g));
    assert_eq!(state(&r), state(&g));
}

#[test]
fn every_fault_leaves_the_old_state_or_the_new_one() {
    let tmp = TempDir::new();
    let (g, r, image) = behind(&tmp);
    let seed = tmp.0.join("replica");
    let old = (at(&r), state(&r));
    let new = (at(&g), state(&g));
    drop(r);
    let fresh = |n: usize| {
        let index = tmp.0.join(format!("run-{n}/index"));
        copy_tree(&seed, &index);
        let r = Graph::open_replica(&index).unwrap();
        (index, r)
    };
    let (_, mut probe) = fresh(0);
    let events = steps(|| assert_eq!(probe.advance_replica(&image).unwrap(), new.0));
    drop(probe);
    assert!(events.iter().any(|(step, _)| step == "rename"));
    let mut seen = [0; 2];
    for (i, event) in events.iter().enumerate() {
        let (index, mut r) = fresh(i + 1);
        crash_at(i);
        let _ = r.advance_replica(&image);
        assert!(fault::disarm() > 0, "missed step {i} {event:?}");
        r.poison_txn();
        drop(r);
        let mut r =
            Graph::open_replica(&index).unwrap_or_else(|e| panic!("step {i} {event:?}: {e}"));
        let found = (at(&r), state(&r));
        let moved = found.0 == new.0;
        seen[usize::from(moved)] += 1;
        assert_eq!(&found, if moved { &new } else { &old }, "step {i} {event:?}");
        // Either way the next attempt ends at the image.
        assert_eq!(r.advance_replica(&image).unwrap(), new.0);
        assert_eq!(state(&r), new.1, "step {i} {event:?}");
    }
    assert!(seen.iter().all(|n| *n > 0), "{seen:?}");
}
