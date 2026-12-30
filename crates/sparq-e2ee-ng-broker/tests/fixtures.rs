//! Runs the `relay` fixtures of `crates/sparq-e2ee-ng/tests/fixtures` against the broker. Their
//! format, and where the expected values come from, is in the README there.

mod common;

use common::{announced, Peer, Repo, World};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sparq_e2ee_ng::broker_protocol::*;
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::ids::*;
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng_broker::BrokerConfig;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::{fs, io};

fn load(path: &str) -> Value {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sparq-e2ee-ng/tests/fixtures");
    let file: PathBuf = root.join(path);
    let text = fs::read(file).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_slice(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn text(value: &Value) -> &str {
    let text = value.as_str();
    text.unwrap_or_else(|| panic!("{value} is not a string"))
}

fn texts(value: &Value) -> Vec<&str> {
    let list = value.as_array();
    let list = list.unwrap_or_else(|| panic!("{value} is not a list"));
    list.iter().map(text).collect()
}

fn key(name: &str) -> SecretSigningKey {
    SecretSigningKey::from_seed(Sha256::digest(name).into())
}

/// Everything that passes between the peers and the broker.
type Frames = Rc<RefCell<Vec<Vec<u8>>>>;

struct Recorded(Box<dyn BrokerTransport>, Frames);

impl BrokerTransport for Recorded {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.1.borrow_mut().push(frame.to_vec());
        self.0.send(frame)
    }
    fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        let frame = self.0.recv()?;
        self.1.borrow_mut().extend(frame.clone());
        Ok(frame)
    }
}

struct Run<'a> {
    fixture: &'a Value,
    world: World,
    frames: Frames,
    topics: BTreeMap<&'a str, Repo>,
    blocks: BTreeMap<&'a str, OpaqueBlock>,
    /// One connection for each party and topic.
    peers: BTreeMap<(&'a str, &'a str), Peer>,
    subscribers: BTreeMap<&'a str, Peer>,
    cursors: BTreeMap<(&'a str, CommitId), Cursor>,
}

impl<'a> Run<'a> {
    fn new(fixture: &'a Value) -> Self {
        let world = World::new(BrokerConfig::default());
        world.clock.store(0, Ordering::Relaxed);
        let (repo, branch, read) = (RepoId::random(), BranchId::random(), Secret32::random());
        let topics = fixture["topics"].as_object().unwrap().iter();
        let topics = topics.map(|(name, epoch)| {
            let topic = Repo {
                admin: key("admin"),
                publisher: key("nobody"),
                repo,
                branch,
                read: read.clone(),
                topic: TopicId::random(),
                epoch: Epoch(epoch.as_u64().unwrap()),
            };
            (name.as_str(), topic)
        });
        let topics: BTreeMap<_, _> = topics.collect();
        let any = topics.values().next().unwrap();
        let mut blocks = BTreeMap::new();
        for block in fixture["blocks"].as_array().unwrap() {
            let sealed = any.block(text(&block["text"]).as_bytes());
            blocks.insert(text(&block["name"]), sealed);
        }
        for block in fixture["blocks"].as_array().unwrap() {
            if let Some(same) = block["identifierOf"].as_str() {
                let mut changed = blocks[text(&block["name"])].envelope().unwrap();
                changed.block_id = blocks[same].id();
                let changed = OpaqueBlock::from_envelope(&changed).unwrap();
                blocks.insert(text(&block["name"]), changed);
            }
        }
        Run {
            fixture,
            world,
            frames: Frames::default(),
            topics,
            blocks,
            peers: BTreeMap::new(),
            subscribers: BTreeMap::new(),
            cursors: BTreeMap::new(),
        }
    }

    fn connect(&self) -> Peer {
        let link = Box::new(self.world.link().unwrap());
        Peer::new(Box::new(Recorded(link, Rc::clone(&self.frames))))
    }

    fn reader(&self, topic: &str) -> Peer {
        let mut peer = self.connect();
        peer.ok(self.topics[topic].open());
        peer
    }

    fn admission(&self, by: &str, topic: &str) -> Option<AdmissionGrant> {
        let in_topic = &self.topics[topic];
        if by == "admin" {
            return Some(in_topic.admin_grant());
        }
        let mut all = self.fixture["admissions"].as_array().unwrap().iter();
        let admission = all.find(|a| a["of"] == by && a["to"] == topic)?;
        let validity = Validity {
            not_before: admission["from"].as_u64().unwrap_or(0),
            not_after: admission["until"].as_u64().unwrap_or(u64::MAX),
        };
        let signer = key(admission["signedBy"].as_str().unwrap_or("admin"));
        let holder = key(by).public();
        let (id, epoch) = (in_topic.topic, in_topic.epoch);
        let mut grant = AdmissionGrant::sign(&signer, id, epoch, Some(&holder), validity).unwrap();
        if let Some(name) = admission["inTheNameOf"].as_str() {
            grant.admin = key(name).public().to_bytes();
        }
        Some(grant)
    }

    /// What the broker answers `by`. Whoever it does not admit tries as a reader.
    fn ask(
        &mut self,
        by: &'a str,
        topic: &'a str,
        request: Request,
    ) -> Result<Response, ErrorCode> {
        if !self.peers.contains_key(&(by, topic)) {
            let mut peer = self.connect();
            let admission = self.admission(by, topic);
            let admitted = admission.is_some_and(|a| peer.open(a, &key(by)).is_ok());
            if !admitted {
                let _ = peer.call(self.topics[topic].open());
                return peer.call(request);
            }
            self.peers.insert((by, topic), peer);
        }
        let peer = self.peers.get_mut(&(by, topic)).unwrap();
        peer.call(request)
    }

    fn block(&self, name: &str) -> &OpaqueBlock {
        &self.blocks[name]
    }

    /// That the last frames name the transition commit of `step`, and no topic it excludes.
    fn check_retired(&self, step: &Value, from: usize, retired_by: Option<CommitId>) {
        let expected = step["retiredBy"].as_str();
        let expected = expected.map(|c| self.block(c).commit_id());
        assert_eq!(retired_by, expected, "{step}");
        if !step["doesNotName"].is_null() {
            for topic in texts(&step["doesNotName"]) {
                let topic = self.topics[topic].topic;
                assert!(!contain(&self.frames.borrow()[from..], topic.as_bytes()));
            }
        }
    }

    fn step(&mut self, kind: &str, step: &'a Value) {
        let commits = |run: &Self, names| -> Vec<CommitId> {
            let names = texts(names).into_iter();
            names.map(|c| run.block(c).commit_id()).collect()
        };
        let outcome = |answer: &Result<Response, ErrorCode>| match answer {
            Ok(_) => assert_eq!(step["expect"], "accepted", "{step}"),
            Err(e) => assert_eq!(step["expect"], "refused", "{step}: {e:?}"),
        };
        let from = self.frames.borrow().len();
        match kind {
            "store" => {
                let names = texts(&step["blocks"]).into_iter();
                let blocks: Vec<_> = names.map(|b| self.block(b).clone()).collect();
                let topic = text(&step["in"]);
                let request = self.topics[topic].put(&blocks);
                outcome(&self.ask(text(&step["by"]), topic, request));
            }
            "fetch" => {
                let topic = text(&step["in"]);
                let mut peer = self.reader(topic);
                let topic = &self.topics[topic];
                let mut expected: Vec<_> = texts(&step["expect"])
                    .into_iter()
                    .map(|b| self.block(b).clone())
                    .collect();
                let mut found = if step["digests"].is_null() {
                    let names = texts(&step["identifiers"]).into_iter();
                    let ids: Vec<_> = names.map(|b| self.block(b).id()).collect();
                    peer.fetch(topic, &ids)
                } else {
                    let request = Request::CommitGet {
                        topic: topic.topic,
                        commits: commits(self, &step["digests"]),
                    };
                    match peer.call(request) {
                        Ok(Response::Commits { found, .. }) => found,
                        other => panic!("{step}: {other:?}"),
                    }
                };
                found.sort_by_key(OpaqueBlock::id);
                expected.sort_by_key(OpaqueBlock::id);
                assert_eq!(found, expected, "{step}");
            }
            "announce" => {
                let (by, topic) = (text(&step["by"]), text(&step["in"]));
                let root = self.block(text(&step["commit"]));
                let (commit, id) = (root.commit_id(), root.id());
                let signer = key(step["signedBy"].as_str().unwrap_or(by));
                let about = &self.topics[topic];
                let mut event = PublishEvent::sign(&signer, about.topic, about.epoch, commit, id);
                if let Some(name) = step["inTheNameOf"].as_str() {
                    event.publisher = key(name).public().to_bytes();
                }
                let answer = self.ask(by, topic, Request::PublishEvent(event));
                outcome(&answer);
                if let Ok(Response::Published { cursor, .. }) = answer {
                    self.cursors.insert((topic, commit), cursor);
                }
            }
            "subscribe" => {
                let topic = text(&step["to"]);
                let after = step["after"].as_str();
                let after = after.map(|c| self.cursors[&(topic, self.block(c).commit_id())]);
                let mut peer = self.reader(topic);
                peer.ok(self.topics[topic].subscribe(after));
                self.subscribers.insert(text(&step["as"]), peer);
            }
            "hears" => {
                let peer = self.subscribers.get_mut(text(&step["as"])).unwrap();
                let heard = peer.pushes();
                let expected = commits(self, &step["announced"]);
                assert_eq!(announced(&heard), expected, "{step}");
                let retired = heard.iter().find_map(|i| match i {
                    Incoming::TopicRetired {
                        transition_commit, ..
                    } => Some(*transition_commit),
                    _ => None,
                });
                self.check_retired(step, from, retired);
            }
            "list" => {
                let topic = text(&step["in"]);
                let mut peer = self.reader(topic);
                let page = peer.page(&self.topics[topic], None);
                let listed: Vec<_> = page.events.iter().map(|e| e.commit).collect();
                assert_eq!(listed, commits(self, &step["announced"]), "{step}");
                assert!(!page.more);
                self.check_retired(step, from, page.retired_by);
            }
            "endEpoch" => {
                let (by, topic) = (text(&step["by"]), text(&step["of"]));
                let about = |t: &str| (self.topics[t].topic, self.topics[t].epoch);
                let commit = self.block(text(&step["with"])).commit_id();
                let (old, new) = (about(topic), about(text(&step["next"])));
                let advance = EpochAdvance::sign(&key(by), old, new, commit, false).unwrap();
                outcome(&self.ask(by, topic, Request::EpochAdvance(advance)));
            }
            _ => panic!("unknown step {kind}"),
        }
    }
}

fn contain(frames: &[Vec<u8>], id: &[u8]) -> bool {
    let mut frames = frames.iter();
    frames.any(|frame| frame.windows(id.len()).any(|part| part == id))
}

#[test]
fn relay_fixtures() {
    let manifest = load("manifest.json");
    let files = texts(&manifest["classes"]["relay"]);
    assert!(!files.is_empty());
    for path in files {
        println!("{path}");
        let fixture = load(path);
        let mut run = Run::new(&fixture);
        for step in fixture["steps"].as_array().unwrap() {
            let (kind, step) = step.as_object().unwrap().iter().next().unwrap();
            match step.as_u64() {
                Some(time) if kind == "clock" => run.world.clock.store(time, Ordering::Relaxed),
                _ => run.step(kind, step),
            }
        }
        // Whatever a peer and the relay exchange, it names no repository and no branch.
        let any = run.topics.values().next().unwrap();
        let frames = run.frames.borrow();
        assert!(contain(&frames, any.topic.as_bytes()));
        assert!(!contain(&frames, any.repo.as_bytes()));
        assert!(!contain(&frames, any.branch.as_bytes()));
    }
}
