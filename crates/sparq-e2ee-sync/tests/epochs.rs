//! Epochs: who can read and write after one ends, and what happens to late edits.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::Response;
use sparq_e2ee_ng::capability::Capability;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::Secret32;
use sparq_e2ee_sync::{Access, Branch, Client, Error, MemoryStore, Settings, SnapshotCheck};

const FORWARD: HistoryPolicy = HistoryPolicy::ForwardOnly;
const REKEYED: HistoryPolicy = HistoryPolicy::HistoryRekeyed;

/// Three members with the same content, and then a second epoch without member 2,
/// which only the admin's client knows.
fn removal() -> (World, SharedBroker, [Client<MemoryStore>; 3]) {
    let mut world = World::new(3);
    let broker = broker();
    let mut clients = [0, 1, 2].map(|member| world.client(member));
    insert(&mut clients[0], 1, 1);
    for client in &mut clients {
        sync(client, &broker);
    }
    let keys = world.add_epoch(1);
    world
        .begin(&mut clients[0], keys, &[0, 1], FORWARD)
        .unwrap();
    insert(&mut clients[0], 7, 7);
    sync(&mut clients[0], &broker);
    (world, broker, clients)
}

#[test]
fn a_removed_member_gets_nothing_of_the_next_epoch() {
    let (world, broker, [admin, mut kept, mut removed]) = removal();
    let before = rows(&removed);
    let report = sync(&mut removed, &broker);
    assert_eq!(rows(&removed), before);
    assert!(report.gaps.epoch_closed, "{report:?}");
    assert!(matches!(
        removed.edit([quad(8, 8)], []),
        Err(Error::EpochClosed)
    ));

    kept.import(&world.publisher(1, 1)).unwrap();
    assert!(matches!(
        kept.edit([quad(8, 8)], []),
        Err(Error::EpochClosed)
    ));
    assert!(sync(&mut kept, &broker).gaps.is_empty());
    assert_eq!(rows(&kept), rows(&admin));
    assert_eq!(rows(&kept).len(), before.len() + 1);
    insert(&mut kept, 8, 8);
}

#[test]
fn an_edit_of_a_removed_member_does_not_count() {
    let (_, broker, [mut admin, _, mut removed]) = removal();
    // It did not hear of its removal, and some broker plays along.
    insert(&mut removed, 9, 9);
    let other = common::broker();
    assert!(sync(&mut removed, &other).complete);
    let before = rows(&admin);
    for broker in [&other, &broker] {
        sync(&mut admin, broker);
        assert_eq!(rows(&admin), before);
    }
}

#[test]
fn a_reader_cannot_publish() {
    let world = World::new(2);
    let broker = broker();
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    let open = |access: &[Access]| {
        Client::open(
            MemoryStore::default(),
            world.branch(),
            access,
            Settings::default(),
        )
        .unwrap()
    };
    let mut reader = open(&[world.reader(0)]);
    assert!(sync(&mut reader, &broker).complete);
    assert_eq!(rows(&reader), rows(&a));
    assert!(matches!(
        reader.edit([quad(2, 2)], []),
        Err(Error::ReadOnly)
    ));
    let epoch = reader.begin_epoch(&world.publisher(0, 1), vec![], FORWARD);
    assert!(matches!(epoch, Err(Error::ReadOnly)));
}

#[test]
fn a_commit_by_someone_who_is_not_a_publisher_is_rejected() {
    // Member 1 has the read secret, and a broker takes its uploads. The other
    // members were never told that it may publish.
    let mut world = World::new(2);
    let mistaken = world.branch();
    world.first = [0].into();
    let broker = broker();
    let access = [world.publisher(0, 1)];
    let store = MemoryStore::default();
    let mut b = Client::open(store, mistaken, &access, Settings::default()).unwrap();
    let commit = insert(&mut b, 6, 6);
    sync(&mut b, &broker);
    let mut a = world.client(0);
    let report = sync(&mut a, &broker);
    assert_eq!(
        report
            .rejected
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        [commit]
    );
    assert!(rows(&a).is_empty());
}

/// The same with an unknown parent: it is not worth waiting for.
#[test]
fn a_commit_that_can_never_count_leaves_no_gap() {
    let mut world = World::new(2);
    let (broker, mistaken) = (broker(), world.branch());
    world.first = [0].into();
    let (access, store) = ([world.publisher(0, 1)], MemoryStore::default());
    let mut b = Client::open(store, mistaken, &access, Settings::default()).unwrap();
    let hidden = insert(&mut b, 6, 6);
    insert(&mut b, 7, 7);
    sync(&mut b, &broker);
    let mut a = world.client(0);
    let report = sync_with(&mut a, &broker, hide(hidden)).unwrap();
    assert!(report.gaps.is_empty(), "{report:?}");
}

#[test]
fn a_late_edit_is_lost_until_its_author_makes_it_again() {
    let (world, broker, [mut admin, mut b, _]) = removal();
    let late = b.edit([quad(5, 5)], [quad(1, 1)]).unwrap().unwrap();
    b.import(&world.publisher(1, 1)).unwrap();
    let report = sync(&mut b, &broker);
    assert!(report.superseded.contains(&late), "{report:?}");
    assert_eq!(rows(&b), rows(&admin));
    let lost = b.lost_writes().unwrap();
    assert_eq!(lost.len(), 1);
    assert_eq!((lost[0].commit, lost[0].epoch.0), (late, 0));
    assert_eq!((lost[0].inserted.len(), lost[0].removed.len()), (1, 1));

    // Nothing happens to it by itself.
    sync(&mut b, &broker);
    assert_eq!(rows(&b), rows(&admin));

    assert_eq!(b.reissue_lost().unwrap().len(), 1);
    assert_eq!(b.lost_writes().unwrap(), vec![]);
    assert_eq!(b.reissue_lost().unwrap(), vec![]);
    sync(&mut b, &broker);
    sync(&mut admin, &broker);
    assert_eq!(rows(&b), rows(&admin));
    let rows = rows(&admin);
    assert_eq!(rows.len(), 2);
    assert!(rows.concat().contains("urn:s:5") && !rows.concat().contains("urn:s:1"));
}

#[test]
fn an_epoch_waits_for_the_edits_it_builds_on() {
    let mut world = World::new(1);
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    let keys = world.add_epoch(1);
    let early = world.begin(&mut a, keys, &[0], FORWARD);
    assert!(matches!(early, Err(Error::Unpublished)));
    sync(&mut a, &broker());
    world.begin(&mut a, keys, &[0], FORWARD).unwrap();
}

#[test]
fn a_secret_that_the_admin_did_not_sign_is_never_used() {
    let mut world = World::new(2);
    let broker = broker();
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    let forged = |mut access: Access| {
        let signed = access.capability.grant.clone();
        let publisher = access.capability.publisher_key().unwrap();
        let other = Capability::new_write(signed.clone(), Secret32::random(), &publisher);
        access.capability = other.unwrap();
        access.capability.grant = signed;
        access
    };
    let open = |access: Access| {
        let store = MemoryStore::default();
        Client::open(store, world.branch(), &[access], Settings::default()).map(|_| ())
    };
    assert!(matches!(
        open(forged(world.publisher(0, 1))),
        Err(Error::Protocol(_))
    ));
    // Nor is one that somebody else signed.
    let mut other = World::new(2);
    other.trust.repo = world.trust.repo;
    other.trust.branch = world.trust.branch;
    assert!(matches!(
        open(other.publisher(0, 1)),
        Err(Error::Protocol(_))
    ));
    assert!(open(world.publisher(0, 1)).is_ok());

    let mut b = world.client(1);
    let keys = world.add_epoch(1);
    assert!(b.import(&forged(world.publisher(keys, 1))).is_err());
    assert!(!b.gaps().epoch_closed);
    sync(&mut b, &broker);
    assert!(b.gaps().is_empty());
    assert_eq!(rows(&b), rows(&a));
}

#[test]
fn a_member_without_the_first_epochs_starts_from_a_snapshot() {
    let mut world = World::new(3);
    let broker = broker();
    let mut a = world.client(0);
    for i in 0..50 {
        insert(&mut a, i, i);
    }
    sync(&mut a, &broker);
    let keys = world.add_epoch(1);
    world.begin(&mut a, keys, &[0, 2], REKEYED).unwrap();
    a.edit([quad(100, 1)], [quad(3, 3)]).unwrap();
    sync(&mut a, &broker);

    let disk = Disk::default();
    let access = [world.publisher(keys, 2)];
    let branch = Branch {
        trust: world.trust,
        first: None,
    };
    let open = || Client::open(disk.clone(), branch.clone(), &access, Settings::default()).unwrap();
    let mut b = open();
    assert!(b.gaps().epoch_closed);
    assert!(matches!(
        b.query("ASK {}", &unlimited()),
        Err(Error::NotReady)
    ));
    let report = sync(&mut b, &broker);
    assert!(report.complete && report.gaps.is_empty(), "{report:?}");
    assert_eq!(rows(&b), rows(&a));
    insert(&mut b, 200, 2);
    sync(&mut b, &broker);
    let mut b = open();
    sync(&mut a, &broker);
    assert_eq!(rows(&b), rows(&a));

    // It goes on into the next epoch.
    let next = world.add_epoch(2);
    world.begin(&mut a, next, &[0, 2], REKEYED).unwrap();
    insert(&mut a, 300, 3);
    sync(&mut a, &broker);
    b.import(&world.publisher(next, 2)).unwrap();
    sync(&mut b, &broker);
    assert_eq!(rows(&b), rows(&a));
    assert_eq!(b.frontier(), a.frontier());
}

/// Two devices with the admin key begin the same epoch.
#[test]
fn members_agree_on_one_of_two_competing_epochs() {
    for known_first in [0, 1] {
        let mut world = World::new(3);
        let broker = broker();
        let disks = [Disk::default(), Disk::default(), Disk::default()];
        let [mut a, mut twin] = [0, 1].map(|i: usize| world.open(disks[i].clone(), 0));
        insert(&mut a, 1, 1);
        sync(&mut a, &broker);
        sync(&mut twin, &broker);

        let keys = [world.add_epoch(1), world.add_epoch(1)];
        world.begin(&mut a, keys[0], &[0, 2], REKEYED).unwrap();
        insert(&mut a, 2, 2);
        sync(&mut a, &broker);
        world.begin(&mut twin, keys[1], &[0, 2], REKEYED).unwrap();
        insert(&mut twin, 3, 3);
        sync(&mut twin, &broker);

        // A member that knows only one of the epochs starts there.
        let branch = Branch {
            trust: world.trust,
            first: None,
        };
        let access = [world.publisher(keys[known_first], 2)];
        let open = |disk: &Disk, branch: &Branch, access: &[Access]| {
            Client::open(disk.clone(), branch.clone(), access, Settings::default()).unwrap()
        };
        let mut joiner = open(&disks[2], &branch, &access);
        sync(&mut joiner, &broker);
        assert_eq!(rows(&joiner).len(), 2);

        a.import(&world.publisher(keys[1], 0)).unwrap();
        twin.import(&world.publisher(keys[0], 0)).unwrap();
        joiner
            .import(&world.publisher(keys[1 - known_first], 2))
            .unwrap();
        for client in [&mut a, &mut twin, &mut joiner] {
            sync(client, &broker);
        }
        for client in [&a, &twin] {
            assert_eq!(client.conflicting_transitions().len(), 1);
            assert_eq!(rows(client), rows(&joiner));
            assert_eq!(client.frontier(), joiner.frontier());
        }
        // Each device compared the snapshot of the other one, and only one of them counts.
        let mut snapshots = a.snapshots();
        snapshots.extend(twin.snapshots());
        let checks: Vec<SnapshotCheck> = snapshots.into_values().collect();
        assert_eq!(checks, [SnapshotCheck::Same]);
        assert!(joiner.snapshots().is_empty());
        // One of the two edits is lost, and its author can tell.
        let lost = [a.lost_writes().unwrap(), twin.lost_writes().unwrap()];
        assert_eq!(lost.concat().len(), 1);

        // All of this is the same after a restart, with both read secrets at hand.
        let (rows_before, label) = (rows(&joiner), joiner.frontier().cloned());
        let mut all = vec![world.publisher(0, 0), world.administration(0)];
        all.extend(keys.map(|keys| world.publisher(keys, 0)));
        let both = keys.map(|keys| world.publisher(keys, 2));
        drop((a, twin, joiner));
        let a = open(&disks[0], &world.branch(), &all);
        let twin = open(&disks[1], &world.branch(), &all);
        let joiner = open(&disks[2], &branch, &both);
        assert_eq!(
            [a.lost_writes().unwrap(), twin.lost_writes().unwrap()],
            lost
        );
        for client in [&a, &twin, &joiner] {
            assert_eq!(rows(client), rows_before);
            assert_eq!(client.frontier(), label.as_ref());
            assert!(client.gaps().is_empty());
        }
        assert_eq!(a.conflicting_transitions().len(), 1);
    }
}

/// Each admin device ends the epoch with a different writer's add. The writer
/// on the winning side learns of the losing transition first.
struct CompetingEpochs {
    world: World,
    observer: Client<MemoryStore>,
    writer: Client<Disk>,
    disk: Disk,
    brokers: [SharedBroker; 2],
    keys: [usize; 2],
    winner: usize,
}

fn competing_epochs(shared: bool, offline: impl Fn(&mut Client<Disk>, u64)) -> CompetingEpochs {
    let mut world = World::new(3);
    let brokers = [broker(), broker()];
    let disks = [Disk::default(), Disk::default()];
    let keys = [world.add_epoch(1), world.add_epoch(1)];
    let transitions = [0, 1].map(|i| {
        let mut b = world.open(disks[i].clone(), i + 1);
        let subject = i as u64;
        insert(&mut b, subject, subject);
        sync(&mut b, &brokers[i]);
        let copy = disks[i].copy();
        offline(&mut b, subject);
        if shared {
            let mut original = world.open(copy, i + 1);
            insert(&mut original, 7, 7);
            sync(&mut original, &brokers[i]);
        }
        let mut a = world.client(0);
        sync(&mut a, &brokers[i]);
        let id = world.begin(&mut a, keys[i], &[0, 1, 2], FORWARD).unwrap();
        sync(&mut a, &brokers[i]);
        id
    });

    let mut observer = world.client(0);
    for i in 0..2 {
        observer.import(&world.publisher(keys[i], 0)).unwrap();
        sync(&mut observer, &brokers[i]);
    }
    let conflicts = observer.conflicting_transitions();
    assert_eq!(conflicts.len(), 1);
    let winner = usize::from(conflicts.contains(&transitions[0]));
    let member = winner + 1;
    let mut writer = world.open(disks[winner].clone(), member);
    if shared {
        // Learn of the other store without access to the winning transition.
        sync(&mut writer, &brokers[winner]);
    }
    writer
        .import(&world.publisher(keys[1 - winner], member))
        .unwrap();
    sync(&mut writer, &brokers[1 - winner]);
    CompetingEpochs {
        world,
        observer,
        writer,
        disk: disks[winner].clone(),
        brokers,
        keys,
        winner,
    }
}

#[test]
fn a_replacement_is_not_lost_when_the_original_counts_again() {
    let CompetingEpochs {
        world,
        observer,
        writer: mut b,
        disk,
        brokers,
        keys,
        winner,
    } = competing_epochs(true, |_, _| {});
    let member = winner + 1;
    let replacement = b.reissue_lost().unwrap();
    assert_eq!(replacement.len(), 1);
    assert_eq!(rows(&b).len(), 3);

    b.import(&world.publisher(keys[winner], member)).unwrap();
    let report = sync(&mut b, &brokers[winner]);
    assert!(report.superseded.contains(&replacement[0]));
    let access = [0, keys[0], keys[1]].map(|key| world.publisher(key, member));
    for _ in 0..2 {
        assert_eq!(rows(&b), rows(&observer));
        assert_eq!(b.frontier(), observer.frontier());
        assert!(b.lost_writes().unwrap().is_empty());
        assert!(b.reissue_lost().unwrap().is_empty());
        assert!(b.unpublished().is_empty());
        b = Client::open(disk.clone(), world.branch(), &access, Settings::default()).unwrap();
    }
}

#[test]
fn a_lost_removal_follows_the_original_add_back_into_the_history() {
    for shared in [true, false] {
        for insert_too in [false, true] {
            let mut race = competing_epochs(shared, |b, s| {
                b.edit(insert_too.then(|| quad(2, 2)), [quad(s, s)])
                    .unwrap();
            });
            let (i, b, world) = (race.winner, &mut race.writer, &race.world);
            let issued = b.reissue_lost().unwrap();
            assert_eq!(issued.len(), 2);
            b.import(&world.publisher(race.keys[i], i + 1)).unwrap();
            sync(b, &race.brokers[i]);
            assert_eq!(rows(b), rows(&race.observer));
            let lost = b.lost_writes().unwrap();
            assert_eq!(lost.len(), 1);
            assert_eq!(lost[0].commit, issued[1]);
            assert_eq!(lost[0].removed[0].to_quad(), quad(i as u64, i as u64));
            assert_eq!(b.reissue_lost().unwrap().len(), 1);
            let mut expected = Vec::new();
            if shared {
                expected.push(7);
            }
            if insert_too {
                expected.push(2);
            }
            assert_eq!(rows(b), expected_rows(world, &expected));
            assert!(b.lost_writes().unwrap().is_empty());
            assert!(b.gaps().is_empty());
            sync(b, &race.brokers[i]);
            sync(&mut race.observer, &race.brokers[i]);
            assert_eq!(rows(&race.observer), rows(b));
        }
    }
}

#[test]
fn a_reissued_removal_spares_another_quad_under_the_replacement_dot() {
    let race = competing_epochs(true, |b, s| {
        b.edit([], [quad(s, s)]).unwrap();
    });
    let (i, world, disk) = (race.winner, &race.world, &race.disk);
    let member = i + 1;
    // Copy the new replica id just before its first add. The copy uses that
    // same dot for quad 9 on the winning side.
    disk.fail_after(Some(1));
    let mut b = race.writer;
    assert!(matches!(b.reissue_lost(), Err(Error::StoreIo(_))));
    disk.fail_after(None);
    let open = |disk| {
        let access = [0, race.keys[1 - i]].map(|k| world.publisher(k, member));
        Client::open(disk, world.branch(), &access, Settings::default()).unwrap()
    };
    let mut other = open(disk.copy());
    b = open(disk.clone());
    assert_eq!(b.reissue_lost().unwrap().len(), 2);
    let winning = world.publisher(race.keys[i], member);
    other.import(&winning).unwrap();
    sync(&mut other, &race.brokers[i]);
    insert(&mut other, 9, 9);
    sync(&mut other, &race.brokers[i]);
    b.import(&winning).unwrap();
    sync(&mut b, &race.brokers[i]);
    assert_eq!(rows(&b), expected_rows(world, &[i as u64, 7, 9]));
    assert_eq!(b.reissue_lost().unwrap().len(), 1);
    assert_eq!(rows(&b), expected_rows(world, &[7, 9]));
    assert!(b.gaps().is_empty());
    sync(&mut b, &race.brokers[i]);
    sync(&mut other, &race.brokers[i]);
    assert_eq!(rows(&other), rows(&b));
}

#[test]
fn a_removal_follows_a_twice_moved_add_back_to_its_first_dot() {
    let mut race = competing_epochs(true, |_, _| {});
    let (i, world, disk) = (race.winner, &mut race.world, race.disk);
    let (member, losing) = (i + 1, race.keys[1 - i]);
    let mut b = race.writer;
    let mut admin = world.client(0);
    admin.import(&world.publisher(losing, 0)).unwrap();
    sync(&mut admin, &race.brokers[1 - i]);
    let next = world.add_epoch(2);
    world.begin(&mut admin, next, &[0, 1, 2], FORWARD).unwrap();
    let main = broker();
    sync(&mut admin, &main);

    // Only the second dot is visible when the removal is made. A copy of
    // the store then uses that replica id too, so the add moves once more.
    assert_eq!(b.reissue_lost().unwrap().len(), 1);
    assert_eq!(rows(&b), expected_rows(world, &[0, 1, 7]));
    let access = [0, losing, next].map(|k| world.publisher(k, member));
    let mut copy = Client::open(
        disk.copy(),
        world.branch(),
        &access[..2],
        Settings::default(),
    )
    .unwrap();
    b.edit([], [quad(i as u64, i as u64)]).unwrap().unwrap();
    insert(&mut copy, 6, 6);
    sync(&mut copy, &race.brokers[1 - i]);
    sync(&mut b, &race.brokers[1 - i]);
    b.import(&access[2]).unwrap();
    sync(&mut b, &main);
    disk.fail_after(Some(2)); // store the third dot but leave the removal naming the second
    assert!(matches!(b.reissue_lost(), Err(Error::StoreIo(_))));
    disk.fail_after(None);
    b = Client::open(disk, world.branch(), &access, Settings::default()).unwrap();
    assert_eq!(rows(&b), expected_rows(world, &[0, 1, 7]));
    assert_eq!(b.lost_writes().unwrap().len(), 1);

    // The original dot counts again. It wasn't in the removal's basis.
    b.import(&world.publisher(race.keys[i], member)).unwrap();
    sync(&mut b, &race.brokers[i]);
    assert_eq!(rows(&b), rows(&race.observer));
    assert_eq!(b.lost_writes().unwrap().len(), 1);
    assert_eq!(b.reissue_lost().unwrap().len(), 1);
    assert_eq!(rows(&b), expected_rows(world, &[7]));
    assert!(b.gaps().is_empty() && b.lost_writes().unwrap().is_empty());
}

/// The edit replaces quad 7 of another copy of the store by quad 2. On the side it
/// learns first, 7 is unknown, so its removal is left out there.
#[test]
fn a_removal_that_was_left_out_is_made_once_its_quad_is_back() {
    // It takes chance which transition wins.
    for _ in 0..64 {
        let mut world = World::new(2);
        let brokers = [broker(), broker()];
        let keys = [world.add_epoch(1), world.add_epoch(1)];
        let disk = Disk::default();
        let mut b = world.open(disk.clone(), 1);
        insert(&mut b, 1, 1);
        let mut copy = world.open(disk.copy(), 1);
        sync(&mut copy, &brokers[0]);
        insert(&mut copy, 7, 7);
        sync(&mut copy, &brokers[0]);
        let mut admins = [world.client(0), world.client(0)];
        sync(&mut admins[0], &brokers[0]);
        sync(&mut b, &brokers[0]);
        b.edit([quad(2, 2)], [quad(7, 7)]).unwrap();
        for ((admin, key), broker) in admins.iter_mut().zip(keys).zip(&brokers) {
            world.begin(admin, key, &[0, 1], FORWARD).unwrap();
            sync(admin, broker);
        }
        b.import(&world.publisher(keys[1], 1)).unwrap();
        sync(&mut b, &brokers[1]);
        b.reissue_lost().unwrap();
        assert_eq!(rows(&b), expected_rows(&world, &[1, 2]));
        b.import(&world.publisher(keys[0], 1)).unwrap();
        sync(&mut b, &brokers[0]);
        if rows(&b) != expected_rows(&world, &[1, 7]) {
            continue; // the other one won
        }
        let lost = b.lost_writes().unwrap();
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].removed[0].to_quad(), quad(7, 7));
        assert_eq!(b.reissue_lost().unwrap().len(), 1);
        assert_eq!(rows(&b), expected_rows(&world, &[1, 2]));
        assert!(b.gaps().is_empty() && b.lost_writes().unwrap().is_empty());
        return;
    }
    panic!("one transition always lost");
}

#[test]
fn only_the_latest_of_repeatedly_lost_edits_is_offered() {
    let mut world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let (mut a, mut b) = (world.client(0), world.open(disk.clone(), 1));
    let mut last = insert(&mut b, 1, 1);
    let mut access = vec![world.publisher(0, 1)];
    for epoch in 1..=3 {
        let key = world.add_epoch(epoch);
        world.begin(&mut a, key, &[0, 1], FORWARD).unwrap();
        sync(&mut a, &broker);
        access.push(world.publisher(key, 1));
        b = Client::open(disk.clone(), world.branch(), &access, Settings::default()).unwrap();
        sync(&mut b, &broker);
        let lost = b.lost_writes().unwrap();
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].commit, last);
        if epoch == 3 {
            b.discard_lost().unwrap();
        } else {
            let issued = b.reissue_lost().unwrap();
            assert_eq!(issued.len(), 1);
            last = issued[0];
        }
    }
    let mut b = Client::open(disk, world.branch(), &access, Settings::default()).unwrap();
    assert!(b.lost_writes().unwrap().is_empty());
    assert!(b.reissue_lost().unwrap().is_empty());
}

/// More edits than a plain replica would accept as a gap: in causal order, how
/// many of them stopped counting does not matter.
#[test]
fn an_edit_after_a_long_lost_history_still_counts() {
    let mut world = World::new(2);
    let broker = broker();
    let (mut a, mut b) = (world.client(0), world.client(1));
    for i in 0..sparq_crdt::MAX_SEQUENCE_GAP + 2 {
        insert(&mut b, i % 7, i);
    }
    let keys = world.add_epoch(1);
    world.begin(&mut a, keys, &[0, 1], REKEYED).unwrap();
    sync(&mut a, &broker);
    b.import(&world.publisher(keys, 1)).unwrap();
    sync(&mut b, &broker);
    assert!(rows(&b).is_empty());
    insert(&mut b, 1, 1);
    sync(&mut b, &broker);
    sync(&mut a, &broker);
    assert_eq!(rows(&a).len(), 1);
    assert!(a.gaps().is_empty());
}

/// A competing transition that is learnt when a later epoch has begun.
#[test]
fn a_rival_of_an_earlier_epoch_is_found_late() {
    let mut outcomes = [0, 0];
    while outcomes.contains(&0) {
        assert!(outcomes.iter().sum::<u32>() < 50, "{outcomes:?}");
        let mut world = World::new(2);
        let broker = broker();
        let (mut a, mut twin) = (world.client(0), world.client(0));
        insert(&mut a, 1, 1);
        sync(&mut a, &broker);
        sync(&mut twin, &broker);
        let keys = [world.add_epoch(1), world.add_epoch(2), world.add_epoch(1)];
        let mut starts = Vec::new();
        for keys in &keys[..2] {
            starts.push(world.begin(&mut a, *keys, &[0, 1], REKEYED).unwrap());
            insert(&mut a, 2, 2);
            sync(&mut a, &broker);
        }
        // This member starts from the first snapshot of the one side.
        let branch = Branch {
            trust: world.trust,
            first: None,
        };
        let access = [0, 1].map(|i| world.publisher(keys[i], 1));
        let store = MemoryStore::default();
        let mut joiner = Client::open(store, branch, &access, Settings::default()).unwrap();
        sync(&mut joiner, &broker);
        assert_eq!(rows(&joiner), rows(&a));

        starts[1] = world.begin(&mut twin, keys[2], &[0, 1], REKEYED).unwrap();
        insert(&mut twin, 3, 3);
        sync(&mut twin, &broker);

        a.import(&world.publisher(keys[2], 0)).unwrap();
        twin.import(&world.publisher(keys[0], 0)).unwrap();
        twin.import(&world.publisher(keys[1], 0)).unwrap();
        joiner.import(&world.publisher(keys[2], 1)).unwrap();
        for client in [&mut a, &mut twin, &mut joiner] {
            let report = sync(client, &broker);
            assert!(report.complete, "{report:?}");
        }
        for client in [&twin, &joiner] {
            assert_eq!(rows(&a), rows(client));
            assert_eq!(a.frontier(), client.frontier());
        }
        assert_eq!(a.conflicting_transitions().len(), 1);
        assert_eq!(a.conflicting_transitions(), twin.conflicting_transitions());
        let first_won = a.lost_writes().unwrap().is_empty();
        assert_eq!(joiner.started_from(), Some(starts[usize::from(!first_won)]));
        // Of the winning side, those are left out that a client made or started from.
        assert_eq!(joiner.snapshots().len(), usize::from(first_won));
        assert_eq!(twin.snapshots().len(), if first_won { 2 } else { 0 });
        outcomes[usize::from(first_won)] += 1;
    }
}

/// Another device of the admin went on from an epoch that lost, and this one was given
/// the access to both of its epochs. Nothing of that ends the epoch that won.
#[test]
fn the_grants_of_a_losing_line_do_not_close_the_winning_epoch() {
    let mut twin_won = 0;
    while twin_won < 3 {
        let mut world = World::new(1);
        let broker = broker();
        let (mut a, mut twin) = (world.client(0), world.client(0));
        insert(&mut a, 1, 1);
        sync(&mut a, &broker);
        sync(&mut twin, &broker);
        let keys = [1, 2, 1, 2].map(|epoch| world.add_epoch(epoch));
        for keys in &keys[..2] {
            world.begin(&mut a, *keys, &[0], FORWARD).unwrap();
            sync(&mut a, &broker);
        }
        world.begin(&mut twin, keys[2], &[0], FORWARD).unwrap();
        sync(&mut twin, &broker);
        insert(&mut twin, 5, 5);
        for keys in &keys[..2] {
            twin.import(&world.publisher(*keys, 0)).unwrap();
        }
        let report = sync(&mut twin, &broker);
        assert!(report.complete, "{report:?}");
        if twin.frontier().unwrap().epoch.0 != 1 {
            assert_eq!(twin.lost_writes().unwrap().len(), 1);
            continue;
        }
        twin_won += 1;
        assert!(report.gaps.is_empty(), "{report:?}");
        assert!(twin.unpublished().is_empty());
        insert(&mut twin, 6, 6);
        sync(&mut twin, &broker);
        world.begin(&mut twin, keys[3], &[0], FORWARD).unwrap();
        sync(&mut twin, &broker);
        a.import(&world.publisher(keys[2], 0)).unwrap();
        a.import(&world.publisher(keys[3], 0)).unwrap();
        sync(&mut a, &broker);
        assert_eq!(rows(&a), rows(&twin));
        assert_eq!(rows(&a).len(), 3);
    }
}

/// The store failed while an epoch began, so the admin opens it again with the access
/// that was kept, as it has to. The broker may have lost everything meanwhile.
#[test]
fn an_epoch_can_begin_with_its_access_already_known() {
    for broker_is_new in [false, true] {
        let mut world = World::new(2);
        let (mut broker, disk) = (broker(), Disk::default());
        let mut a = world.open(disk.clone(), 0);
        insert(&mut a, 1, 1);
        sync(&mut a, &broker);
        let keys = world.add_epoch(1);
        disk.fail_after(Some(0));
        let begun = world.begin(&mut a, keys, &[0, 1], FORWARD);
        assert!(matches!(begun, Err(Error::StoreIo(_))));
        disk.fail_after(None);
        drop(a);

        let access = [
            world.publisher(0, 0),
            world.administration(0),
            world.publisher(keys, 0),
        ];
        let mut a = Client::open(disk, world.branch(), &access, Settings::default()).unwrap();
        assert!(matches!(a.edit([quad(2, 2)], []), Err(Error::EpochClosed)));
        if broker_is_new {
            broker = common::broker();
        }
        let report = sync(&mut a, &broker);
        assert_eq!(report.published.len(), usize::from(broker_is_new));
        assert!(report.complete && a.unpublished().is_empty(), "{report:?}");
        world.begin(&mut a, keys, &[0, 1], FORWARD).unwrap();
        insert(&mut a, 2, 2);
        assert_eq!(sync(&mut a, &broker).published.len(), 2);

        let mut b = world.client(1);
        b.import(&world.publisher(keys, 1)).unwrap();
        assert!(sync(&mut b, &broker).gaps.is_empty());
        assert_eq!(rows(&b), rows(&a));
        assert_eq!(rows(&b).len(), 2);
    }
}

/// A member that was told of the next epoch keeps its late edit to itself: whoever was
/// removed can still read the old topic.
#[test]
fn an_edit_that_comes_too_late_is_not_uploaded() {
    let (world, broker, [_, mut b, _]) = removal();
    let late = insert(&mut b, 5, 5);
    b.import(&world.publisher(1, 1)).unwrap();
    let next = world.topic(1);
    let withhold = |response: &mut Response| {
        if let Response::SyncResp { events, .. } = response {
            events.retain(|e| e.topic != next);
        }
    };
    // A broker that says that the old topic is retired, and one that knows nothing.
    for broker in [&broker, &common::broker()] {
        let report = sync_with(&mut b, broker, withhold).unwrap();
        assert!(report.published.is_empty());
        assert!(!report.complete && report.gaps.epoch_closed, "{report:?}");
    }
    assert!(b.unpublished().contains(&late));
    assert!(sync(&mut b, &broker).complete);
    assert_eq!(b.lost_writes().unwrap().len(), 1);
}

/// Two transitions out of one epoch would compete, so one device must not begin what
/// another one has begun.
#[test]
fn an_epoch_that_is_known_to_exist_is_not_begun_again() {
    let mut world = World::new(1);
    let broker = broker();
    let (mut a, mut twin) = (world.client(0), world.client(0));
    let keys = [world.add_epoch(1), world.add_epoch(1)];
    world.begin(&mut a, keys[0], &[0], FORWARD).unwrap();
    twin.import(&world.publisher(keys[0], 0)).unwrap();
    // It was told of the epoch, but the transition is not here yet.
    let begun = world.begin(&mut twin, keys[1], &[0], FORWARD);
    assert!(matches!(begun, Err(Error::EpochClosed)), "{begun:?}");
    sync(&mut a, &broker);
    sync(&mut twin, &broker);
    assert_eq!(twin.frontier(), a.frontier());
    assert!(twin.conflicting_transitions().is_empty());
}
