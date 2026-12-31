//! Lookups in lists that keep their order and only grow at the end. Most are short, and
//! are searched from the start. A long one gets an index, so that filling it takes time in
//! proportion to its length.

use crate::fx::{FxMap, FxSet};
use crate::json::Json;
use std::hash::Hash;

/// Up to this many entries a list is searched from the start.
pub(crate) const SHORT: usize = 16;

/// Finds the members of one JSON object by name. Between two searches members may be added at
/// the end, but none taken out or renamed.
#[derive(Default)]
pub(crate) struct Positions {
    index: FxMap<String, usize>,
    /// How many members the index covers.
    covered: usize,
}

impl Positions {
    pub(crate) fn find<T>(&mut self, members: &[(String, T)], name: &str) -> Option<usize> {
        if members.len() <= SHORT {
            return members.iter().position(|(k, _)| k == name);
        }
        for (at, (k, _)) in members.iter().enumerate().skip(self.covered) {
            self.index.entry(k.clone()).or_insert(at);
        }
        self.covered = members.len();
        self.index.get(name).copied()
    }
}

/// The values of one long array, by their serialization.
#[derive(Default)]
pub(crate) struct Values(Option<FxSet<String>>);

impl Values {
    /// Whether `value` is not among `items` yet, the array without it. The caller adds it then.
    pub(crate) fn is_new(&mut self, items: &[Json], value: &Json) -> bool {
        let seen = self.0.get_or_insert_with(|| items.iter().map(serialized).collect());
        seen.insert(serialized(value))
    }
}

/// Whether `value` is not among `items` yet, the array that `seen` knows by `key`. The caller
/// adds it then, or never asks for an equal one.
pub(crate) fn is_new<K: Eq + Hash + Ord>(
    seen: &mut FxMap<K, Values>,
    key: K,
    items: &[Json],
    value: &Json,
) -> bool {
    if items.len() < SHORT {
        !items.contains(value)
    } else {
        seen.entry(key).or_default().is_new(items, value)
    }
}

fn serialized(value: &Json) -> String {
    let mut s = String::new();
    value.write(&mut s);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_are_found_at_every_length() {
        let mut members: Vec<(String, ())> = Vec::new();
        let mut positions = Positions::default();
        for len in 0..3 * SHORT {
            assert_eq!(positions.find(&members, &format!("k{len}")), None, "{len}");
            members.push((format!("k{len}"), ()));
            for at in 0..=len {
                assert_eq!(positions.find(&members, &format!("k{at}")), Some(at), "{at} of {len}");
            }
        }
    }

    #[test]
    fn values_are_new_once_at_every_length() {
        let mut seen = FxMap::default();
        let mut lists = [Vec::new(), Vec::new()];
        for n in 0..3 * SHORT {
            // The second list has only every other value.
            for (key, items) in lists.iter_mut().enumerate().filter(|(key, _)| n % (key + 1) == 0) {
                let value = Json::Str(n.to_string());
                assert!(is_new(&mut seen, key, items, &value), "{n}");
                items.push(value);
            }
            for (key, items) in lists.iter().enumerate() {
                assert!(items.iter().all(|value| !is_new(&mut seen, key, items, value)), "{n}");
            }
        }
        // A number is not the string of its digits.
        assert!(is_new(&mut seen, 0, &lists[0], &Json::Raw("1".to_string())));
    }
}
