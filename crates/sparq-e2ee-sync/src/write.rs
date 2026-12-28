//! Edits, lost writes and epochs.

use crate::access::Access;
use crate::client::{note_used, random_replica, schema, Changes, Held, TopicKey};
use crate::record::{commit_name, ClientRecord, Used, CLIENT};
use crate::{Client, Error, Store};
use oxrdf::Quad;
use sparq_crdt::{
    Admission, CanonicalQuad, DeltaEnvelope, Dot, EnvelopeId, EvaluationContext, LocalDelta,
    ReplicaId, SkolemBase,
};
use sparq_e2ee_ng::crdt::DELTA_LIMITS;
use sparq_e2ee_ng::envelope::{BlockContext, ObjectKind};
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::{CommitId, Epoch};
use sparq_e2ee_ng::object::ObjectLimits;
use sparq_e2ee_ng::repo::{CommitDraft, SealedCommit, MAX_OPERATION_LEN};
use sparq_e2ee_ng::sign::{SecretSigningKey, PUBLIC_KEY_LEN};
use sparq_engine::QueryBudget;
use std::collections::BTreeMap;

/// The namespace of the IRIs that stand for blank nodes. All members have to use the
/// same one, and nobody may make up IRIs in it.
pub const SKOLEM_BASE: &str = "urn:jeswr:w3id:e2ee-ng:draft:2026-07:genid/";

/// An edit of this client that does not count: its epoch was closed without it, or
/// by a transition that lost to a competing one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostWrite {
    /// The commit.
    pub commit: CommitId,
    /// The epoch it was written in.
    pub epoch: Epoch,
    /// Quads it added.
    pub inserted: Vec<CanonicalQuad>,
    /// Quads it removed.
    pub removed: Vec<CanonicalQuad>,
}

impl<S: Store> Client<S> {
    /// Insert and delete quads as one change. It is stored when this returns, and
    /// [`Self::sync`] publishes it. `None` if there is nothing to insert or delete.
    ///
    /// A quad in both lists ends up present. Blank nodes are refused, since their
    /// labels mean nothing to other members.
    pub fn edit(
        &mut self,
        insert: impl IntoIterator<Item = Quad>,
        delete: impl IntoIterator<Item = Quad>,
    ) -> Result<Option<CommitId>, Error> {
        let canonical = |quad: Quad| CanonicalQuad::from_quad(&quad, DELTA_LIMITS.max_quad_bytes);
        let insert = insert
            .into_iter()
            .map(canonical)
            .collect::<Result<Vec<_>, _>>()?;
        let delete = delete
            .into_iter()
            .map(canonical)
            .collect::<Result<Vec<_>, _>>()?;
        self.author(|client, _, _| Ok(client.data.state().crdt().state().prepare(insert, delete)))
    }

    /// Evaluate a SPARQL Update request once, on the local dataset, and make the
    /// quads it deletes and inserts one change, as [`Self::edit`] does. Other members
    /// apply those quads and never evaluate the request. `None` if it has no effect.
    ///
    /// New blank nodes become IRIs under [`SKOLEM_BASE`]. They contain the ids of the
    /// repository, the branch and this client's replica, so mind where you export
    /// them to. Graph management (`CLEAR`, `DROP`, `LOAD` and the like) and
    /// `SERVICE` are refused.
    pub fn update(
        &mut self,
        request: &str,
        budget: &QueryBudget,
    ) -> Result<Option<CommitId>, Error> {
        let skolem = SkolemBase::new(SKOLEM_BASE)?;
        self.author(|client, envelope, admission| {
            let context = EvaluationContext {
                envelope,
                admission,
                skolem: &skolem,
                limits: &DELTA_LIMITS,
            };
            let data = client.data.state();
            let look_up = |id: &EnvelopeId| Ok(client.payload_of(id));
            Ok(data
                .view()
                .evaluate(data.crdt().state(), request, context, budget, look_up)?)
        })
    }

    /// The payload of the commit that counts and carries an envelope.
    fn payload_of(&self, envelope: &EnvelopeId) -> Option<Vec<u8>> {
        let (repo, crdt) = (self.repo.as_ref()?, self.data.state().crdt());
        self.kept
            .iter()
            .filter(|(_, kept)| self.counts(kept))
            .find_map(|(id, kept)| {
                let [payload] = repo.payloads(id)? else {
                    return None;
                };
                let found = crdt.decode(kept.topic.0, payload).ok()?;
                (found.id() == *envelope).then(|| payload.clone())
            })
    }

    /// Commit a change under the next unused identities.
    fn author(
        &mut self,
        prepare: impl FnOnce(&Self, &EnvelopeId, &Admission) -> Result<LocalDelta, Error>,
    ) -> Result<Option<CommitId>, Error> {
        self.check_writable()?;
        self.check_lineage()?;
        // Not from the dataset, which can lose changes again.
        let (sequence, counter) = self.used.get(&self.replica).copied().unwrap_or_default();
        let id = EnvelopeId::new(self.replica.clone(), next(sequence)?)?;
        let (epoch, _) = self.current_topic().ok_or(Error::NotReady)?;
        let crdt = self.data.state().crdt();
        let admission = Admission::new(crdt.dataset().clone(), epoch.0);
        let delta = prepare(self, &id, &admission)?;
        if delta.is_empty() {
            return Ok(None);
        }
        let envelope = delta.seal(crdt.state(), &admission, &id, counter, &DELTA_LIMITS)?;
        self.write(&envelope).map(Some)
    }

    fn write(&mut self, envelope: &DeltaEnvelope) -> Result<CommitId, Error> {
        let key = self.current_topic().ok_or(Error::NotReady)?;
        let repo = self.repo.as_ref().ok_or(Error::NotReady)?;
        let draft = repo
            .draft(vec![envelope.encode()])
            .map_err(|_| Error::EpochClosed)?;
        let counter = envelope
            .adds()
            .iter()
            .map(|add| add.dot.counter())
            .max()
            .unwrap_or(0);
        let (replica, sequence) = (envelope.origin().clone(), envelope.sequence());
        self.append(
            key,
            &draft,
            None,
            Used {
                replica,
                sequence,
                counter,
                discarded: false,
            },
        )
    }

    /// Seal a commit as `admin` or as a publisher, store it, and only then let it
    /// count.
    fn append(
        &mut self,
        key: TopicKey,
        draft: &CommitDraft,
        admin: Option<&SecretSigningKey>,
        own: Used,
    ) -> Result<CommitId, Error> {
        let topic = self.topics.get(&key).ok_or(Error::ReadOnly)?;
        let (k_read, writer) = (&topic.k_read, topic.writer.as_ref().map(|w| &w.key));
        let author = admin.or(writer).ok_or(Error::ReadOnly)?;
        let sealed = draft.seal(k_read, author)?;
        let opened = sealed.open(k_read, &draft.scope)?;
        let (id, held) = (
            opened.id(),
            Held {
                topic: key,
                sealed,
                opened,
            },
        );
        note_used(&mut self.used, &own);
        self.keep(held.clone(), Some(own))?;
        self.admit(vec![held], &mut Changes::default())?;
        self.refresh()?;
        Ok(id)
    }

    /// Whether this client is a publisher of the current epoch.
    // preflight-allow: guard-untested — tests/epochs.rs fails without it, by behaviour
    pub(crate) fn check_author(&self) -> Result<(), Error> {
        self.check_usable()?;
        let authority = self.repo.as_ref().ok_or(Error::NotReady)?.authority();
        let topic = self.topics.get(&(authority.epoch, authority.topic));
        let key = topic
            .and_then(|t| t.writer.as_ref())
            .map(|w| w.key.public().to_bytes());
        if key.is_none_or(|key| !authority.publishers.contains(&key)) {
            return Err(Error::ReadOnly);
        }
        Ok(())
    }

    fn check_writable(&self) -> Result<(), Error> {
        self.check_author()?;
        if !self.is_latest_epoch() {
            return Err(Error::EpochClosed);
        }
        // The admin may have signed another secret in the transition than in the grant.
        let (key, repo) = (self.current_topic(), self.repo.as_ref());
        if let (Some(topic), Some(repo)) = (key.and_then(|k| self.topics.get(&k)), repo) {
            repo.confirm_read_secret(&topic.grant, &topic.k_read)?;
        }
        Ok(())
    }

    /// Go on under a new replica id if the branch does not have exactly the changes
    /// made under the present one. If it has more, this store was copied or replaced by
    /// an old copy. If it lacks some, each later edit would have to list what it does
    /// have, until that no longer fits.
    fn check_lineage(&mut self) -> Result<(), Error> {
        let (_, counter) = self.used.get(&self.replica).copied().unwrap_or_default();
        let clock = self.data.state().crdt().state().context().clock();
        let unbroken = clock.get(&self.replica).copied().unwrap_or(0);
        if unbroken < counter || !self.is_only_ours(&self.replica) {
            self.renew_replica()?;
        }
        Ok(())
    }

    /// Whether nothing is known that another store did under an own replica id. If there
    /// is, identities that are unused here can be used there.
    fn is_only_ours(&self, replica: &ReplicaId) -> bool {
        let (sequence, counter) = self.used.get(replica).copied().unwrap_or_default();
        let crdt = self.data.state().crdt();
        !self.shared.contains(replica)
            && crdt.frontier().max_counter(replica) <= sequence
            && crdt.state().context().max_counter(replica) <= counter
    }

    fn renew_replica(&mut self) -> Result<(), Error> {
        let record = ClientRecord {
            trust: self.branch.trust,
            replica: random_replica(),
        };
        self.save(CLIENT, &record.encode(), true)?;
        self.replica = record.replica;
        Ok(())
    }

    // ----- lost writes -----------------------------------------------------

    /// The edits of this client that do not count and whose effect is not in the
    /// dataset, in the order they were made. Show them to the user, who chooses
    /// between [`Self::reissue_lost`] and [`Self::discard_lost`].
    ///
    /// If there are [`Self::conflicting_transitions`], ask before making them again:
    /// somebody else may have the admin key, and the new epoch other members.
    pub fn lost_writes(&self) -> Result<Vec<LostWrite>, Error> {
        let write = |(commit, envelope): (CommitId, DeltaEnvelope)| LostWrite {
            commit,
            epoch: Epoch(envelope.epoch()),
            inserted: envelope.adds().iter().map(|add| add.quad.clone()).collect(),
            removed: envelope
                .removes()
                .iter()
                .map(|remove| remove.quad.clone())
                .collect(),
        };
        Ok(self.lost()?.into_iter().map(write).collect())
    }

    fn lost(&self) -> Result<Vec<(CommitId, DeltaEnvelope)>, Error> {
        let mut lost = Vec::new();
        for (id, kept) in &self.kept {
            let undecided = kept.own.as_ref().is_some_and(|own| !own.discarded);
            // One that waits for its parents is not lost.
            if undecided && self.verdict(kept) == Some(false) {
                let envelope = self.envelope(kept.topic, &self.record(id)?.sealed)?;
                lost.extend(envelope.filter(|e| self.would_change(e)).map(|e| (*id, e)));
            }
        }
        lost.sort_by(|(_, a), (_, b)| (a.origin(), a.sequence()).cmp(&(b.origin(), b.sequence())));
        Ok(lost)
    }

    /// The change in a commit; `None` for a transition or an empty commit.
    pub(crate) fn envelope(
        &self,
        key: TopicKey,
        sealed: &SealedCommit,
    ) -> Result<Option<DeltaEnvelope>, Error> {
        let topic = self.topics.get(&key).ok_or(Error::ReadOnly)?;
        let scope = self.scope(key.0);
        let opened = sealed.open(&topic.k_read, &scope)?;
        let [operation] = &sealed.operations[..] else {
            return Ok(None);
        };
        if opened.transition().is_some() {
            return Ok(None);
        }
        let ctx = BlockContext {
            repo: scope.repo,
            branch: scope.branch,
            epoch: scope.epoch,
            kind: ObjectKind::Operation,
        };
        let limits = ObjectLimits {
            max_plaintext_len: MAX_OPERATION_LEN,
            ..ObjectLimits::default()
        };
        let payload = operation.open(&topic.k_read, &ctx, limits)?;
        Ok(Some(self.data.state().crdt().decode(key.0, &payload)?))
    }

    /// Whether the dataset lacks some effect of a change.
    fn would_change(&self, envelope: &DeltaEnvelope) -> bool {
        let state = self.data.state().crdt().state();
        let unseen = |dot: &Dot| !state.context().contains(dot);
        let live = |quad, dot| state.dots(quad).is_some_and(|dots| dots.contains(dot));
        envelope.adds().iter().any(|add| unseen(&add.dot))
            || envelope.removes().iter().any(|remove| {
                remove
                    .dots
                    .iter()
                    .any(|dot| unseen(dot) || live(&remove.quad, dot))
            })
    }

    /// Make the [lost writes](Self::lost_writes) again in the current epoch, as the
    /// same changes: they still do not undo what others did meanwhile. Returns the
    /// new commits.
    pub fn reissue_lost(&mut self) -> Result<Vec<CommitId>, Error> {
        self.check_writable()?;
        if !self.is_only_ours(&self.replica) {
            self.renew_replica()?;
        }
        let (epoch, _) = self.current_topic().ok_or(Error::NotReady)?;
        let mut commits = Vec::new();
        let mut moved = BTreeMap::new();
        for (id, lost) in self.lost()? {
            // Competing epochs can both have closed without the same change.
            if !self.would_change(&lost) {
                continue;
            }
            let ours = self.is_only_ours(lost.origin());
            let origin = if ours { lost.origin() } else { &self.replica };
            let (sequence, mut counter) = self.used.get(origin).copied().unwrap_or_default();
            let mut adds = lost.adds().to_vec();
            if !ours {
                // Another store can have used the same dots for something else.
                for add in &mut adds {
                    counter = next(counter)?;
                    let dot = Dot::new(origin.clone(), counter)?;
                    moved.insert(std::mem::replace(&mut add.dot, dot.clone()), dot);
                }
            }
            let (mut basis, mut removes) = (lost.basis().clone(), lost.removes().to_vec());
            for remove in &mut removes {
                // It may remove what an earlier one of these edits added.
                let new = remove.dots.iter().filter_map(|dot| moved.get(dot));
                let new: Vec<Dot> = new.cloned().collect();
                new.iter().for_each(|dot| basis.insert(dot.clone()));
                remove.dots.extend(new);
            }
            let envelope = DeltaEnvelope::new(
                lost.dataset().clone(),
                epoch.0,
                origin.clone(),
                next(sequence)?,
                basis,
                adds,
                removes,
            )?;
            // What fails here would be skipped by every replica.
            self.data.state().crdt().decode(epoch, &envelope.encode())?;
            commits.push(self.write(&envelope)?);
            if !ours {
                // The dataset does not show that this one was made again.
                self.discard(&id)?;
            }
        }
        Ok(commits)
    }

    /// Give up the [lost writes](Self::lost_writes).
    pub fn discard_lost(&mut self) -> Result<(), Error> {
        self.check_usable()?;
        for (id, _) in self.lost()? {
            self.discard(&id)?;
        }
        Ok(())
    }

    fn discard(&mut self, id: &CommitId) -> Result<(), Error> {
        let mut record = self.record(id)?;
        if let Some(own) = &mut record.own {
            own.discarded = true;
        }
        self.save(&commit_name(id, true), &record.encode(), true)?;
        if let Some(kept) = self.kept.get_mut(id) {
            kept.own = record.own;
        }
        Ok(())
    }

    // ----- epochs ----------------------------------------------------------

    /// As the admin, close the current epoch and begin the next one. This is how
    /// members are removed and publishers admitted. `next` is the admin's own access
    /// to publish in it, with a fresh topic and read secret. **Keep it safely before
    /// this call**: the store has no keys, and does not open without it.
    ///
    /// It fails with [`Error::EpochClosed`] if another device began the next epoch, as far
    /// as is known here. After a failed write open the client again, with `next` as well,
    /// then sync and call this again.
    ///
    /// Then sync, and give the remaining members their access to the new epoch.
    /// Sync before this call, too: edits that have not arrived here will not count,
    /// and their authors have to make them again.
    pub fn begin_epoch(
        &mut self,
        next: &Access,
        publishers: Vec<[u8; PUBLIC_KEY_LEN]>,
        policy: HistoryPolicy,
    ) -> Result<CommitId, Error> {
        self.check_usable()?;
        let admin = self.admin.as_ref().ok_or(Error::ReadOnly)?;
        let admin = SecretSigningKey::from_seed(admin.to_seed());
        let (epoch, _) = self.current_topic().ok_or(Error::NotReady)?;
        if !self.unpublished().is_empty() {
            return Err(Error::Unpublished);
        }
        let grant = &next.capability.grant;
        let uploader = next
            .capability
            .publisher_key()
            .map(|key| key.public().to_bytes());
        if grant.epoch != epoch.next()
            || next.admission.is_none()
            || uploader.is_none_or(|key| !publishers.contains(&key))
        {
            return Err(schema("not access for a publisher of the next epoch"));
        }
        let scope = grant.branch_scope();
        let topic = scope.iter().find(|e| e.branch == self.branch.trust.branch);
        let branch = &self.branch.trust.branch;
        let k_read = next.capability.read_secret_for(branch, grant.epoch);
        let k_read = k_read.ok_or(schema("capability does not cover this branch"))?;
        let key = (
            grant.epoch,
            topic
                .ok_or(schema("capability does not cover this branch"))?
                .topic,
        );
        if self.awaited_epochs().any(|granted| *granted != key) {
            // Another device of the admin began it.
            return Err(Error::EpochClosed);
        }
        let repo = self.repo.as_ref().ok_or(Error::NotReady)?;
        let mut draft = repo.draft_transition(&admin, key.1, k_read, publishers, policy)?;
        if policy == HistoryPolicy::HistoryRekeyed {
            draft.snapshot = Some(self.data.transition_snapshot(repo)??);
        }
        self.add_access(next)?;
        let (sequence, counter) = self.used.get(&self.replica).copied().unwrap_or_default();
        let own = Used {
            replica: self.replica.clone(),
            sequence,
            counter,
            discarded: false,
        };
        self.append(key, &draft, Some(&admin), own)
    }
}

fn next(counter: u64) -> Result<u64, Error> {
    counter.checked_add(1).ok_or(schema("counters are used up"))
}
