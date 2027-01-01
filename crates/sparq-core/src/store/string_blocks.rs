//! Lazy zone maps for the object column of a raw predicate range.
use super::{FxHashMap, Id, Perm};
use crate::Graph;
use std::cmp::Ordering;
use std::sync::{Arc, Mutex, TryLockError};

const BLOCK: usize = 64;
// Bound the work of rehashing unrelated predicates during publication.
const MAX_PREDICATES: usize = 64;

/// Conservative lexical bounds for a block of plain string objects.
#[derive(Clone, Copy)]
pub struct StringBounds {
    low: u128,
    high: u128,
}

impl StringBounds {
    // Truncation and zero padding are monotone, including embedded NULs.
    // Big-endian integer order matches the byte order of the prefix.
    fn prefix(value: &str) -> u128 {
        let bytes = value.as_bytes();
        u128::from_be_bytes(bytes.first_chunk().copied().unwrap_or_else(|| {
            let mut key = [0; 16];
            key[..bytes.len()].copy_from_slice(bytes);
            key
        }))
    }

    /// Order of the entire block relative to a value. Equal means inconclusive.
    pub fn compare(&self, value: &str) -> Ordering {
        let key = Self::prefix(value);
        if self.low > key {
            Ordering::Greater
        } else if self.high < key {
            Ordering::Less
        } else {
            Ordering::Equal
        }
    }
}

// The immutable PSO base owns these summaries. A fork starts empty and
// changes to this predicate bypass them. Rebuilding the base drops its summaries.
#[derive(Default)]
pub(super) struct StringBlocks {
    bounds: Mutex<FxHashMap<Id, Arc<[StringBounds]>>>,
    builder: Mutex<()>,
}

impl StringBlocks {
    pub(super) fn heap_bytes(&self) -> usize {
        let bounds = self.bounds.lock().unwrap();
        // Match the store's predicate stats estimate, including spare slots
        // and control bytes. Each shared slice also owns two Arc counters.
        let slots = bounds.capacity() * (size_of::<(Id, Arc<[StringBounds]>)>() + 1);
        slots
            + bounds
                .values()
                .map(|v| size_of_val(&**v) + 2 * size_of::<usize>())
                .sum::<usize>()
    }
}

impl Graph {
    /// Visit plain string objects in PSO order, preserving original row offsets.
    /// Before each block, `skip` can reject it using a previous complete scan's
    /// bounds. Blocks without bounds must be read. Once the store's index is
    /// full, scans of new predicates read every block without building bounds.
    /// Only raw, unchanged PSO ranges of at least one block are eligible.
    /// Returns false for an ineligible range or a non-string, in which case
    /// discard any partial visitor state.
    /// An error stops the scan. Neither callbacks nor scans hold the map lock.
    pub fn scan_string_objects<'g, T, E>(
        &'g self,
        predicate: Id,
        state: &mut T,
        mut skip: impl FnMut(&T, Option<&StringBounds>) -> Result<bool, E>,
        mut visit: impl FnMut(&mut T, usize, &'g str),
    ) -> Result<bool, E> {
        let store = self.store();
        let pattern = [None, Some(predicate), None];
        if store.is_compressed() || store.has_pending(&pattern) {
            return Ok(false);
        }
        let Some(scan) = store.scan_perm(&pattern, Perm::Pso) else {
            return Ok(false);
        };
        if scan.rows.len() < BLOCK {
            return Ok(false);
        }
        let cache = &store.string_blocks;
        // Claim the single builder while checking for a hit so publication
        // cannot race a stale miss. Other scans never wait for the builder.
        let bounds = cache.bounds.lock().unwrap();
        let known = bounds.get(&predicate).cloned();
        let builder = if known.is_some() || bounds.len() >= MAX_PREDICATES {
            None
        } else {
            match cache.builder.try_lock() {
                Ok(guard) => Some(guard),
                Err(TryLockError::WouldBlock) => None,
                // A panicking callback drops the scan's private buffer.
                Err(TryLockError::Poisoned(err)) => Some(err.into_inner()),
            }
        };
        drop(bounds);
        let mut blocks = Vec::new();
        for (i, rows) in scan.rows.chunks(BLOCK).enumerate() {
            let bounds = known.as_ref().map(|v| &v[i]);
            if skip(state, bounds)? && bounds.is_some() {
                continue;
            }
            let mut range = StringBounds {
                low: u128::MAX,
                high: 0,
            };
            for (j, &[_, _, id]) in rows.iter().enumerate() {
                let Some(value) = self.dict().plain_string_value(id) else {
                    return Ok(false);
                };
                visit(state, i * BLOCK + j, value);
                if builder.is_some() {
                    let key = StringBounds::prefix(value);
                    range.low = range.low.min(key);
                    range.high = range.high.max(key);
                }
            }
            if builder.is_some() {
                blocks.push(range);
            }
        }
        if builder.is_some() {
            let blocks = Arc::from(blocks);
            cache.bounds.lock().unwrap().insert(predicate, blocks);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::Dict;

    fn string_graph<const N: usize>() -> (Graph, [Id; N]) {
        string_graph_of(BLOCK * 2 + 1)
    }

    fn string_graph_of<const N: usize>(rows: usize) -> (Graph, [Id; N]) {
        let mut dict = Dict::new();
        let predicates = std::array::from_fn(|i| dict.intern_iri(&format!("urn:p{i}")));
        let mut triples = Vec::new();
        for i in 0..rows {
            let value = match i / BLOCK {
                0 => "a",
                1 => "m",
                _ => "z",
            };
            let s = dict.intern_blank(&format!("s{i}"));
            let o = dict.intern_lit(value, oxrdf::vocab::xsd::STRING.as_str(), None);
            triples.extend(predicates.iter().map(|&p| [s, p, o]));
        }
        (Graph::from_parts(dict, triples), predicates)
    }

    #[test]
    fn a_range_of_one_whole_block_is_enough() {
        for (rows, eligible) in [(BLOCK - 1, false), (BLOCK, true)] {
            let (g, [p]) = string_graph_of(rows);
            let mut seen = 0;
            let scanned =
                g.scan_string_objects(p, &mut seen, |_, _| Ok::<_, ()>(false), |n, _, _| *n += 1);
            let eligible = eligible && g.store().has_perm(Perm::Pso);
            assert_eq!(scanned, Ok(eligible));
            assert_eq!(seen, if eligible { rows } else { 0 });
        }
    }

    #[test]
    fn bounds_follow_only_the_scanned_predicate() {
        let (mut g, [p, q]) = string_graph();
        if !g.store().has_perm(Perm::Pso) {
            return;
        }
        let first = |pred| {
            let scan = g.store().scan(&[None, Some(pred), None]);
            scan.to_spo(&scan.rows[0])
        };
        let (t, unrelated) = (first(p), first(q));
        let read = |g: &Graph| {
            let mut count = 0;
            let ok = g
                .scan_string_objects(p, &mut count, |_, _| Ok::<_, ()>(true), |n, _, _| *n += 1)
                .unwrap();
            (ok, count)
        };
        g.store.apply_delta(&[], &[unrelated]);
        assert!(g.store().has_exact_pred_stat(p));
        assert!(!g.store().has_exact_pred_stat(q));
        assert_eq!(read(&g), (true, BLOCK * 2 + 1));
        assert_eq!(read(&g), (true, 0));
        assert_eq!(read(&g.fork()), (true, BLOCK * 2 + 1));
        g.store.apply_delta(&[], &[t]);
        assert_eq!(read(&g), (false, 0));
        g.store.apply_delta(&[t, [t[0], p, t[0]]], &[]);
        assert_eq!(read(&g), (false, 0));
    }

    #[test]
    fn full_string_index_keeps_existing_bounds_and_reads_new_predicates() {
        let (g, predicates) = string_graph::<65>();
        if !g.store().has_perm(Perm::Pso) {
            return;
        }
        let (&extra, admitted) = predicates.split_last().unwrap();
        let scan = |p| {
            let mut rows = Vec::new();
            // Request every skip. Only a published summary permits one.
            let result = g.scan_string_objects(
                p,
                &mut rows,
                |_, _| Ok::<_, ()>(true),
                |rows, i, v| rows.push((i, v)),
            );
            assert_eq!(result, Ok(true));
            rows
        };
        let expected = scan(admitted[0]);
        assert_eq!(expected.len(), BLOCK * 2 + 1);
        for &p in &admitted[1..] {
            assert_eq!(scan(p), expected);
        }
        let full = g.heap_bytes();
        assert_eq!(scan(extra), expected);
        assert_eq!(scan(extra), expected);
        assert_eq!(g.heap_bytes(), full);
        for &p in admitted {
            assert!(scan(p).is_empty());
        }
    }

    #[test]
    fn competing_string_scan_reads_without_publishing_bounds() {
        let (g, [p]) = string_graph();
        if !g.store().has_perm(Perm::Pso) {
            return;
        }
        let before = g.heap_bytes();
        let read = || {
            let mut values = Vec::new();
            let result = g.scan_string_objects(
                p,
                &mut values,
                |_, b| {
                    assert!(b.is_none());
                    Ok::<_, ()>(true)
                },
                |values, i, v| values.push((i, v)),
            );
            assert_eq!(result, Ok(true));
            assert_eq!(values.len(), g.len());
            assert_eq!(values[BLOCK], (BLOCK, "m"));
        };
        // Hold the first scan inside its callback while a second reader finishes.
        let result = g.scan_string_objects(
            p,
            &mut (),
            |_, _| {
                std::thread::scope(|scope| {
                    scope.spawn(read);
                });
                Err("stop")
            },
            |_, _, _| unreachable!(),
        );
        assert_eq!(result, Err("stop"));
        assert_eq!(g.heap_bytes(), before, "the competing scan built bounds");
        // The interrupted builder must release its claim for the next scan.
        read();
        assert!(g.heap_bytes() > before);
    }

    #[test]
    fn string_bounds_require_a_complete_scan_and_keep_offsets() {
        let (g, [p]) = string_graph();
        let before = g.heap_bytes();
        let mut visits = Vec::new();
        let visit = |out: &mut Vec<_>, i, v| out.push((i, v));
        let interrupted = g.scan_string_objects(
            p,
            &mut visits,
            |out, _| {
                if out.is_empty() {
                    Ok(false)
                } else {
                    Err("stop")
                }
            },
            visit,
        );
        if !g.store().has_perm(Perm::Pso) {
            assert_eq!(interrupted, Ok(false));
            assert!(visits.is_empty());
            return;
        }
        assert_eq!(interrupted, Err("stop"));
        assert_eq!(visits.len(), BLOCK);
        assert_eq!(g.heap_bytes(), before);
        visits.clear();
        assert!(g
            .scan_string_objects(
                p,
                &mut visits,
                |_, b| {
                    assert!(b.is_none());
                    Ok::<_, ()>(false)
                },
                visit
            )
            .unwrap());
        assert_eq!(visits.len(), g.len());
        let payload = g.len().div_ceil(BLOCK) * size_of::<StringBounds>();
        let entry = size_of::<(Id, Arc<[StringBounds]>)>();
        let counts = 2 * size_of::<usize>();
        let capacity = g.store().string_blocks.bounds.lock().unwrap().capacity();
        assert_eq!(
            g.heap_bytes() - before,
            payload + capacity * (entry + 1) + counts
        );
        visits.clear();
        assert!(g
            .scan_string_objects(
                p,
                &mut visits,
                |_, b| { Ok::<_, ()>(b.unwrap().compare("m") == Ordering::Equal) },
                visit
            )
            .unwrap());
        assert_eq!(visits.len(), BLOCK + 1);
        assert_eq!(visits[BLOCK - 1], (BLOCK - 1, "a"));
        assert_eq!(visits[BLOCK], (BLOCK * 2, "z"));
    }
}
