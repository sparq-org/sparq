//! Commits that are only in memory.

use crate::client::Held;
use sparq_e2ee_ng::ids::CommitId;
use std::collections::{HashMap, HashSet};

/// The commits held, and which of them name which parents.
#[derive(Default)]
pub(crate) struct HeldCommits {
    commits: HashMap<CommitId, Held>,
    children: HashMap<CommitId, HashSet<CommitId>>,
    /// Commits that the history does not need, but a held commit names them. Once that
    /// one is stored, the store cannot be read again without them.
    named: HashSet<CommitId>,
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
        self.named.remove(&id);
        self.commits.insert(id, held);
    }

    /// Take a commit out to store it, with its parents.
    pub(crate) fn take(&mut self, id: &CommitId) -> Option<Held> {
        let held = self.commits.remove(id)?;
        self.named.remove(id);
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
    /// Beyond `max` of those, it has to be fetched again.
    pub(crate) fn release(&mut self, id: CommitId, max: usize) {
        if self.children.contains_key(&id) && self.named.len() < max {
            self.named.insert(id);
        } else {
            self.forget(&id);
        }
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.commits.len()
    }
}
