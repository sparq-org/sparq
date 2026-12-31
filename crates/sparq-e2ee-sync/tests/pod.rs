//! Members sync through a pod that only stores files, and through one that does worse.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::{
    AdmissionGrant, Bundle, EpochAdvance, ErrorCode, OpaqueBlock, OpenAuth, PublishEvent, Request,
    Response, Retirement, WireLimits,
};
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::{BlockId, CommitId, Epoch, TopicId};
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_sync::{
    AsyncTransport, Client, Connection, ConnectionLimits, Error, Pod, PodRelay, PodRequest,
    PodResponse, SyncReport,
};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::future::{poll_fn, Future};
use std::io;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

const BASE: &str = "https://pod.example/shared/notes/";
const ADMIN: usize = 0;

/// How a server names a file that it is asked to add.
#[derive(Clone, Copy, PartialEq)]
enum Naming {
    /// As asked if that name is free.
    AsAsked,
    /// With something appended.
    Extended,
    /// As it likes.
    Own,
}

/// Files with access rules, as a pod keeps them.
struct Files {
    files: BTreeMap<String, Vec<u8>>,
    /// Who may read what is in a container, and whether they may add files to `log/`.
    /// The admin may do everything.
    members: BTreeMap<String, BTreeMap<usize, bool>>,
    /// Files with rules of their own, which only the admin may read.
    private: BTreeSet<String>,
    naming: Naming,
    max_body: usize,
    changes: u64,
    requests: Vec<(usize, &'static str, String)>,
}

type SharedFiles = Rc<RefCell<Files>>;

fn files() -> SharedFiles {
    Rc::new(RefCell::new(Files {
        files: BTreeMap::new(),
        members: BTreeMap::new(),
        private: BTreeSet::new(),
        naming: Naming::AsAsked,
        max_body: 2 << 20,
        changes: 0,
        requests: Vec::new(),
    }))
}

impl Files {
    fn may(&self, user: usize, method: &str, url: &str) -> bool {
        let mut members = self.members.iter();
        let member = members.find(|(container, _)| url.starts_with(*container));
        let member = member.and_then(|(_, members)| members.get(&user));
        user == ADMIN
            || match method {
                "GET" | "HEAD" => member.is_some() && !self.private.contains(url),
                "POST" => member == Some(&true) && url.ends_with("/log/"),
                _ => false,
            }
    }

    fn answer(&mut self, user: usize, request: &PodRequest) -> PodResponse {
        let PodRequest {
            method, url, body, ..
        } = request;
        let status = |status| PodResponse {
            status,
            ..PodResponse::default()
        };
        let header = |name: &str| {
            let mut headers = request.headers.iter();
            headers.find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
        };
        self.requests.push((user, method, url.clone()));
        if !self.may(user, method, url) {
            return status(403);
        }
        if body.len() > self.max_body {
            return status(413);
        }
        let is_container = url.ends_with('/');
        let there = self.files.contains_key(url);
        match *method {
            "GET" if is_container && there => {
                let etag = format!("\"{}\"", self.changes);
                if header("If-None-Match") == Some(&etag) {
                    return status(304);
                }
                let mut turtle =
                    "@prefix ldp: <http://www.w3.org/ns/ldp#>. <> a ldp:Container".to_owned();
                for name in self
                    .files
                    .keys()
                    .filter_map(|f| f.strip_prefix(url.as_str()))
                {
                    if !name.is_empty() && !name[..name.len() - 1].contains('/') {
                        turtle.push_str(&format!("; ldp:contains <{name}>"));
                    }
                }
                PodResponse {
                    status: 200,
                    headers: vec![("etag".into(), etag)],
                    body: format!("{turtle}.").into_bytes(),
                }
            }
            "GET" => match self.files.get(url) {
                None => status(404),
                Some(file) if file.len() > request.max_answer_bytes => panic!("too long"),
                Some(file) => PodResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: file.clone(),
                },
            },
            "PUT" if there && (is_container || header("If-None-Match") == Some("*")) => status(412),
            "PUT" => {
                // With all containers above.
                for (at, _) in url.match_indices('/').filter(|(at, _)| *at >= BASE.len()) {
                    self.files.entry(url[..=at].to_owned()).or_default();
                }
                self.files.insert(url.clone(), body.clone());
                self.changes += 1;
                status(201)
            }
            "POST" if is_container && there => {
                let slug = header("Slug").unwrap();
                self.changes += 1;
                let name = match self.naming {
                    Naming::AsAsked if !self.files.contains_key(&format!("{url}{slug}")) => {
                        slug.to_owned()
                    }
                    Naming::Own => {
                        format!("{:x}", self.changes.wrapping_mul(0x9e37_79b9_7f4a_7c15))
                    }
                    _ => format!("{slug}-{}", self.changes),
                };
                self.files.insert(format!("{url}{name}"), body.clone());
                PodResponse {
                    status: 201,
                    headers: vec![(
                        "LOCATION".into(),
                        format!("/shared/notes/{}/log/{name}", topic_of(url)),
                    )],
                    body: Vec::new(),
                }
            }
            "DELETE" => {
                self.changes += 1;
                status(if self.files.remove(url).is_some() {
                    205
                } else {
                    404
                })
            }
            _ => status(404),
        }
    }

    /// The uploads on all topics.
    fn uploads(&self) -> Vec<String> {
        let uploads = self.files.keys();
        uploads
            .filter(|f| f.contains("/log/") && !f.ends_with('/'))
            .cloned()
            .collect()
    }

    /// Requests by a user for files, or to add one.
    fn count(&self, user: usize, method: &str) -> usize {
        let requests = self.requests.iter();
        let of_files = |url: &str| method == "POST" || !url.ends_with('/');
        requests
            .filter(|(u, m, url)| (*u, *m) == (user, method) && of_files(url))
            .count()
    }
}

fn topic_of(url: &str) -> &str {
    url[BASE.len()..].split('/').next().unwrap()
}

/// The pod as one user sees it.
struct User {
    files: SharedFiles,
    user: usize,
    /// Percent of requests that fail, before or after they had an effect.
    faults: u64,
    /// After so many requests the login is no longer valid.
    login: Cell<usize>,
    /// What to do with the answer to the next upload.
    next_upload: Cell<Option<fn(&mut PodResponse)>>,
    rng: RefCell<Rng>,
    news: Cell<usize>,
    /// Requests that are under way, and the most at any time.
    running: Rc<Cell<(usize, usize)>>,
}

/// Let the caller do something else once.
async fn step() {
    let mut waited = false;
    poll_fn(|_| match std::mem::replace(&mut waited, true) {
        true => Poll::Ready(()),
        false => Poll::Pending,
    })
    .await
}

impl Pod for User {
    async fn request(&self, request: PodRequest) -> io::Result<PodResponse> {
        assert!(request.url.starts_with(BASE), "{}", request.url);
        let running = self.running.get().0 + 1;
        self.running
            .set((running, self.running.get().1.max(running)));
        step().await;
        let fails = self.rng.borrow_mut().percent(self.faults);
        let kind = self.rng.borrow_mut().below(4);
        if fails && kind == 0 {
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        if fails && kind == 1 {
            return Ok(PodResponse {
                status: 503,
                ..PodResponse::default()
            });
        }
        let mut answer = match self.login.get() {
            0 => PodResponse {
                status: 401,
                ..PodResponse::default()
            },
            _ => self.files.borrow_mut().answer(self.user, &request),
        };
        self.login.set(self.login.get().saturating_sub(1));
        if request.method == "POST" {
            if let Some(change) = self.next_upload.take() {
                change(&mut answer);
            }
        }
        step().await;
        self.running
            .set((self.running.get().0 - 1, self.running.get().1));
        match (fails, kind) {
            (true, 2) => Err(io::ErrorKind::ConnectionReset.into()),
            (true, _) => Ok(PodResponse {
                status: 502,
                ..PodResponse::default()
            }),
            _ => Ok(answer),
        }
    }

    async fn news(&self, containers: &[String]) -> io::Result<()> {
        self.news.set(containers.len());
        step().await;
        Ok(())
    }
}

/// Run a future, and call `between` with the number of each step before it goes on.
/// `None` if that returned false.
fn run<R>(future: impl Future<Output = R>, mut between: impl FnMut(usize) -> bool) -> Option<R> {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    for n in 0.. {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return Some(output);
        }
        if !between(n) {
            return None;
        }
    }
    None
}

fn finish<R>(future: impl Future<Output = R>) -> R {
    run(future, |_| true).unwrap()
}

type Link = Connection<PodRelay<User>>;

fn user(files: &SharedFiles, user: usize) -> User {
    User {
        files: files.clone(),
        user,
        faults: 0,
        login: Cell::new(usize::MAX),
        next_upload: Cell::new(None),
        rng: RefCell::new(Rng::new(user as u64)),
        news: Cell::new(0),
        running: Rc::default(),
    }
}

fn open(relay: PodRelay<User>) -> Result<Link, Error> {
    finish(Connection::open_async(relay, ConnectionLimits::default()))
}

fn connect(files: &SharedFiles, who: usize) -> Link {
    open(PodRelay::new(user(files, who), BASE).unwrap()).unwrap()
}

type Member = RefCell<Client<Disk>>;

fn sync_over(client: &Member, link: &mut Link) -> Result<SyncReport, Error> {
    finish(Client::sync_async(client, link, NOW))
}

/// Sync over a new connection.
fn sync(client: &Member, files: &SharedFiles, who: usize) -> SyncReport {
    sync_over(client, &mut connect(files, who)).unwrap()
}

fn member(world: &World, who: usize) -> Member {
    RefCell::new(world.open(Disk::default(), who))
}

/// Let the admin give members access to a topic, some of them for reading only.
fn share(files: &SharedFiles, topic: TopicId, publishers: &[usize], readers: &[usize]) {
    let relay = PodRelay::new(user(files, ADMIN), BASE).unwrap();
    let publishers = publishers.iter().map(|who| (*who, true));
    let readers = readers.iter().map(|who| (*who, false));
    let members = publishers.chain(readers).collect();
    files
        .borrow_mut()
        .members
        .insert(relay.container(&topic), members);
}

fn add(client: &Member, s: u64) -> CommitId {
    insert(&mut client.borrow_mut(), s, s)
}

fn assert_same(world: &World, members: &[&Member], subjects: &[u64]) {
    let expected = expected_rows(world, subjects);
    for member in members {
        let member = member.borrow();
        assert_eq!(rows(&member), expected);
        assert_eq!(member.frontier(), members[0].borrow().frontier());
        assert!(member.gaps().is_empty());
    }
}

/// A branch of three members on a pod. The last may only read.
fn shared_world(files: &SharedFiles) -> (World, [Member; 3]) {
    let mut world = World::new(3);
    world.first = BTreeSet::from([0, 1]);
    share(files, world.topic(0), &[1], &[2]);
    let reader = Client::open(
        Disk::default(),
        world.branch(),
        &[world.reader(0)],
        Default::default(),
    );
    let members = [
        member(&world, 0),
        member(&world, 1),
        RefCell::new(reader.unwrap()),
    ];
    (world, members)
}

#[test]
fn members_sync_through_a_pod() {
    for naming in [Naming::AsAsked, Naming::Extended, Naming::Own] {
        let files = files();
        files.borrow_mut().naming = naming;
        let (world, [a, b, c]) = shared_world(&files);
        add(&a, 1);
        assert!(sync(&a, &files, 0).complete);
        assert!(sync(&b, &files, 1).complete);
        assert_same(&world, &[&a, &b], &[1]);
        // At the same time, and one builds on the other.
        add(&a, 2);
        add(&b, 3);
        add(&b, 4);
        for (who, member) in [&b, &a, &b, &c].into_iter().zip([1, 0, 1, 2]) {
            assert!(sync(who, &files, member).complete);
        }
        assert_same(&world, &[&a, &b, &c], &[1, 2, 3, 4]);
        // One file for each commit.
        assert_eq!(files.borrow().uploads().len(), 4);
        // Who only reads writes nothing, not even an attempt.
        assert_eq!(files.borrow().count(2, "POST"), 0);
        assert!(files
            .borrow()
            .requests
            .iter()
            .all(|(who, method, _)| { matches!(*method, "GET" | "POST") || *who == ADMIN }));
    }
}

#[test]
fn the_pod_sees_neither_the_branch_nor_a_secret() {
    let files = files();
    let (mut world, [a, b, _]) = shared_world(&files);
    add(&a, 1);
    sync(&a, &files, 0);
    let next = world.add_epoch(1);
    let policy = HistoryPolicy::ForwardOnly;
    world
        .begin(&mut a.borrow_mut(), next, &[0, 1], policy)
        .unwrap();
    sync(&a, &files, 0);
    sync(&b, &files, 1);
    let trust = &world.trust;
    let hidden = [
        trust.repo.0,
        trust.branch.0,
        world.k_read(0),
        world.k_read(1),
    ];
    let files = files.borrow();
    let hex = |id: &[u8; 32]| id.iter().map(|b| format!("{b:02x}")).collect::<String>();
    for id in &hidden {
        assert!(files
            .requests
            .iter()
            .all(|(_, _, url)| !url.contains(&hex(id))));
        assert!(files.files.values().all(|f| f.windows(32).all(|w| w != id)));
    }
    // Members of the old epoch are not told where the next one is.
    let new = world.topic(next).0;
    for (url, file) in &files.files {
        if url.contains(&hex(&world.topic(0).0)) {
            assert!(!url.contains(&hex(&new)) && file.windows(32).all(|w| w != new));
        }
    }
}

#[test]
fn an_epoch_ends_on_a_pod() {
    for policy in [HistoryPolicy::ForwardOnly, HistoryPolicy::HistoryRekeyed] {
        let files = files();
        let (mut world, [a, b, c]) = shared_world(&files);
        for s in 1..=3 {
            add(&a, s);
        }
        let mut link = connect(&files, 1);
        for (client, who) in [(&a, 0), (&c, 2)] {
            assert!(sync(client, &files, who).complete);
        }
        assert!(sync_over(&b, &mut link).unwrap().complete);
        // Member 2 is removed.
        let next = world.add_epoch(1);
        share(&files, world.topic(next), &[1], &[]);
        world
            .begin(&mut a.borrow_mut(), next, &[0, 1], policy)
            .unwrap();
        assert!(sync(&a, &files, 0).complete);
        // Member 1 hears of it, and may not publish before it has the new secret.
        assert!(finish(link.wait_async()).unwrap());
        let late = add(&b, 4);
        assert!(!sync_over(&b, &mut link).unwrap().complete);
        assert!(b.borrow().gaps().epoch_closed);
        assert_eq!(files.borrow().count(1, "POST"), 0);
        b.borrow_mut().import(&world.publisher(next, 1)).unwrap();
        assert!(sync_over(&b, &mut link).unwrap().complete);
        assert_eq!(b.borrow().lost_writes().unwrap()[0].commit, late);
        b.borrow_mut().reissue_lost().unwrap();
        assert!(sync_over(&b, &mut link).unwrap().complete);
        assert!(sync(&a, &files, 0).complete);
        assert_same(&world, &[&a, &b], &[1, 2, 3, 4]);
        // Telling the relay again changes nothing.
        let before = files.borrow().files.clone();
        assert!(sync(&a, &files, 0).complete);
        assert_eq!(files.borrow().files, before);

        // The admin can delete the old epoch.
        let relay = PodRelay::new(user(&files, 0), BASE).unwrap();
        let uploads = |topic| {
            let files = files.borrow().uploads();
            files.iter().filter(|f| f.starts_with(topic)).count()
        };
        let (old, new) = (
            relay.uploads(&world.topic(0)),
            relay.uploads(&world.topic(next)),
        );
        let before = uploads(&new);
        assert_eq!((uploads(&old), before > 1), (3, true));
        assert!(finish(relay.delete_uploads(&world.topic(next))).is_err());
        let by_member = PodRelay::new(user(&files, 1), BASE).unwrap();
        assert!(finish(by_member.delete_uploads(&world.topic(0))).is_err());
        assert_eq!(uploads(&old), 3);
        finish(relay.delete_uploads(&world.topic(0))).unwrap();
        assert_eq!((uploads(&old), uploads(&new)), (0, before));
        finish(by_member.delete_uploads(&world.topic(0))).expect("nothing left to delete");

        // Whoever joins now begins with the snapshot.
        share(&files, world.topic(next), &[1], &[2]);
        let joins = Client::open(
            Disk::default(),
            sparq_e2ee_sync::Branch {
                trust: world.trust,
                first: None,
            },
            &[world.reader(next)],
            Default::default(),
        );
        if policy == HistoryPolicy::HistoryRekeyed {
            let joins = RefCell::new(joins.unwrap());
            assert!(sync(&joins, &files, 2).complete);
            assert_eq!(rows(&joins.borrow()), rows(&a.borrow()));
        }
        // Member 2 learns that the topic is retired, and nothing else.
        let report = sync(&c, &files, 2);
        assert!(report.accepted.is_empty() && c.borrow().gaps().epoch_closed);
    }
}

#[test]
fn an_index_saves_reading_files_again() {
    let files = files();
    let (world, [a, b, _]) = shared_world(&files);
    (1..=40).for_each(|s| {
        add(&a, s);
    });
    sync(&a, &files, 0);
    let mut link = connect(&files, 1);
    sync_over(&b, &mut link).unwrap();
    // The files, and the notes on the topic.
    assert!((40..45).contains(&files.borrow().count(1, "GET")));
    let (_, most) = link.transport().pod().running.get();
    assert_eq!(most, 16);
    let index = link.transport().index();
    drop(link);

    add(&a, 41);
    sync(&a, &files, 0);
    add(&b, 42);
    files.borrow_mut().requests.clear();
    let relay = PodRelay::new(user(&files, 1), BASE).unwrap();
    let mut link = open(relay.with_index(&index).unwrap()).unwrap();
    assert!(sync_over(&b, &mut link).unwrap().complete);
    assert!(files.borrow().count(1, "GET") < 5);
    assert_eq!(files.borrow().count(1, "POST"), 1);
    // The same connection goes on with what it knows.
    files.borrow_mut().requests.clear();
    assert!(sync_over(&b, &mut link).unwrap().complete);
    assert!(files.borrow().count(1, "GET") <= 1);
    sync(&a, &files, 0);
    assert_same(&world, &[&a, &b], &(1..=42).collect::<Vec<_>>());

    // A damaged index is refused.
    let relay = || PodRelay::new(user(&files, 1), BASE).unwrap();
    assert!(relay().with_index(&index[..index.len() - 1]).is_err());
    assert!(relay().with_index(b"").is_err());
}

/// What the pod lost, whoever has it publishes again.
#[test]
fn files_that_are_gone_are_written_again() {
    let files = files();
    let (world, [a, b, c]) = shared_world(&files);
    (1..=3).for_each(|s| {
        add(&a, s);
    });
    sync(&a, &files, 0);
    let mut link = connect(&files, 1);
    sync_over(&b, &mut link).unwrap();
    let uploads = files.borrow().uploads();
    for file in uploads {
        files.borrow_mut().files.remove(&file);
    }
    files.borrow_mut().changes += 1;
    assert_eq!(sync_over(&b, &mut link).unwrap().published.len(), 3);
    assert!(sync(&c, &files, 2).complete);
    assert_same(&world, &[&a, &b, &c], &[1, 2, 3]);
}

/// Do something at each step of a sync in turn: here, drop it.
#[test]
fn a_sync_that_is_dropped_goes_on() {
    for at in 0.. {
        let files = files();
        let (world, [a, b, _]) = shared_world(&files);
        add(&a, 1);
        sync(&a, &files, 0);
        sync(&b, &files, 1);
        add(&a, 2);
        sync(&a, &files, 0);
        add(&b, 3);
        let mut link = connect(&files, 1);
        let ended = run(Client::sync_async(&b, &mut link, NOW), |n| n < at).is_some();
        for more in 0..at {
            run(Client::sync_async(&b, &mut link, NOW), |n| n < more);
        }
        assert!(sync_over(&b, &mut link).unwrap().complete);
        assert!(sync(&a, &files, 0).complete);
        assert_same(&world, &[&a, &b], &[1, 2, 3]);
        // Nothing was written twice.
        assert_eq!(files.borrow().uploads().len(), 3, "step {at}");
        if ended {
            assert!(at >= 10, "{at}");
            return;
        }
    }
}

/// Requests fail before or after they had an effect, and members come back with an index
/// or without one, and with another epoch at times.
#[test]
fn members_agree_over_an_unreliable_pod() {
    for seed in 0..12 {
        let mut rng = Rng::new(seed);
        let files = files();
        files.borrow_mut().naming =
            [Naming::AsAsked, Naming::Extended, Naming::Own][seed as usize % 3];
        let (mut world, [a, b, c]) = shared_world(&files);
        let members = [a, b, c];
        let mut indexes: [Option<Vec<u8>>; 3] = Default::default();
        let mut links: [Option<Link>; 3] = Default::default();
        let mut epoch = 0;
        let mut subjects = Vec::new();
        for round in 0..60 {
            let who = rng.below(3) as usize;
            let member = &members[who];
            if who < 2 && rng.percent(60) {
                let s = subjects.len() as u64 + 1;
                if member.borrow_mut().edit([quad(s, s)], []).is_ok() {
                    subjects.push(s);
                }
            }
            if who == ADMIN && round > 20 && epoch == 0 && rng.percent(20) {
                let next = world.add_epoch(1);
                let policy = match rng.percent(50) {
                    true => HistoryPolicy::ForwardOnly,
                    false => HistoryPolicy::HistoryRekeyed,
                };
                share(&files, world.topic(next), &[1], &[2]);
                match world.begin(&mut member.borrow_mut(), next, &[0, 1], policy) {
                    Ok(_) => {
                        epoch = next;
                        members[1]
                            .borrow_mut()
                            .import(&world.publisher(next, 1))
                            .unwrap();
                        members[2].borrow_mut().import(&world.reader(next)).unwrap();
                    }
                    Err(_) => world.drop_last_epoch(),
                }
            }
            let link = links[who].take().or_else(|| {
                let mut pod = user(&files, who);
                pod.faults = 10;
                pod.rng = RefCell::new(Rng::new(seed * 1000 + round));
                let relay = PodRelay::new(pod, BASE).unwrap();
                let relay = match indexes[who].take() {
                    Some(index) => relay.with_index(&index).unwrap(),
                    None => relay,
                };
                open(relay).ok()
            });
            let Some(mut link) = link else { continue };
            let patience = rng.below(400) as usize;
            let outcome = run(Client::sync_async(member, &mut link, NOW), |n| n < patience);
            match outcome {
                Some(Err(Error::Transport(_))) => {
                    indexes[who] = rng.percent(50).then(|| link.transport().index());
                }
                Some(Err(e)) => panic!("{e}"),
                _ => links[who] = Some(link),
            }
        }
        drop(links);
        for _ in 0..3 {
            for (who, member) in members.iter().enumerate() {
                sync(member, &files, who);
                member.borrow_mut().reissue_lost().ok();
            }
        }
        for (who, member) in members.iter().enumerate() {
            let report = sync(member, &files, who);
            assert!(report.complete, "seed {seed}, member {who}: {report:?}");
        }
        assert_same(&world, &members.each_ref(), &subjects);
    }
}

#[test]
fn a_subscriber_hears_of_other_members_and_of_no_echo() {
    let files = files();
    let (world, [a, b, _]) = shared_world(&files);
    sync(&a, &files, 0);
    let mut link = connect(&files, 1);
    add(&b, 1);
    assert!(sync_over(&b, &mut link).unwrap().complete);
    assert!(
        !finish(link.wait_async()).unwrap(),
        "an own edit is no news"
    );
    // The container of the topic and the one of its uploads.
    assert_eq!(link.transport().pod().news.get(), 2);
    add(&a, 2);
    sync(&a, &files, 0);
    // The future may be dropped.
    for n in 0..3 {
        run(link.wait_async(), |step| step < n);
    }
    assert!(finish(link.wait_async()).unwrap());
    sync_over(&b, &mut link).unwrap();
    assert!(!finish(link.wait_async()).unwrap());
    // What a sync has found is no news either.
    add(&a, 3);
    sync(&a, &files, 0);
    sync_over(&b, &mut link).unwrap();
    assert!(!finish(link.wait_async()).unwrap());
    sync(&a, &files, 0);
    assert_same(&world, &[&a, &b], &[1, 2, 3]);
}

/// The uploads of a topic.
fn log(files: &SharedFiles, world: &World) -> String {
    let relay = PodRelay::new(user(files, 0), BASE).unwrap();
    relay.uploads(&world.topic(0))
}

fn put(files: &SharedFiles, url: String, file: Vec<u8>) {
    let mut files = files.borrow_mut();
    files.files.insert(url, file);
    files.changes += 1;
}

fn bundles(files: &SharedFiles) -> Vec<Bundle> {
    let files = files.borrow();
    let uploads = files.uploads();
    let bundles = uploads
        .iter()
        .map(|f| Bundle::decode(&files.files[f]).unwrap());
    bundles.collect()
}

/// A member, or whoever else can add files, may add anything.
#[test]
fn files_of_others_do_no_harm() {
    let files = files();
    let (world, [a, b, _]) = shared_world(&files);
    add(&a, 1);
    sync(&a, &files, 0);
    let log = log(&files, &world);
    let [bundle] = <[Bundle; 1]>::try_from(bundles(&files)).unwrap();
    let honest = files.borrow().uploads()[0].clone();
    // Other content under the names of the blocks, before and after the good file.
    let other = |n: u64| {
        let blocks = bundle.blocks.iter().map(|b| {
            let mut envelope = b.envelope().unwrap();
            envelope.ciphertext[0] ^= n as u8;
            OpaqueBlock::from_envelope(&envelope).unwrap()
        });
        let blocks = blocks.collect();
        Bundle {
            blocks,
            announcement: None,
        }
        .encode()
        .unwrap()
    };
    put(
        &files,
        format!("{log}!"),
        b"not a name that we would use".to_vec(),
    );
    put(&files, format!("{log}0"), other(1));
    put(&files, format!("{log}00000000-2"), other(2));
    put(&files, format!("{log}zz"), other(3));
    put(&files, format!("{log}1"), b"not a bundle".to_vec());
    put(&files, format!("{log}2"), Vec::new());
    put(&files, format!("{log}3/"), Vec::new());
    put(&files, format!("{log}30"), Vec::new());
    files.borrow_mut().private.insert(format!("{log}30"));
    // The same bundle again, and announcements for another topic or epoch, by a stranger,
    // and of a commit that does not exist.
    let again = files.borrow().files[&honest].clone();
    put(&files, format!("{log}4"), again);
    let stranger = SecretSigningKey::generate();
    let event = |topic, epoch, commit| {
        let event = PublishEvent::sign(&stranger, topic, Epoch(epoch), commit, BlockId([1; 32]));
        let bundle = Bundle {
            blocks: Vec::new(),
            announcement: Some(event),
        };
        bundle.encode().unwrap()
    };
    let topic = world.topic(0);
    let made_up = CommitId([9; 32]);
    put(
        &files,
        format!("{log}5"),
        event(TopicId([5; 32]), 0, made_up),
    );
    put(&files, format!("{log}6"), event(topic, 1, made_up));
    put(&files, format!("{log}7"), event(topic, 0, made_up));
    put(
        &files,
        format!("{log}8"),
        event(topic, 0, bundle.announcement.unwrap().commit),
    );

    let mut link = connect(&files, 1);
    for _ in 0..4 {
        sync_over(&b, &mut link).unwrap();
    }
    // Nobody reads them again and again.
    add(&a, 3);
    sync(&a, &files, 0);
    files.borrow_mut().requests.clear();
    sync_over(&b, &mut link).unwrap();
    assert!(files.borrow().count(1, "GET") <= 2);
    add(&b, 2);
    sync_over(&b, &mut link).unwrap();
    sync(&a, &files, 0);
    assert_same(&world, &[&a, &b], &[1, 2, 3]);
}

/// The names in a list never lead away from the container.
#[test]
fn a_list_cannot_send_a_client_elsewhere() {
    struct Liar(User);
    impl Pod for Liar {
        async fn request(&self, request: PodRequest) -> io::Result<PodResponse> {
            let is_list = request.url.ends_with("/log/") && request.method == "GET";
            // `User` checks where requests go.
            let mut answer = self.0.request(request.clone()).await?;
            if is_list {
                let topic = topic_of(&request.url);
                let mut turtle = String::from_utf8(answer.body).unwrap();
                for member in [
                    format!("https://pod.example:443/shared/notes/{topic}/log/00000009-x"),
                    format!("https://evil.example/{topic}/log/a?b"),
                    format!("https://evil.example/{topic}/log/.."),
                    format!("https://evil.example/{topic}/log/a%2Fb"),
                    "https://evil.example/".to_owned(),
                    "../../secret".to_owned(),
                    "x/y".to_owned(),
                    "?q".to_owned(),
                    "#f".to_owned(),
                    "urn:x:y".to_owned(),
                ] {
                    turtle.push_str(&format!(
                        "<> <http://www.w3.org/ns/ldp#contains> <{member}>."
                    ));
                }
                answer.body = turtle.into_bytes();
            }
            Ok(answer)
        }
        async fn news(&self, containers: &[String]) -> io::Result<()> {
            self.0.news(containers).await
        }
    }
    let files = files();
    let (world, [a, b, _]) = shared_world(&files);
    add(&a, 1);
    sync(&a, &files, 0);
    files.borrow_mut().requests.clear();
    let relay = PodRelay::new(Liar(user(&files, 1)), BASE).unwrap();
    let link = finish(Connection::open_async(relay, ConnectionLimits::default()));
    finish(Client::sync_async(&b, &mut link.unwrap(), NOW)).unwrap();
    assert_same(&world, &[&a, &b], &[1]);
    let log = log(&files, &world);
    let topic = PodRelay::new(user(&files, 0), BASE)
        .unwrap()
        .container(&world.topic(0));
    let asked: BTreeSet<String> = files
        .borrow()
        .requests
        .iter()
        .map(|r| r.2.clone())
        .collect();
    let mut expected = BTreeSet::from([
        log.clone(),
        format!("{topic}topic"),
        format!("{topic}retired"),
    ]);
    expected.extend(files.borrow().uploads());
    expected.extend([format!("{log}00000009-x"), format!("{log}a%2Fb")]);
    assert_eq!(asked, expected);
}

#[test]
fn refusals_of_the_pod_reach_the_client() {
    use sparq_e2ee_ng::broker_protocol::ErrorCode;
    let files = files();
    let (world, [a, b, c]) = shared_world(&files);
    // Only the admin can create the topic.
    add(&b, 1);
    let report = sync(&b, &files, 1);
    assert_eq!(report.refused[&Epoch::ZERO], ErrorCode::NotFound);
    assert!(files.borrow().files.is_empty());
    let report = sync(&c, &files, 2);
    assert_eq!(report.refused[&Epoch::ZERO], ErrorCode::NotFound);
    assert!(sync(&a, &files, 0).complete);
    assert!(sync(&b, &files, 1).complete);

    // The access rules changed.
    add(&b, 2);
    share(&files, world.topic(0), &[], &[1, 2]);
    let report = sync(&b, &files, 1);
    assert_eq!(report.refused[&Epoch::ZERO], ErrorCode::NotAdmitted);
    assert!(!report.complete && b.borrow().unpublished().len() == 1);
    share(&files, world.topic(0), &[1], &[]);
    let report = sync(&c, &files, 2);
    assert_eq!(report.refused[&Epoch::ZERO], ErrorCode::NotAdmitted);

    // The server takes no file of this size.
    files.borrow_mut().max_body = 10;
    let report = sync(&b, &files, 1);
    assert_eq!(report.refused[&Epoch::ZERO], ErrorCode::LimitExceeded);
    files.borrow_mut().max_body = 2 << 20;
    assert!(sync(&b, &files, 1).complete);
    assert!(sync(&a, &files, 0).complete);
    assert_same(&world, &[&a, &b], &[1, 2]);
}

/// Another admin, or one of another epoch, cannot take a topic over.
#[test]
fn a_topic_keeps_its_administrator() {
    use sparq_e2ee_ng::broker_protocol::{AdmissionGrant, ErrorCode};
    use sparq_e2ee_ng::capability::Validity;
    let files = files();
    let (world, [a, b, _]) = shared_world(&files);
    add(&a, 1);
    sync(&a, &files, 0);
    let topic = world.topic(0);
    let about = files
        .borrow()
        .files
        .keys()
        .find(|f| f.ends_with("/topic"))
        .unwrap()
        .clone();
    let honest = files.borrow().files[&about].clone();
    let validity = Validity {
        not_before: 0,
        not_after: 9,
    };
    let stranger = SecretSigningKey::generate();
    let grant = |key, topic, epoch| {
        AdmissionGrant::sign(key, topic, Epoch(epoch), None, validity)
            .unwrap()
            .encode()
    };
    let mut forged = grant(&world.admin, topic, 0);
    *forged.last_mut().unwrap() ^= 1;
    for (note, code) in [
        (grant(&stranger, topic, 0), ErrorCode::NotAdmitted),
        (grant(&world.admin, topic, 1), ErrorCode::EpochMismatch),
        (
            grant(&world.admin, TopicId([1; 32]), 0),
            ErrorCode::Conflict,
        ),
        (forged, ErrorCode::Conflict),
        (b"{}".to_vec(), ErrorCode::Conflict),
    ] {
        put(&files, about.clone(), note);
        let report = sync(&b, &files, 1);
        // It may still be opened for reading if only the admin is another one.
        let reads = code == ErrorCode::NotAdmitted;
        assert_eq!(b.borrow().unpublished().len(), 0);
        assert_eq!(report.refused.get(&Epoch::ZERO), Some(&code));
        assert_eq!(rows(&b.borrow()).len(), usize::from(reads), "{code:?}");
        b.replace(world.open(Disk::default(), 1));
    }
    put(&files, about, honest);
    assert!(sync(&b, &files, 1).complete);

    // A note that names another topic does not retire this one.
    let retired = log(&files, &world).replace("/log/", "/retired");
    let note = |topic| {
        Retirement {
            topic,
            transition_commit: CommitId([1; 32]),
        }
        .encode()
    };
    put(&files, retired.clone(), note(TopicId([1; 32])));
    add(&b, 2);
    assert!(sync(&b, &files, 1).complete);
    put(&files, retired, note(topic));
    add(&b, 3);
    sync(&b, &files, 1);
    assert!(b.borrow().gaps().epoch_closed);
    assert_eq!(b.borrow().unpublished().len(), 1);
}

/// Large objects are split into files that a server takes.
#[test]
fn a_large_edit_and_a_large_snapshot() {
    let files = files();
    files.borrow_mut().max_body = (1 << 20) + 1024;
    let (mut world, [a, b, _]) = shared_world(&files);
    let long = "x".repeat(1000);
    let many = |from: u64| {
        (from..from + 900).map(|s| {
            let mut quad = quad(s, s);
            quad.object = oxrdf::Literal::new_simple_literal(format!("{long}{s}")).into();
            quad
        })
    };
    for from in [0, 900, 1800] {
        a.borrow_mut().edit(many(from), []).unwrap();
    }
    assert!(sync(&a, &files, 0).complete);
    let before = files.borrow().uploads().len();
    assert_eq!(
        bundles(&files)
            .iter()
            .filter(|b| b.announcement.is_some())
            .count(),
        3
    );
    let next = world.add_epoch(1);
    share(&files, world.topic(next), &[1], &[]);
    let policy = HistoryPolicy::HistoryRekeyed;
    world
        .begin(&mut a.borrow_mut(), next, &[0, 1], policy)
        .unwrap();
    assert!(sync(&a, &files, 0).complete);
    let snapshot = files.borrow().uploads().len() - before;
    assert!(snapshot > 2, "{snapshot}");
    b.borrow_mut().import(&world.publisher(next, 1)).unwrap();
    assert!(sync(&b, &files, 1).complete);
    assert_eq!(rows(&b.borrow()).len(), 2700);
    assert_eq!(rows(&b.borrow()), rows(&a.borrow()));
}

#[test]
fn only_an_address_of_a_container_is_taken() {
    let files = files();
    let new = |base: &str| PodRelay::new(user(&files, 0), base);
    let topic = TopicId([0xab; 32]);
    let hex = "ab".repeat(32);
    for base in ["https://pod.example", "https://pod.example/"] {
        let relay = new(base).unwrap();
        assert_eq!(
            relay.container(&topic),
            format!("https://pod.example/{hex}/")
        );
        assert_eq!(
            relay.uploads(&topic),
            format!("https://pod.example/{hex}/log/")
        );
    }
    for base in [
        "",
        "pod.example",
        "/a",
        "https://",
        "https:///a",
        "ftp://pod.example/",
        "https://a/?q",
        "https://a/#f",
        "https://a/ b",
        "https://a/é",
        "https://a/<b>",
    ] {
        assert!(new(base).is_err(), "{base}");
    }
}

/// Send a request to a relay without a client.
fn ask(relay: &mut PodRelay<User>, request: Request) -> Result<Response, ErrorCode> {
    finish(relay.send_frame(&request.encode(7))).unwrap();
    let frame = finish(relay.next_frame()).unwrap().unwrap();
    let limits = WireLimits::default().parser_limits();
    match Response::decode(&frame, limits).unwrap() {
        (7, Response::Error(code)) => Err(code),
        (7, response) => Ok(response),
        other => panic!("{other:?}"),
    }
}

fn hello() -> Request {
    Request::Hello {
        versions: vec![0],
        suites: vec![],
        header_modes: vec![],
    }
}

/// The relay refuses what a broker would, also what our client never sends.
#[test]
fn requests_are_checked_as_by_a_broker() {
    let files = files();
    let (mut world, [a, ..]) = shared_world(&files);
    add(&a, 1);
    sync(&a, &files, 0);
    let [upload] = <[Bundle; 1]>::try_from(bundles(&files)).unwrap();
    let ids: Vec<BlockId> = upload.blocks.iter().map(OpaqueBlock::id).collect();
    let announced = upload.announcement.clone().unwrap();
    let (topic, epoch) = (world.topic(0), Epoch::ZERO);
    let next = world.add_epoch(1);
    let elsewhere = world.topic(next);
    share(&files, elsewhere, &[1], &[]);
    let (admin, key) = (&world.admin, &world.members[1]);
    let validity = Validity {
        not_before: 0,
        not_after: 1_000_000,
    };
    let grant = |admin: &SecretSigningKey, topic, epoch| {
        AdmissionGrant::sign(admin, topic, epoch, Some(&key.public()), validity).unwrap()
    };

    let relay = &mut PodRelay::new(user(&files, 1), BASE).unwrap();
    let list = Request::TopicSyncReq { topic, after: None };
    assert_eq!(ask(relay, list.clone()), Err(ErrorCode::NotNegotiated));
    let Ok(Response::HelloAck(ack)) = ask(relay, hello()) else {
        panic!("no answer to the first request");
    };
    assert_eq!(ask(relay, list.clone()), Err(ErrorCode::NotOpen));

    // To read, one only has to know the topic and its epoch.
    let open = |topic, epoch, auth| Request::OpenRepo { topic, epoch, auth };
    let read = |topic, epoch| open(topic, epoch, None);
    assert_eq!(
        ask(relay, read(topic, Epoch(1))),
        Err(ErrorCode::EpochMismatch)
    );
    assert_eq!(ask(relay, read(elsewhere, epoch)), Err(ErrorCode::NotFound));
    assert_eq!(ask(relay, read(topic, epoch)), Ok(Response::Ok));
    let pin = Request::PinRepo {
        topic,
        pinned: true,
    };
    let store = |blocks: &[OpaqueBlock]| Request::BlocksPut {
        topic,
        blocks: blocks.to_vec(),
    };
    let own = |epoch, commit, root| {
        let event = PublishEvent::sign(key, topic, epoch, commit, root);
        Request::PublishEvent(event)
    };
    let good = own(epoch, announced.commit, announced.root_block);
    for write in [pin.clone(), store(&upload.blocks), good.clone()] {
        assert_eq!(ask(relay, write), Err(ErrorCode::NotAdmitted));
    }

    // To write, one has to show the grant of the administrator, and the key in it.
    let auth = |grant, key: &SecretSigningKey| OpenAuth::sign(grant, key, &ack.challenge);
    let stranger = SecretSigningKey::generate();
    let good_grant = grant(admin, topic, epoch);
    let other_challenge = sparq_e2ee_ng::ids::Challenge([0; 32]);
    let old = OpenAuth::sign(good_grant.clone(), key, &other_challenge).unwrap();
    for (epoch, auth, refused) in [
        (epoch, old, ErrorCode::BadSignature),
        (
            Epoch(1),
            auth(good_grant.clone(), key).unwrap(),
            ErrorCode::EpochMismatch,
        ),
        (
            epoch,
            auth(grant(admin, elsewhere, epoch), key).unwrap(),
            ErrorCode::EpochMismatch,
        ),
        (
            epoch,
            auth(grant(&stranger, topic, epoch), key).unwrap(),
            ErrorCode::NotAdmitted,
        ),
    ] {
        assert_eq!(ask(relay, open(topic, epoch, Some(auth))), Err(refused));
        assert_eq!(ask(relay, pin.clone()), Err(ErrorCode::NotAdmitted));
    }
    let auth = auth(good_grant, key).unwrap();
    let admitted = ask(relay, open(topic, epoch, Some(auth)));
    assert_eq!(admitted, Ok(Response::Ok));
    assert_eq!(ask(relay, pin.clone()), Ok(Response::Ok));

    // An announcement is the publisher's own, on this topic, and of a block that is here.
    assert_eq!(ask(relay, good.clone()), Err(ErrorCode::NotFound));
    assert!(ask(relay, list.clone()).is_ok());
    let count = upload.blocks.len() as u64;
    let stored = Response::Stored {
        stored: 0,
        duplicate: count,
    };
    assert_eq!(ask(relay, store(&upload.blocks)), Ok(stored));
    let mut forged = announced.clone();
    forged.publisher = key.public().to_bytes();
    for (event, refused) in [
        (
            own(Epoch(1), announced.commit, announced.root_block),
            ErrorCode::EpochMismatch,
        ),
        (
            Request::PublishEvent(announced.clone()),
            ErrorCode::NotAdmitted,
        ),
        (Request::PublishEvent(forged), ErrorCode::BadSignature),
        (
            own(epoch, CommitId([1; 32]), announced.root_block),
            ErrorCode::NotFound,
        ),
    ] {
        assert_eq!(ask(relay, event), Err(refused));
    }
    assert_eq!(files.borrow().uploads().len(), 1);
    // Another publisher may announce it too. Saying it again changes nothing.
    for _ in 0..2 {
        let answer = ask(relay, good.clone());
        assert!(
            matches!(answer, Ok(Response::Published { .. })),
            "{answer:?}"
        );
        assert_eq!(files.borrow().uploads().len(), 2);
    }

    // What is there and what is not.
    let nowhere = BlockId([1; 32]);
    let asked = [&ids[..], &[nowhere]].concat();
    let exist = Request::BlocksExist {
        topic,
        ids: asked.clone(),
    };
    let mut present = vec![true; ids.len()];
    present.push(false);
    assert_eq!(ask(relay, exist), Ok(Response::Exist { present }));
    let get = Request::BlocksGet { topic, ids: asked };
    let Ok(Response::Blocks { found, missing, .. }) = ask(relay, get) else {
        panic!("no blocks");
    };
    assert_eq!((found.len(), missing), (ids.len(), vec![nowhere]));

    // The end of the topic.
    let old = (topic, epoch);
    let advance = |by: &SecretSigningKey, old, commit| {
        let new = (elsewhere, Epoch(2));
        Request::EpochAdvance(
            EpochAdvance::sign(by, old, new, CommitId([commit; 32]), false).unwrap(),
        )
    };
    let by_admin = &mut PodRelay::new(user(&files, 0), BASE).unwrap();
    assert!(ask(by_admin, hello()).is_ok());
    for (advance, answer) in [
        (advance(&stranger, old, 1), Err(ErrorCode::BadSignature)),
        (
            advance(admin, (TopicId([5; 32]), epoch), 1),
            Err(ErrorCode::NotFound),
        ),
        (
            advance(admin, (topic, Epoch(1)), 1),
            Err(ErrorCode::EpochMismatch),
        ),
        (advance(admin, old, 1), Ok(Response::Ok)),
        (advance(admin, old, 1), Ok(Response::Ok)),
        (advance(admin, old, 2), Err(ErrorCode::Retired)),
    ] {
        assert_eq!(ask(by_admin, advance), answer);
    }
    assert!(ask(relay, list.clone()).is_ok());
    for write in [pin, store(&upload.blocks), good] {
        assert_eq!(ask(relay, write), Err(ErrorCode::Retired));
    }
    assert_eq!(files.borrow().uploads().len(), 2);

    let close = Request::TopicUnsub { topic };
    assert_eq!(ask(relay, close.clone()), Ok(Response::Ok));
    assert_eq!(ask(relay, close), Err(ErrorCode::NotOpen));
    assert_eq!(ask(relay, list), Err(ErrorCode::NotOpen));
}

/// A relay after the first request.
fn relay(files: &SharedFiles, who: usize) -> PodRelay<User> {
    let mut relay = PodRelay::new(user(files, who), BASE).unwrap();
    assert!(ask(&mut relay, hello()).is_ok());
    relay
}

/// All announcements on a topic.
fn list(relay: &mut PodRelay<User>, topic: TopicId) -> Vec<CommitId> {
    let (mut commits, mut after) = (Vec::new(), None);
    loop {
        let Ok(Response::SyncResp {
            events,
            cursor,
            more,
            ..
        }) = ask(relay, Request::TopicSyncReq { topic, after })
        else {
            panic!("no list");
        };
        commits.extend(events.iter().map(|e| e.commit));
        after = Some(cursor);
        if !more {
            return commits;
        }
    }
}

/// A relay by which member 1 may publish in epoch 0.
fn publisher(files: &SharedFiles, world: &World) -> PodRelay<User> {
    let mut relay = PodRelay::new(user(files, 1), BASE).unwrap();
    let Ok(Response::HelloAck(ack)) = ask(&mut relay, hello()) else {
        panic!("no answer to the first request");
    };
    let (topic, epoch, key) = (world.topic(0), Epoch::ZERO, &world.members[1]);
    let validity = Validity {
        not_before: 0,
        not_after: 1_000_000,
    };
    let grant = AdmissionGrant::sign(&world.admin, topic, epoch, Some(&key.public()), validity);
    let auth = Some(OpenAuth::sign(grant.unwrap(), key, &ack.challenge).unwrap());
    ask(&mut relay, Request::OpenRepo { topic, epoch, auth }).unwrap();
    relay
}

/// Two devices of the administrator end an epoch at the same time.
#[test]
fn a_topic_is_retired_once() {
    for step in 0..12 {
        let files = files();
        let (mut world, [a, ..]) = shared_world(&files);
        sync(&a, &files, 0);
        let next = world.add_epoch(1);
        let advance = |commit| {
            let (old, new) = (world.topic(0), world.topic(next));
            let commit = CommitId([commit; 32]);
            let (old, new) = ((old, Epoch(0)), (new, Epoch(1)));
            Request::EpochAdvance(
                EpochAdvance::sign(&world.admin, old, new, commit, false).unwrap(),
            )
        };
        let (mut one, mut two) = (relay(&files, 0), relay(&files, 0));
        finish(one.send_frame(&advance(1).encode(7))).unwrap();
        let mut second = None;
        let first = run(one.next_frame(), |n| {
            if n == step {
                second = Some(ask(&mut two, advance(2)));
            }
            true
        });
        let second = second.unwrap_or_else(|| ask(&mut two, advance(2)));
        let first = first.unwrap().unwrap().unwrap();
        let limits = WireLimits::default().parser_limits();
        let first = match Response::decode(&first, limits).unwrap().1 {
            Response::Error(code) => Err(code),
            other => Ok(other),
        };
        let mut both = [first, second];
        both.sort_by_key(Result::is_err);
        assert_eq!(both, [Ok(Response::Ok), Err(ErrorCode::Retired)], "{step}");
    }
}

/// What is known of the files that are left stays right when others go.
#[test]
fn blocks_are_found_when_other_files_are_gone() {
    let files = files();
    let (world, [a, ..]) = shared_world(&files);
    for s in 1..=3 {
        add(&a, s);
    }
    sync(&a, &files, 0);
    let topic = world.topic(0);
    let mut relay = relay(&files, 1);
    let open = Request::OpenRepo {
        topic,
        epoch: Epoch::ZERO,
        auth: None,
    };
    ask(&mut relay, open).unwrap();
    let mut end = None;
    for gone in 0..3 {
        let list = Request::TopicSyncReq { topic, after: end };
        let Ok(Response::SyncResp { cursor, events, .. }) = ask(&mut relay, list) else {
            panic!("no list");
        };
        // Everything counts as new when something is gone, so that it can be sent again.
        assert_eq!(events.len(), 3 - gone);
        end = Some(cursor);
        let bundles = bundles(&files);
        let commits = bundles
            .iter()
            .map(|b| b.announcement.as_ref().unwrap().commit);
        let commits: Vec<CommitId> = commits.collect();
        let get = Request::CommitGet {
            topic,
            commits: commits.clone(),
        };
        let Ok(Response::Commits { found, missing, .. }) = ask(&mut relay, get) else {
            panic!("no commits");
        };
        let found: BTreeSet<CommitId> = found.iter().map(OpaqueBlock::commit_id).collect();
        assert_eq!((found, missing), (commits.into_iter().collect(), vec![]));
        let first = files.borrow().uploads()[0].clone();
        files.borrow_mut().files.remove(&first);
        files.borrow_mut().changes += 1;
    }
}

/// The login of a user ends at any time, and they log in again.
#[test]
fn a_login_can_end() {
    for requests in 0..12 {
        let files = files();
        let (world, [a, b, _]) = shared_world(&files);
        add(&a, 1);
        add(&a, 2);
        sync(&a, &files, 0);
        add(&b, 3);
        let mut link = connect(&files, 1);
        let login = |valid| link.transport().pod().login.set(valid);
        login(requests);
        let report = sync_over(&b, &mut link).unwrap();
        if report.complete {
            assert_same(&world, &[&b], &[1, 2, 3]);
        }
        assert!(!report.complete || requests > 0);
        // Whoever waits for news then goes on waiting.
        link.transport().pod().login.set(0);
        assert!(!finish(link.wait_async()).unwrap());
        link.transport().pod().login.set(usize::MAX);
        assert!(sync_over(&b, &mut link).unwrap().complete, "{requests}");
        assert_same(&world, &[&b], &[1, 2, 3]);
    }
}

/// A thousand blocks like this one.
fn many_blocks(like: &OpaqueBlock, series: u64) -> Vec<OpaqueBlock> {
    let blocks = (0..1000).map(|n| {
        let mut envelope = like.envelope().unwrap();
        let id = [
            &series.to_be_bytes()[..],
            &[0; 16],
            &u64::to_be_bytes(n)[..],
        ];
        envelope.block_id = BlockId(id.concat().try_into().unwrap());
        OpaqueBlock::from_envelope(&envelope).unwrap()
    });
    blocks.collect()
}

/// A long log is listed in parts.
#[test]
fn a_long_log_has_pages() {
    let files = files();
    let (world, [a, ..]) = shared_world(&files);
    add(&a, 1);
    sync(&a, &files, 0);
    let [upload] = <[Bundle; 1]>::try_from(bundles(&files)).unwrap();
    let mut known: BTreeSet<BlockId> = upload.blocks.iter().map(OpaqueBlock::id).collect();
    let topic = world.topic(0);
    let log = log(&files, &world);
    let most = WireLimits::default().max_ids_per_request;
    for file in 0..3 * most / 1000 {
        let blocks = many_blocks(&upload.blocks[0], file);
        known.extend(blocks.iter().map(OpaqueBlock::id));
        let bundle = Bundle {
            blocks,
            announcement: None,
        };
        put(&files, format!("{log}{file}"), bundle.encode().unwrap());
    }
    let mut relay = relay(&files, 1);
    let open = Request::OpenRepo {
        topic,
        epoch: Epoch::ZERO,
        auth: None,
    };
    ask(&mut relay, open).unwrap();
    let (mut after, mut listed, mut announced) = (None, Vec::new(), 0);
    loop {
        let answer = ask(&mut relay, Request::TopicSyncReq { topic, after });
        let Ok(Response::SyncResp {
            events,
            block_ids,
            cursor,
            more,
            ..
        }) = answer
        else {
            panic!("{answer:?}");
        };
        assert!((events.len() + block_ids.len()) as u64 <= most);
        announced += events.len();
        listed.extend(block_ids);
        after = Some(cursor);
        if !more {
            break;
        }
    }
    assert_eq!((announced, listed.len()), (1, known.len()));
    assert_eq!(listed.into_iter().collect::<BTreeSet<_>>(), known);
}

/// Blocks wait for their announcement, but not more than fit into one file.
#[test]
fn many_blocks_are_split_into_files() {
    let files = files();
    let (world, [a, ..]) = shared_world(&files);
    add(&a, 1);
    sync(&a, &files, 0);
    let [upload] = <[Bundle; 1]>::try_from(bundles(&files)).unwrap();
    let topic = world.topic(0);
    let key = &world.members[1];
    let relay = &mut publisher(&files, &world);
    let blocks = [
        many_blocks(&upload.blocks[0], 1),
        many_blocks(&upload.blocks[0], 2),
    ]
    .concat();
    let put = |blocks: &[OpaqueBlock]| Request::BlocksPut {
        topic,
        blocks: blocks.to_vec(),
    };
    let new = |stored, duplicate| Ok(Response::Stored { stored, duplicate });
    let twice = [&blocks[..10], &blocks[..10]].concat();
    assert_eq!(ask(relay, put(&twice)), new(10, 10));
    assert_eq!(ask(relay, put(&blocks[..1000])), new(990, 10));
    assert_eq!(files.borrow().uploads().len(), 1);
    // The pod takes the first file, but its answer is lost.
    let lost: fn(&mut PodResponse) = |answer| answer.status = 502;
    relay.pod().next_upload.set(Some(lost));
    let answer = ask(relay, put(&blocks[1000..]));
    assert_eq!(answer, Err(ErrorCode::Unavailable));
    assert_eq!(files.borrow().uploads().len(), 2);
    assert_eq!(ask(relay, put(&blocks[1000..])), new(977, 23));
    let last = &blocks[1999];
    let event = PublishEvent::sign(key, topic, Epoch::ZERO, last.commit_id(), last.id());
    // Blocks that the pod did not take now are still there for the next attempt.
    files.borrow_mut().max_body = 100;
    let publish = Request::PublishEvent(event);
    let refused = ask(relay, publish.clone());
    assert_eq!(refused, Err(ErrorCode::LimitExceeded));
    files.borrow_mut().max_body = 2 << 20;
    assert!(ask(relay, publish).is_ok());
    let mut bundles = bundles(&files);
    bundles.retain(|b| *b != upload);
    let sizes = bundles.iter().map(|b| b.blocks.len());
    assert_eq!(sizes.collect::<Vec<_>>(), [1023, 977]);
    let written = bundles.iter().flat_map(|b| b.blocks.clone());
    assert_eq!(written.collect::<Vec<_>>(), blocks);
}

/// A server may use the name of a file again after somebody deleted it.
#[test]
fn a_name_can_be_used_again() {
    let files = files();
    let (world, [a, _, c]) = shared_world(&files);
    add(&a, 1);
    add(&a, 2);
    sync(&a, &files, 0);
    // The reader has seen the list, and not yet the blocks.
    let mut link = connect(&files, 2);
    for step in 0.. {
        if link.transport().index().len() > 200 {
            break;
        }
        run(Client::sync_async(&c, &mut link, NOW), |n| n < step);
    }
    assert!(rows(&c.borrow()).is_empty());
    let index = link.transport().index();
    let old = files.borrow().uploads();
    assert_eq!(old.len(), 2);
    let contents = old.iter().map(|f| files.borrow().files[f].clone());
    let contents: Vec<_> = contents.collect();
    put(&files, old[0].clone(), contents[1].clone());
    put(&files, old[1].clone(), contents[0].clone());

    let relay = PodRelay::new(user(&files, 2), BASE).unwrap();
    let mut link = open(relay.with_index(&index).unwrap()).unwrap();
    sync_over(&c, &mut link).unwrap();
    sync_over(&c, &mut link).unwrap();
    assert_same(&world, &[&a, &c], &[1, 2]);
}

/// Every announcement reaches a subscriber once.
#[test]
fn news_are_told_once() {
    let files = files();
    let (mut world, [a, ..]) = shared_world(&files);
    add(&a, 1);
    sync(&a, &files, 0);
    let topic = world.topic(0);
    let mut relay = relay(&files, 1);
    let open = Request::OpenRepo {
        topic,
        epoch: Epoch::ZERO,
        auth: None,
    };
    ask(&mut relay, open.clone()).unwrap();
    ask(&mut relay, Request::TopicSyncReq { topic, after: None }).unwrap();
    // From now on, and then from the start.
    let listen = |after| Request::TopicSub { topic, after };
    assert_eq!(ask(&mut relay, listen(None)), Ok(Response::Ok));
    let limits = WireLimits::default().parser_limits();
    let next = |relay: &mut PodRelay<User>| {
        let frame = finish(relay.next_frame()).unwrap()?;
        Some(Response::decode(&frame, limits).unwrap())
    };
    assert_eq!(next(&mut relay), None);
    let bundle = |file: usize| {
        let bundles = bundles(&files);
        (
            files.borrow().uploads()[file].clone(),
            bundles[file].clone(),
        )
    };
    for s in 2..=3 {
        add(&a, s);
        sync(&a, &files, 0);
        let (url, bundle) = bundle(s as usize - 1);
        let Some((0, Response::Event { announcement, .. })) = next(&mut relay) else {
            panic!("not told");
        };
        assert_eq!(Some(announcement), bundle.announcement);
        assert_eq!(next(&mut relay), None);
        // The same again in another file.
        put(&files, format!("{url}-again"), bundle.encode().unwrap());
        assert_eq!(next(&mut relay), None);
        files.borrow_mut().files.remove(&format!("{url}-again"));
    }
    // Nor is an announcement that does not belong here.
    let key = &world.members[1];
    for (topic, epoch) in [(topic, Epoch(1)), (TopicId([5; 32]), Epoch::ZERO)] {
        let event = PublishEvent::sign(key, topic, epoch, CommitId([1; 32]), BlockId([1; 32]));
        let bundle = Bundle {
            blocks: Vec::new(),
            announcement: Some(event),
        };
        let url = format!("{}{}", log(&files, &world), epoch.0);
        put(&files, url, bundle.encode().unwrap());
        assert_eq!(next(&mut relay), None);
    }
    // Nor is anyone told who listens no longer.
    assert_eq!(relay.pod().news.get(), 2);
    ask(&mut relay, Request::TopicUnsub { topic }).unwrap();
    add(&a, 4);
    sync(&a, &files, 0);
    assert_eq!(next(&mut relay), None);
    assert_eq!(relay.pod().news.get(), 0);
    ask(&mut relay, open).unwrap();
    assert_eq!(list(&mut relay, topic).len(), 4);
    assert_eq!(ask(&mut relay, listen(None)), Ok(Response::Ok));

    let next_epoch = world.add_epoch(1);
    let policy = HistoryPolicy::ForwardOnly;
    let transition = world
        .begin(&mut a.borrow_mut(), next_epoch, &[0, 1], policy)
        .unwrap();
    sync(&a, &files, 0);
    let retired = Response::TopicRetired {
        topic,
        transition_commit: transition,
    };
    assert_eq!(next(&mut relay), Some((0, retired)));
    assert_eq!(next(&mut relay), None);
}

/// Whoever waits for an answer can stop, and ask for it later.
#[test]
fn an_answer_waits_until_it_is_taken() {
    let files = files();
    let (world, [a, ..]) = shared_world(&files);
    sync(&a, &files, 0);
    for step in 0..4 {
        let mut relay = relay(&files, 1);
        let open = Request::OpenRepo {
            topic: world.topic(0),
            epoch: Epoch::ZERO,
            auth: None,
        };
        finish(relay.send_frame(&open.encode(9))).unwrap();
        run(relay.next_frame(), |n| n < step);
        let limits = WireLimits::default().parser_limits();
        let answer = finish(relay.next_frame()).unwrap();
        if step < 2 {
            let answer = Response::decode(&answer.unwrap(), limits).unwrap();
            assert_eq!(answer, (9, Response::Ok));
        }
    }
}

/// An answer has a largest size. What does not fit is named.
#[test]
fn large_blocks_come_one_after_the_other() {
    let files = files();
    let (world, [a, ..]) = shared_world(&files);
    add(&a, 1);
    sync(&a, &files, 0);
    let [upload] = <[Bundle; 1]>::try_from(bundles(&files)).unwrap();
    let mut envelope = upload.blocks[0].envelope().unwrap();
    envelope.pad_class = 4 << 20;
    envelope.ciphertext = vec![0; (4 << 20) + 16];
    let topic = world.topic(0);
    let mut wanted: BTreeSet<BlockId> = (1..=10).map(|n| BlockId([n; 32])).collect();
    for id in &wanted {
        envelope.block_id = *id;
        let bundle = Bundle {
            blocks: vec![OpaqueBlock::from_envelope(&envelope).unwrap()],
            announcement: None,
        };
        let url = format!("{}{}", log(&files, &world), id.0[0]);
        put(&files, url, bundle.encode().unwrap());
    }
    let mut relay = relay(&files, 1);
    let open = Request::OpenRepo {
        topic,
        epoch: Epoch::ZERO,
        auth: None,
    };
    ask(&mut relay, open).unwrap();
    ask(&mut relay, Request::TopicSyncReq { topic, after: None }).unwrap();
    let limits = WireLimits::default();
    while !wanted.is_empty() {
        let ids = wanted.iter().copied().collect();
        let get = Request::BlocksGet { topic, ids };
        finish(relay.send_frame(&get.encode(7))).unwrap();
        let frame = finish(relay.next_frame()).unwrap().unwrap();
        assert!(frame.len() as u64 <= limits.max_message_bytes);
        let (_, answer) = Response::decode(&frame, limits.parser_limits()).unwrap();
        let Response::Blocks {
            found,
            missing,
            deferred,
        } = answer
        else {
            panic!("no blocks");
        };
        assert!(!found.is_empty() && missing.is_empty());
        for block in found {
            assert!(wanted.remove(&block.id()));
        }
        assert_eq!(deferred.into_iter().collect::<BTreeSet<_>>(), wanted);
    }
}

/// One file is another one now. The others are still what they were.
#[test]
fn a_file_that_changed_is_read_again() {
    let files = files();
    let (world, [a, ..]) = shared_world(&files);
    for s in 1..=3 {
        add(&a, s);
    }
    sync(&a, &files, 0);
    let topic = world.topic(0);
    let start = |mut relay: PodRelay<User>| {
        let open = Request::OpenRepo {
            topic,
            epoch: Epoch::ZERO,
            auth: None,
        };
        ask(&mut relay, open).unwrap();
        relay
    };
    let mut before = start(relay(&files, 1));
    let commits = list(&mut before, topic);
    assert_eq!(commits.len(), 3);
    let index = before.index();
    let first = files.borrow().uploads()[0].clone();
    let content = files.borrow().files[&first].clone();
    put(&files, first.clone(), Vec::new());

    let mut after = start(relay(&files, 1).with_index(&index).unwrap());
    let mut get = |commits: &[CommitId]| {
        let commits = commits.to_vec();
        match ask(&mut after, Request::CommitGet { topic, commits }) {
            Ok(Response::Commits { found, missing, .. }) => {
                let found = found.iter().map(OpaqueBlock::commit_id);
                (found.collect::<BTreeSet<_>>(), missing)
            }
            other => panic!("{other:?}"),
        }
    };
    let rest: BTreeSet<CommitId> = commits[1..].iter().copied().collect();
    for asked in [&commits[..], &commits[1..], &commits[..]] {
        let missing = asked.iter().filter(|c| !rest.contains(c)).copied();
        assert_eq!(get(asked), (rest.clone(), missing.collect()));
    }
    // It is on the next list, as it is then.
    put(&files, first, content);
    assert_eq!(list(&mut after, topic).len(), 3);
}

#[test]
fn only_an_index_is_taken_for_one() {
    let files = files();
    let (world, [a, ..]) = shared_world(&files);
    add(&a, 1);
    let mut link = connect(&files, 0);
    sync_over(&a, &mut link).unwrap();
    let index = link.transport().index();
    let restore = |index: &[u8]| {
        let relay = PodRelay::new(user(&files, 0), BASE).unwrap();
        relay.with_index(index).map(|relay| relay.index())
    };
    assert_eq!(restore(&index).unwrap(), index);
    // A map with the version first.
    assert_eq!(index[..3], [0xa2, 1, 1]);
    let other_version = [&[0xa2, 1, 2], &index[3..]].concat();
    assert!(restore(&other_version).is_err());
    assert!(restore(&[&index[..], &[0]].concat()).is_err());
    for end in 0..index.len() {
        assert!(restore(&index[..end]).is_err(), "{end}");
    }
    assert_eq!(expected_rows(&world, &[1]), rows(&a.borrow()));
}

/// The pod took an upload, but did not say so, or not under which name.
#[test]
fn an_upload_is_not_sent_twice() {
    let changes: [(fn(&mut PodResponse), _); 3] = [
        (|answer| answer.status = 500, false),
        (|answer| answer.status = 504, false),
        (|answer| answer.headers.clear(), true),
    ];
    for (change, succeeds) in changes {
        let files = files();
        let (world, [a, ..]) = shared_world(&files);
        add(&a, 1);
        sync(&a, &files, 0);
        let [upload] = <[Bundle; 1]>::try_from(bundles(&files)).unwrap();
        let topic = world.topic(0);
        let relay = &mut publisher(&files, &world);
        let blocks = many_blocks(&upload.blocks[0], 1);
        let put = |blocks: &[OpaqueBlock]| Request::BlocksPut {
            topic,
            blocks: blocks.to_vec(),
        };
        let announce = |block: &OpaqueBlock| {
            let (commit, root) = (block.commit_id(), block.id());
            let key = &world.members[1];
            Request::PublishEvent(PublishEvent::sign(key, topic, Epoch::ZERO, commit, root))
        };
        ask(relay, put(&blocks[..10])).unwrap();
        relay.pod().next_upload.set(Some(change));
        let first = ask(relay, announce(&blocks[0]));
        assert_eq!(first.is_ok(), succeeds, "{first:?}");
        let second = ask(relay, announce(&blocks[0]));
        assert!(second.is_ok(), "{second:?}");
        assert_eq!(files.borrow().uploads().len(), 2);
        // The next one has only what is new.
        ask(relay, put(&blocks[..11])).unwrap();
        assert!(ask(relay, announce(&blocks[10])).is_ok());
        let bundles = bundles(&files);
        let mut sizes: Vec<usize> = bundles.iter().map(|b| b.blocks.len()).collect();
        sizes.sort();
        assert_eq!(sizes, [1, upload.blocks.len(), 10]);
    }
}
