//! A client that dies, or whose disk fails, at any point.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::BrokerTransport;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_sync::{Client, Connection, ConnectionLimits, Error, Settings, Store};
use std::io;

/// Breaks after some frames; the last one may still arrive, without an answer.
struct Breaking<T> {
    link: T,
    frames_left: usize,
    delivers_last: bool,
}

impl<T: BrokerTransport> BrokerTransport for Breaking<T> {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        if self.frames_left == 0 {
            if self.delivers_last {
                self.link.send(frame)?;
            }
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.frames_left -= 1;
        self.link.send(frame)
    }

    fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.link.recv()
    }
}

#[test]
fn a_client_killed_while_publishing_goes_on_after_it_is_opened_again() {
    for delivers_last in [false, true] {
        for frames_left in 0.. {
            let world = World::new(2);
            let (broker, disk) = (broker(), Disk::default());
            let mut a = world.open(disk.clone(), 0);
            insert(&mut a, 1, 1);
            insert(&mut a, 2, 2);
            let link = Breaking {
                link: link(&broker),
                frames_left,
                delivers_last,
            };
            let done = Connection::open(link, ConnectionLimits::default())
                .and_then(|mut connection| a.sync(&mut connection, NOW))
                .is_ok();
            drop(a);

            let mut a = world.open(disk.clone(), 0);
            assert_eq!(rows(&a).len(), 2);
            insert(&mut a, 3, 3);
            let mut b = world.client(1);
            sync(&mut b, &broker);
            assert!(sync(&mut a, &broker).complete);
            assert!(a.unpublished().is_empty());
            sync(&mut b, &broker);
            assert_eq!(rows(&a), rows(&b));
            assert_eq!(rows(&b).len(), 3);
            assert!(b.gaps().is_empty(), "{:?}", b.gaps());
            if done {
                assert!(frames_left > 6, "the loop did not cover the whole exchange");
                break;
            }
        }
    }
}

#[test]
fn an_edit_that_may_not_be_stored_blocks_the_client_and_uses_up_nothing_twice() {
    for writes_through in [false, true] {
        let world = World::new(2);
        let (broker, disk) = (broker(), Disk::default());
        let mut a = world.open(disk.clone(), 0);
        insert(&mut a, 1, 1);
        disk.fail_after(Some(0));
        disk.writes_through.set(writes_through);
        assert!(matches!(a.edit([quad(2, 2)], []), Err(Error::StoreIo(_))));
        assert_eq!(rows(&a).len(), 1, "it does not count before it is stored");
        disk.fail_after(None);
        assert!(matches!(a.edit([quad(3, 3)], []), Err(Error::StoreIo(_))));
        assert!(matches!(
            a.sync(&mut connect(&broker), NOW),
            Err(Error::StoreIo(_))
        ));
        drop(a);

        let mut a = world.open(disk.clone(), 0);
        assert_eq!(rows(&a).len(), 1 + usize::from(writes_through));
        insert(&mut a, 3, 3);
        sync(&mut a, &broker);
        let mut b = world.client(1);
        sync(&mut b, &broker);
        assert_eq!(rows(&b), rows(&a));
        assert!(b.gaps().is_empty());
    }
}

/// Members 0 and 1, and an edit of member 1 that the second epoch closed out.
fn lost_edit(
    disk: &Disk,
    insert_it: bool,
) -> (World, SharedBroker, Client<sparq_e2ee_sync::MemoryStore>) {
    let mut world = World::new(2);
    let broker = broker();
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    let mut b = world.open(disk.clone(), 1);
    sync(&mut b, &broker);
    if insert_it {
        insert(&mut b, 2, 2);
    } else {
        b.edit([], [quad(1, 1)]).unwrap();
    }
    let keys = world.add_epoch(1);
    world
        .begin(&mut a, keys, &[0, 1], HistoryPolicy::ForwardOnly)
        .unwrap();
    sync(&mut a, &broker);
    (world, broker, a)
}

fn reopen(world: &World, disk: &Disk) -> Client<Disk> {
    let access = [world.publisher(0, 1), world.publisher(1, 1)];
    Client::open(disk.clone(), world.branch(), &access, Settings::default()).unwrap()
}

#[test]
fn identities_of_an_edit_that_stopped_counting_are_not_used_again() {
    for (again, insert_it) in [(false, false), (false, true), (true, false), (true, true)] {
        let disk = Disk::default();
        let (world, broker, mut a) = lost_edit(&disk, insert_it);
        let mut b = reopen(&world, &disk);
        sync(&mut b, &broker);
        assert_eq!(rows(&b).len(), 1);
        let mut b = if again { reopen(&world, &disk) } else { b };
        insert(&mut b, 3, 3);
        assert_eq!(b.lost_writes().unwrap().len(), 1);
        assert_eq!(b.reissue_lost().unwrap().len(), 1);
        sync(&mut b, &broker);
        sync(&mut a, &broker);
        assert_eq!(rows(&a), rows(&b));
        assert_eq!(rows(&a).len(), if insert_it { 3 } else { 1 });
        assert!(a.gaps().is_empty(), "{:?}", a.skipped());
    }
}

/// What a member lost once must not make all its later edits longer: they would have
/// to say which of its changes are there.
#[test]
fn edits_after_a_lost_one_get_a_new_replica_id() {
    for reissue in [false, true] {
        let disk = Disk::default();
        let (world, broker, _) = lost_edit(&disk, true);
        let mut b = reopen(&world, &disk);
        sync(&mut b, &broker);
        let replica = || disk.read("client").unwrap();
        let before = replica();
        if reissue {
            // Now nothing is lacking.
            b.reissue_lost().unwrap();
        }
        insert(&mut b, 3, 3);
        let after = replica();
        assert_eq!(before == after, reissue);
        insert(&mut b, 4, 4);
        assert_eq!(replica(), after);
    }
}

#[test]
fn discarded_edits_stay_discarded() {
    let disk = Disk::default();
    let (world, broker, mut a) = lost_edit(&disk, true);
    let mut b = reopen(&world, &disk);
    sync(&mut b, &broker);
    b.discard_lost().unwrap();
    for _ in 0..2 {
        assert_eq!(b.lost_writes().unwrap(), vec![]);
        assert_eq!(b.reissue_lost().unwrap(), vec![]);
        insert(&mut b, 3, 3);
        drop(b);
        b = reopen(&world, &disk);
    }
    sync(&mut b, &broker);
    sync(&mut a, &broker);
    assert_eq!(rows(&a), rows(&b));
    assert_eq!(rows(&a).len(), 2);
    assert!(a.gaps().is_empty());
}

#[test]
fn a_store_restored_from_an_old_copy_gets_a_new_replica_id() {
    let world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.open(disk.clone(), 0);
    insert(&mut a, 1, 1);
    let copy = disk.copy();
    insert(&mut a, 2, 2);
    sync(&mut a, &broker);
    drop(a);

    let mut a = world.open(copy, 0);
    sync(&mut a, &broker);
    insert(&mut a, 3, 3);
    sync(&mut a, &broker);
    let mut b = world.client(1);
    sync(&mut b, &broker);
    assert_eq!(rows(&a), rows(&b));
    assert_eq!(rows(&b).len(), 3);
    assert!(b.gaps().is_empty(), "{:?}", b.skipped());
}

/// The backup has one lost edit, and the store it was taken from has made another edit
/// since. Making the lost one again must not use the identity of that one.
#[test]
fn a_restored_store_makes_a_lost_edit_again_under_another_replica_id() {
    for insert_it in [false, true] {
        for newer_counts in [false, true] {
            let disk = Disk::default();
            let (world, broker, mut a) = lost_edit(&disk, insert_it);
            let backup = disk.copy();
            let other = common::broker();
            // Either in the epoch that is over, which it has not heard of, or in the next.
            let mut b = if newer_counts {
                reopen(&world, &disk)
            } else {
                world.open(disk.clone(), 1)
            };
            if newer_counts {
                sync(&mut b, &broker);
            }
            insert(&mut b, 5, 5);
            sync(&mut b, &other);
            drop(b);

            let mut b = reopen(&world, &backup);
            sync(&mut b, &other);
            sync(&mut b, &broker);
            let replica = || backup.read("client").unwrap();
            let before = replica();
            assert_eq!(b.reissue_lost().unwrap().len(), 1);
            // If the other store had changed its replica id, the old one is free.
            assert!(replica() != before || (insert_it && newer_counts));
            assert_eq!(b.lost_writes().unwrap(), vec![]);
            let b_again = reopen(&world, &backup);
            assert_eq!(b_again.lost_writes().unwrap(), vec![]);
            assert_eq!(b.reissue_lost().unwrap(), vec![]);
            sync(&mut b, &broker);
            sync(&mut a, &broker);
            assert!(a.skipped().is_empty() && b.skipped().is_empty());
            let expected = usize::from(newer_counts) + if insert_it { 2 } else { 0 };
            assert_eq!(rows(&a).len(), expected);
            assert_eq!(rows(&b), rows(&a));
        }
    }
}

/// As above, with two lost edits of which one removes what the other adds.
#[test]
fn a_restored_store_keeps_the_order_of_lost_edits() {
    let (mut world, broker, disk) = (World::new(2), broker(), Disk::default());
    let (mut a, mut b) = (world.client(0), world.open(disk.clone(), 1));
    insert(&mut b, 1, 1);
    b.edit([quad(2, 2)], [quad(1, 1)]).unwrap();
    let backup = disk.copy();
    insert(&mut b, 3, 3);
    sync(&mut b, &common::broker());
    let other = common::broker();
    sync(&mut b, &other);
    let keys = world.add_epoch(1);
    let policy = HistoryPolicy::ForwardOnly;
    world.begin(&mut a, keys, &[0, 1], policy).unwrap();
    sync(&mut a, &broker);

    let mut b = reopen(&world, &backup);
    sync(&mut b, &other);
    sync(&mut b, &broker);
    let before = backup.read("client").unwrap();
    assert_eq!(b.reissue_lost().unwrap().len(), 2);
    assert_ne!(backup.read("client").unwrap(), before);
    assert_eq!(rows(&b).len(), 1);
    assert_eq!(b.lost_writes().unwrap(), vec![]);
    sync(&mut b, &broker);
    sync(&mut a, &broker);
    assert_eq!(rows(&a), rows(&b));
}

/// The original publishes dot 2 for one quad. A backup uses it offline for
/// another, and learns only afterwards that the epoch ended.
fn offline_copy(replace: bool) -> (World, SharedBroker, Disk, Client<Disk>) {
    let (mut world, broker, disk) = (World::new(2), broker(), Disk::default());
    let (mut a, mut original) = (world.client(0), world.open(disk.clone(), 1));
    insert(&mut original, 1, 1);
    let backup = disk.copy();
    insert(&mut original, 7, 7);
    sync(&mut original, &broker);
    sync(&mut a, &broker);

    let mut b = world.open(backup.clone(), 1);
    insert(&mut b, 8, 8);
    if replace {
        b.edit([quad(9, 9)], [quad(8, 8)]).unwrap();
    }
    drop(b);
    let keys = world.add_epoch(1);
    world
        .begin(&mut a, keys, &[0, 1], HistoryPolicy::ForwardOnly)
        .unwrap();
    sync(&mut a, &broker);
    let mut b = reopen(&world, &backup);
    sync(&mut b, &broker);
    (world, broker, backup, b)
}

#[test]
fn a_dot_used_for_another_quad_does_not_hide_a_lost_add() {
    let (world, _, disk, b) = offline_copy(false);
    assert_eq!(rows(&b), expected_rows(&world, &[1, 7]));
    let lost = b.lost_writes().unwrap();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].inserted[0].to_quad(), quad(8, 8));
    assert_eq!(reopen(&world, &disk).lost_writes().unwrap(), lost);
}

#[test]
fn a_restored_store_removes_only_its_own_reissued_add() {
    let (world, broker, _, mut b) = offline_copy(true);
    let issued = b.reissue_lost().unwrap();
    assert!(b.skipped().is_empty(), "{:?}", b.skipped());
    assert_eq!(issued.len(), 2);
    assert_eq!(rows(&b), expected_rows(&world, &[1, 7, 9]));
    assert!(b.lost_writes().unwrap().is_empty());
    sync(&mut b, &broker);
    let mut reader = world.client(0);
    reader.import(&world.publisher(1, 0)).unwrap();
    sync(&mut reader, &broker);
    assert!(reader.skipped().is_empty());
    assert_eq!(rows(&reader), rows(&b));
}

/// A second store writes one more edit on a broker that the admin never sees.
fn close_without_edits(world: &mut World, disk: &Disk, shared: bool) -> SharedBroker {
    let (mut a, main) = (world.client(0), broker());
    let keys = world.add_epoch(1);
    world
        .begin(&mut a, keys, &[0, 1], HistoryPolicy::ForwardOnly)
        .unwrap();
    sync(&mut a, &main);
    let mut b = reopen(world, disk);
    if shared {
        let mut original = world.open(disk.copy(), 1);
        insert(&mut original, 5, 5);
        let other = broker();
        sync(&mut original, &other);
        sync(&mut b, &other);
    }
    sync(&mut b, &main);
    assert!(rows(&b).is_empty());
    main
}

#[test]
fn an_interrupted_reissue_keeps_the_deletion() {
    let (mut world, disk) = (World::new(2), Disk::default());
    let mut b = world.open(disk.clone(), 1);
    insert(&mut b, 1, 1);
    b.edit([quad(2, 2)], [quad(1, 1)]).unwrap();
    drop(b);
    close_without_edits(&mut world, &disk, true);
    let expected = expected_rows(&world, &[2]);
    for writes in 0.. {
        let backup = disk.copy();
        let mut b = reopen(&world, &backup);
        backup.fail_after(Some(writes));
        let result = b.reissue_lost();
        drop(b);
        backup.fail_after(None);
        let mut b = reopen(&world, &backup);
        b.reissue_lost().unwrap();
        assert_eq!(rows(&b), expected, "after {writes} writes");
        assert!(b.lost_writes().unwrap().is_empty());
        if result.is_ok() {
            break;
        }
        assert!(matches!(result, Err(Error::StoreIo(_))));
    }
}

#[test]
fn three_dependent_edits_survive_every_write_of_a_reissue() {
    for shared in [false, true] {
        let (mut world, disk) = (World::new(2), Disk::default());
        let mut b = world.open(disk.clone(), 1);
        b.edit([quad(4, 4), quad(1, 1)], []).unwrap();
        b.edit([quad(2, 2)], [quad(1, 1)]).unwrap();
        b.edit([quad(3, 3)], [quad(2, 2)]).unwrap();
        drop(b);
        close_without_edits(&mut world, &disk, shared);
        let expected = expected_rows(&world, &[3, 4]);
        for writes_through in [false, true] {
            for writes in 0.. {
                let backup = disk.copy();
                let mut b = reopen(&world, &backup);
                backup.writes_through.set(writes_through);
                backup.fail_after(Some(writes));
                let result = b.reissue_lost();
                drop(b);
                backup.fail_after(None);
                let mut b = reopen(&world, &backup);
                let already = b.unpublished();
                let issued = b.reissue_lost().unwrap();
                assert_eq!(already.len() + issued.len(), 3, "after {writes} writes");
                drop(b);
                let mut b = reopen(&world, &backup);
                assert_eq!(b.unpublished().len(), 3);
                assert!(b.gaps().is_empty());
                assert_eq!(rows(&b), expected);
                assert!(b.lost_writes().unwrap().is_empty());
                assert!(b.reissue_lost().unwrap().is_empty());
                if result.is_ok() {
                    assert_eq!(writes, 3 + usize::from(shared));
                    break;
                }
                assert!(matches!(result, Err(Error::StoreIo(_))));
            }
        }
    }
}

#[test]
fn deleting_a_reissued_add_does_not_bring_it_back() {
    let (world, broker, disk, mut b) = offline_copy(false);
    assert_eq!(b.reissue_lost().unwrap().len(), 1);
    sync(&mut b, &broker);
    let mut other = world.client(0);
    other.import(&world.publisher(1, 0)).unwrap();
    sync(&mut other, &broker);
    other.edit([], [quad(8, 8)]).unwrap().unwrap();
    sync(&mut other, &broker);
    sync(&mut b, &broker);
    drop(b);

    let mut b = reopen(&world, &disk);
    assert!(b.lost_writes().unwrap().is_empty());
    assert!(b.reissue_lost().unwrap().is_empty());
    assert_eq!(rows(&b), expected_rows(&world, &[1, 7]));
}

#[test]
fn an_unknown_shared_dot_does_not_suppress_a_later_add() {
    let (mut world, broker, disk) = (World::new(2), broker(), Disk::default());
    let mut original = world.open(disk.clone(), 1);
    insert(&mut original, 1, 1);
    let backup = disk.copy();
    // A deletion gives away that the id is shared without using dot 2.
    original.edit([], [quad(1, 1)]).unwrap();
    sync(&mut original, &broker);
    let mut a = world.client(0);
    sync(&mut a, &broker);
    let keys = world.add_epoch(1);
    world
        .begin(&mut a, keys, &[0, 1], HistoryPolicy::ForwardOnly)
        .unwrap();
    sync(&mut a, &broker);
    original.import(&world.publisher(1, 1)).unwrap();
    sync(&mut original, &broker);
    insert(&mut original, 7, 7);

    let mut b = world.open(backup.clone(), 1);
    insert(&mut b, 8, 8);
    b.edit([], [quad(8, 8)]).unwrap();
    b.import(&world.publisher(1, 1)).unwrap();
    sync(&mut b, &broker);
    assert_eq!(b.reissue_lost().unwrap().len(), 2);
    assert!(rows(&b).is_empty());
    sync(&mut b, &broker);
    sync(&mut original, &broker);
    sync(&mut b, &broker);
    let expected = expected_rows(&world, &[7]);
    assert_eq!(rows(&b), expected);
    assert_eq!(rows(&original), expected);
    assert!(b.skipped().is_empty() && original.skipped().is_empty());
    let mut b = reopen(&world, &backup);
    assert!(b.reissue_lost().unwrap().is_empty());
    assert_eq!(rows(&b), expected);
}

/// A copy supplied dot 2 for quad 8. This store removed it but never added it,
/// so there is no replacement dot. The original still has dot 2 to spend.
#[test]
fn an_unmoved_shared_dot_is_removed_only_if_live_for_that_quad() {
    for remove_live in [false, true] {
        let (mut world, main, disk) = (World::new(2), broker(), Disk::default());
        let mut original = world.open(disk.clone(), 1);
        insert(&mut original, 1, 1);
        sync(&mut original, &main);
        let backup = disk.copy();
        let mut b = world.open(backup.clone(), 1);
        let mut copy = world.open(disk.copy(), 1);
        insert(&mut copy, 8, 8);
        let other = broker();
        sync(&mut copy, &other);
        sync(&mut b, &other);
        let mut remove = vec![quad(8, 8)];
        if remove_live {
            remove.push(quad(1, 1));
        }
        b.edit([], remove).unwrap().unwrap();
        // This store now has a second replica id. It too is shared.
        let mut copy = world.open(backup.copy(), 1);
        insert(&mut copy, 6, 6);
        sync(&mut copy, &other);
        sync(&mut b, &other);

        let mut a = world.client(0);
        sync(&mut a, &main);
        let keys = world.add_epoch(1);
        world
            .begin(&mut a, keys, &[0, 1], HistoryPolicy::ForwardOnly)
            .unwrap();
        sync(&mut a, &main);
        for client in [&mut original, &mut b] {
            client.import(&world.publisher(keys, 1)).unwrap();
            sync(client, &main);
        }
        let count = usize::from(remove_live);
        assert_eq!(b.lost_writes().unwrap().len(), count);
        assert_eq!(b.reissue_lost().unwrap().len(), count);
        assert_eq!(b.unpublished().len(), count);
        drop(b);
        let mut b = reopen(&world, &backup);
        assert!(b.lost_writes().unwrap().is_empty());
        assert!(b.reissue_lost().unwrap().is_empty());
        insert(&mut original, 7, 7);
        sync(&mut b, &main);
        sync(&mut original, &main);
        sync(&mut b, &main);
        let expected = if remove_live { &[7][..] } else { &[1, 7][..] };
        assert_eq!(rows(&b), expected_rows(&world, expected));
        assert_eq!(rows(&original), rows(&b));
        assert!(b.skipped().is_empty() && original.skipped().is_empty());
    }
}

#[test]
fn a_removal_follows_an_add_through_two_changes_of_replica() {
    let (mut world, disk) = (World::new(2), Disk::default());
    let mut b = world.open(disk.clone(), 1);
    insert(&mut b, 1, 1);
    b.edit([], [quad(1, 1)]).unwrap();
    drop(b);
    let main = close_without_edits(&mut world, &disk, true);
    let mut b = reopen(&world, &disk);
    disk.fail_after(Some(2)); // new replica and the add, but not the removal
    assert!(matches!(b.reissue_lost(), Err(Error::StoreIo(_))));
    disk.fail_after(None);
    drop(b);
    let mut b = reopen(&world, &disk);
    assert_eq!(b.lost_writes().unwrap().len(), 1);
    let mut copy = reopen(&world, &disk.copy());
    insert(&mut copy, 6, 6);
    let other = broker();
    sync(&mut copy, &other);
    sync(&mut b, &other);

    let mut a = world.client(0);
    a.import(&world.publisher(1, 0)).unwrap();
    sync(&mut a, &main);
    let key = world.add_epoch(2);
    world
        .begin(&mut a, key, &[0, 1], HistoryPolicy::ForwardOnly)
        .unwrap();
    sync(&mut a, &main);
    b.import(&world.publisher(key, 1)).unwrap();
    sync(&mut b, &main);
    let lost = b.lost_writes().unwrap();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].epoch.0, 1);
    disk.fail_after(Some(2));
    assert!(matches!(b.reissue_lost(), Err(Error::StoreIo(_))));
    disk.fail_after(None);
    drop(b);

    let access = [0, 1, key].map(|key| world.publisher(key, 1));
    let mut b = Client::open(disk, world.branch(), &access, Settings::default()).unwrap();
    assert_eq!(rows(&b), expected_rows(&world, &[1]));
    assert_eq!(b.reissue_lost().unwrap().len(), 1);
    assert!(rows(&b).is_empty());
    assert!(b.gaps().is_empty() && b.lost_writes().unwrap().is_empty());
}

#[test]
fn another_publishers_dot_does_not_hide_a_lost_add() {
    for multi in [false, true] {
        let (mut world, broker, disk) = (World::new(2), broker(), Disk::default());
        let mut b = world.open(disk.clone(), 1);
        insert(&mut b, 1, 1);
        sync(&mut b, &broker);
        // Another publisher uses our second dot, without exceeding our counters.
        let mut a = world.open(disk.copy(), 0);
        insert(&mut a, 7, 7);
        sync(&mut a, &broker);
        let lost = if multi {
            b.edit([], [quad(1, 1)]).unwrap();
            b.edit([quad(8, 8), quad(9, 9)], []).unwrap().unwrap()
        } else {
            insert(&mut b, 8, 8)
        };
        let keys = world.add_epoch(1);
        world
            .begin(&mut a, keys, &[0, 1], HistoryPolicy::ForwardOnly)
            .unwrap();
        sync(&mut a, &broker);
        let mut b = reopen(&world, &disk);
        sync(&mut b, &broker);
        assert_eq!(rows(&b), expected_rows(&world, &[1, 7]));
        let writes = b.lost_writes().unwrap();
        assert_eq!(writes.len(), 1 + usize::from(multi));
        assert_eq!(writes.last().unwrap().commit, lost);
        let before = disk.read("client").unwrap();
        assert_eq!(b.reissue_lost().unwrap().len(), writes.len());
        assert_ne!(disk.read("client").unwrap(), before);
        sync(&mut b, &broker);
        sync(&mut a, &broker);
        let expected = expected_rows(&world, if multi { &[7, 8, 9] } else { &[1, 7, 8] });
        for client in [a, b, reopen(&world, &disk)] {
            assert_eq!(rows(&client), expected);
            assert!(client.gaps().is_empty());
            assert!(client.lost_writes().unwrap().is_empty());
        }
    }
}

#[test]
fn a_refused_envelope_changes_nothing() {
    let (mut world, broker, disk) = (World::new(2), broker(), Disk::default());
    let mut b = world.open(disk.clone(), 1);
    // Two other stores use the same dot. It isn't one this client can move.
    let other = Disk::default();
    let mut a = world.open(other.clone(), 0);
    let mut copy = world.open(other.copy(), 0);
    insert(&mut a, 7, 7);
    sync(&mut a, &broker);
    insert(&mut copy, 1, 1);
    let side = common::broker();
    sync(&mut copy, &side);
    sync(&mut b, &side);
    // The first edit would be accepted. The second would be skipped.
    insert(&mut b, 8, 8);
    b.edit([quad(9, 9)], [quad(1, 1)]).unwrap();
    let keys = world.add_epoch(1);
    world
        .begin(&mut a, keys, &[0, 1], HistoryPolicy::ForwardOnly)
        .unwrap();
    sync(&mut a, &broker);
    b.import(&world.publisher(keys, 1)).unwrap();
    sync(&mut b, &broker);

    let before = disk.copy();
    let lost = b.lost_writes().unwrap();
    assert_eq!(lost.len(), 2);
    let at = b.frontier().cloned();
    assert!(matches!(
        b.reissue_lost(),
        Err(Error::Crdt(sparq_crdt::CrdtError::DuplicateDot { .. }))
    ));
    assert_eq!(b.frontier(), at.as_ref());
    assert!(b.skipped().is_empty() && b.unpublished().is_empty());
    assert_eq!(disk.names(), before.names());
    for name in disk.names() {
        assert_eq!(disk.read(&name).unwrap(), before.read(&name).unwrap());
    }
    assert_eq!(reopen(&world, &disk).lost_writes().unwrap(), lost);
}

/// What has to be found again after a crash is not lost.
#[test]
fn an_edit_whose_parent_is_gone_is_not_lost() {
    let world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    let mut b = world.open(disk.clone(), 1);
    sync(&mut b, &broker);
    insert(&mut b, 2, 2);
    drop(b);
    lose_what_others_wrote(&disk);
    let mut b = world.open(disk, 1);
    assert_eq!(b.gaps().missing.len(), 1);
    assert_eq!(b.lost_writes().unwrap(), vec![]);
    b.discard_lost().unwrap();
    sync(&mut b, &broker);
    assert_eq!(rows(&b).len(), 2);
}

/// The records of other members' commits are not written durably.
fn lose_what_others_wrote(disk: &Disk) {
    for name in disk.names() {
        if name.starts_with("commit-") {
            disk.clone().write(&name, b"", true).unwrap();
        }
    }
}

#[test]
fn lost_writes_can_be_listed_while_an_own_transition_waits_for_its_parent() {
    let mut world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut b = world.client(1);
    insert(&mut b, 1, 1);
    sync(&mut b, &broker);
    let mut a = world.open(disk.clone(), 0);
    sync(&mut a, &broker);
    let keys = world.add_epoch(1);
    let policy = HistoryPolicy::ForwardOnly;
    world.begin(&mut a, keys, &[0, 1], policy).unwrap();
    let label = a.frontier().cloned();
    drop(a);
    lose_what_others_wrote(&disk);
    let access = [
        world.publisher(0, 0),
        world.administration(0),
        world.publisher(keys, 0),
    ];
    let mut a = Client::open(disk, world.branch(), &access, Settings::default()).unwrap();
    assert_eq!(a.lost_writes().unwrap(), vec![]);
    a.discard_lost().unwrap();
    sync(&mut a, &broker);
    assert_eq!(a.frontier(), label.as_ref());
    assert_eq!(a.lost_writes().unwrap(), vec![]);
}

/// An own commit that had no room while its parent was missing is on the disk, and no
/// broker has it.
#[test]
fn an_own_edit_that_had_no_room_is_taken_from_the_store() {
    let world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    let mut b = world.open(disk.clone(), 1);
    sync(&mut b, &broker);
    for i in 0..6 {
        insert(&mut b, 10 + i, i);
    }
    drop(b);
    lose_what_others_wrote(&disk);
    let mut settings = Settings::default();
    settings.repo.max_quarantined = 2;
    let access = [world.publisher(0, 1)];
    let mut b = Client::open(disk, world.branch(), &access, settings).unwrap();
    assert!(!b.gaps().is_empty());
    let report = sync(&mut b, &broker);
    assert!(report.complete && report.gaps.is_empty(), "{report:?}");
    assert_eq!(rows(&b).len(), 7);
}

#[test]
fn a_damaged_record_is_fetched_again_unless_it_is_the_only_copy() {
    let world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    insert(&mut a, 2, 2);
    sync(&mut a, &broker);
    let mut b = world.open(disk.clone(), 1);
    sync(&mut b, &broker);
    insert(&mut b, 3, 3);
    sync(&mut b, &broker);
    sync(&mut a, &broker);
    drop(b);

    let damage = |name: &str, at: usize| {
        let mut disk = disk.clone();
        let mut bytes = disk.read(name).unwrap();
        let at = at.min(bytes.len() - 1);
        bytes[at] ^= 1;
        disk.write(name, &bytes, true).unwrap();
    };
    let names = disk.names();
    // In the head of the record, and in the ciphertext.
    for at in [0, 700] {
        for name in names.iter().filter(|name| name.starts_with("commit-")) {
            damage(name, at);
        }
        let mut b = world.open(disk.clone(), 1);
        sync(&mut b, &broker);
        assert_eq!(rows(&b), rows(&a));
        assert_eq!(rows(&world.open(disk.clone(), 1)), rows(&a));
    }
    let own = names.iter().find(|name| name.starts_with("own-")).unwrap();
    damage(own, 0);
    let access = [world.publisher(0, 1)];
    let opened = Client::open(disk, world.branch(), &access, Settings::default());
    assert!(matches!(opened.map(|_| ()), Err(Error::Store(_))));
}

#[test]
fn an_own_commit_without_access_to_its_epoch_is_an_error() {
    let mut world = World::new(1);
    let disk = Disk::default();
    let mut a = world.open(disk.clone(), 0);
    let keys = world.add_epoch(1);
    world
        .begin(&mut a, keys, &[0], HistoryPolicy::ForwardOnly)
        .unwrap();
    drop(a);
    let access = [world.publisher(0, 0), world.administration(0)];
    let opened = Client::open(disk, world.branch(), &access, Settings::default());
    assert!(matches!(opened.map(|_| ()), Err(Error::Store(_))));
}

#[test]
fn a_store_of_another_branch_is_refused() {
    let (world, other) = (World::new(1), World::new(1));
    let disk = Disk::default();
    drop(world.open(disk.clone(), 0));
    let access = [other.publisher(0, 0)];
    let opened = Client::open(disk, other.branch(), &access, Settings::default());
    assert!(matches!(opened.map(|_| ()), Err(Error::Store(_))));
}

#[test]
fn neither_the_disk_nor_the_broker_gets_plaintext_or_keys() {
    let world = World::new(1);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.open(disk.clone(), 0);
    a.edit([quad(1, 1)], []).unwrap();
    let secrets = [
        world.k_read(0),
        world.admin.to_seed(),
        world.members[0].to_seed(),
    ];
    let names = [*world.trust.repo.as_bytes(), *world.trust.branch.as_bytes()];
    let holds = |bytes: &[u8], what: &[u8]| bytes.windows(what.len()).any(|w| w == what);
    for name in disk.names() {
        let bytes = disk.read(&name).unwrap();
        assert!(!holds(&bytes, b"urn:s:"), "{name}");
        assert!(
            secrets.iter().all(|secret| !holds(&bytes, secret)),
            "{name}"
        );
    }

    let mut link = Recording {
        link: link(&broker),
        sent: Vec::new(),
    };
    let mut connection = Connection::open(&mut link, ConnectionLimits::default()).unwrap();
    a.sync(&mut connection, NOW).unwrap();
    assert!(link.sent.len() > 4);
    for frame in &link.sent {
        assert!(!holds(frame, b"urn:s:"));
        assert!(secrets
            .iter()
            .chain(&names)
            .all(|secret| !holds(frame, secret)));
    }
}

struct Recording<T> {
    link: T,
    sent: Vec<Vec<u8>>,
}

impl<T: BrokerTransport> BrokerTransport for &mut Recording<T> {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.sent.push(frame.to_vec());
        self.link.send(frame)
    }

    fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.link.recv()
    }
}
