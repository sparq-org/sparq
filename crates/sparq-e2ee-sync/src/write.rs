//! Edits, lost writes and epochs.

use crate::access::Access;
use crate::client::{note_used, random_replica, schema, Changes, Held, TopicKey};
use crate::record::{commit_name, ClientRecord, Used, CLIENT};
use crate::{Client, Error, Store};
use oxrdf::Quad;
use sparq_crdt::{
    Admission, CanonicalQuad, DatasetState, DeltaEnvelope, Dot, EnvelopeId, EvaluationContext,
    LocalDelta, ObservedRemove, ReplicaId, SkolemBase,
};
use sparq_e2ee_ng::crdt::DELTA_LIMITS;
use sparq_e2ee_ng::envelope::{BlockContext, ObjectKind};
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::{CommitId, Epoch};
use sparq_e2ee_ng::object::ObjectLimits;
use sparq_e2ee_ng::repo::{CommitDraft, SealedCommit, MAX_OPERATION_LEN};
use sparq_e2ee_ng::sign::{SecretSigningKey, PUBLIC_KEY_LEN};
use sparq_engine::QueryBudget;
use std::collections::{BTreeMap, BTreeSet};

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

type Edit = (CommitId, DeltaEnvelope);

/// What [`Client::candidates`] finds.
struct Candidates {
    edits: Vec<Edit>,
    moved: Moves,
    /// Own replica ids with a dot that somebody else used for another quad than the
    /// lost edit did. If that quad was deleted since, nothing shows the conflict.
    taken: BTreeSet<ReplicaId>,
}

/// The dots that stood for one add in turn, linked both ways, since an earlier attempt
/// can count again. The other store may have used the same dot for a different quad, so
/// only follow moves of this quad.
#[derive(Default)]
struct Moves(BTreeMap<CanonicalQuad, BTreeMap<Dot, BTreeSet<Dot>>>);

impl Moves {
    /// `dots` of a removal of `quad`, and all that stood for the same adds.
    fn group(&self, quad: &CanonicalQuad, dots: &[Dot]) -> BTreeSet<Dot> {
        let mut group: BTreeSet<Dot> = dots.iter().cloned().collect();
        if let Some(moves) = self.0.get(quad) {
            let mut work = dots.to_vec();
            while let Some(dot) = work.pop() {
                for other in moves.get(&dot).into_iter().flatten() {
                    if group.insert(other.clone()) {
                        work.push(other.clone());
                    }
                }
            }
        }
        group
    }

    fn record(&mut self, old: &DeltaEnvelope, new: &DeltaEnvelope) -> Result<(), Error> {
        // LocalDelta has one add per quad. Reissuing keeps every add, and
        // DeltaEnvelope orders both lists by canonical quad first.
        let damaged = Error::Store("a replacement changed the added quads");
        if old.adds().len() != new.adds().len() {
            return Err(damaged);
        }
        for (a, b) in old.adds().iter().zip(new.adds()) {
            if a.quad != b.quad {
                return Err(damaged);
            }
            if a.dot != b.dot {
                let moves = self.0.entry(a.quad.clone()).or_default();
                for (dot, other) in [(&a.dot, &b.dot), (&b.dot, &a.dot)] {
                    let others = moves.entry(dot.clone()).or_default();
                    others.insert(other.clone());
                }
            }
        }
        Ok(())
    }
}

impl<S: Store> Client<S> {
    /// Insert and delete quads as one change. It is stored when this returns, or
    /// [as soon as the store says so](Self::persisted), and [`Self::sync`] publishes it.
    /// `None` if there is nothing to insert or delete.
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
        self.catch_up()?;
        self.check_writable()?;
        let replica = self.author_replica();
        // Not from the dataset, which can lose changes again.
        let (sequence, counter) = self.used.get(&replica).copied().unwrap_or_default();
        let id = EnvelopeId::new(replica.clone(), next(sequence)?)?;
        let (epoch, _) = self.current_topic().ok_or(Error::NotReady)?;
        let crdt = self.data.state().crdt();
        let admission = Admission::new(crdt.dataset().clone(), epoch.0);
        let delta = prepare(self, &id, &admission)?;
        if delta.is_empty() {
            return Ok(None);
        }
        let envelope = delta.seal(crdt.state(), &admission, &id, counter, &DELTA_LIMITS)?;
        self.use_replica(replica)?;
        self.write(&envelope, None).map(Some)
    }

    fn write(
        &mut self,
        envelope: &DeltaEnvelope,
        replaces: Option<CommitId>,
    ) -> Result<CommitId, Error> {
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
                order: self.own_contents.len() as u64,
                replaces,
            },
        )
    }

    /// Seal a commit as `admin` or as a publisher, store it, and only then let it
    /// count.
    pub(crate) fn append(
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
    fn author_replica(&self) -> ReplicaId {
        let (_, counter) = self.used.get(&self.replica).copied().unwrap_or_default();
        let clock = self.data.state().crdt().state().context().clock();
        let unbroken = clock.get(&self.replica).copied().unwrap_or(0);
        if unbroken < counter || !self.is_only_ours(&self.replica) {
            random_replica()
        } else {
            self.replica.clone()
        }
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

    fn use_replica(&mut self, replica: ReplicaId) -> Result<(), Error> {
        if replica == self.replica {
            return Ok(());
        }
        let record = ClientRecord {
            trust: self.branch.trust,
            replica,
        };
        self.save(CLIENT, &record.encode(), true)?;
        self.replica = record.replica;
        Ok(())
    }

    // ----- lost writes -----------------------------------------------------

    /// The edits of this client that do not count and whose effect is not in the
    /// dataset, in the order they were made. Only the latest attempt is listed,
    /// and only if none counts or waits for parents. Show them to the user, who chooses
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

    fn lost(&self) -> Result<Vec<Edit>, Error> {
        let mut found = self.candidates()?;
        let state = self.data.state().crdt().state();
        let mut edits = std::mem::take(&mut found.edits);
        edits.retain(|(_, edit)| self.would_change(state, edit, &found));
        Ok(edits)
    }

    /// The newest attempt in each family that stopped counting, in the order
    /// of the original edits. A removal may only become necessary when an
    /// earlier add is made again, so check its effect at the point of use.
    fn candidates(&self) -> Result<Candidates, Error> {
        let mut own: Vec<_> = self
            .kept
            .iter()
            .filter_map(|(id, kept)| Some((*id, kept, kept.own.as_ref()?)))
            .collect();
        own.sort_unstable_by_key(|(_, _, used)| used.order);
        let mut families = BTreeMap::new();
        for (id, kept, used) in own {
            let (first, lost) = match used.replaces {
                Some(old) => families
                    .remove(&old)
                    .ok_or(Error::Store("broken replacement link"))?,
                None => (used.order, true),
            };
            families.insert(
                id,
                (
                    first,
                    lost && self.verdict(kept) == Some(false) && !used.discarded,
                ),
            );
        }
        let mut tips: Vec<_> = families
            .into_iter()
            .filter_map(|(id, (first, lost))| lost.then_some((first, id)))
            .collect();
        tips.sort_unstable();
        let mut edits = Vec::new();
        for (_, id) in tips {
            if let Some(edit) = self.stored_envelope(&id)? {
                edits.push((id, self.with_earlier_removes(id, edit)?));
            }
        }

        let mut moved = Moves::default();
        if edits.iter().any(|(_, edit)| !edit.removes().is_empty()) {
            for (id, kept) in &self.kept {
                let Some(old) = kept.own.as_ref().and_then(|own| own.replaces) else {
                    continue;
                };
                let replica = |id: &CommitId| self.kept[id].own.as_ref().map(|o| &o.replica);
                if replica(&old) != replica(id) {
                    let read = |id| {
                        self.stored_envelope(id)?
                            .ok_or(Error::Store("missing edit"))
                    };
                    moved.record(&read(&old)?, &read(id)?)?;
                }
            }
        }
        let state = self.data.state().crdt().state();
        let adds = edits.iter().flat_map(|(_, edit)| edit.adds());
        let taken = adds
            .filter(|add| state.live_quad(&add.dot).is_some_and(|q| *q != add.quad))
            .map(|add| add.dot.replica().clone())
            .collect();
        Ok(Candidates {
            edits,
            moved,
            taken,
        })
    }

    /// The removals of all attempts at an edit. One of them can have left out a dot that
    /// was not live then, and it can be live again if another transition wins.
    fn with_earlier_removes(
        &self,
        id: CommitId,
        edit: DeltaEnvelope,
    ) -> Result<DeltaEnvelope, Error> {
        let replaces = |id: &CommitId| self.kept[id].own.as_ref().and_then(|own| own.replaces);
        let mut earlier = replaces(&id);
        if earlier.is_none() {
            return Ok(edit);
        }
        let mut dots: BTreeMap<CanonicalQuad, BTreeSet<Dot>> = BTreeMap::new();
        let mut add = |removes: &[ObservedRemove]| {
            for remove in removes {
                let quad = dots.entry(remove.quad.clone()).or_default();
                quad.extend(remove.dots.iter().cloned());
            }
        };
        add(edit.removes());
        while let Some(id) = earlier {
            let attempt = self.stored_envelope(&id)?;
            add(attempt.ok_or(Error::Store("missing edit"))?.removes());
            earlier = replaces(&id);
        }
        let mut basis = edit.basis().clone();
        for dot in dots.values().flatten() {
            basis.insert(dot.clone());
        }
        let removes = dots.into_iter().map(|(quad, dots)| ObservedRemove {
            quad,
            dots: dots.into_iter().collect(),
        });
        Ok(DeltaEnvelope::new(
            edit.dataset().clone(),
            edit.epoch(),
            edit.origin().clone(),
            edit.sequence(),
            basis,
            edit.adds().to_vec(),
            removes.collect(),
        )?)
    }

    fn stored_envelope(&self, id: &CommitId) -> Result<Option<DeltaEnvelope>, Error> {
        self.envelope(self.kept[id].topic, &self.record(id)?.sealed)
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

    fn is_ours(&self, replica: &ReplicaId, found: &Candidates) -> bool {
        self.is_only_ours(replica) && !found.taken.contains(replica)
    }

    /// Whether a removal of `quad` may name `dot`. If our replica id is not only ours,
    /// the dot can stand for an unrelated edit, unless it is live for the quad.
    fn may_remove(
        &self,
        state: &DatasetState,
        quad: &CanonicalQuad,
        dot: &Dot,
        found: &Candidates,
    ) -> bool {
        !self.used.contains_key(dot.replica())
            || match state.live_quad(dot) {
                Some(live) => live == quad,
                None => self.is_ours(dot.replica(), found),
            }
    }

    /// A shared dot in the context may represent an unrelated edit.
    fn would_change(&self, state: &DatasetState, edit: &DeltaEnvelope, found: &Candidates) -> bool {
        let context = state.context();
        let ours = self.is_ours(edit.origin(), found);
        edit.adds().iter().any(|add| {
            if ours {
                !context.contains(&add.dot)
            } else {
                state.live_quad(&add.dot) != Some(&add.quad)
            }
        }) || edit.removes().iter().any(|remove| {
            let group = found.moved.group(&remove.quad, &remove.dots);
            group.iter().any(|dot| {
                state.live_quad(dot) == Some(&remove.quad)
                    || (ours
                        && !context.contains(dot)
                        && self.may_remove(state, &remove.quad, dot, found))
            })
        })
    }

    /// Make the [lost writes](Self::lost_writes) again in the current epoch.
    /// For a shared replica id, give adds fresh dots and follow those moves in
    /// later removals, even after a restart. Returns the new commits.
    pub fn reissue_lost(&mut self) -> Result<Vec<CommitId>, Error> {
        self.catch_up()?;
        self.check_writable()?;
        let (epoch, _) = self.current_topic().ok_or(Error::NotReady)?;
        let found = self.candidates()?;
        let replica = if self.is_ours(&self.replica, &found) {
            self.replica.clone()
        } else {
            random_replica()
        };
        let edits = self.replacements(epoch, &replica, found)?;
        if edits.iter().any(|(_, edit)| edit.origin() == &replica) {
            self.use_replica(replica)?;
        }
        edits
            .into_iter()
            .map(|(id, edit)| self.write(&edit, Some(id)))
            .collect()
    }

    /// Check the whole batch before the first store write. Each removal sees
    /// the earlier replacements, just as it will when the commits are replayed.
    fn replacements(
        &self,
        epoch: Epoch,
        replica: &ReplicaId,
        mut found: Candidates,
    ) -> Result<Vec<Edit>, Error> {
        let edits = std::mem::take(&mut found.edits);
        let mut replacements = Vec::new();
        if edits.is_empty() {
            return Ok(replacements);
        }
        let crdt = self.data.state().crdt();
        let mut state = crdt.state().clone();
        let mut used = self.used.clone();
        for (id, lost) in edits {
            if !self.would_change(&state, &lost, &found) {
                continue;
            }
            let ours = self.is_ours(lost.origin(), &found);
            let origin = if ours { lost.origin() } else { replica };
            let (sequence, counter) = used.entry(origin.clone()).or_default();
            *sequence = next(*sequence)?;
            let mut adds = lost.adds().to_vec();
            if !ours {
                for add in &mut adds {
                    *counter = next(*counter)?;
                    add.dot = Dot::new(origin.clone(), *counter)?;
                }
            }
            let (mut basis, mut removes) = (lost.basis().clone(), lost.removes().to_vec());
            for remove in &mut removes {
                let mut group = found.moved.group(&remove.quad, &remove.dots);
                group.retain(|dot| self.may_remove(&state, &remove.quad, dot, &found));
                for dot in &group {
                    basis.insert(dot.clone());
                }
                remove.dots = group.into_iter().collect();
            }
            removes.retain(|remove| !remove.dots.is_empty());
            // would_change requires an add or at least one surviving removal.
            let envelope = DeltaEnvelope::new(
                lost.dataset().clone(),
                epoch.0,
                origin.clone(),
                *sequence,
                basis,
                adds,
                removes,
            )?;
            // is_only_ours ensures that our next sequence is beyond the
            // frontier. Decoding alone cannot detect a live dot conflict.
            crdt.decode(epoch, &envelope.encode())?;
            state.apply(&envelope)?;
            if !ours {
                found.moved.record(&lost, &envelope)?;
            }
            replacements.push((id, envelope));
        }
        Ok(replacements)
    }

    /// Give up the [lost writes](Self::lost_writes).
    pub fn discard_lost(&mut self) -> Result<(), Error> {
        self.catch_up()?;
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
        self.catch_up()?;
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
            order: self.own_contents.len() as u64,
            replaces: None,
        };
        self.append(key, &draft, Some(&admin), own)
    }
}

fn next(counter: u64) -> Result<u64, Error> {
    counter.checked_add(1).ok_or(schema("counters are used up"))
}
