//! What two stores over one base do not share.

use super::*;

type Rows = Vec<[Id; 3]>;

impl TripleStore {
    /// The triples that this store holds and `older` lacks, in the ids of this store, and the
    /// reverse in the ids of `older`, from the pending changes of both. `None` when the stores
    /// have different bases. `here` gives the id in this store for one of `older`, which is the
    /// same for the terms of the base.
    pub(crate) fn pending_changes_since(
        &self,
        older: &TripleStore,
        here: impl Fn(Id) -> Id,
    ) -> Option<(Rows, Rows)> {
        if !std::sync::Arc::ptr_eq(&self.perms, &older.perms) {
            return None;
        }
        let none = Overlay::default();
        let new = self.overlay.as_deref().unwrap_or(&none);
        let old = older.overlay.as_deref().unwrap_or(&none);
        let mut old_added: Vec<_> = old.added.iter().map(|&t| (t.map(&here), t)).collect();
        old_added.sort_unstable();
        let mut inserts: Vec<_> = new.added.iter().copied()
            .filter(|t| old_added.binary_search_by_key(t, |(here, _)| *here).is_err())
            .collect();
        inserts.extend(old.deleted.difference(&new.deleted));
        let mut deletes: Vec<_> = old_added.iter()
            .filter(|(here, _)| new.added.binary_search(here).is_err())
            .map(|&(_, there)| there)
            .collect();
        deletes.extend(new.deleted.difference(&old.deleted));
        Some((inserts, deletes))
    }
}
