//! A sync that does not block: the client is used, and given up on, between any two steps.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::BrokerTransport;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_sync::{
    Access, AsyncTransport, Client, Connection, ConnectionLimits, Error, MemoryStore, Settings,
    Store, SyncReport,
};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::{poll_fn, Future};
use std::io;
use std::pin::{pin, Pin};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

/// Let the caller do something else once.
async fn step() {
    let mut waited = false;
    poll_fn(|_| match std::mem::replace(&mut waited, true) {
        true => Poll::Ready(()),
        false => Poll::Pending,
    })
    .await
}

/// Waits before each frame, in both directions.
struct Slow<T>(T);

impl<T: BrokerTransport> AsyncTransport for Slow<T> {
    async fn send_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        step().await;
        self.0.send(frame)
    }

    async fn next_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        step().await;
        self.0.recv()
    }
}

/// Run a future, and call `between` with the number of each step before it goes on.
/// `None` if that returned false.
fn run<R>(future: impl Future<Output = R>, mut between: impl FnMut(usize) -> bool) -> Option<R> {
    let mut future = pin!(future);
    for n in 0.. {
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(output) => return Some(output),
            Poll::Pending => {}
        }
        if !between(n) {
            return None;
        }
    }
    None
}

type SlowConnection = Connection<Slow<Link>>;

fn connect_slowly(broker: &SharedBroker) -> SlowConnection {
    let open = Connection::open_async(Slow(link(broker)), ConnectionLimits::default());
    run(open, |_| true).unwrap().unwrap()
}

fn sync_slowly<S: Store>(
    client: &RefCell<Client<S>>,
    connection: &mut SlowConnection,
    between: impl FnMut(usize) -> bool,
) -> Option<SyncReport> {
    let sync = Client::sync_async(client, connection, NOW);
    run(sync, between).map(Result::unwrap)
}

const FORWARD: HistoryPolicy = HistoryPolicy::ForwardOnly;

/// Member 1 has an edit to publish and others to fetch. Returns member 0, too.
fn two_with_news(world: &World, broker: &SharedBroker) -> [Client<MemoryStore>; 2] {
    let (mut a, mut b) = (world.client(0), world.client(1));
    insert(&mut a, 1, 1);
    sync(&mut a, broker);
    sync(&mut b, broker);
    insert(&mut a, 2, 2);
    insert(&mut a, 3, 3);
    sync(&mut a, broker);
    insert(&mut b, 4, 4);
    [a, b]
}

/// Do something at each step of a sync in turn, and check that both members end up with
/// `subjects`. Returns how many steps there are.
fn at_each_step(subjects: &[u64], act: impl Fn(&World, &RefCell<Client<MemoryStore>>)) -> usize {
    for at in 0.. {
        let (world, broker) = (World::new(2), broker());
        let [mut a, b] = two_with_news(&world, &broker);
        let (b, mut connection) = (RefCell::new(b), connect_slowly(&broker));
        let mut acted = false;
        let report = sync_slowly(&b, &mut connection, |n| {
            if n == at {
                act(&world, &b);
                acted = true;
            }
            true
        });
        if !acted {
            return at;
        }
        let unpublished = !b.borrow().unpublished().is_empty();
        assert_eq!(report.unwrap().complete, !unpublished, "step {at}");
        let report = sync_slowly(&b, &mut connection, |_| true).unwrap();
        assert!(report.complete && report.gaps.is_empty(), "step {at}");
        assert!(sync(&mut a, &broker).complete);
        let b = b.into_inner();
        assert_eq!(rows(&b), expected_rows(&world, subjects), "step {at}");
        assert_eq!((rows(&a), a.frontier()), (rows(&b), b.frontier()));
    }
    unreachable!()
}

#[test]
fn an_edit_between_any_two_steps_is_published() {
    let steps = at_each_step(&[1, 2, 3, 4, 5], |_, b| {
        insert(&mut b.borrow_mut(), 5, 5);
    });
    assert!(steps > 10, "{steps}");
}

/// An update is evaluated on all that its commit builds on.
#[test]
fn an_update_between_two_steps_sees_what_came_with_the_sync() {
    let (world, mut fresh) = (World::new(2), 0);
    for at in 0.. {
        let broker = broker();
        let [_, b] = two_with_news(&world, &broker);
        let (b, mut connection) = (RefCell::new(b), connect_slowly(&broker));
        let mut counted = None;
        sync_slowly(&b, &mut connection, |n| {
            if n == at {
                let mut b = b.borrow_mut();
                let before = rows(&b).len();
                let count = "INSERT { <urn:count> <urn:is> ?n } WHERE { \
                             SELECT (COUNT(*) AS ?n) { ?s ?p ?o } }";
                b.update(count, &unlimited()).unwrap().unwrap();
                let seen = rows(&b).len() - 1;
                let find = format!("SELECT * {{ ?s <urn:is> {seen} }}");
                let found = b.query(&find, &unlimited()).unwrap().result;
                assert_eq!(found.rows.len(), 1, "step {at}");
                fresh += usize::from(seen > before);
                counted = Some(seen);
            }
            true
        });
        if counted.is_none() {
            assert!(fresh > 0, "commits arrive before the sync ends");
            return;
        }
    }
}

/// An answer is right for the frontier it names, and says what it lacks.
#[test]
fn a_query_between_two_steps_gives_an_earlier_state() {
    let (world, broker) = (World::new(2), broker());
    let mut a = world.client(0);
    let state = |c: &Client<MemoryStore>| (format!("{:?}", c.frontier().unwrap()), rows(c));
    let mut states = BTreeMap::from([state(&a)]);
    let b = RefCell::new(world.client(1));
    let mut connection = connect_slowly(&broker);
    let (mut behind, mut announced) = (0, 0);
    for round in 0..3 {
        for i in 0..3 {
            insert(&mut a, 3 * round + i, i);
            states.extend([state(&a)]);
        }
        sync(&mut a, &broker);
        sync_slowly(&b, &mut connection, |_| {
            let b = b.borrow();
            let (at, rows) = state(&b);
            assert_eq!(states[&at], rows);
            if b.frontier() != a.frontier() {
                let missing = b.gaps().missing;
                behind += 1;
                announced += usize::from(!missing.is_empty());
                let answer = b.query("ASK {}", &unlimited()).unwrap();
                assert_eq!(
                    (answer.gaps.missing, &answer.at),
                    (missing, b.frontier().unwrap())
                );
            }
            true
        });
        assert!(b.borrow().gaps().is_empty());
        assert_eq!(state(&b.borrow()), state(&a));
    }
    // It learns of the commits with the first page, and then lacks them until the end.
    assert!(announced >= behind / 2, "{announced} of {behind}");
}

#[test]
fn a_sync_that_is_dropped_goes_on_over_the_same_connection() {
    for at in 0.. {
        let (world, broker) = (World::new(2), broker());
        let [mut a, b] = two_with_news(&world, &broker);
        let (b, mut connection) = (RefCell::new(b), connect_slowly(&broker));
        let ended = sync_slowly(&b, &mut connection, |n| n < at).is_some();
        // The next edit builds on whatever arrived.
        insert(&mut b.borrow_mut(), 5, 5);
        // Give up again and again, one step later each time.
        for more in 0..at {
            sync_slowly(&b, &mut connection, |n| n < more);
        }
        assert!(sync_slowly(&b, &mut connection, |_| true).unwrap().complete);
        assert!(sync(&mut a, &broker).complete);
        let all = expected_rows(&world, &[1, 2, 3, 4, 5]);
        assert_eq!(
            [rows(&a), rows(&b.borrow())],
            [all.clone(), all],
            "step {at}"
        );
        assert!(b.borrow().gaps().is_empty());
        if ended {
            assert!(at > 10, "{at}");
            return;
        }
    }
}

#[test]
fn access_that_comes_between_two_steps_is_used_at_once() {
    let (mut used, mut late) = (0, 0);
    for at in 0.. {
        let (mut world, broker) = (World::new(2), broker());
        let [mut a, b] = two_with_news(&world, &broker);
        let b = RefCell::new(b);
        sync_slowly(&b, &mut connect_slowly(&broker), |_| true);
        sync(&mut a, &broker);
        let next = world.add_epoch(1);
        world.begin(&mut a, next, &[0, 1], FORWARD).unwrap();
        insert(&mut a, 5, 5);
        assert!(sync(&mut a, &broker).complete);

        let access = world.publisher(next, 1);
        let mut imported = false;
        let mut connection = connect_slowly(&broker);
        let report = sync_slowly(&b, &mut connection, |n| {
            if n == at {
                b.borrow_mut().import(&access).unwrap();
                imported = true;
            }
            true
        });
        if !imported {
            assert!(used > 0 && late > 0, "{used}, {late}");
            return;
        }
        let report = report.unwrap();
        assert_eq!(report.complete, !b.borrow().gaps().epoch_closed);
        if report.complete {
            used += 1;
        } else {
            // This sync was no longer fetching.
            late += 1;
            assert!(sync_slowly(&b, &mut connection, |_| true).unwrap().complete);
        }
        let b = b.into_inner();
        assert_eq!(
            rows(&b),
            expected_rows(&world, &[1, 2, 3, 4, 5]),
            "step {at}"
        );
        assert_eq!(b.frontier(), a.frontier());
    }
}

#[test]
fn an_epoch_can_begin_between_two_steps() {
    let mut begun = 0;
    for at in 0.. {
        let (mut world, broker) = (World::new(2), broker());
        let [a, mut b] = two_with_news(&world, &broker);
        sync(&mut b, &broker);
        let a = RefCell::new(a);
        let mut connection = connect_slowly(&broker);
        let next = world.add_epoch(1);
        let mut reached = false;
        let began = Cell::new(false);
        sync_slowly(&a, &mut connection, |n| {
            if n == at {
                reached = true;
                // This one contains a snapshot, which has to be up to date.
                let policy = HistoryPolicy::HistoryRekeyed;
                match world.begin(&mut a.borrow_mut(), next, &[0, 1], policy) {
                    Ok(_) => began.set(true),
                    Err(e) => assert!(matches!(e, Error::Unpublished), "{e}"),
                }
            }
            true
        });
        if !reached {
            assert!(begun > 5, "{begun}");
            return;
        }
        if !began.get() {
            continue;
        }
        begun += 1;
        assert!(sync_slowly(&a, &mut connection, |_| true).unwrap().complete);
        b.import(&world.publisher(next, 1)).unwrap();
        assert!(sync(&mut b, &broker).complete);
        // Its edit arrived too late if the epoch began before it was fetched.
        let lost = !b.lost_writes().unwrap().is_empty();
        b.reissue_lost().unwrap();
        assert!(sync(&mut b, &broker).complete);
        assert!(sync_slowly(&a, &mut connection, |_| true).unwrap().complete);
        let a = a.into_inner();
        assert_eq!(
            rows(&a),
            expected_rows(&world, &[1, 2, 3, 4]),
            "{at}, {lost}"
        );
        assert_eq!((rows(&a), a.frontier()), (rows(&b), b.frontier()));
    }
}

/// The history before epoch 1 is to go, and epoch 2 begins while its snapshot is fetched.
#[test]
fn an_epoch_can_begin_while_history_is_dropped() {
    let mut fetching = 0;
    for at in 0.. {
        let mut world = World::new(1);
        let (broker, disk) = (broker(), Disk::default());
        let keys = [world.add_epoch(1), world.add_epoch(2)];
        let mut a = world.client(0);
        let access = || {
            [
                world.publisher(0, 0),
                world.administration(0),
                world.publisher(keys[0], 0),
                world.publisher(keys[1], 0),
            ]
        };
        let open = |epochs: usize, prune| {
            let settings = Settings {
                prune,
                ..Settings::default()
            };
            let access = &access()[..=epochs + 1];
            Client::open(disk.clone(), world.branch(), access, settings).unwrap()
        };
        insert(&mut a, 1, 1);
        sync(&mut a, &broker);
        let policy = HistoryPolicy::HistoryRekeyed;
        let start = world.begin(&mut a, keys[0], &[0], policy).unwrap();
        sync(&mut a, &broker);
        // Another device of the admin compared the snapshot, and does not have it any more.
        sync(&mut open(1, false), &broker);

        let b = RefCell::new(open(1, true));
        let mut connection = connect_slowly(&broker);
        let mut next = None;
        sync_slowly(&b, &mut connection, |n| {
            if n == at {
                let mut b = b.borrow_mut();
                fetching += usize::from(b.pruned_to().is_none());
                next = Some(world.begin(&mut b, keys[1], &[0], policy).unwrap());
            }
            true
        });
        let Some(next) = next else {
            assert_eq!(b.borrow().pruned_to(), Some(start));
            assert!(fetching > 5, "{fetching}");
            return;
        };
        sync_slowly(&b, &mut connection, |_| true);
        assert_eq!(b.borrow().pruned_to(), Some(next), "step {at}");
        drop(b);
        for access in &access()[2..] {
            a.import(access).unwrap();
        }
        sync(&mut a, &broker);
        let mut b = open(2, true);
        sync(&mut b, &broker);
        assert_eq!(
            (rows(&b), b.frontier()),
            (rows(&a), a.frontier()),
            "step {at}"
        );
    }
}

/// Sync a client at which an edit is lost, and `act` at one step.
fn lose_an_edit(at: usize, act: impl Fn(&mut Client<MemoryStore>)) -> Option<usize> {
    let (mut world, broker) = (World::new(2), broker());
    let [mut a, b] = two_with_news(&world, &broker);
    let b = RefCell::new(b);
    let next = world.add_epoch(1);
    world.begin(&mut a, next, &[0, 1], FORWARD).unwrap();
    sync(&mut a, &broker);
    b.borrow_mut().import(&world.publisher(next, 1)).unwrap();
    let mut acted = false;
    sync_slowly(&b, &mut connect_slowly(&broker), |n| {
        if n == at {
            act(&mut b.borrow_mut());
            acted = true;
        }
        true
    });
    let lost = b.borrow().lost_writes().unwrap().len();
    acted.then_some(lost)
}

#[test]
fn lost_edits_can_be_made_again_or_given_up_between_two_steps() {
    let again = Cell::new(0);
    let reissue = |b: &mut Client<MemoryStore>| match b.reissue_lost() {
        Ok(commits) => {
            assert_eq!(commits.len(), 1);
            again.set(again.get() + 1);
        }
        Err(e) => assert!(matches!(e, Error::EpochClosed), "{e}"),
    };
    let mut left = 0;
    let steps = (0..).map_while(|at| lose_an_edit(at, reissue));
    let steps = steps.inspect(|lost| left += lost).count();
    assert_eq!(left + again.get(), steps);
    assert!(again.get() > 0 && left > 0);

    let discard = |b: &mut Client<MemoryStore>| b.discard_lost().unwrap();
    let left: usize = (0..).map_while(|at| lose_an_edit(at, discard)).sum();
    assert_eq!(steps - left, again.get());
}

/// Each knows what the other lacks, and one client asks both at the same time.
#[test]
fn two_brokers_at_the_same_time() {
    for seed in 0..40 {
        let (world, brokers) = (World::new(3), [broker(), broker()]);
        let (mut a, mut c) = (world.client(0), world.client(2));
        for i in 0..4 {
            insert(&mut a, i, i);
            insert(&mut c, 10 + i, 10 + i);
        }
        sync(&mut a, &brokers[0]);
        sync(&mut c, &brokers[1]);
        let b = RefCell::new(world.client(1));
        insert(&mut b.borrow_mut(), 20, 20);
        let mut rng = Rng::new(seed);
        for _ in 0..2 {
            let [mut one, mut two] = [&brokers[0], &brokers[1]].map(connect_slowly);
            let mut one = pin!(Client::sync_async(&b, &mut one, NOW));
            let mut two = pin!(Client::sync_async(&b, &mut two, NOW));
            let mut done = [false; 2];
            let mut context = Context::from_waker(Waker::noop());
            while done != [true; 2] {
                let next = rng.below(2) as usize;
                if done[next] {
                    continue;
                }
                let future: Pin<&mut dyn Future<Output = _>> = match next {
                    0 => one.as_mut(),
                    _ => two.as_mut(),
                };
                if let Poll::Ready(report) = future.poll(&mut context) {
                    report.unwrap();
                    done[next] = true;
                }
            }
        }
        sync(&mut a, &brokers[1]);
        sync(&mut c, &brokers[0]);
        let expected = expected_rows(&world, &[0, 1, 2, 3, 10, 11, 12, 13, 20]);
        assert_eq!(rows(&b.borrow()), expected, "seed {seed}");
        assert_eq!([rows(&a), rows(&c)], [expected.clone(), expected]);
    }
}

// ----- a store that writes later -------------------------------------------

#[derive(Default)]
struct Queue {
    /// `None` to remove a record.
    waiting: Vec<(String, Option<Vec<u8>>)>,
    failed: bool,
}

/// Reads back everything at once, and writes to the disk when somebody waits for that.
#[derive(Clone, Default)]
struct LateStore {
    memory: MemoryStore,
    queue: Rc<RefCell<Queue>>,
    disk: Disk,
}

impl LateStore {
    fn open(disk: &Disk) -> Self {
        let mut memory = MemoryStore::default();
        for name in disk.names() {
            memory
                .write(&name, &disk.read(&name).unwrap(), true)
                .unwrap();
        }
        LateStore {
            memory,
            disk: disk.clone(),
            ..LateStore::default()
        }
    }
}

impl Store for LateStore {
    fn names(&self) -> io::Result<Vec<String>> {
        self.memory.names()
    }

    fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        self.memory.read(name)
    }

    fn write(&mut self, name: &str, bytes: &[u8], durable: bool) -> io::Result<()> {
        let mut queue = self.queue.borrow_mut();
        if queue.failed {
            return Err(io::Error::other("an earlier write failed"));
        }
        queue.waiting.push((name.into(), Some(bytes.into())));
        self.memory.write(name, bytes, durable)
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        let mut queue = self.queue.borrow_mut();
        queue.waiting.push((name.into(), None));
        self.memory.remove(name)
    }

    fn persisted(&self) -> Pin<Box<dyn Future<Output = io::Result<()>>>> {
        let (queue, mut disk) = (self.queue.clone(), self.disk.clone());
        Box::pin(async move {
            loop {
                step().await;
                let mut queue = queue.borrow_mut();
                if queue.failed {
                    return Err(io::Error::other("a write failed"));
                }
                if queue.waiting.is_empty() {
                    return Ok(());
                }
                let (name, bytes) = queue.waiting.remove(0);
                let written = match bytes {
                    Some(bytes) => disk.write(&name, &bytes, true),
                    None => disk.remove(&name),
                };
                queue.failed = written.is_err();
                written?;
            }
        })
    }
}

/// Whatever others have of this client is on its disk. If not, it would give the same
/// identity to another edit after a restart.
#[test]
fn nothing_is_published_before_it_is_on_the_disk() {
    for at in 0.. {
        let (world, broker, disk) = (World::new(2), broker(), Disk::default());
        let mut a = world.client(0);
        let b = RefCell::new(world.open(LateStore::open(&disk), 1));
        for i in 0..3 {
            insert(&mut b.borrow_mut(), i, 1);
        }
        assert!(disk.names().is_empty());
        let mut connection = connect_slowly(&broker);
        let ended = sync_slowly(&b, &mut connection, |n| n < at).is_some();
        // The page is closed.
        drop((b, connection));
        for id in sync(&mut a, &broker).accepted {
            let hex: String = id.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
            let stored = disk.names().contains(&format!("own-{hex}"));
            assert!(stored, "step {at}");
        }

        let mut b = world.open(disk.clone(), 1);
        for i in 3..6 {
            insert(&mut b, i, 1);
        }
        assert!(sync(&mut b, &broker).complete);
        assert!(sync(&mut a, &broker).complete);
        assert_eq!(rows(&a), rows(&b), "step {at}");
        assert!(b.gaps().is_empty() && a.gaps().is_empty());
        assert!(rows(&b).len() >= 3);
        if ended {
            assert_eq!(rows(&b).len(), 6);
            assert!(at > 10, "{at}");
            return;
        }
    }
}

#[test]
fn an_edit_that_cannot_be_written_later_is_not_published() {
    let (world, broker, disk) = (World::new(2), broker(), Disk::default());
    let b = RefCell::new(world.open(LateStore::open(&disk), 1));
    insert(&mut b.borrow_mut(), 1, 1);
    let persisted = b.borrow().persisted();
    run(persisted, |_| true).unwrap().unwrap();
    insert(&mut b.borrow_mut(), 2, 2);
    disk.fail_after(Some(0));
    let mut connection = connect_slowly(&broker);
    let sync_once = Client::sync_async(&b, &mut connection, NOW);
    let error = run(sync_once, |_| true).unwrap().unwrap_err();
    assert!(matches!(error, Error::StoreIo(_)), "{error}");
    // Nor is anything else accepted before the client is opened again.
    let persisted = b.borrow().persisted();
    let error = run(persisted, |_| true).unwrap().unwrap_err();
    assert!(matches!(error, Error::StoreIo(_)), "{error}");
    let error = b.borrow_mut().edit([quad(3, 3)], []).unwrap_err();
    assert!(matches!(error, Error::StoreIo(_)), "{error}");

    let mut a = world.client(0);
    sync(&mut a, &broker);
    let published = rows(&a);
    assert!(published.len() <= 1, "{published:?}");
    disk.fail_after(None);
    let mut b = world.open(disk.clone(), 1);
    sync(&mut b, &broker);
    assert_eq!(rows(&b), expected_rows(&world, &[1]));
}

/// A store that is done at once needs no other call, and one that is not says so.
#[test]
fn a_blocking_sync_does_not_wait_for_a_store() {
    let (world, broker, disk) = (World::new(2), broker(), Disk::default());
    let mut b = world.open(LateStore::open(&disk), 1);
    insert(&mut b, 1, 1);
    let error = b.sync(&mut connect(&broker), NOW).unwrap_err();
    let Error::StoreIo(error) = error else {
        panic!("{error}");
    };
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    let mut a = world.client(0);
    sync(&mut a, &broker);
    assert!(rows(&a).is_empty());

    let persisted = a.persisted();
    let steps = Cell::new(0);
    let done = run(persisted, |n| {
        steps.set(n + 1);
        true
    });
    assert!(done.unwrap().is_ok() && steps.get() == 0);
}

#[test]
fn waiting_for_news_can_be_given_up() {
    let (world, broker) = (World::new(2), broker());
    let [mut a, b] = two_with_news(&world, &broker);
    let (b, mut connection) = (RefCell::new(b), connect_slowly(&broker));
    sync_slowly(&b, &mut connection, |_| true);
    // Its own announcement may come back; after that there is nothing new.
    while run(connection.wait_async(), |_| true).unwrap().unwrap() {
        sync_slowly(&b, &mut connection, |_| true);
    }
    insert(&mut a, 5, 5);
    sync(&mut a, &broker);
    assert!(run(connection.wait_async(), |_| false).is_none());
    assert!(run(connection.wait_async(), |_| true).unwrap().unwrap());
    sync_slowly(&b, &mut connection, |_| true);
    let expected = expected_rows(&world, &[1, 2, 3, 4, 5]);
    assert_eq!(rows(&b.borrow()), expected);
}

/// A member that starts at a snapshot is interrupted and given its access late.
#[test]
fn a_new_member_starts_from_a_snapshot_in_steps() {
    for at in 0.. {
        let (mut world, broker) = (World::new(2), broker());
        world
            .members
            .push(sparq_e2ee_ng::sign::SecretSigningKey::generate());
        let mut a = world.client(0);
        for i in 0..4 {
            insert(&mut a, i, i);
        }
        sync(&mut a, &broker);
        let next = world.add_epoch(1);
        let rekeyed = HistoryPolicy::HistoryRekeyed;
        world.begin(&mut a, next, &[0, 2], rekeyed).unwrap();
        insert(&mut a, 4, 4);
        sync(&mut a, &broker);

        let mut branch = world.branch();
        branch.first = None;
        let access: [Access; 1] = [world.publisher(next, 2)];
        let c = Client::open(MemoryStore::default(), branch, &access, Settings::default());
        let c = RefCell::new(c.unwrap());
        let mut connection = connect_slowly(&broker);
        let ended = sync_slowly(&c, &mut connection, |n| n < at).is_some();
        if c.borrow().frontier().is_some() {
            insert(&mut c.borrow_mut(), 5, 5);
        } else {
            let error = c.borrow_mut().edit([quad(5, 5)], []).unwrap_err();
            assert!(matches!(error, Error::NotReady), "{error}");
        }
        assert!(sync_slowly(&c, &mut connection, |_| true).unwrap().complete);
        assert!(sync(&mut a, &broker).complete);
        let rows = rows(&c.borrow());
        assert_eq!(rows, common::rows(&a), "step {at}");
        assert!(rows.len() >= 5);
        if ended {
            assert!(at > 5, "{at}");
            return;
        }
    }
}
