//! Lookups for joins whose keys are only partly known.
//!
//! Two solutions are compatible if they agree on each variable that both of them bind.
//! After a UNION, an OPTIONAL or a VALUES with UNDEF, rows differ in the shared variables
//! they bind, so there is no single key to hash. But all rows that bind the same shared
//! variables have the same key with a given row of the other side: the variables that both
//! bind. So one table is built for each of these keys.

use super::*;

/// So many rows with the same bound columns are compared one by one, before a table is
/// built for them. By then the table costs less than what the comparisons have cost.
const COMPARED: usize = 32;
/// Fewer rows than this take less time to compare than to look up.
const FEW_ROWS: usize = 16;
/// Each table holds all rows, and there can be one for each set of bound columns.
const MOST_TABLES: usize = 8;
/// Rows that bind other sets of columns than the first ones are compared one by one.
const MOST_SETS: usize = 32;
/// About what a row takes in a table.
const ENTRY_BYTES: usize =
    std::mem::size_of::<Key>() + std::mem::size_of::<Posting>() + std::mem::size_of::<u64>();

#[cfg(test)]
thread_local! {
    /// Rows that were compared with all others, and tables that were built.
    pub(super) static WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(test)]
fn count(compared: usize, tables: usize) {
    let (a, b) = WORK.get();
    WORK.set((a + compared, b + tables));
}

/// The rows of one side of a join, found by the shared columns of a row of the other side.
pub(super) struct PartialKeys<'a> {
    rows: &'a [Row],
    /// Pairs of a column of `rows` and its column on the other side.
    shared: Vec<(usize, usize)>,
    /// The bound columns of each row, as bits.
    bound: Vec<u64>,
    /// How often rows with these bound columns were looked up, and their tables.
    seen: Vec<(u64, usize, Option<Lookup>)>,
    tables: usize,
}

/// The tables for all rows of the other side that bind the same columns.
struct Lookup {
    by_key: Vec<(sjoin::JoinKeys, [sjoin::JoinTable; 1])>,
    /// Rows that have no bound column in common with them.
    unrelated: Vec<usize>,
}

impl<'a> PartialKeys<'a> {
    pub(super) fn new(rows: &'a [Row], shared: Vec<(usize, usize)>) -> Self {
        PartialKeys {
            rows,
            shared,
            bound: Vec::new(),
            seen: Vec::new(),
            tables: 0,
        }
    }

    /// Put the rows that are compatible with `row` into `found`. If this is false, each
    /// row has to be compared with it.
    pub(super) fn find(&mut self, row: &Row, found: &mut Vec<usize>) -> bool {
        let Some(lookup) = self.lookup(row) else {
            return false;
        };
        found.clear();
        found.extend_from_slice(&lookup.unrelated);
        for (keys, table) in &lookup.by_key {
            found.extend_from_slice(sjoin::probe_matches(row, keys, table));
        }
        true
    }

    /// The rows that are compatible with `row`: those in `found`, if [`Self::find`] did it.
    pub(super) fn matches<'b>(
        &'b self,
        row: &'b Row,
        found: Option<&'b [usize]>,
    ) -> impl Iterator<Item = usize> + 'b {
        #[cfg(test)]
        count(usize::from(found.is_none()), 0);
        let mut found = found.map(|f| f.iter());
        let mut all = 0..self.rows.len();
        std::iter::from_fn(move || match &mut found {
            Some(found) => found.next().copied(),
            None => all.find(|&i| compatible(&self.rows[i], row, &self.shared)),
        })
    }

    fn lookup(&mut self, row: &Row) -> Option<&Lookup> {
        if self.rows.len() < FEW_ROWS || self.shared.len() > 64 {
            return None;
        }
        let key = bound_columns(row, self.shared.iter().map(|&(_, c)| c));
        let known = self.seen.iter().position(|s| s.0 == key);
        let at = known.unwrap_or(self.seen.len());
        if at == MOST_SETS {
            return None;
        }
        if known.is_none() {
            self.seen.push((key, 0, None));
        }
        let (_, times, lookup) = &mut self.seen[at];
        *times += 1;
        if *times == COMPARED + 1 && self.tables < MOST_TABLES {
            let bytes = self.rows.len().saturating_mul(ENTRY_BYTES);
            if budget::scratch_fits(bytes.saturating_mul(self.tables + 1)) {
                if self.bound.is_empty() {
                    let own = || self.shared.iter().map(|&(c, _)| c);
                    self.bound = self.rows.iter().map(|r| bound_columns(r, own())).collect();
                }
                *lookup = Lookup::new(self.rows, &self.shared, &self.bound, key);
                self.tables += usize::from(lookup.is_some());
                #[cfg(test)]
                count(0, usize::from(lookup.is_some()));
            }
        }
        lookup.as_ref()
    }

    /// Whether a row is compatible with `row` and binds one of its variables. Also true once
    /// the query must stop.
    pub(super) fn excludes(&mut self, row: &Row) -> bool {
        if let Some(lookup) = self.lookup(row) {
            return lookup
                .by_key
                .iter()
                .any(|(keys, table)| !sjoin::probe_matches(row, keys, table).is_empty());
        }
        #[cfg(test)]
        count(1, 0);
        let excludes = |other: &Row| {
            let mut overlap = false;
            for &(c, d) in &self.shared {
                let (a, b) = (other[c], row[d]);
                if a != NO_ID && b != NO_ID {
                    if a != b {
                        return false;
                    }
                    overlap = true;
                }
            }
            overlap
        };
        let mut parts = self.rows.chunks(1024);
        parts.any(|part| budget::stop_after(part.len()) || part.iter().any(excludes))
    }
}

impl Lookup {
    fn new(rows: &[Row], shared: &[(usize, usize)], bound: &[u64], other: u64) -> Option<Self> {
        // Each row has to look into all groups.
        let most = MOST_SETS.min(rows.len() / FEW_ROWS);
        let mut unrelated = Vec::new();
        let mut groups: Vec<(u64, Vec<usize>)> = Vec::new();
        for (i, own) in bound.iter().enumerate() {
            let both = own & other;
            if both == 0 {
                unrelated.push(i);
            } else if let Some(group) = groups.iter_mut().find(|g| g.0 == both) {
                group.1.push(i);
            } else if groups.len() < most {
                groups.push((both, vec![i]));
            } else {
                return None;
            }
        }
        let by_key = groups.into_iter().map(|(both, group)| {
            let key_cols = shared.iter().enumerate();
            let key_cols = key_cols
                .filter(|(i, _)| both >> i & 1 == 1)
                .map(|(_, &pair)| pair);
            let keys = sjoin::JoinKeys {
                key_cols: key_cols.collect(),
                right_only: Vec::new(),
            };
            let table = sjoin::build_table_from_indices(rows, &keys, group);
            (keys, [table])
        });
        Some(Lookup {
            by_key: by_key.collect(),
            unrelated,
        })
    }
}

fn bound_columns(row: &Row, columns: impl Iterator<Item = usize>) -> u64 {
    columns
        .enumerate()
        .fold(0, |bits, (i, c)| bits | u64::from(row[c] != NO_ID) << i)
}
