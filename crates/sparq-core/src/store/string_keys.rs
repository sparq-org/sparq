//! Abbreviated order keys for plain strings in immutable POS ranges.

use super::{Id, Perm};
use crate::Graph;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::sync::{Arc, Mutex, OnceLock};

type Map = FxHashMap<Id, Arc<[u16]>>;

// Keep the map out of graphs that never request string keys.
#[derive(Default)]
pub(super) struct Columns(OnceLock<Box<Mutex<Map>>>);

impl Columns {
    pub(super) fn heap_bytes(&self) -> usize {
        let Some(map) = self.0.get() else { return 0 };
        let map = map.lock().unwrap();
        size_of::<Mutex<Map>>()
            + map.capacity() * (size_of::<(Id, Arc<[u16]>)>() + 1)
            + map
                .values()
                .map(|v| size_of_val(&**v) + 2 * size_of::<usize>())
                .sum::<usize>()
    }
}

// Strings outside the sampled prefix interval share a sentinel with the
// corresponding extreme inside it. Padding a short suffix with zeros can
// introduce a tie but can never reverse the lexical order.
fn abbreviate(value: &[u8], prefix: &[u8]) -> u16 {
    if let Some(suffix) = value.strip_prefix(prefix) {
        u16::from_be_bytes([
            suffix.first().copied().unwrap_or(0),
            suffix.get(1).copied().unwrap_or(0),
        ])
    } else if value < prefix {
        u16::MIN
    } else {
        u16::MAX
    }
}

impl Graph {
    /// Abbreviated lexical keys, one per row of the predicate's POS scan.
    /// Within this column unequal keys order the corresponding plain strings
    /// exactly. Always compare the original strings on a tie. Keys from
    /// different columns cannot be compared.
    ///
    /// Returns `None` for empty or mixed ranges, overlays, compressed stores
    /// and unavailable POS indexes. The first successful scan retains the
    /// column in memory for this store. Workers poll `check` during construction.
    /// An error stops construction without publishing a partial column.
    pub fn plain_string_object_keys<E: Send>(
        &self,
        predicate: Id,
        check: impl Fn() -> Result<(), E> + Sync,
    ) -> Result<Option<Arc<[u16]>>, E> {
        check()?;
        let store = self.store();
        if store.has_overlay() || store.is_compressed() {
            return Ok(None);
        }
        let columns = store.string_keys.0.get_or_init(Default::default);
        if let Some(keys) = columns.lock().unwrap().get(&predicate) {
            return Ok(Some(Arc::clone(keys)));
        }
        let Some(scan) = store.scan_perm(&[None, Some(predicate), None], Perm::Pos) else {
            return Ok(None);
        };
        let rows = scan.rows.as_ref();
        let value = |row: &[Id; 3]| self.dict().plain_string_value(row[1]).map(str::as_bytes);
        let (Some(first), Some(last)) = (rows.first().and_then(value), rows.last().and_then(value))
        else {
            return Ok(None);
        };
        // Sample a bounded common prefix to avoid wasting both bytes on
        // shared text. The sample only affects selectivity.
        let shared = first
            .iter()
            .zip(last)
            .take(32)
            .take_while(|(a, b)| a == b)
            .count();
        let prefix = &first[..shared];
        let mut keys = vec![0; rows.len()];
        const BLOCK: usize = 1024;
        // Stop on either kind of failure. Keep callback errors separate so
        // a mixed block on another worker cannot mask a concurrent error.
        let error = Mutex::new(None);
        let valid = keys
            .par_chunks_mut(BLOCK)
            .zip(rows.par_chunks(BLOCK))
            .all(|(chunk, rows)| {
                if let Err(e) = check() {
                    *error.lock().unwrap() = Some(e);
                    return false;
                }
                for (key, row) in chunk.iter_mut().zip(rows) {
                    let Some(bytes) = value(row) else {
                        return false;
                    };
                    *key = abbreviate(bytes, prefix);
                }
                true
            });
        if !valid {
            return error.into_inner().unwrap().map_or(Ok(None), Err);
        }
        let keys = Arc::from(keys);
        let mut columns = columns.lock().unwrap();
        Ok(Some(Arc::clone(columns.entry(predicate).or_insert(keys))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{Literal, NamedNode, Term};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn abbreviations_never_reverse_byte_order() {
        let words = [
            "", "\0", "a", "a\0", "aa", "abc", "abd", "abdz", "Ä", "é", "🙂",
        ];
        for word in words {
            for end in 0..=word.len() {
                // A shared byte prefix can end inside a UTF-8 character.
                let prefix = &word.as_bytes()[..end];
                for pair in words.windows(2) {
                    assert!(
                        abbreviate(pair[0].as_bytes(), prefix)
                            <= abbreviate(pair[1].as_bytes(), prefix)
                    );
                }
            }
        }
    }

    #[test]
    fn mixed_column_stops_in_the_first_block() {
        let mut data = String::from(r#"<urn:s> <urn:p> "first", "mixed"@en"#);
        for i in 0..4096 {
            data.push_str(&format!(r#", "{i}""#));
        }
        // Serial TriG preserves the order of the object IDs in POS.
        let g = Graph::load_str(&(data + " ."), "trig").unwrap();
        let p = g
            .dict()
            .lookup(&Term::NamedNode(NamedNode::new("urn:p").unwrap()));
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        pool.install(|| {
            let calls = AtomicUsize::new(0);
            let keys = g.plain_string_object_keys(p, || {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok::<_, ()>(())
            });
            assert_eq!(keys, Ok(None));
            // One initial poll and one for the block containing the mixed term.
            assert_eq!(calls.load(Ordering::Relaxed), 2);
        });
    }

    #[test]
    fn string_keys_follow_pos_and_only_publish_complete_columns() {
        let g = Graph::load_str(
            r#"<urn:s> <urn:p> "pre:z", "!", "pre:a", "pre:aa", "π", "pre:b" .
               <urn:t> <urn:p> "pre:a" . <urn:s> <urn:q> "s", 4, "t" ."#,
            "turtle",
        )
        .unwrap();
        let iri = |s| Term::NamedNode(NamedNode::new(s).unwrap());
        let p = iri("urn:p");
        let id = g.dict().lookup(&p);
        let ok = || Ok::<_, ()>(());
        let attempts = AtomicUsize::new(0);
        let cancelled = g.plain_string_object_keys(id, || {
            (attempts.fetch_add(1, Ordering::Relaxed) == 0)
                .then_some(())
                .ok_or("cancel")
        });
        assert_eq!(cancelled, Err("cancel"));
        let before = g.heap_bytes();
        let keys = g.plain_string_object_keys(id, ok).unwrap().unwrap();
        assert!(g.heap_bytes() > before);
        assert!(Arc::ptr_eq(
            &keys,
            &g.plain_string_object_keys(id, ok).unwrap().unwrap()
        ));
        let scan = g
            .store()
            .scan_perm(&[None, Some(id), None], Perm::Pos)
            .unwrap();
        assert_eq!(keys.len(), scan.rows.len());
        let values: Vec<_> = scan
            .rows
            .iter()
            .map(|r| g.dict().plain_string_value(r[1]).unwrap())
            .collect();
        assert!(keys.iter().any(|k| *k != keys[0]));
        for (i, a) in values.iter().enumerate() {
            for (j, b) in values.iter().enumerate() {
                assert_eq!((keys[i], a).cmp(&(keys[j], b)), a.cmp(b));
            }
        }
        assert!(g
            .plain_string_object_keys(g.dict().lookup(&iri("urn:q")), ok)
            .unwrap()
            .is_none());
        assert!(g.plain_string_object_keys(0, ok).unwrap().is_none());
        assert!(g
            .fork()
            .into_compressed()
            .plain_string_object_keys(id, ok)
            .unwrap()
            .is_none());

        let mut fork = g.fork();
        let old = fork.plain_string_object_keys(id, ok).unwrap().unwrap();
        assert_eq!(old, keys);
        fork.apply_delta(
            &[[
                iri("urn:t"),
                p,
                Term::Literal(Literal::new_simple_literal("a")),
            ]],
            &[],
        )
        .unwrap();
        assert!(fork.plain_string_object_keys(id, ok).unwrap().is_none());
        fork.compact().unwrap();
        let new = fork.plain_string_object_keys(id, ok).unwrap().unwrap();
        assert_eq!(new.len(), old.len() + 1);
        assert!(Arc::ptr_eq(
            &keys,
            &g.plain_string_object_keys(id, ok).unwrap().unwrap()
        ));
    }
}
