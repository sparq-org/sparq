//! A client that drops the history before a checked snapshot is where it was, and stays
//! with the others.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::Response;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_sync::{Access, Client, Error, MemoryStore, Settings, SnapshotCheck, Store};
use std::collections::BTreeSet;

const REKEYED: HistoryPolicy = HistoryPolicy::HistoryRekeyed;
const FORWARD: HistoryPolicy = HistoryPolicy::ForwardOnly;

fn open(world: &World, disk: &Disk, access: &[Access], prune: bool) -> Client<Disk> {
    let settings = Settings {
        prune,
        ..Settings::default()
    };
    Client::open(disk.clone(), world.branch(), access, settings).unwrap()
}

/// How many records of commits by others there are.
fn of_others(disk: &Disk) -> usize {
    let names = disk.names();
    names.iter().filter(|n| n.starts_with("commit-")).count()
}

#[test]
fn a_checked_snapshot_takes_the_place_of_the_history() {
    let mut world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.client(0);
    let mut access = vec![world.publisher(0, 1)];
    let mut b = open(&world, &disk, &access, true);
    let mut starts = Vec::new();
    for epoch in 1..4 {
        for i in 0..5 {
            insert(&mut a, 10 * epoch + i, 0);
            sync(&mut a, &broker);
            sync(&mut b, &broker);
            b.edit([quad(100 * epoch + i, 0)], [quad(10 * epoch + i - 1, 0)])
                .unwrap();
            sync(&mut b, &broker);
            sync(&mut a, &broker);
        }
        // This edit of b counted, although nothing is left of it.
        a.edit([], [quad(100 * epoch, 0)]).unwrap();
        sync(&mut a, &broker);
        assert_eq!(b.pruned_to(), starts.last().copied());
        let keys = world.add_epoch(epoch);
        starts.push(world.begin(&mut a, keys, &[0, 1], REKEYED).unwrap());
        insert(&mut a, 1000, epoch);
        sync(&mut a, &broker);
        access.push(world.publisher(keys, 1));
        b.import(access.last().unwrap()).unwrap();
        sync(&mut b, &broker);
        assert_eq!(b.pruned_to(), starts.last().copied());
        // The transitions, and the one edit after the last of them.
        assert_eq!(of_others(&disk), starts.len() + 1);

        for client in [b, open(&world, &disk, &access, false)] {
            assert_eq!(rows(&client), rows(&a));
            assert_eq!(client.frontier(), a.frontier());
            assert!(client.gaps().is_empty(), "{:?}", client.gaps());
            assert!(client.lost_writes().unwrap().is_empty());
            assert!(client.unpublished().is_empty());
            assert_eq!(client.pruned_to(), starts.last().copied());
            assert_eq!(client.started_from(), None);
            // It can still tell a new member about any of them.
            let compared = client.snapshots().into_iter().collect::<Vec<_>>();
            let mut same = starts.clone();
            same.sort();
            assert_eq!(
                compared,
                same.iter()
                    .map(|id| (*id, SnapshotCheck::Same))
                    .collect::<Vec<_>>()
            );
        }
        b = open(&world, &disk, &access, true);
        // Nothing of what was dropped is fetched again.
        let mut blocks = Vec::new();
        sync_with(&mut b, &broker, |response| {
            if let Response::Blocks { found, .. } | Response::Commits { found, .. } = response {
                blocks.extend(found.iter().map(|b| b.id()));
            }
        })
        .unwrap();
        assert_eq!(blocks, []);
        // Nor is anything written.
        disk.fail_after(Some(0));
        sync(&mut b, &broker);
        disk.fail_after(None);
    }
}

/// A member with an edit that counted, one that it gave up and one that was lost, and the
/// admin.
fn member_with_lost_edits() -> (World, SharedBroker, Disk, Client<MemoryStore>, Vec<Access>) {
    let mut world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.client(0);
    let mut access = vec![world.publisher(0, 1)];
    let mut b = open(&world, &disk, &access, false);
    for (i, policy) in [(1, FORWARD), (2, REKEYED)] {
        insert(&mut a, i, i);
        insert(&mut b, 10 * i, i);
        sync(&mut b, &broker);
        sync(&mut a, &broker);
        insert(&mut b, 20 * i, i);
        let keys = world.add_epoch(i);
        world.begin(&mut a, keys, &[0, 1], policy).unwrap();
        sync(&mut a, &broker);
        access.push(world.publisher(keys, 1));
        b.import(access.last().unwrap()).unwrap();
        sync(&mut b, &broker);
        assert_eq!(b.lost_writes().unwrap().len(), 1);
        if i == 1 {
            b.discard_lost().unwrap();
        }
    }
    insert(&mut a, 3, 3);
    sync(&mut a, &broker);
    sync(&mut b, &broker);
    (world, broker, disk, a, access)
}

#[test]
fn pruning_that_is_interrupted_goes_on_when_the_store_is_opened_again() {
    let (world, broker, disk, mut a, access) = member_with_lost_edits();
    let before = state(&open(&world, &disk, &access, false));
    assert_eq!(before.2.len(), 1);
    let records = of_others(&disk);
    let (mut writes, mut done) = (0, false);
    let mut failures = 0;
    while !done {
        for through in [false, true] {
            let disk = disk.copy();
            disk.writes_through.set(through);
            let mut b = open(&world, &disk, &access, true);
            disk.fail_after(Some(writes));
            done = match b.sync(&mut connect(&broker), NOW) {
                Ok(_) => true,
                Err(Error::StoreIo(_)) => false,
                Err(e) => panic!("{e}"),
            };
            failures += usize::from(!done);
            disk.fail_after(None);
            // Nobody knows what is on the disk now, so it has to be read again.
            assert_eq!(b.sync(&mut connect(&broker), NOW).is_ok(), done);
            drop(b);
            let b = open(&world, &disk, &access, true);
            assert_eq!(state(&b), before, "after {writes} writes");
            if b.pruned_to().is_some() {
                assert_eq!(of_others(&disk), 3, "after {writes} writes");
            } else {
                assert_eq!(of_others(&disk), records);
            }
            let mut b = b;
            sync(&mut b, &broker);
            assert_eq!((state(&b), of_others(&disk)), (before.clone(), 3));
            assert!(b.pruned_to().is_some());
        }
        writes += 1;
    }
    // The transition, the base, and two edits of the other member.
    assert!(failures >= 8, "{failures}");

    // The lost edit can still be made again.
    let mut b = open(&world, &disk, &access, true);
    sync(&mut b, &broker);
    assert_eq!(b.reissue_lost().unwrap().len(), 1);
    sync(&mut b, &broker);
    sync(&mut a, &broker);
    assert_eq!(rows(&a), rows(&b));
    assert_eq!(rows(&a).len(), before.1.len() + 1);
}

#[test]
fn a_power_cut_while_history_is_dropped_loses_nothing() {
    let mut world = World::new(2);
    let (broker, disks) = (broker(), [Disk::default(), Disk::default()]);
    let mut access = [
        vec![world.publisher(0, 0), world.administration(0)],
        vec![world.publisher(0, 1)],
    ];
    let clients = [0, 1].map(|i| open(&world, &disks[i], &access[i], false));
    let [mut admin, mut member] = clients;
    let mut first = None;
    for epoch in 1..=2 {
        insert(&mut admin, epoch, 0);
        insert(&mut member, 10 * epoch, 0);
        sync(&mut member, &broker);
        sync(&mut admin, &broker);
        insert(&mut member, 20 * epoch, 0);
        let keys = world.add_epoch(epoch);
        let id = world.begin(&mut admin, keys, &[0, 1], REKEYED).unwrap();
        first.get_or_insert(id);
        for (i, access) in access.iter_mut().enumerate() {
            access.push(world.publisher(keys, i));
        }
        admin.import(access[0].last().unwrap()).unwrap();
        member.import(access[1].last().unwrap()).unwrap();
        sync(&mut admin, &broker);
        sync(&mut member, &broker);
        if epoch == 1 {
            // Both start with the first snapshot when they get to the second.
            for (i, disk) in disks.iter().enumerate() {
                sync(&mut open(&world, disk, &access[i], true), &broker);
            }
            [admin, member] = [0, 1].map(|i| open(&world, &disks[i], &access[i], false));
        }
    }
    let first: String = first
        .unwrap()
        .0
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let transition = |disk: &Disk| {
        let names = disk.names();
        let name = names.iter().find(|name| name.ends_with(&first)).unwrap();
        disk.read(name).unwrap().len()
    };
    for (client, (disk, access)) in [admin, member].iter().zip(disks.iter().zip(&access)) {
        let (before, mut writes, mut done) = (state(client), 0, false);
        while !done {
            let disk = disk.copy();
            let mut c = open(&world, &disk, access, true);
            disk.fail_after(Some(writes));
            done = c.sync(&mut connect(&broker), NOW).is_ok();
            disk.fail_after(None);
            drop(c);
            disk.power_cut();
            let mut c = open(&world, &disk, access, true);
            assert_eq!(state(&c), before, "after {writes} writes");
            sync(&mut c, &broker);
            assert!(c.pruned_to().is_some());
            assert_eq!(state(&c), before, "after {writes} writes");
            writes += 1;
        }
        assert!(writes > 4, "{writes}");
        let pruned = disk.copy();
        sync(&mut open(&world, &pruned, access, true), &broker);
        // Its snapshot is gone.
        assert!(transition(&pruned) < transition(disk));
    }
}

#[test]
fn what_cannot_be_read_now_is_not_dropped() {
    let (mut world, broker, disk) = (World::new(2), broker(), Disk::default());
    let mut a = world.client(0);
    let mut access = vec![world.publisher(0, 1)];
    for epoch in 1..=2 {
        insert(&mut a, epoch, 0);
        sync(&mut a, &broker);
        let keys = world.add_epoch(epoch);
        world.begin(&mut a, keys, &[0, 1], REKEYED).unwrap();
        access.push(world.publisher(keys, 1));
    }
    sync(&mut a, &broker);
    let mut b = open(&world, &disk, &access, true);
    sync(&mut b, &broker);
    assert!(b.pruned_to().is_some());
    let (before, names) = (state(&b), disk.names());
    drop(b);
    // The first transition is unread.
    drop(open(&world, &disk, &access[2..], true));
    assert_eq!(disk.names(), names);
    assert_eq!(state(&open(&world, &disk, &access, true)), before);
}

/// Of two copies of a store, one drops its history. They agree on everything else, whatever
/// happened before and happens after.
#[test]
fn a_copy_without_the_history_agrees_with_one_that_has_it() {
    let (mut pruned, mut moved, mut stuck, mut lost) = (0, 0, 0, 0);
    let number = |name, or| std::env::var(name).map_or(or, |n| n.parse().unwrap());
    for seed in number("FROM", 0)..number("SEEDS", 6) {
        let mut rng = Rng::new(seed);
        let mut world = World::new(3);
        // Either two devices of the admin go separate ways, or the store is restored from an
        // old copy at times.
        let rivals = seed % 2 == 0;
        let brokers = [broker(), broker()];
        let mut admins = [world.client(0), world.client(0)];
        let mut access = vec![world.publisher(0, 1)];
        let disk = Disk::default();
        let mut copies = vec![(open(&world, &disk, &access, false), disk)];
        let mut old = copies[0].1.copy();
        for step in 0..70 {
            if step == 40 {
                let disk = copies[0].1.copy();
                copies.push((open(&world, &disk, &access, true), disk));
            }
            let what = format!("seed {seed}, step {step}");
            // The other device is heard of late.
            let share = [10, 70][usize::from(step >= 40)];
            let at = usize::from(rivals && rng.percent(share));
            match rng.below(12) {
                0..=2 if step < 40 => {
                    let b = &mut copies[0].0;
                    let edit = b.edit([quad(step, step)], [quad(rng.below(step + 1), 0)]);
                    assert!(matches!(edit, Ok(_) | Err(Error::EpochClosed)), "{what}");
                }
                3 if step < 40 => {
                    let b = &mut copies[0].0;
                    if rng.percent(50) {
                        b.discard_lost().unwrap();
                    } else if let Err(e) = b.reissue_lost() {
                        assert!(matches!(e, Error::EpochClosed), "{what}: {e}");
                    }
                }
                4 if step < 40 && !rivals => {
                    let copy = copies[0].1.copy();
                    copies[0] = (open(&world, &old, &access, false), old);
                    old = copy;
                }
                5..=7 => {
                    let gone = rng.below(step + 1);
                    let edit = [quad(step, 0)];
                    admins[at].edit(edit, [quad(gone, gone)]).unwrap();
                    sync(&mut admins[at], &brokers[at]);
                }
                8 => {
                    sync(&mut admins[at], &brokers[at]);
                    let epoch = admins[at].frontier().unwrap().epoch.0 + 1;
                    let keys = world.add_epoch(epoch);
                    let policy = [FORWARD, REKEYED, REKEYED][rng.below(3) as usize];
                    world.begin(&mut admins[at], keys, &[0, 1], policy).unwrap();
                    sync(&mut admins[at], &brokers[at]);
                    access.push(world.publisher(keys, 1));
                    for (copy, _) in &mut copies {
                        copy.import(access.last().unwrap()).unwrap();
                    }
                }
                _ => {
                    for (copy, _) in &mut copies {
                        sync(copy, &brokers[at]);
                    }
                }
            }
            if step < 40 {
                continue;
            }
            for (copy, _) in &mut copies {
                for broker in &brokers {
                    sync(copy, broker);
                }
            }
            let [(full, _), (short, disk)] = &copies[..] else {
                unreachable!()
            };
            pruned += usize::from(short.pruned_to().is_some());
            moved += usize::from(short.started_from().is_some());
            lost += full.lost_writes().unwrap().len();
            if short.gaps().epoch_closed {
                // The winner has no snapshot, and nothing after it has one yet.
                assert!(
                    short.pruned_to().or(short.started_from()).is_some(),
                    "{what}"
                );
                stuck += 1;
                continue;
            }
            let again = open(&world, disk, &access, true);
            assert_eq!(short.snapshots(), again.snapshots(), "{what}");
            for short in [short, &again] {
                assert_eq!(state(short), state(full), "{what}");
                if short.started_from().is_none() {
                    assert_eq!(short.snapshots(), full.snapshots(), "{what}");
                }
                let (gaps, all) = (short.gaps(), full.gaps());
                assert!(gaps.missing.is_empty() && all.missing.is_empty(), "{what}");
                // Of what was dropped, nothing is reported any more.
                assert!(gaps.skipped.is_subset(&all.skipped), "{what}");
            }
        }
        let made_again = copies.iter_mut().map(|(copy, _)| {
            let again = copy.reissue_lost().map(|ids| ids.len()).ok();
            again.map(|n| (n, rows(copy)))
        });
        let made_again: Vec<_> = made_again.collect();
        if copies.iter().all(|(copy, _)| !copy.gaps().epoch_closed) {
            assert_eq!(made_again[0], made_again[1], "seed {seed}");
        }
    }
    // How often the rival wins is up to chance.
    eprintln!("{pruned} pruned, {moved} moved, {stuck} stuck, {lost} lost");
    assert!(pruned > 0 && lost > 0);
}

/// Two devices of the admin begin epoch 1, and the side without a snapshot wins. What the
/// winning side writes next may be gone from the broker.
#[test]
fn a_client_on_the_side_that_lost_starts_from_the_next_snapshot() {
    let mut won = 0;
    while won < 4 {
        let (joins, hides) = (won % 2 == 0, won < 2);
        let mut world = World::new(2);
        let (broker, disk) = (broker(), Disk::default());
        let [mut a, mut twin] = [0, 0].map(|member| world.client(member));
        let mut access = vec![world.publisher(0, 1)];
        let mut b = open(&world, &disk, &access, true);
        insert(&mut a, 1, 1);
        insert(&mut b, 2, 2);
        for _ in 0..2 {
            for client in [&mut a, &mut twin] {
                sync(client, &broker);
            }
            sync(&mut b, &broker);
        }
        let keys = [1, 1, 2, 3].map(|epoch| world.add_epoch(epoch));
        let lost = world.begin(&mut a, keys[0], &[0, 1], REKEYED).unwrap();
        insert(&mut a, 3, 3);
        sync(&mut a, &broker);
        let mut branch = world.branch();
        if joins {
            // This one starts from the snapshot, and has nothing to drop.
            branch.first = None;
            access.clear();
            disk.clone()
                .names()
                .iter()
                .for_each(|name| disk.clone().remove(name).unwrap());
        }
        let open = |access: &[Access]| {
            let settings = Settings {
                prune: true,
                ..Settings::default()
            };
            Client::open(disk.clone(), branch.clone(), access, settings).unwrap()
        };
        access.push(world.publisher(keys[0], 1));
        let mut b = open(&access);
        sync(&mut b, &broker);
        assert_eq!(b.pruned_to(), (!joins).then_some(lost));
        assert_eq!(b.started_from(), joins.then_some(lost));
        insert(&mut b, 4, 4);
        sync(&mut b, &broker);
        assert_eq!(rows(&b).len(), 4);

        world.begin(&mut twin, keys[1], &[0, 1], FORWARD).unwrap();
        let hidden = insert(&mut twin, 5, 5);
        sync(&mut twin, &broker);
        access.push(world.publisher(keys[1], 1));
        b.import(&access[access.len() - 1]).unwrap();
        sync(&mut b, &broker);
        if !b.gaps().epoch_closed {
            continue; // It lost.
        }
        won += 1;
        // Nobody can tell what the state is there.
        for mut b in [b, open(&access)] {
            assert_eq!(rows(&b).len(), 4);
            assert_eq!(b.pruned_to().or(b.started_from()), Some(lost));
            assert!(matches!(b.edit([quad(6, 6)], []), Err(Error::EpochClosed)));
        }
        let mut b = open(&access);

        world.begin(&mut twin, keys[2], &[0, 1], FORWARD).unwrap();
        let hidden = [hidden, insert(&mut twin, 7, 7)];
        sync(&mut twin, &broker);
        let next = world.begin(&mut twin, keys[3], &[0, 1], REKEYED).unwrap();
        insert(&mut twin, 8, 8);
        sync(&mut twin, &broker);
        for keys in &keys[2..] {
            access.push(world.publisher(*keys, 1));
            b.import(&access[access.len() - 1]).unwrap();
        }
        sync_with(&mut b, &broker, |response| {
            if hides {
                hidden.iter().for_each(|id| hide(*id)(response));
            }
        })
        .unwrap();
        for b in [b, open(&access)] {
            assert_eq!((b.pruned_to(), b.started_from()), (None, Some(next)));
            // None of those that it compared before is in this history.
            assert!(b.snapshots().is_empty(), "{:?}", b.snapshots());
            assert!(!disk
                .names()
                .iter()
                .any(|name| name.starts_with("compared-")));
            assert_eq!(rows(&b), rows(&twin));
            assert_eq!(b.frontier(), twin.frontier());
            assert!(b.gaps().is_empty(), "{:?}", b.gaps());
            assert!(b.conflicting_transitions().contains(&lost));
            let edits = b.lost_writes().unwrap();
            assert_eq!(edits.len(), 1, "{edits:?}");
        }
        // It goes on as any other member.
        let mut b = open(&access);
        b.reissue_lost().unwrap();
        sync(&mut b, &broker);
        sync(&mut twin, &broker);
        assert_eq!(rows(&twin), expected_rows(&world, &[1, 2, 4, 5, 7, 8]));
        let keys = world.add_epoch(4);
        let last = world.begin(&mut twin, keys, &[0, 1], REKEYED).unwrap();
        sync(&mut twin, &broker);
        b.import(&world.publisher(keys, 1)).unwrap();
        sync(&mut b, &broker);
        assert_eq!((b.pruned_to(), b.started_from()), (Some(last), Some(next)));
        assert_eq!(rows(&b), rows(&twin));
    }
}

#[test]
fn history_is_kept_as_long_as_something_can_change_it() {
    let mut world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.client(0);
    let mut b = open(&world, &disk, &[world.publisher(0, 1)], true);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    // There is nothing to start from in an epoch without a snapshot.
    let keys = [world.add_epoch(1), world.add_epoch(2), world.add_epoch(3)];
    world.begin(&mut a, keys[0], &[0, 1], FORWARD).unwrap();
    sync(&mut a, &broker);
    b.import(&world.publisher(keys[0], 1)).unwrap();
    sync(&mut b, &broker);
    assert_eq!(b.pruned_to(), None);
    // The next one has one, but somebody has begun another epoch.
    let start = world.begin(&mut a, keys[1], &[0, 1], REKEYED).unwrap();
    sync(&mut a, &broker);
    for keys in &keys[1..] {
        b.import(&world.publisher(*keys, 1)).unwrap();
    }
    sync(&mut b, &broker);
    assert_eq!(b.snapshots()[&start], SnapshotCheck::Same);
    assert_eq!(b.pruned_to(), None);
    world.begin(&mut a, keys[2], &[0, 1], FORWARD).unwrap();
    insert(&mut a, 2, 2);
    sync(&mut a, &broker);
    sync(&mut b, &broker);
    assert_eq!(b.pruned_to(), Some(start));
    assert_eq!(rows(&b), rows(&a));
}

/// An admin whose two devices began the same epoch, both with a snapshot of their own.
#[test]
fn the_snapshot_of_a_transition_that_lost_replaces_nothing() {
    let (mut won, mut lost) = (0, 0);
    while won < 6 || lost < 6 {
        let mut world = World::new(1);
        let broker = broker();
        let disks = [Disk::default(), Disk::default()];
        let mut access = vec![world.publisher(0, 0), world.administration(0)];
        let mut devices = disks
            .each_ref()
            .map(|disk| open(&world, disk, &access, false));
        insert(&mut devices[0], 1, 1);
        sync(&mut devices[0], &broker);
        sync(&mut devices[1], &broker);
        let mut begun = Vec::new();
        for device in &mut devices {
            let keys = world.add_epoch(1);
            begun.push(world.begin(device, keys, &[0], REKEYED).unwrap());
            access.push(world.publisher(keys, 0));
        }
        let mut losers = BTreeSet::new();
        for (device, disk) in devices.into_iter().zip(&disks) {
            drop(device);
            let mut device = open(&world, disk, &access, false);
            sync(&mut device, &broker);
            losers = device.conflicting_transitions();
        }
        let winner = begun.iter().find(|id| !losers.contains(id));
        for (i, disk) in disks.iter().enumerate() {
            let mut device = open(&world, disk, &access, true);
            sync(&mut device, &broker);
            assert_eq!(device.pruned_to().as_ref(), winner);
            assert_eq!(rows(&device).len(), 1);
            if winner == Some(&begun[i]) {
                won += 1;
            } else {
                lost += 1;
            }
        }
    }
}

#[test]
fn a_store_without_its_start_is_not_opened() {
    let (mut world, broker, disk, mut a, access) = member_with_lost_edits();
    let mut b = open(&world, &disk, &access, true);
    sync(&mut b, &broker);
    let start = b.pruned_to().unwrap();
    drop(b);
    let hex: String = start.0.iter().map(|b| format!("{b:02x}")).collect();
    let settings = Settings::default();
    for name in ["base", &format!("commit-{hex}")] {
        for damage in [None, Some(&b"x"[..])] {
            if (name, damage) == ("base", None) {
                continue; // Then it is a store that lacks the history.
            }
            let mut disk = disk.copy();
            match damage {
                Some(bytes) => disk.write(name, bytes, true).unwrap(),
                None => disk.remove(name).unwrap(),
            }
            let opened = Client::open(disk, world.branch(), &access, settings);
            assert!(matches!(opened, Err(Error::Store(_))), "{name}");
        }
    }

    // Without access to the epoch, it waits for that, even if it could start from a later one.
    let keys = world.add_epoch(3);
    world.begin(&mut a, keys, &[0, 1], REKEYED).unwrap();
    sync(&mut a, &broker);
    let mut b = open(&world, &disk, &access[..2], true);
    for later in [None, Some(world.publisher(keys, 1))] {
        later.iter().for_each(|access| b.import(access).unwrap());
        assert!(b.gaps().epoch_closed);
        assert!(b.query("ASK {}", &unlimited()).is_err());
        sync(&mut b, &broker);
        assert!(b.frontier().is_none());
    }
    b.import(&access[2]).unwrap();
    sync(&mut b, &broker);
    assert_eq!((b.frontier(), rows(&b)), (a.frontier(), rows(&a)));
    assert_eq!(b.started_from(), None);
}

/// A commit whose parent the broker held back when the history went.
#[test]
fn what_waits_for_a_parent_goes_on_waiting() {
    let mut world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.client(0);
    let mut b = open(&world, &disk, &[world.publisher(0, 1)], true);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    sync(&mut b, &broker);
    let keys = world.add_epoch(1);
    let start = world.begin(&mut a, keys, &[0, 1], REKEYED).unwrap();
    let hidden = insert(&mut a, 2, 2);
    insert(&mut a, 3, 3);
    sync(&mut a, &broker);
    b.import(&world.publisher(keys, 1)).unwrap();
    sync_with(&mut b, &broker, hide(hidden)).unwrap();
    assert_eq!(b.pruned_to(), Some(start));
    assert_eq!(b.gaps().missing, [hidden].into());
    assert_eq!(rows(&b).len(), 1);
    sync(&mut b, &broker);
    assert_eq!(state(&b), state(&a));
}

/// Four epochs that this member followed lose to one that another device of the admin began.
#[test]
fn a_long_line_that_lost_is_not_asked_for_again() {
    loop {
        let mut world = World::new(2);
        let (main, side, disk) = (broker(), broker(), Disk::default());
        let [mut a, mut twin] = [0, 0].map(|member| world.client(member));
        let mut access = vec![world.publisher(0, 1)];
        let mut b = open(&world, &disk, &access, true);
        for epoch in 1..=4 {
            insert(&mut a, epoch, epoch);
            sync(&mut a, &main);
            sync(&mut b, &main);
            let keys = world.add_epoch(epoch);
            let start = world.begin(&mut a, keys, &[0, 1], REKEYED).unwrap();
            sync(&mut a, &main);
            access.push(world.publisher(keys, 1));
            b.import(&access[access.len() - 1]).unwrap();
            sync(&mut b, &main);
            assert_eq!(b.pruned_to(), Some(start));
        }
        insert(&mut a, 5, 5);
        sync(&mut a, &main);
        sync(&mut b, &main);
        assert_eq!(rows(&b), rows(&a));
        let mut starts = Vec::new();
        for epoch in 1..=2 {
            let keys = world.add_epoch(epoch);
            starts.push(world.begin(&mut twin, keys, &[0, 1], REKEYED).unwrap());
            insert(&mut twin, 10 * epoch, epoch);
            sync(&mut twin, &side);
            access.push(world.publisher(keys, 1));
            b.import(&access[access.len() - 1]).unwrap();
            sync(&mut b, &side);
        }
        if b.started_from() != Some(starts[0]) {
            continue; // The first one won.
        }
        assert_eq!(b.pruned_to(), Some(starts[1]));
        for mut b in [b, open(&world, &disk, &access, true)] {
            assert_eq!((b.frontier(), rows(&b)), (twin.frontier(), rows(&twin)));
            assert!(b.gaps().is_empty(), "{:?}", b.gaps());
            sync(&mut b, &main);
            assert!(b.gaps().is_empty(), "{:?}", b.gaps());
        }
        // The first device has not heard of the other one yet.
        for epoch in 5..=6 {
            insert(&mut a, 6, epoch);
            sync(&mut a, &main);
            let keys = world.add_epoch(epoch);
            world.begin(&mut a, keys, &[0, 1], REKEYED).unwrap();
            sync(&mut a, &main);
            access.push(world.publisher(keys, 1));
        }
        let mut b = open(&world, &disk, &access, true);
        sync(&mut b, &main);
        for b in [b, open(&world, &disk, &access, true)] {
            assert_eq!((b.frontier(), rows(&b)), (twin.frontier(), rows(&twin)));
            assert!(b.gaps().is_empty(), "{:?}", b.gaps());
        }
        return;
    }
}

/// Two copies of a store gave one dot to two quads. The commit that gave this away did not
/// count, and is gone with the history.
#[test]
fn it_is_remembered_that_another_store_used_the_same_id() {
    let mut world = World::new(2);
    let (main, side, disk) = (broker(), broker(), Disk::default());
    let mut access = vec![world.publisher(0, 1)];
    drop(open(&world, &disk, &access, false));
    let mut original = open(&world, &disk.copy(), &access, false);
    insert(&mut original, 5, 5);
    sync(&mut original, &side);
    let mut b = open(&world, &disk, &access, true);
    insert(&mut b, 1, 1);
    sync(&mut b, &side);

    let (mut a, keys) = (world.client(0), world.add_epoch(1));
    world.begin(&mut a, keys, &[0, 1], REKEYED).unwrap();
    sync(&mut a, &main);
    access.push(world.publisher(keys, 1));
    for member in [&mut original, &mut b] {
        member.import(&access[1]).unwrap();
        sync(member, &main);
    }
    assert!(b.pruned_to().is_some() && rows(&b).is_empty());
    assert_eq!(of_others(&disk), 1);
    drop(b);
    let mut b = open(&world, &disk, &access, true);
    // Neither knows what the other one does.
    assert_eq!(original.reissue_lost().unwrap().len(), 1);
    assert_eq!(b.reissue_lost().unwrap().len(), 1);
    sync(&mut original, &main);
    sync(&mut b, &main);
    sync(&mut original, &main);
    sync(&mut a, &main);
    for member in [rows(&original), rows(&b), rows(&a)] {
        assert_eq!(member, expected_rows(&world, &[1, 5]));
    }
    assert!(a.skipped().is_empty());
}
