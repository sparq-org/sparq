//! The class `replay`: which commits of a branch count, and what the dataset is then.

use crate::seal::{digest, read_block, read_blocks, Setting};
use crate::{fixtures, generated, list, maybe, text, texts};
use serde_json::{json, Map, Value};
use sparq_e2ee_ng::crdt::CrdtDataset;
use sparq_e2ee_ng::envelope::{open_block, ObjectKind};
use sparq_e2ee_ng::ids::{CommitId, ContentId};
use sparq_e2ee_ng::repo::{Inbox, Materialized, OpenedCommit, Repo, SealedCommit, Status};
use std::collections::{BTreeMap, BTreeSet};

/// What a commit is after all that a replica got.
const PLACES: [&str; 5] = ["counts", "closedOut", "rejected", "waiting", "unread"];

struct Fixture<'a> {
    setting: Setting,
    described: &'a Value,
    commits: &'a Map<String, Value>,
}

impl Fixture<'_> {
    fn id(&self, name: &str) -> CommitId {
        CommitId(digest(&self.commits[name]["id"]))
    }

    fn content(&self, name: &str) -> ContentId {
        ContentId(digest(&self.commits[name]["content"]))
    }

    fn names(&self, ids: impl IntoIterator<Item = CommitId>) -> BTreeSet<&str> {
        let ids: BTreeSet<CommitId> = ids.into_iter().collect();
        let names = self.commits.keys().map(String::as_str);
        names.filter(|name| ids.contains(&self.id(name))).collect()
    }
}

/// A client that keeps everything it got and offers it again until nothing changes.
struct Replica<'a> {
    fixture: &'a Fixture<'a>,
    inbox: Inbox,
    repo: Option<Repo>,
    starts_at: Option<&'a str>,
    received: BTreeSet<&'a str>,
    access: Vec<&'a str>,
    opened: BTreeMap<CommitId, (SealedCommit, OpenedCommit)>,
    /// Where each signed commit is, and which copies were refused.
    places: BTreeMap<ContentId, &'static str>,
    rejected: BTreeSet<CommitId>,
}

impl<'a> Replica<'a> {
    fn new(fixture: &'a Fixture<'a>, about: &'a Value) -> Self {
        let trust = fixture.setting.trust;
        let starts_at = maybe(&about["startsAt"], text);
        let mut replica = Replica {
            fixture,
            inbox: Inbox::new(trust.repo, trust.branch, 1 << 26),
            repo: starts_at.is_none().then(|| {
                let first = fixture.setting.authority("e0");
                Repo::new(trust, first, Default::default()).unwrap()
            }),
            starts_at,
            received: BTreeSet::new(),
            access: Vec::new(),
            opened: BTreeMap::new(),
            places: BTreeMap::new(),
            rejected: BTreeSet::new(),
        };
        for epoch in texts(&about["access"]) {
            replica.access(epoch);
        }
        replica
    }

    fn access(&mut self, epoch: &'a str) {
        self.access.push(epoch);
        let keys = &self.fixture.setting.epochs[epoch];
        self.inbox.add_read_secret(keys.epoch, keys.k_read.clone());
        self.settle();
    }

    /// Take in a commit, or only some of its `objects`.
    fn receive(&mut self, name: &'a str, objects: Option<&[&str]>) {
        let sealed = &self.fixture.commits[name];
        self.received.insert(name);
        self.inbox.want(self.fixture.id(name));
        let mut take = |object: &str, value: &Value| {
            if objects.is_none_or(|some| some.contains(&object)) {
                for block in read_blocks(value) {
                    self.inbox.add_block(&block).unwrap();
                }
            }
        };
        take("commit", &sealed["commit"]);
        for operation in maybe(&sealed["operations"], list).into_iter().flatten() {
            take("operations", operation);
        }
        if let Some(snapshot) = maybe(&sealed["snapshot"], |v| v) {
            take("snapshot", snapshot);
        }
        self.settle();
    }

    fn settle(&mut self) {
        for (sealed, opened) in self.inbox.take_ready() {
            self.opened.insert(opened.id(), (sealed, opened));
        }
        if self.repo.is_none() {
            self.repo = self.start();
        }
        let Some(repo) = &mut self.repo else { return };
        loop {
            let before = (self.places.clone(), self.rejected.clone());
            for (_, opened) in self.opened.values() {
                let report = repo.admit(opened.clone());
                let mut note = |id: &CommitId, place| {
                    let content = self.opened[id].1.commit().map(|c| c.content_id());
                    self.places.extend(content.map(|content| (content, place)));
                };
                if matches!(report.status, Status::Quarantined | Status::Evicted) {
                    note(&opened.id(), "waiting");
                }
                report.accepted.iter().for_each(|id| note(id, "counts"));
                let late = report.superseded.iter().chain(&report.before_base);
                late.for_each(|id| note(id, "closedOut"));
                self.rejected
                    .extend(report.rejected.iter().map(|(id, _)| *id));
            }
            if before == (self.places.clone(), self.rejected.clone()) {
                break;
            }
        }
    }

    /// Nothing, as long as there is no snapshot that this replica can start from.
    fn start(&mut self) -> Option<Repo> {
        let (_, opened) = self.opened.get(&self.fixture.id(self.starts_at?))?;
        let found = self.inbox.snapshot(opened, Default::default()).ok()?;
        let (_, snapshot) = found.ok()?;
        let trust = self.fixture.setting.trust;
        let repo = Repo::join_transition(trust, opened, snapshot, Default::default()).ok()?;
        self.dataset(&repo)?;
        self.places.insert(opened.commit()?.content_id(), "counts");
        Some(repo)
    }

    fn dataset(&self, repo: &Repo) -> Option<Materialized<CrdtDataset>> {
        let trust = &self.fixture.setting.trust;
        let mut dataset = Materialized::new(CrdtDataset::new(&trust.repo, &trust.branch));
        dataset.update(repo).ok()?;
        Some(dataset)
    }

    /// What a fixture says about a replica.
    fn state(&self) -> Value {
        let mut places: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for name in &self.received {
            let id = self.fixture.id(name);
            let place = if self.rejected.contains(&id) {
                "rejected"
            } else if self.opened.contains_key(&id) {
                self.places
                    .get(&self.fixture.content(name))
                    .unwrap_or(&"waiting")
            } else if self.is_unread(name) {
                "unread"
            } else {
                "waiting"
            };
            places.entry(place).or_default().insert(name);
        }
        let mut state = json!(places);
        let Some(repo) = &self.repo else { return state };
        let dataset = self.dataset(repo).unwrap();
        let skipped = self
            .fixture
            .names(dataset.skipped().iter().map(|(id, _)| *id));
        let competing = self
            .fixture
            .names(repo.conflicting_transitions().iter().copied());
        for (member, names) in [("skipped", skipped), ("competing", competing)] {
            if !names.is_empty() {
                state[member] = json!(names);
            }
        }
        let label = repo.label();
        state["epoch"] = label.epoch.0.into();
        let names = self.received.iter().filter(|name| {
            let copy = &self.fixture.described["commits"][**name]["sealedAgain"];
            copy.is_null() && label.frontier.contains(&self.fixture.content(name))
        });
        state["frontier"] = json!(names.collect::<Vec<_>>());
        let quads = dataset.state().state();
        let store = quads.quads().map(|quad| {
            let dots = quads.dots(quad).into_iter().flatten();
            let dots = dots.map(|d| json!([d.replica().to_base64url(), d.counter().to_string()]));
            (quad.as_str().to_owned(), dots.collect::<Value>())
        });
        state["store"] = store.collect::<Map<_, _>>().into();
        state
    }

    /// Whether no read secret at hand opens the root block of a commit.
    fn is_unread(&self, name: &str) -> bool {
        let root = read_block(&read_blocks(&self.fixture.commits[name]["commit"])[0]);
        let setting = &self.fixture.setting;
        !self.access.iter().any(|epoch| {
            let keys = &setting.epochs[*epoch];
            let context = setting.context(keys.epoch, ObjectKind::Commit);
            open_block(&keys.k_read, &context, &root).is_ok()
        })
    }
}

/// The members of a description of a state, without the replicas it is about.
fn expected(step: &Value) -> Value {
    let mut expected = step.clone();
    let members = expected.as_object_mut().unwrap();
    for member in ["at", "of", "access"] {
        members.remove(member);
    }
    for member in PLACES.iter().chain(&["skipped", "competing", "frontier"]) {
        if let Some(names) = members.get_mut(*member) {
            let sorted: BTreeSet<_> = texts(names).into_iter().map(String::from).collect();
            *names = json!(sorted);
        }
    }
    expected
}

fn every_order<'a>(items: &[&'a str], visit: &mut impl FnMut(&[&'a str])) {
    fn go<'a>(done: usize, order: &mut Vec<&'a str>, visit: &mut impl FnMut(&[&'a str])) {
        if done == order.len() {
            return visit(order);
        }
        for i in done..order.len() {
            order.swap(done, i);
            go(done + 1, order, visit);
            order.swap(done, i);
        }
    }
    go(0, &mut items.to_vec(), visit);
}

fn run(described: &Value) {
    let id = text(&described["id"]);
    let sealed = generated(described, crate::seal::replay);
    let fixture = Fixture {
        setting: Setting::of(described),
        described,
        commits: sealed["commits"].as_object().unwrap(),
    };
    let mut replicas: BTreeMap<&str, Replica> = BTreeMap::new();
    for (name, about) in described["replicas"].as_object().into_iter().flatten() {
        replicas.insert(name, Replica::new(&fixture, about));
    }
    for (n, step) in list(&described["steps"]).iter().enumerate() {
        let (kind, step) = step.as_object().unwrap().iter().next().unwrap();
        match kind.as_str() {
            "access" => {
                let at = replicas.get_mut(text(&step["at"])).unwrap();
                at.access(text(&step["epoch"]));
            }
            "receive" => {
                let at = replicas.get_mut(text(&step["at"])).unwrap();
                let objects = maybe(&step["objects"], texts);
                for name in texts(&step["commits"]) {
                    at.receive(name, objects.as_deref());
                }
            }
            "state" => {
                for name in texts(&step["at"]) {
                    let state = replicas[name].state();
                    assert_eq!(state, expected(step), "{id}, step {n}, {name}");
                }
            }
            "everyOrder" => {
                let expected = expected(step);
                every_order(&texts(&step["of"]), &mut |order| {
                    let mut replica = Replica::new(&fixture, step);
                    for item in order {
                        match item.strip_prefix("access ") {
                            Some(epoch) => replica.access(epoch),
                            None => replica.receive(item, None),
                        }
                    }
                    assert_eq!(replica.state(), expected, "{id}, step {n}, {order:?}");
                });
            }
            other => panic!("{id}: unknown step {other}"),
        }
    }
}

#[test]
fn replay_fixtures() {
    for fixture in fixtures("replay") {
        run(&fixture);
    }
}
