//! Commits that are only in memory.

use crate::client::Held;
use sparq_e2ee_ng::ids::CommitId;
use sparq_e2ee_ng::repo::RepoLimits;
use std::collections::{HashMap, HashSet};

/// The commits held, and which of them name which parents.
#[derive(Default)]
pub(crate) struct HeldCommits {
    commits: HashMap<CommitId, Held>,
    children: HashMap<CommitId, HashSet<CommitId>>,
    /// Commits that the history does not need, but a held commit names them. Once that
    /// one is stored, the store cannot be read again without them.
    named: HashSet<CommitId>,
    named_bytes: usize,
}

/// Its size without block headers.
fn size(held: &Held) -> usize {
    let sealed = &held.sealed;
    let objects = [&sealed.commit].into_iter().chain(&sealed.operations);
    let sizes = objects.chain(&sealed.snapshot).map(|o| o.padded_len());
    usize::try_from(sizes.sum::<u64>()).unwrap_or(usize::MAX)
}

fn parents(held: &Held) -> impl Iterator<Item = &CommitId> {
    held.opened.commit().into_iter().flat_map(|c| &c.parents)
}

impl HeldCommits {
    pub(crate) fn get(&self, id: &CommitId) -> Option<&Held> {
        self.commits.get(id)
    }

    pub(crate) fn contains(&self, id: &CommitId) -> bool {
        self.commits.contains_key(id)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&CommitId, &Held)> {
        self.commits.iter()
    }

    pub(crate) fn insert(&mut self, id: CommitId, held: Held) {
        for parent in parents(&held) {
            self.children.entry(*parent).or_default().insert(id);
        }
        if self.named.remove(&id) {
            self.named_bytes -= size(&held);
        }
        self.commits.insert(id, held);
    }

    /// Take a commit out to store it, with its parents.
    pub(crate) fn take(&mut self, id: &CommitId) -> Option<Held> {
        let held = self.commits.remove(id)?;
        if self.named.remove(id) {
            self.named_bytes -= size(&held);
        }
        for parent in parents(&held) {
            if let Some(children) = self.children.get_mut(parent) {
                children.remove(id);
                if children.is_empty() {
                    self.children.remove(parent);
                }
            }
        }
        Some(held)
    }

    /// Forget a commit, and those that were only here because it names them.
    pub(crate) fn forget(&mut self, id: &CommitId) -> Option<Held> {
        let forgotten = self.take(id)?;
        let mut work: Vec<_> = parents(&forgotten).copied().collect();
        while let Some(id) = work.pop() {
            if self.named.contains(&id) && !self.children.contains_key(&id) {
                work.extend(self.take(&id).iter().flat_map(parents));
            }
        }
        Some(forgotten)
    }

    /// Forget a commit that the history does not need, unless a held commit names it.
    /// Those have as much room again as the quarantine. Without room, it has to be
    /// fetched again.
    pub(crate) fn release(&mut self, id: CommitId, limits: &RepoLimits) {
        let Some(held) = self.commits.get(&id).filter(|_| !self.named.contains(&id)) else {
            return;
        };
        let bytes = self.named_bytes.saturating_add(size(held));
        if self.children.contains_key(&id)
            && self.named.len() < limits.max_quarantined
            && bytes <= limits.max_quarantined_bytes
        {
            self.named.insert(id);
            self.named_bytes = bytes;
        } else {
            self.forget(&id);
        }
    }

    pub(crate) fn take_all(&mut self) -> Vec<Held> {
        std::mem::take(self).commits.into_values().collect()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.commits.len()
    }
}
