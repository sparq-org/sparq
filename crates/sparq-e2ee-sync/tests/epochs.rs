//! Epochs: who can read and write after one ends, and what happens to late edits.

mod common;

use common::*;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_sync::{Access, Branch, Client, Error, MemoryStore, Settings};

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
    world.begin(&mut clients[0], keys, &[0, 1], FORWARD).unwrap();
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
    assert!(matches!(removed.edit([quad(8, 8)], []), Err(Error::EpochClosed)));

    kept.import(&world.publisher(1, 1)).unwrap();
    assert!(matches!(kept.edit([quad(8, 8)], []), Err(Error::EpochClosed)));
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
        Client::open(MemoryStore::default(), world.branch(), access, Settings::default()).unwrap()
    };
    let mut reader = open(&[world.reader(0)]);
    assert!(sync(&mut reader, &broker).complete);
    assert_eq!(rows(&reader), rows(&a));
    assert!(matches!(reader.edit([quad(2, 2)], []), Err(Error::ReadOnly)));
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
    assert_eq!(report.rejected.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [commit]);
    assert!(rows(&a).is_empty());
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
    let branch = Branch { trust: world.trust, first: None };
    let open = || Client::open(disk.clone(), branch.clone(), &access, Settings::default()).unwrap();
    let mut b = open();
    assert!(b.gaps().epoch_closed);
    assert!(matches!(b.query("ASK {}", &unlimited()), Err(Error::NotReady)));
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
        let (mut a, mut twin) = (world.client(0), world.client(0));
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
        let branch = Branch { trust: world.trust, first: None };
        let access = [world.publisher(keys[known_first], 2)];
        let store = MemoryStore::default();
        let mut joiner = Client::open(store, branch, &access, Settings::default()).unwrap();
        sync(&mut joiner, &broker);
        assert_eq!(rows(&joiner).len(), 2);

        a.import(&world.publisher(keys[1], 0)).unwrap();
        twin.import(&world.publisher(keys[0], 0)).unwrap();
        joiner.import(&world.publisher(keys[1 - known_first], 2)).unwrap();
        for client in [&mut a, &mut twin, &mut joiner] {
            sync(client, &broker);
        }
        for client in [&a, &twin] {
            assert_eq!(client.conflicting_transitions().len(), 1);
            assert_eq!(rows(client), rows(&joiner));
            assert_eq!(client.frontier(), joiner.frontier());
        }
        // One of the two edits is lost, and its author can tell.
        let lost = a.lost_writes().unwrap().len() + twin.lost_writes().unwrap().len();
        assert_eq!(lost, 1);
    }
}
