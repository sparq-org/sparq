//! A client that is opened again is where it was, whatever it had received before.

mod common;

use common::*;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::CommitId;
use sparq_e2ee_ng::repo::{FrontierLabel, RepoLimits};
use sparq_e2ee_sync::{Access, Branch, Client, Error, LostWrite, Settings, Store};
use std::collections::BTreeSet;

const FORWARD: HistoryPolicy = HistoryPolicy::ForwardOnly;

/// Everything about a client that its store decides.
type State = (
    Option<FrontierLabel>,
    Vec<String>,
    Vec<LostWrite>,
    BTreeSet<CommitId>,
);

fn state<S: Store>(client: &Client<S>) -> State {
    let rows = client.frontier().map_or(Vec::new(), |_| rows(client));
    (
        client.frontier().cloned(),
        rows,
        client.lost_writes().unwrap(),
        client.conflicting_transitions(),
    )
}

/// One device adds edits before it begins the epoch that another one began, too.
#[test]
fn a_client_follows_the_winning_epoch_after_a_restart() {
    let mut twin_won = 0;
    while twin_won < 3 {
        let mut world = World::new(2);
        let (one, other, disk) = (broker(), broker(), Disk::default());
        let (mut a, mut twin) = (world.client(0), world.client(0));
        insert(&mut a, 1, 1);
        sync(&mut a, &one);
        sync(&mut twin, &one);
        let keys = [world.add_epoch(1), world.add_epoch(1)];
        world.begin(&mut a, keys[0], &[0, 1], FORWARD).unwrap();
        sync(&mut a, &one);
        for i in 2..6 {
            insert(&mut twin, i, i);
        }
        sync(&mut twin, &other);
        world.begin(&mut twin, keys[1], &[0, 1], FORWARD).unwrap();
        insert(&mut twin, 6, 6);
        sync(&mut twin, &other);

        let access = [0, keys[0], keys[1]].map(|keys| world.publisher(keys, 1));
        let open =
            || Client::open(disk.clone(), world.branch(), &access, Settings::default()).unwrap();
        let mut b = open();
        for broker in [&other, &one] {
            assert!(sync(&mut b, broker).complete);
        }
        twin_won += u32::from(rows(&b).len() == 6);
        let before = state(&b);
        drop(b);
        let b = open();
        assert_eq!(state(&b), before);
        assert!(b.gaps().is_empty(), "{:?}", b.gaps());
    }
}

#[test]
fn a_client_with_lost_edits_follows_two_epochs_after_a_restart() {
    let mut world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.client(0);
    let mut b = world.open(disk.clone(), 1);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    sync(&mut b, &broker);
    for i in 0..10 {
        insert(&mut b, 100 + i, 1);
    }
    for epoch in [1, 2] {
        let keys = world.add_epoch(epoch);
        world.begin(&mut a, keys, &[0, 1], FORWARD).unwrap();
        for i in 0..3 {
            insert(&mut a, 10 * epoch + i, i);
        }
        sync(&mut a, &broker);
        b.import(&world.publisher(keys, 1)).unwrap();
    }
    assert!(sync(&mut b, &broker).gaps.is_empty());
    let before = state(&b);
    assert_eq!(before.2.len(), 10);
    drop(b);
    let access = [0, 1, 2].map(|keys| world.publisher(keys, 1));
    let b = Client::open(disk, world.branch(), &access, Settings::default()).unwrap();
    assert_eq!(state(&b), before);
    assert!(b.gaps().is_empty(), "{:?}", b.gaps());
}

/// The transition that a new member starts from can be stored already, without its snapshot.
#[test]
fn a_new_member_stores_the_snapshot_it_starts_from() {
    let mut checked = 0;
    while checked < 3 {
        let mut world = World::new(3);
        let (one, other, disk) = (broker(), broker(), Disk::default());
        let (mut a, mut twin) = (world.client(0), world.client(0));
        insert(&mut a, 1, 1);
        sync(&mut a, &one);
        sync(&mut twin, &one);
        let keys = [world.add_epoch(1), world.add_epoch(1)];
        let rekeyed = HistoryPolicy::HistoryRekeyed;
        let first = world.begin(&mut a, keys[0], &[0, 2], rekeyed).unwrap();
        world.begin(&mut twin, keys[1], &[0, 2], rekeyed).unwrap();
        sync(&mut a, &one);
        sync(&mut twin, &other);

        let access = keys.map(|keys| world.publisher(keys, 2));
        let branch = Branch {
            first: None,
            ..world.branch()
        };
        let open = |disk: &Disk| {
            let settings = Settings::default();
            Client::open(disk.clone(), branch.clone(), &access, settings).unwrap()
        };
        let mut b = open(&disk);
        sync(&mut b, &one);
        sync(&mut b, &other);
        if b.frontier() != a.frontier() {
            continue; // The other one won, so both snapshots were fetched.
        }
        drop(b);
        let hex: String = first
            .as_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let name = disk.names().into_iter().find(|n| n.ends_with(&hex));
        disk.clone().write(&name.unwrap(), b"", true).unwrap();
        // `other` has got the first one from this member.
        let third = broker();
        sync(&mut twin, &third);
        let mut b = open(&disk);
        sync(&mut b, &third);
        assert_eq!(b.frontier(), twin.frontier());
        assert_eq!(state(&open(&disk)), state(&b));
        checked += 1;
    }
}

/// A client and what it takes to open it.
struct Peer {
    disk: Disk,
    client: Client<Disk>,
    member: usize,
    branch: Branch,
    /// Keys it was given so far.
    keys: BTreeSet<usize>,
    settings: Settings,
}

impl Peer {
    fn new(world: &World, member: usize, joins: bool, settings: Settings) -> Self {
        let (disk, mut branch) = (Disk::default(), world.branch());
        let keys = if joins { vec![] } else { vec![0] };
        if joins {
            branch.first = None;
        }
        let keys = keys.into_iter().collect();
        let access = Self::access(world, member, &keys);
        let client = Client::open(disk.clone(), branch.clone(), &access, settings).unwrap();
        Peer {
            disk,
            client,
            member,
            branch,
            keys,
            settings,
        }
    }

    fn access(world: &World, member: usize, keys: &BTreeSet<usize>) -> Vec<Access> {
        let access = keys.iter().map(|keys| world.publisher(*keys, member));
        let admin = (member == 0).then(|| world.administration(0));
        access.chain(admin).collect()
    }

    fn open(&self, world: &World, disk: Disk) -> Client<Disk> {
        let access = Self::access(world, self.member, &self.keys);
        Client::open(disk, self.branch.clone(), &access, self.settings).unwrap()
    }

    fn import(&mut self, world: &World, keys: usize) {
        if self.keys.insert(keys) {
            self.client
                .import(&world.publisher(keys, self.member))
                .unwrap();
        }
    }
}

/// Two devices of the admin, two members and one who joins later, on two brokers that
/// do not talk to each other and hide things at times. Read secrets come late.
fn random_schedule(seed: u64) {
    let mut rng = Rng::new(seed);
    let mut world = World::new(4);
    let brokers = [broker(), broker()];
    let small = Settings {
        repo: RepoLimits {
            max_quarantined: 2,
            ..RepoLimits::default()
        },
        ..Settings::default()
    };
    let mut peers: Vec<Peer> = [(0, false), (0, false), (1, false), (2, false), (3, true)]
        .into_iter()
        .map(|(member, joins)| {
            let settings = [small, Settings::default()][rng.below(2) as usize];
            Peer::new(&world, member, joins, settings)
        })
        .collect();
    // Their transitions, too. Access is given once somebody can fetch them.
    let mut epochs = vec![(0, CommitId([0; 32]))];
    let mut published = BTreeSet::from([epochs[0].1]);
    let mut commits = Vec::new();
    for step in 0..60 {
        let at = rng.below(peers.len() as u64) as usize;
        let peer = &mut peers[at];
        match rng.below(10) {
            0..=3 => {
                let old = rng.below(step + 1);
                match peer.client.edit([quad(step, step)], [quad(old, old)]) {
                    Ok(id) => commits.extend(id),
                    Err(Error::EpochClosed | Error::NotReady) => {}
                    Err(e) => panic!("seed {seed}, step {step}: {e}"),
                }
            }
            4..=6 => {
                let broker = &brokers[rng.below(2) as usize];
                let hidden = (!commits.is_empty() && rng.percent(50))
                    .then(|| commits[rng.below(commits.len() as u64) as usize]);
                let hidden = hidden.unwrap_or(CommitId([0; 32]));
                let report = sync_with(&mut peer.client, broker, hide(hidden));
                published.extend(report.unwrap().published);
            }
            7 if peer.member == 0 && epochs.len() < 6 => {
                let epoch = peer.client.frontier().unwrap().epoch.0 + 1;
                let keys = world.add_epoch(epoch);
                let policy = HistoryPolicy::HistoryRekeyed;
                match world.begin(&mut peer.client, keys, &[0, 1, 2, 3], policy) {
                    Ok(id) => {
                        peer.keys.insert(keys);
                        commits.push(id);
                        epochs.push((epoch, id));
                    }
                    Err(Error::Unpublished | Error::EpochClosed | Error::Protocol(_)) => {
                        world.drop_last_epoch();
                    }
                    Err(e) => panic!("seed {seed}, step {step}: {e}"),
                }
            }
            _ => {
                let keys = rng.below(epochs.len() as u64) as usize;
                if keys > 0 && published.contains(&epochs[keys].1) {
                    peer.import(&world, keys);
                }
            }
        }
        let again = peer.open(&world, peer.disk.copy());
        let what = format!("seed {seed}, step {step}, peer {at}");
        assert_eq!(state(&again), state(&peer.client), "{what}");
        if rng.percent(10) {
            peer.client = peer.open(&world, peer.disk.clone());
        }
    }

    // In the end all have all secrets, and lose some records that a broker has.
    for round in 0..5 {
        for peer in &mut peers {
            for (keys, (_, id)) in epochs.iter().enumerate().skip(1) {
                if published.contains(id) {
                    peer.import(&world, keys);
                }
            }
            if round == 0 {
                for name in peer.disk.names() {
                    if name.starts_with("commit-") && rng.percent(20) {
                        peer.disk.clone().write(&name, b"", true).unwrap();
                    }
                }
                peer.client = peer.open(&world, peer.disk.clone());
            }
            for broker in &brokers {
                published.extend(sync(&mut peer.client, broker).published);
            }
        }
    }
    let end = |peer: &Peer| (state(&peer.client).0, state(&peer.client).1);
    let first = end(&peers[0]);
    for (at, peer) in peers.iter().enumerate() {
        if peer.keys.is_empty() && peer.branch.first.is_none() {
            continue; // There is no snapshot to start from.
        }
        let gaps = peer.client.gaps();
        assert_eq!(end(peer), first, "seed {seed}, peer {at}, {gaps:?}");
        assert!(gaps.is_empty(), "seed {seed}, peer {at}: {gaps:?}");
        let again = peer.open(&world, peer.disk.copy());
        assert_eq!(state(&again), state(&peer.client), "seed {seed}, peer {at}");
        assert!(again.gaps().is_empty(), "seed {seed}, peer {at}");
    }
}

#[test]
fn a_client_that_is_opened_again_is_where_it_was() {
    // Seed 25 is one that needs most of what a client does about commits out of order.
    let number = |name, or| std::env::var(name).map_or(or, |n| n.parse().unwrap());
    let (from, seeds) = (number("FROM", 6), number("SEEDS", 26));
    (from..seeds).for_each(random_schedule);
}
