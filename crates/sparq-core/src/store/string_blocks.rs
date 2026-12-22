//! Lazy zone maps for the object column of a raw predicate range.
use super::{Id, Perm};
use crate::Graph;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const BLOCK: usize = 64;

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
// overlays bypass them. Rebuilding the base drops its summaries.
#[derive(Default)]
pub(super) struct StringBlocks(Mutex<BTreeMap<Id, Arc<[StringBounds]>>>);

impl StringBlocks {
    pub(super) fn heap_bytes(&self) -> usize {
        self.0
            .lock()
            .unwrap()
            .values()
            .map(|v| std::mem::size_of_val(&**v))
            .sum()
    }
}

impl Graph {
    /// Visit plain string objects in PSO order, preserving original row offsets.
    /// Before each block, `skip` can reject it using a previous complete scan's
    /// bounds. Blocks without bounds must be read. Only raw, overlay-free PSO
    /// ranges of at least one block are eligible. Returns false for an ineligible
    /// range or a non-string, in which case discard any partial visitor state.
    /// An error stops the scan. Neither callbacks nor scans hold the map lock.
    pub fn scan_string_objects<'g, T, E>(
        &'g self,
        predicate: Id,
        state: &mut T,
        mut skip: impl FnMut(&T, Option<&StringBounds>) -> Result<bool, E>,
        mut visit: impl FnMut(&mut T, usize, &'g str),
    ) -> Result<bool, E> {
        let store = self.store();
        if store.has_overlay() || store.is_compressed() {
            return Ok(false);
        }
        let Some(scan) = store.scan_perm(&[None, Some(predicate), None], Perm::Pso) else {
            return Ok(false);
        };
        if scan.rows.len() < BLOCK {
            return Ok(false);
        }
        let cache = &store.string_blocks.0;
        let known = cache.lock().unwrap().get(&predicate).cloned();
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
                if bounds.is_none() {
                    let key = StringBounds::prefix(value);
                    range.low = range.low.min(key);
                    range.high = range.high.max(key);
                }
            }
            if bounds.is_none() {
                blocks.push(range);
            }
        }
        if known.is_none() {
            let blocks = Arc::from(blocks);
            cache.lock().unwrap().entry(predicate).or_insert(blocks);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::Dict;

    #[test]
    fn string_bounds_require_a_complete_scan_and_keep_offsets() {
        let mut dict = Dict::new();
        let p = dict.intern_iri("urn:p");
        let mut triples = Vec::new();
        for i in 0..BLOCK * 2 + 1 {
            let value = match i / BLOCK {
                0 => "a",
                1 => "m",
                _ => "z",
            };
            let s = dict.intern_blank(&format!("s{i}"));
            let o = dict.intern_lit(value, oxrdf::vocab::xsd::STRING.as_str(), None);
            triples.push([s, p, o]);
        }
        let g = Graph::from_parts(dict, triples);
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
        assert!(g.heap_bytes() > before);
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
