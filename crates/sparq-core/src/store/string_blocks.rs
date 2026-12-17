//! Lexical zone maps for immutable predicate ranges.

use super::{Id, Perm, PermData};
use crate::Graph;
use rustc_hash::FxHashMap;
use std::sync::{Arc, Mutex};

// Keep the map sparse even when most objects are distinct.
const BLOCK: usize = 128;
type Extrema = Arc<[[Id; 2]]>;

#[derive(Default)]
pub(super) struct StringBounds(Mutex<FxHashMap<Id, Option<Extrema>>>);

impl StringBounds {
    pub(super) fn heap_bytes(&self) -> usize {
        let map = self.0.lock().unwrap();
        map.capacity() * (std::mem::size_of::<(Id, Option<Extrema>)>() + 1)
            + map
                .values()
                .flatten()
                .map(|a| std::mem::size_of_val(&**a))
                .sum::<usize>()
    }
}

/// A contiguous block of a predicate's PSO scan with plain string objects.
pub struct StringObjectBlock<'a> {
    /// Borrowed triples in [predicate, subject, object] order.
    pub rows: &'a [[Id; 3]],
    /// Object ID with the lexically smallest string in this block.
    pub min: Id,
    /// Object ID with the lexically largest string in this block.
    pub max: Id,
}

impl StringObjectBlock<'_> {
    /// Upper bound on the number of triples in a block, for scan costing.
    pub const MAX_ROWS: usize = BLOCK;
}

impl Graph {
    /// Borrow PSO blocks with lexical object bounds for a predicate. Only
    /// available on native builds. Returns `None` for small ranges, mixed or
    /// non-string objects, missing or compressed PSO, or pending updates.
    ///
    /// Bounds are built lazily for the immutable base. The first call polls
    /// `check` between blocks. An error aborts without publishing partial
    /// bounds. Consumers should also poll while traversing the iterator.
    pub fn plain_string_object_blocks<E>(
        &self,
        predicate: Id,
        mut check: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<impl ExactSizeIterator<Item = StringObjectBlock<'_>>>, E> {
        let store = self.store();
        if store.has_overlay()
            || !store.has_perm(Perm::Pso)
            || matches!(store.perms[Perm::Pso as usize], PermData::Compressed(_))
        {
            return Ok(None);
        }
        let scan = store.scan(&[None, Some(predicate), None]);
        let std::borrow::Cow::Borrowed(rows) = scan.rows else {
            return Ok(None);
        };
        if scan.perm != Perm::Pso || rows.len() < 2 * BLOCK {
            return Ok(None);
        }

        // Never hold the lock during dictionary access, callbacks or scans.
        // Concurrent first readers can compute the same immutable bounds.
        let map = &store.string_bounds.0;
        let known = map.lock().unwrap().get(&predicate).cloned();
        let bounds = match known {
            Some(bounds) => bounds,
            None => {
                let mut bounds = Vec::new();
                for block in rows.chunks(BLOCK) {
                    check()?;
                    let Some(pair) = self.string_extrema(block) else {
                        map.lock().unwrap().insert(predicate, None);
                        return Ok(None);
                    };
                    bounds.push(pair);
                }
                let bounds = Some(Extrema::from(bounds));
                map.lock().unwrap().insert(predicate, bounds.clone());
                bounds
            }
        };
        Ok(bounds.map(|bounds| {
            rows.chunks(BLOCK).enumerate().map(move |(i, rows)| {
                let [min, max] = bounds[i];
                StringObjectBlock { rows, min, max }
            })
        }))
    }

    fn string_extrema(&self, rows: &[[Id; 3]]) -> Option<[Id; 2]> {
        let id = rows[0][2];
        let mut min = (self.dict().plain_string_value(id)?, id);
        let mut max = min;
        for &[_, _, id] in &rows[1..] {
            let s = self.dict().plain_string_value(id)?;
            if s < min.0 {
                min = (s, id);
            } else if s > max.0 {
                max = (s, id);
            }
        }
        Some([min.1, max.1])
    }
}

#[cfg(all(test, not(feature = "compact-index")))]
mod tests {
    use super::*;
    use oxrdf::{NamedNode, Term};

    #[test]
    fn string_block_bounds_are_exact_and_only_complete_builds_are_reused() {
        let ttl: String = (0..(3 * BLOCK + 1))
            .map(|i| format!("<urn:s{i}> <urn:p> \"{}\" .\n", (i * 41) % 37))
            .collect();
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let p = g
            .id_of(&Term::NamedNode(NamedNode::new("urn:p").unwrap()))
            .unwrap();
        let before = g.store().heap_bytes();
        let mut polls = 0;
        let cancelled = g.plain_string_object_blocks(p, || {
            polls += 1;
            if polls == 2 {
                Err("stop")
            } else {
                Ok(())
            }
        });
        assert!(matches!(cancelled, Err("stop")));
        assert_eq!(g.store().heap_bytes(), before);

        let blocks = g
            .plain_string_object_blocks(p, || Ok::<_, ()>(()))
            .unwrap()
            .unwrap();
        assert_eq!(blocks.len(), 4);
        let value = |id| g.dict().plain_string_value(id).unwrap();
        let mut count = 0;
        for b in blocks {
            let strings = b.rows.iter().map(|&[pred, _, o]| {
                assert_eq!(pred, p);
                value(o)
            });
            assert_eq!(strings.clone().min(), Some(value(b.min)));
            assert_eq!(strings.max(), Some(value(b.max)));
            count += b.rows.len();
        }
        assert_eq!(count, g.len());
        assert!(g.store().heap_bytes() > before);
        assert_eq!(
            g.plain_string_object_blocks(p, || Err("rebuilt"))
                .unwrap()
                .unwrap()
                .len(),
            4
        );
    }
}
