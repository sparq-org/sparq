//! Whether the snapshots that others start from say what the history here says.

use crate::client::TopicKey;
use crate::record::{comparison_name, ComparisonRecord};
use crate::{Client, Error, Store};
use sparq_e2ee_ng::crdt::CrdtDataset;
use sparq_e2ee_ng::ids::CommitId;
use sparq_e2ee_ng::object::SealedObject;
use sparq_e2ee_ng::repo::{Apply, OpenedCommit, Snapshot};
use std::collections::BTreeMap;

/// What a snapshot says about the time before its epoch, compared with the history here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotCheck {
    /// No broker had all of it yet.
    Pending,
    /// The same.
    Same,
    /// Something else. If both numbers are 0, only what decides about later edits differs.
    Different {
        /// Quads that are here and not in the snapshot.
        missing: u64,
        /// Quads that are in the snapshot and not here.
        added: u64,
    },
    /// Nothing that a member could start from, or it is larger than
    /// [`Settings::snapshot`](crate::Settings::snapshot) allows here.
    Unusable,
}

impl SnapshotCheck {
    pub(crate) fn is_wrong(&self) -> bool {
        matches!(
            self,
            SnapshotCheck::Different { .. } | SnapshotCheck::Unusable
        )
    }
}

impl<S: Store> Client<S> {
    /// The snapshots that epochs of this history began with, by the transition that carries
    /// them. A member that joins starts from one and cannot check it. So [`Self::sync`]
    /// compares each with the history here, once. The outcome changes nothing else.
    ///
    /// Those that this client made or started from are left out. If it started from one, and
    /// a later one differs, either can be wrong.
    pub fn snapshots(&self) -> BTreeMap<CommitId, SnapshotCheck> {
        let counts = |id: &CommitId| self.kept.get(id).is_some_and(|k| self.counts(k));
        let counting = self.snapshots.iter().filter(|(id, _)| counts(id));
        counting.map(|(id, check)| (*id, *check)).collect()
    }

    /// The commit whose snapshot this client started from. `None` if it has the whole history,
    /// or did not find where to start yet.
    ///
    /// To know that the snapshot is right, ask a member whom you trust, and who has the
    /// history, to look for exactly this commit in [`Self::snapshots`]: it has to be
    /// [`SnapshotCheck::Same`] there. Do not compare it on a channel that the admin or a
    /// broker controls.
    pub fn started_from(&self) -> Option<CommitId> {
        self.start
    }

    /// The commits whose snapshots are to be fetched and compared, the oldest first.
    pub(crate) fn pending_snapshots(&self) -> Result<Vec<(TopicKey, OpenedCommit)>, Error> {
        let mut pending = Vec::new();
        for (id, check) in self.snapshots() {
            if check == SnapshotCheck::Pending {
                let held = self.find(&id)?;
                pending.extend(held.map(|held| (held.topic, held.opened)));
            }
        }
        pending.sort_by_key(|(topic, _)| *topic);
        Ok(pending)
    }

    /// Compare a snapshot, or take note that it is unusable. Returns it if it is the same.
    pub(crate) fn compare(
        &mut self,
        id: &CommitId,
        found: sparq_e2ee_ng::Result<(SealedObject, Snapshot)>,
    ) -> Result<Option<SealedObject>, Error> {
        let Ok((object, snapshot)) = found else {
            // That can be due to a local limit, so it is not kept.
            self.snapshots.insert(*id, SnapshotCheck::Unusable);
            return Ok(None);
        };
        let trust = &self.branch.trust;
        let [mut ours, mut theirs] = [(); 2].map(|()| CrdtDataset::new(&trust.repo, &trust.branch));
        let expected = self
            .repo
            .as_ref()
            .and_then(|repo| repo.expected_snapshot(id, &mut ours).ok());
        let Some(expected) = expected else {
            // It stopped counting while the snapshot was fetched.
            return Ok(None);
        };
        let check = if expected? == snapshot {
            SnapshotCheck::Same
        } else if theirs.restore(Some(&snapshot)).is_err() {
            SnapshotCheck::Unusable
        } else {
            let [ours, theirs] = [ours.state(), theirs.state()];
            SnapshotCheck::Different {
                missing: ours.quads().filter(|q| !theirs.contains(q)).count() as u64,
                added: theirs.quads().filter(|q| !ours.contains(q)).count() as u64,
            }
        };
        self.snapshots.insert(*id, check);
        let record = ComparisonRecord {
            commit: *id,
            check,
            blocks: object.blocks.iter().map(|b| b.block_id).collect(),
        };
        self.save(&comparison_name(id), &record.encode(), false)?;
        Ok((check == SnapshotCheck::Same).then_some(object))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{Changes, Held};
    use crate::record::Used;
    use crate::{BranchKeys, Connection, Invitation, MemoryStore, Settings, SyncReport};
    use sparq_e2ee_ng::broker_protocol::{BrokerTransport, OpaqueBlock, Response, WireLimits};
    use sparq_e2ee_ng::capability::Validity;
    use sparq_e2ee_ng::envelope::{BlockContext, ObjectKind};
    use sparq_e2ee_ng::epoch::HistoryPolicy::HistoryRekeyed;
    use sparq_e2ee_ng::ids::{BlockId, ObjectId};
    use sparq_e2ee_ng::object::seal_object;
    use sparq_e2ee_ng::repo::{CommitDraft, FrontierLabel, Materialized, ReplayCommit};
    use sparq_e2ee_ng::sign::SecretSigningKey;
    use sparq_e2ee_ng_broker::{Broker, BrokerConfig, MemoryTransport};
    use sparq_engine::QueryBudget;
    use std::io;
    use std::sync::{Arc, Mutex};
    use SnapshotCheck::{Different, Pending, Same, Unusable};

    type Replica = Client<MemoryStore>;
    type Shared = Arc<Mutex<Broker>>;

    const VALIDITY: Validity = Validity {
        not_before: 0,
        not_after: 9,
    };

    fn open(store: MemoryStore, invitation: Invitation, settings: Settings) -> Replica {
        let Invitation { branch, access } = invitation;
        Client::open(store, branch, &access, settings).unwrap()
    }

    /// Hides a block, and counts those that come through.
    struct Link {
        broker: MemoryTransport<fn() -> u64>,
        hidden: Option<BlockId>,
        blocks: usize,
    }

    impl BrokerTransport for &mut Link {
        fn send(&mut self, frame: &[u8]) -> io::Result<()> {
            self.broker.send(frame)
        }

        fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
            let Some(frame) = self.broker.recv()? else {
                return Ok(None);
            };
            let limits = WireLimits::default().parser_limits();
            let (id, mut response) = Response::decode(&frame, limits).unwrap();
            let hides = |block: &OpaqueBlock| Some(block.id()) == self.hidden;
            match &mut response {
                Response::Blocks { found, missing, .. } => {
                    missing.extend(found.iter().filter(|b| hides(b)).map(OpaqueBlock::id));
                    found.retain(|b| !hides(b));
                    self.blocks += found.len();
                }
                Response::Commits { found, missing, .. } => {
                    let hidden = found.iter().filter(|b| hides(b));
                    missing.extend(hidden.map(OpaqueBlock::commit_id));
                    found.retain(|b| !hides(b));
                    self.blocks += found.len();
                }
                _ => {}
            }
            Ok(Some(response.encode(id)))
        }
    }

    /// Returns also how many blocks were fetched.
    fn sync_without(
        c: &mut Replica,
        broker: &Shared,
        hidden: Option<BlockId>,
    ) -> (SyncReport, usize) {
        let clock = (|| 1) as fn() -> u64;
        let mut link = Link {
            broker: MemoryTransport::connect(broker.clone(), clock).unwrap(),
            hidden,
            blocks: 0,
        };
        let mut connection = Connection::open(&mut link, Default::default()).unwrap();
        let report = c.sync(&mut connection, 1).unwrap();
        drop(connection);
        (report, link.blocks)
    }

    fn sync(c: &mut Replica, broker: &Shared) -> SyncReport {
        let (report, _) = sync_without(c, broker, None);
        assert!(report.complete && report.gaps.is_empty(), "{report:?}");
        report
    }

    fn update(c: &mut Replica, sparql: &str) {
        c.update(sparql, &QueryBudget::unlimited()).unwrap();
    }

    fn subjects(c: &Replica) -> usize {
        let query = "SELECT DISTINCT ?s { ?s ?p ?o }";
        let answer = c.query(query, &QueryBudget::unlimited()).unwrap();
        answer.result.rows.len()
    }

    /// The admin, and Bob, who has the history. Two statements, and nobody else knows them.
    fn members() -> (BranchKeys, Shared, Replica, Replica) {
        let keys = BranchKeys::generate(["bob"], VALIDITY).unwrap();
        let broker = Arc::new(Mutex::new(Broker::new(BrokerConfig::default()).unwrap()));
        let settings = Settings::default();
        let mut admin = open(MemoryStore::default(), keys.admin().unwrap(), settings);
        let mut bob = open(
            MemoryStore::default(),
            keys.writer("bob").unwrap(),
            settings,
        );
        update(
            &mut admin,
            "INSERT DATA { <urn:a> <urn:p> 1 . <urn:b> <urn:p> 1 }",
        );
        sync(&mut admin, &broker);
        sync(&mut bob, &broker);
        (keys, broker, admin, bob)
    }

    /// For a commit without an envelope.
    fn nothing_used(admin: &Replica) -> Used {
        Used {
            replica: admin.replica.clone(),
            sequence: 0,
            counter: 0,
            discarded: false,
            order: admin.own_contents.len() as u64,
            replaces: None,
        }
    }

    /// Begin the epoch of `next` with what `lie` makes of the transition.
    fn begin(
        admin: &mut Replica,
        next: &BranchKeys,
        lie: impl FnOnce(&mut CommitDraft),
    ) -> CommitId {
        let (epoch, policy) = (next.epoch(), HistoryRekeyed);
        let mut publishers = Vec::new();
        let members = next.writers().map(|name| next.writer(name).unwrap());
        for invitation in members.chain([next.admin().unwrap()]) {
            let mut access = invitation.access.iter().map(|a| &a.capability);
            let latest = access.find(|c| c.grant.epoch == epoch).unwrap();
            publishers.push(latest.publisher_key().unwrap().public().to_bytes());
        }
        for access in &next.admin().unwrap().access {
            admin.add_access(access).unwrap();
        }
        let (key, topic) = admin.topics.last_key_value().unwrap();
        let seed = admin.admin.as_ref().unwrap().to_seed();
        let (key, key_of_admin) = (*key, SecretSigningKey::from_seed(seed));
        let repo = admin.repo.as_ref().unwrap();
        let draft = repo.draft_transition(&key_of_admin, key.1, &topic.k_read, publishers, policy);
        let mut draft = draft.unwrap();
        draft.snapshot = Some(admin.data.transition_snapshot(repo).unwrap().unwrap());
        lie(&mut draft);
        let own = nothing_used(admin);
        admin.append(key, &draft, Some(&key_of_admin), own).unwrap()
    }

    /// Bob's access to the latest epoch.
    fn follow(bob: &mut Replica, next: &BranchKeys) {
        for access in &next.writer("bob").unwrap().access {
            bob.import(access).unwrap();
        }
    }

    #[test]
    fn a_snapshot_of_an_honest_admin_is_the_same_everywhere() {
        let (keys, broker, mut admin, mut bob) = members();
        let next = keys.next_epoch(["bob", "carol"], VALIDITY).unwrap();
        let one = next.begin(&mut admin, HistoryRekeyed).unwrap();
        update(&mut admin, "INSERT DATA { <urn:c> <urn:p> 1 }");
        sync(&mut admin, &broker);
        assert!(admin.snapshots().is_empty(), "it is its own");
        follow(&mut bob, &next);
        assert_eq!(bob.snapshots(), BTreeMap::new());
        assert_eq!(sync(&mut bob, &broker).wrong_snapshots, BTreeMap::new());
        assert_eq!(bob.snapshots(), BTreeMap::from([(one, Same)]));

        let invitation = next.writer("carol").unwrap();
        let mut carol = open(MemoryStore::default(), invitation, Settings::default());
        sync(&mut carol, &broker);
        assert_eq!(subjects(&carol), 3);
        assert!(carol.snapshots().is_empty(), "she started from it");
        assert_eq!(carol.started_from(), Some(one));
        assert_eq!((bob.started_from(), admin.started_from()), (None, None));

        // Carol can compare the next one with what she started from.
        let next = next.next_epoch(["bob", "carol"], VALIDITY).unwrap();
        let two = next.begin(&mut admin, HistoryRekeyed).unwrap();
        sync(&mut admin, &broker);
        follow(&mut bob, &next);
        for access in &next.writer("carol").unwrap().access {
            carol.import(access).unwrap();
        }
        sync(&mut bob, &broker);
        sync(&mut carol, &broker);
        assert_eq!(carol.snapshots(), BTreeMap::from([(two, Same)]));

        let invitation = next.writer("carol").unwrap();
        let carol = open(carol.store.clone(), invitation, Settings::default());
        assert_eq!(carol.started_from(), Some(one));

        // It is known after a restart, and nothing is fetched for it again.
        let both = BTreeMap::from([(one, Same), (two, Same)]);
        let invitation = || next.writer("bob").unwrap();
        let mut bob = open(bob.store.clone(), invitation(), Settings::default());
        assert_eq!(bob.snapshots(), both);
        assert_eq!(sync_without(&mut bob, &broker, None).1, 0);

        // Damage to what was kept of it only costs another comparison.
        let name = comparison_name(&two);
        let whole = bob.store.read(&name).unwrap();
        for damaged in [&[], &whole[..whole.len() - 1]] {
            let mut store = bob.store.clone();
            store.write(&name, damaged, true).unwrap();
            let mut bob = open(store, invitation(), Settings::default());
            let before = BTreeMap::from([(one, Same), (two, Pending)]);
            assert_eq!(bob.snapshots(), before);
            sync(&mut bob, &broker);
            assert_eq!(bob.snapshots(), both);
        }
    }

    /// The admin puts something into the snapshot, but not into the history.
    fn unfounded(
        admin: &mut Replica,
        next: &BranchKeys,
        add: impl FnOnce(&mut Replica),
    ) -> CommitId {
        let before = admin.repo.as_ref().unwrap().heads();
        add(admin);
        begin(admin, next, |draft| {
            draft.parents = before;
            draft.clock -= 1;
        })
    }

    #[test]
    fn a_snapshot_that_says_something_else_is_reported() {
        let edits = [
            ("INSERT DATA { <urn:x> <urn:p> 1 }", (0, 1)),
            ("DELETE DATA { <urn:a> <urn:p> 1 }", (1, 0)),
            (
                "DELETE WHERE { ?s ?p ?o } ; INSERT DATA { <urn:x> <urn:p> 1, 2, 3 }",
                (2, 3),
            ),
            // The same quads, but with other dots: an edit made at the same time as this
            // one has another effect on whoever starts there.
            ("INSERT DATA { <urn:a> <urn:p> 1 }", (0, 0)),
        ];
        for (edit, (missing, added)) in edits {
            let (keys, broker, mut admin, mut bob) = members();
            let next = keys.next_epoch(["bob"], VALIDITY).unwrap();
            let id = unfounded(&mut admin, &next, |admin| update(admin, edit));
            sync(&mut admin, &broker);
            bob.settings.prune = true;
            follow(&mut bob, &next);
            let wrong = BTreeMap::from([(id, Different { missing, added })]);
            assert_eq!(sync(&mut bob, &broker).wrong_snapshots, wrong, "{edit}");
            // Bob keeps what he has, and is told again.
            assert_eq!((subjects(&bob), bob.pruned_to()), (2, None));
            update(&mut bob, "INSERT DATA { <urn:c> <urn:p> 1 }");
            assert_eq!(sync(&mut bob, &broker).wrong_snapshots, wrong);
            let invitation = next.writer("bob").unwrap();
            let bob = open(bob.store.clone(), invitation, Settings::default());
            assert_eq!(bob.snapshots(), wrong);
        }
    }

    /// Carol cannot check what she starts from, but she sees that the next one contradicts it.
    #[test]
    fn the_next_epoch_shows_a_wrong_start() {
        let (keys, broker, mut admin, mut bob) = members();
        let one = keys.next_epoch(["bob", "carol"], VALIDITY).unwrap();
        let edit = "INSERT DATA { <urn:x> <urn:p> 1 , 2 }";
        let false_one = unfounded(&mut admin, &one, |admin| update(admin, edit));
        sync(&mut admin, &broker);
        let (store, invitation) = (MemoryStore::default(), one.writer("carol").unwrap());
        let mut carol = open(store, invitation, Settings::default());
        assert!(sync(&mut carol, &broker).wrong_snapshots.is_empty());
        assert_eq!(subjects(&carol), 3);

        let two = one
            .next_epoch(["bob", "carol", "carol 2"], VALIDITY)
            .unwrap();
        let right_one = two.begin(&mut admin, HistoryRekeyed).unwrap();
        sync(&mut admin, &broker);
        follow(&mut bob, &two);
        for access in &two.writer("carol").unwrap().access {
            carol.import(access).unwrap();
        }
        let wrong = |id, missing, added| BTreeMap::from([(id, Different { missing, added })]);
        assert_eq!(
            sync(&mut bob, &broker).wrong_snapshots,
            wrong(false_one, 0, 2)
        );
        assert_eq!(
            sync(&mut carol, &broker).wrong_snapshots,
            wrong(right_one, 2, 0)
        );
        let (store, invitation) = (MemoryStore::default(), two.writer("carol 2").unwrap());
        let mut carol = open(store, invitation, Settings::default());
        sync(&mut carol, &broker);
        assert_eq!(subjects(&carol), 2);
    }

    /// Which commits a snapshot contains, and how the epochs before it ended, decides what
    /// a new member takes for a part of the history.
    #[test]
    fn a_snapshot_with_the_right_quads_can_be_wrong() {
        let (keys, broker, mut admin, mut bob) = members();
        let next = keys.next_epoch(["bob"], VALIDITY).unwrap();
        let one = unfounded(&mut admin, &next, |admin| {
            let draft = admin.repo.as_ref().unwrap().draft(vec![]).unwrap();
            let (key, own) = (admin.current_topic().unwrap(), nothing_used(admin));
            admin.append(key, &draft, None, own).unwrap();
        });
        let next = next.next_epoch(["bob"], VALIDITY).unwrap();
        sync(&mut admin, &broker);
        let two = begin(&mut admin, &next, |draft| {
            let mut bytes = draft.snapshot.take().unwrap().encode();
            // The end of the digest of the transition that closed epoch 0.
            *bytes.last_mut().unwrap() ^= 1;
            draft.snapshot = Some(Snapshot::decode(&bytes).unwrap());
        });
        sync(&mut admin, &broker);
        follow(&mut bob, &next);
        let (missing, added) = (0, 0);
        let wrong = [one, two].map(|id| (id, Different { missing, added }));
        assert_eq!(sync(&mut bob, &broker).wrong_snapshots, wrong.into());
    }

    /// Saves something that is no dataset.
    struct Garbage;

    impl Apply for Garbage {
        type Error = ();

        fn restore(&mut self, _: Option<&Snapshot>) -> Result<(), ()> {
            Ok(())
        }

        fn apply(&mut self, _: &ReplayCommit<'_>) -> Result<(), ()> {
            Ok(())
        }

        fn save(&self, _: &FrontierLabel) -> Result<Vec<u8>, ()> {
            Ok(b"{}".to_vec())
        }
    }

    #[test]
    fn a_snapshot_that_nobody_can_start_from_is_reported() {
        let (keys, broker, mut admin, mut bob) = members();
        let next = keys.next_epoch(["bob"], VALIDITY).unwrap();
        let mut garbage = Materialized::new(Garbage);
        let repo = admin.repo.as_ref().unwrap();
        garbage.update(repo).unwrap();
        let garbage = garbage.transition_snapshot(repo).unwrap().unwrap();
        let id = begin(&mut admin, &next, |draft| draft.snapshot = Some(garbage));
        sync(&mut admin, &broker);
        bob.settings.prune = true;
        follow(&mut bob, &next);
        let wrong = BTreeMap::from([(id, Unusable)]);
        assert_eq!(sync(&mut bob, &broker).wrong_snapshots, wrong);
        assert_eq!(bob.pruned_to(), None);
        let invitation = next.writer("bob").unwrap();
        let bob = open(bob.store.clone(), invitation, Settings::default());
        assert_eq!(bob.snapshots(), wrong);
    }

    #[test]
    fn a_snapshot_that_is_too_large_here_is_compared_under_another_limit() {
        let (keys, broker, mut admin, bob) = members();
        let next = keys.next_epoch(["bob"], VALIDITY).unwrap();
        let id = next.begin(&mut admin, HistoryRekeyed).unwrap();
        sync(&mut admin, &broker);
        let mut settings = Settings::default();
        settings.snapshot.max_plaintext_len = 100;
        let invitation = || next.writer("bob").unwrap();
        let mut small = open(bob.store, invitation(), settings);
        let wrong = BTreeMap::from([(id, Unusable)]);
        assert_eq!(sync(&mut small, &broker).wrong_snapshots, wrong);
        let mut bob = open(small.store, invitation(), Settings::default());
        sync(&mut bob, &broker);
        assert_eq!(bob.snapshots(), BTreeMap::from([(id, Same)]));

        // It cannot be started from where it is too large, and nothing is dropped for it.
        for (settings, pruned) in [(settings, None), (Settings::default(), Some(id))] {
            for (keys, store) in [
                (next.writer("bob"), &bob.store),
                (next.admin(), &admin.store),
            ] {
                let mut client = open(store.clone(), keys.unwrap(), settings);
                client.settings.prune = true;
                sync(&mut client, &broker);
                assert_eq!((client.pruned_to(), subjects(&client)), (pruned, 2));
            }
        }
    }

    #[test]
    fn a_snapshot_that_the_broker_hides_is_compared_later() {
        let (keys, broker, mut admin, mut bob) = members();
        let next = keys.next_epoch(["bob"], VALIDITY).unwrap();
        let id = next.begin(&mut admin, HistoryRekeyed).unwrap();
        sync(&mut admin, &broker);
        let record = admin.record(&id).unwrap();
        let hidden = record.sealed.snapshot.unwrap().blocks[0].block_id;
        follow(&mut bob, &next);
        for prune in [false, true] {
            bob.settings.prune = prune;
            let (report, _) = sync_without(&mut bob, &broker, Some(hidden));
            assert!(report.complete && report.wrong_snapshots.is_empty());
            assert_eq!(bob.snapshots(), BTreeMap::from([(id, Pending)]));
            assert_eq!((subjects(&bob), bob.pruned_to()), (2, None));
        }
        // Only this block is fetched: what was compared is what is kept.
        assert_eq!(sync_without(&mut bob, &broker, None).1, 1);
        assert_eq!(bob.snapshots(), BTreeMap::from([(id, Same)]));
        assert_eq!((subjects(&bob), bob.pruned_to()), (2, Some(id)));
    }

    /// `id` sealed under another identifier, as anybody who can read it can do.
    fn sealed_again(bob: &Replica, id: &CommitId) -> Held {
        let record = bob.record(id).unwrap();
        let topic = (record.epoch, record.topic);
        let k_read = &bob.topics[&topic].k_read;
        let scope = bob.scope(record.epoch);
        let context = BlockContext {
            repo: scope.repo,
            branch: scope.branch,
            epoch: scope.epoch,
            kind: ObjectKind::Commit,
        };
        let mut sealed = record.sealed;
        let opened = sealed.open(k_read, &scope).unwrap();
        let plain = opened.commit().unwrap().encode();
        sealed.commit = seal_object(k_read, &context, &ObjectId::random(), &plain).unwrap();
        Held {
            topic,
            opened: sealed.open(k_read, &scope).unwrap(),
            sealed,
        }
    }

    #[test]
    fn own_edits_stay_what_they_were_without_the_history() {
        let (keys, broker, mut admin, mut bob) = members();
        bob.settings.prune = true;
        let edits = ["c", "d"].map(|name| {
            let sparql = format!("INSERT DATA {{ <urn:{name}> <urn:p> 1 }}");
            let id = bob.update(&sparql, &QueryBudget::unlimited()).unwrap();
            if name == "c" {
                sync(&mut bob, &broker);
                sync(&mut admin, &broker);
            }
            (id.unwrap(), Some(name == "c"))
        });
        let next = keys.next_epoch(["bob"], VALIDITY).unwrap();
        let start = next.begin(&mut admin, HistoryRekeyed).unwrap();
        sync(&mut admin, &broker);
        follow(&mut bob, &next);
        assert!(bob.topics.values().any(|topic| !topic.seen.is_empty()));
        // The broker does not have these any more.
        let gone = [1, 2].map(|n| CommitId([n; 32]));
        let old = *bob.topics.first_key_value().unwrap().0;
        bob.evicted.insert(gone[0], old);
        bob.unstored.insert(gone[1], old);
        sync_without(&mut bob, &broker, None);
        assert!(bob.evicted.is_empty() && bob.unstored.is_empty());
        let stored = bob.kept.values().flat_map(|kept| &kept.blocks);
        assert_eq!(bob.kept_blocks, stored.copied().collect());
        assert_eq!(bob.pruned_to(), Some(start));
        let old = &bob.topics.first_key_value().unwrap().1;
        assert!(old.seen.is_empty() && old.settled.is_empty() && old.wanted.is_empty());

        let judged = |bob: &Replica| edits.map(|(id, _)| (id, bob.verdict(&bob.kept[&id])));
        assert_eq!(judged(&bob), edits);
        for (id, _) in &edits {
            let copy = sealed_again(&bob, id);
            bob.admit(vec![copy], &mut Changes::default()).unwrap();
        }
        assert_eq!(judged(&bob), edits);
        let invitation = next.writer("bob").unwrap();
        let bob = open(bob.store.clone(), invitation, Settings::default());
        assert_eq!(judged(&bob), edits);
    }
}
