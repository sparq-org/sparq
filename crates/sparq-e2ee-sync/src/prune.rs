//! Dropping the history before an epoch that begins with a checked snapshot.

use crate::check::SnapshotCheck;
use crate::client::{Changes, Held, Kept};
use crate::record::{commit_name, BaseRecord, BASE};
use crate::{Client, Error, Store};
use sparq_e2ee_ng::crdt::CrdtDataset;
use sparq_e2ee_ng::ids::{CommitId, Epoch};
use sparq_e2ee_ng::object::SealedObject;
use sparq_e2ee_ng::repo::Apply;
use std::collections::BTreeSet;

impl<S: Store> Client<S> {
    /// The transition whose snapshot has taken the place of the history before it here, if
    /// [`Settings::prune`](crate::Settings::prune) is on or was.
    ///
    /// That happens at the end of a [`Self::sync`], as soon as an epoch begins with a snapshot
    /// that this client made, or that is [the same](SnapshotCheck::Same) as its history. The
    /// history of an epoch that goes on is always kept, since nobody knows yet what of it
    /// will count.
    ///
    /// No quad and no [lost write](Self::lost_writes) changes. Edits of this client are kept,
    /// because nobody else may have them. If a competing transition is learnt later and wins,
    /// this client starts again from the snapshot of that one, or from the next snapshot
    /// after it, and [`Self::started_from`] names it. Until there is one, it cannot follow, and
    /// [`Gaps::epoch_closed`](crate::Gaps::epoch_closed) is set.
    pub fn pruned_to(&self) -> Option<CommitId> {
        let at = self.base.as_ref().map(|base| base.at);
        at.filter(|at| Some(*at) != self.start)
    }

    /// The epoch that the history in the store starts with, if something was dropped.
    fn base_epoch(&self) -> Option<Epoch> {
        let kept = self.kept.get(&self.base.as_ref()?.at)?;
        Some(kept.topic.0)
    }

    /// Whether a stored commit counts that the history does not judge any more.
    pub(crate) fn judged(&self, id: &CommitId) -> Option<bool> {
        let (base, kept) = (self.base.as_ref()?, self.kept.get(id)?);
        if base.lost.contains(id) {
            return Some(false);
        }
        (is_own_edit(kept) && Some(kept.topic.0) < self.base_epoch()).then_some(true)
    }

    /// Store a transition that lost for good, as long as the history starts where it does.
    pub(crate) fn keep_lost(&mut self, held: Held) -> Result<(), Error> {
        let id = held.opened.id();
        // One that closed an epoch before that is judged without its ancestors.
        if Some(held.parent_topic().0) >= self.base_epoch() {
            let base = self.base.as_ref().filter(|base| !base.lost.contains(&id));
            if let Some(mut base) = base.cloned() {
                base.lost.insert(id);
                self.set_base(base)?;
            }
        }
        self.keep(held, None)
    }

    /// The latest transition that the history before it can be dropped for.
    pub(crate) fn prunable(&self) -> Result<Option<Held>, Error> {
        // Another transition that is on its way can win.
        if !self.settings.prune || !self.is_latest_epoch() {
            return Ok(None);
        }
        let same = |id| self.snapshots.get(id) == Some(&SnapshotCheck::Same);
        let own = |kept: &Kept| kept.own.is_some() && kept.snapshot;
        let usable = self
            .kept
            .iter()
            .filter(|(id, kept)| kept.transition && self.counts(kept) && (same(id) || own(kept)));
        let latest = usable.max_by_key(|(id, kept)| (kept.topic.0, **id));
        match latest.filter(|(_, kept)| Some(kept.topic.0) > self.base_epoch()) {
            Some((id, _)) => self.find(id),
            None => Ok(None),
        }
    }

    /// Drop the history before a transition, given its snapshot.
    pub(crate) fn prune(&mut self, at: CommitId, snapshot: SealedObject) -> Result<(), Error> {
        let held = self.prunable()?;
        let Some(mut held) = held.filter(|held| held.opened.id() == at) else {
            // It lost while the snapshot was fetched.
            return Ok(());
        };
        held.sealed.snapshot = Some(snapshot);
        let trust = &self.branch.trust;
        let mut state = CrdtDataset::new(&trust.repo, &trust.branch);
        let usable = self.open_snapshot(&held);
        if usable.is_none_or(|snapshot| state.restore(Some(&snapshot)).is_err()) {
            // It is too large to start from.
            return Ok(());
        }
        drop(state);
        let epoch = held.topic.0;
        let lost = self
            .kept
            .iter()
            .filter(|(_, kept)| is_own_edit(kept) && kept.topic.0 < epoch && !self.counts(kept));
        let mut lost: BTreeSet<CommitId> = lost.map(|(id, _)| *id).collect();
        lost.extend(self.base.iter().flat_map(|base| &base.lost));
        self.keep_start(held)?;
        self.set_base(BaseRecord {
            at,
            unchecked: self.start,
            lost,
            shared: self.shared.clone(),
        })?;
        // Before the rest is read again.
        self.drop_before_base()?;

        let waiting = self.held.take_all();
        self.evicted.retain(|_, topic| topic.0 >= epoch);
        self.unstored.retain(|_, topic| topic.0 >= epoch);
        self.forget_topics_before(epoch);
        self.start_over()?;
        self.admit(waiting, &mut Changes::default())?;
        self.refresh()
    }

    /// Start at a transition whose snapshot nobody here checked, instead of one that lost.
    /// Both are stored.
    pub(crate) fn move_base(&mut self, at: CommitId) -> Result<(), Error> {
        // Most of these followed the one that lost, and the broker has the others. If this is
        // interrupted, it has all of them for another try.
        let edits = self.kept.iter();
        let edits = edits.filter(|(_, kept)| kept.own.is_none() && !kept.transition);
        self.drop_edits(edits.map(|(id, _)| *id).collect())?;
        let epoch = self.kept.get(&at).map(|kept| kept.topic.0);
        let lost = self.kept.iter().filter(|(_, kept)| {
            // No own edit builds on it. If one counts, the snapshot has its effect. And what
            // counted until now and closed a later epoch followed the one that lost.
            is_own_edit(kept)
                || (kept.transition && self.counts(kept) && Some(kept.topic.0) > epoch)
        });
        self.set_base(BaseRecord {
            at,
            unchecked: Some(at),
            lost: lost.map(|(id, _)| *id).collect(),
            shared: self.shared.clone(),
        })
    }

    /// Start where a record says, now and whenever the store is opened.
    fn set_base(&mut self, base: BaseRecord) -> Result<(), Error> {
        self.save(BASE, &base.encode(), true)?;
        self.start = base.unchecked;
        self.base = Some(base);
        Ok(())
    }

    fn drop_edits(&mut self, by_others: Vec<CommitId>) -> Result<(), Error> {
        for id in by_others {
            self.remove(&commit_name(&id, false))?;
            for block in self.kept.remove(&id).into_iter().flat_map(|k| k.blocks) {
                self.kept_blocks.remove(&block);
            }
        }
        Ok(())
    }

    /// Remove what the snapshot replaces that the history starts with. If that is
    /// interrupted, it goes on when the store is opened again.
    pub(crate) fn drop_before_base(&mut self) -> Result<(), Error> {
        let Some(epoch) = self.base_epoch() else {
            return Ok(());
        };
        let (mut edits, mut snapshots) = (Vec::new(), Vec::new());
        for (id, kept) in &self.kept {
            if kept.topic.0 >= epoch || kept.content.is_none() {
                continue;
            }
            if kept.own.is_none() && !kept.transition {
                edits.push(*id);
            } else if kept.snapshot {
                snapshots.push(*id);
            }
        }
        self.drop_edits(edits)?;
        for id in snapshots {
            let mut record = self.record(&id)?;
            record.sealed.snapshot = None;
            // Durable, since nobody asks for a transition of this epoch any more.
            let name = commit_name(&id, record.own.is_some());
            self.save(&name, &record.encode(), true)?;
            if let Some(kept) = self.kept.get_mut(&id) {
                kept.snapshot = false;
            }
        }
        Ok(())
    }
}

fn is_own_edit(kept: &Kept) -> bool {
    kept.own.is_some() && !kept.transition
}
